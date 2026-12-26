//! Standalone operator-local builds. No git checkout, remote agent, registry
//! credentials or source-selected builder endpoint participate in this path.
pub mod analysis;
pub(crate) mod snapshot;
#[cfg(test)]
mod tests;

use anyhow::{anyhow, ensure, Context, Result};
use bollard::{query_parameters::ImportImageOptions, Docker, API_DEFAULT_VERSION};
use futures_util::TryStreamExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tempfile::TempDir;
use tokio::{io::AsyncReadExt, process::Command, time::timeout};
use tokio_util::io::ReaderStream;
use uuid::Uuid;

const RAILPACK: &str = "0.46.1";
const FRONTEND: &str = "ghcr.io/railwayapp/railpack-frontend:v0.46.1@sha256:b496b103f716c43992c61bb525411f505942136811c336b30329421a038a59ef";
const PLAN: &str = "plan/railpack-plan.json";
const MAX_PLAN: u64 = 4 << 20;
const MAX_ARCHIVE: u64 = 4 << 30;

pub struct Prepared {
    pub summary: Value,
    work: TempDir,
    railpack: bool,
    source_hash: String,
    plan_hash: String,
}

/// Freeze the filtered local project before running any planner. The public
/// summary is informational only and never controls the build.
pub async fn prepare(root: &Path, builder: &str) -> Result<Prepared> {
    ensure!(
        matches!(builder, "auto" | "dockerfile" | "railpack"),
        "Expected auto, dockerfile or railpack"
    );
    let path = root.to_owned();
    let (work, source_hash) =
        tokio::task::spawn_blocking(move || snapshot::freeze(&path)).await??;
    let has_file = work.path().join("context/Dockerfile").is_file();
    let railpack = builder == "railpack" || (builder == "auto" && !has_file);
    if railpack {
        plan_railpack(work.path()).await?;
    } else {
        ensure!(has_file, "Requested Dockerfile is missing");
    }

    let (plan_hash, port) = read_plan(work.path(), railpack).await?;
    let mut summary = json!({
        "builder": if railpack { "railpack" } else { "dockerfile" },
        "source_hash": source_hash,
        "plan_hash": plan_hash,
    });
    if let Some(port) = port {
        summary["port"] = json!(port);
    }
    if railpack {
        summary["railpack_version"] = json!(RAILPACK);
        summary["frontend"] = json!(FRONTEND);
    }
    Ok(Prepared {
        summary,
        work,
        railpack,
        source_hash,
        plan_hash,
    })
}

// The operator supplies a trusted PATH. Relative entries are never searched
// and no application environment, Docker config or SSH agent is inherited.
fn command(tool: &str, work: &Path, home: &Path) -> Result<Command> {
    let path = std::env::var_os("PATH").context("No operator PATH configured")?;
    let path = std::env::join_paths(std::env::split_paths(&path).filter(|p| p.is_absolute()))?;
    let mut cmd = Command::new(tool);
    cmd.current_dir(work)
        .env_clear()
        .env("PATH", path)
        .env("HOME", home)
        .env("TMPDIR", home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    Ok(cmd)
}

async fn plan_railpack(work: &Path) -> Result<()> {
    tokio::fs::create_dir(work.join("plan")).await?;
    let home = tempfile::tempdir_in(work)?;
    check_railpack(home.path(), true).await?;
    let mut cmd = command("railpack", work, home.path())?;
    cmd.args([
        "prepare",
        "--plan-out",
        PLAN,
        "--hide-pretty-plan",
        "--error-missing-start",
        "context",
    ]);
    let status = timeout(Duration::from_secs(120), cmd.status())
        .await
        .context("Railpack preparation timed out")??;
    ensure!(status.success(), "Railpack could not prepare the project. Check its provider, dependencies and start command");
    Ok(())
}

async fn read_plan(work: &Path, railpack: bool) -> Result<(String, Option<u16>)> {
    let path = work.join(if railpack { PLAN } else { "context/Dockerfile" });
    ensure!(
        tokio::fs::symlink_metadata(&path).await?.is_file(),
        "Missing or invalid build plan"
    );
    let mut bytes = Vec::new();
    tokio::fs::File::open(path)
        .await?
        .take(MAX_PLAN + 1)
        .read_to_end(&mut bytes)
        .await?;
    ensure!(
        !bytes.is_empty() && bytes.len() as u64 <= MAX_PLAN,
        "Expected a nonempty build plan up to 4 MiB"
    );
    let port = if railpack {
        let plan: Value =
            serde_json::from_slice(&bytes).map_err(|_| anyhow!("Invalid Railpack plan"))?;
        ensure!(
            plan["steps"].is_array() && plan["deploy"].is_object(),
            "Incomplete Railpack plan"
        );
        plan.pointer("/deploy/variables/PORT")
            .and_then(Value::as_str)
            .and_then(tcp_port)
    } else {
        let mut port = None;
        for line in std::str::from_utf8(&bytes)?.lines() {
            let mut fields = line.split_whitespace();
            if let Some(instruction) = fields.next() {
                if instruction.eq_ignore_ascii_case("FROM") {
                    port = None;
                } else if instruction.eq_ignore_ascii_case("EXPOSE") && port.is_none() {
                    port = fields.find_map(tcp_port);
                }
            }
        }
        port
    };
    Ok((
        format!("sha256:{}", hex::encode(Sha256::digest(&bytes))),
        port,
    ))
}

fn tcp_port(value: &str) -> Option<u16> {
    value
        .strip_suffix("/tcp")
        .unwrap_or(value)
        .parse()
        .ok()
        .filter(|n| *n > 0)
}

fn socket_path(address: &str) -> Result<&str> {
    let path = address.strip_prefix("unix://").unwrap_or(address);
    ensure!(
        Path::new(path).is_absolute()
            && std::fs::metadata(path).is_ok_and(|m| m.file_type().is_socket()),
        "An existing absolute local Unix socket is required"
    );
    Ok(path)
}

fn buildkit_endpoint() -> Result<String> {
    let endpoint = std::env::var("KAIEN_BUILDKIT_HOST").context(
        "Set KAIEN_BUILDKIT_HOST=unix:///path/to/buildkitd.sock for a dedicated local builder",
    )?;
    ensure!(
        endpoint.starts_with("unix://"),
        "KAIEN_BUILDKIT_HOST must be an explicit local unix:/// socket"
    );
    socket_path(&endpoint).context("Check KAIEN_BUILDKIT_HOST")?;
    Ok(endpoint)
}

// Only short, explicitly formatted outputs are consumed by these checks.
// Do not forward raw diagnostics, worker descriptions or tool output.
async fn probe(mut cmd: Command) -> Result<String> {
    let output = timeout(Duration::from_secs(10), async {
        let mut child = cmd.stdout(Stdio::piped()).spawn()?;
        let mut output = Vec::new();
        child
            .stdout
            .take()
            .context("Missing tool output")?
            .take(257)
            .read_to_end(&mut output)
            .await?;
        ensure!(
            output.len() <= 256 && child.wait().await?.success(),
            "Tool check failed"
        );
        Ok::<_, anyhow::Error>(output)
    })
    .await
    .context("Tool check timed out")??;
    Ok(std::str::from_utf8(&output)?.trim().to_owned())
}

// Upstream v0.46.1 uses this fixed location, independent of HOME or
// TMPDIR. Never execute another user's cached helper or follow a link.
// The private scratch directory is created by the effective user.
fn mise_cache(tmp: &Path, owner: u32, create: bool) -> Result<()> {
    use std::{fs, io::ErrorKind};
    let parent = fs::metadata(tmp)?;
    ensure!(
        (parent.uid() == 0 || parent.uid() == owner)
            && (parent.mode() & 0o022 == 0 || parent.mode() & 0o1000 != 0),
        "Unsafe shared temporary directory"
    );
    let root = tmp.join("railpack");
    let mise = root.join("mise");
    for path in [&root, &mise] {
        if create {
            if let Err(e) = fs::DirBuilder::new().mode(0o700).create(path) {
                if e.kind() != ErrorKind::AlreadyExists {
                    return Err(e.into());
                }
            }
        }
        let meta = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(e) if !create && e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        ensure!(
            meta.is_dir() && meta.uid() == owner && meta.mode() & 0o722 == 0o700,
            "Railpack cache must belong to this operator and exclude other writers"
        );
    }
    for name in ["cache", "state", "mise-2026.12.3"] {
        let meta = match mise.join(name).symlink_metadata() {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        let valid = if name.starts_with("mise-") {
            meta.is_file() && meta.nlink() == 1 && meta.len() > 0 && meta.mode() & 0o6100 == 0o100
        } else {
            meta.is_dir()
        };
        ensure!(
            valid && meta.uid() == owner && meta.mode() & 0o022 == 0,
            "Unsafe Railpack mise cache entry"
        );
    }
    Ok(())
}

async fn check_railpack(home: &Path, create: bool) -> Result<()> {
    let mut cmd = command("railpack", home, home)?;
    cmd.arg("--version");
    let version = probe(cmd).await.context("Check Railpack 0.46.1 on PATH")?;
    ensure!(
        version == format!("railpack version {RAILPACK}"),
        "Railpack 0.46.1 is required to match the pinned build frontend"
    );
    mise_cache(Path::new("/tmp"), home.metadata()?.uid(), create).context(
        "Check /tmp/railpack ownership and permissions or use a private temporary filesystem",
    )
}

/// Read-only operator preflight. Does not fetch the frontend or read a project.
pub async fn check_builder(builder: &str) -> Result<()> {
    ensure!(
        matches!(builder, "railpack" | "dockerfile"),
        "Expected railpack or dockerfile"
    );
    let endpoint = buildkit_endpoint()?;
    let home = tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()?;
    if builder == "railpack" {
        check_railpack(home.path(), false).await?;
    }
    let mut cmd = command("buildctl", home.path(), home.path())?;
    cmd.args([
        "--addr",
        &endpoint,
        "debug",
        "workers",
        "--format",
        "{{len .}}",
    ]);
    let count = probe(cmd)
        .await
        .context("Check buildctl on PATH and access to the configured builder")?;
    ensure!(
        count.parse::<usize>().is_ok_and(|n| n > 0),
        "No available BuildKit workers"
    );
    Ok(())
}

impl Prepared {
    /// BuildKit exports a Docker archive into private scratch. Only a complete
    /// export is loaded, under a fresh retention tag for local rollback.
    pub async fn build(&self, docker_socket: &str) -> Result<String> {
        self.build_tagged(docker_socket, format!("kaien-source:{}", Uuid::new_v4()))
            .await
    }

    /// The controller persists the id before starting a build for crash cleanup.
    pub async fn build_preview(&self, docker_socket: &str, id: Uuid) -> Result<String> {
        self.build_tagged(docker_socket, format!("kaien-preview:{id}"))
            .await
    }

    async fn build_tagged(&self, docker_socket: &str, tag: String) -> Result<String> {
        let endpoint = buildkit_endpoint()?;
        let socket = socket_path(docker_socket).context("Check the selected Docker socket")?;
        let docker = Docker::connect_with_unix(socket, 120, API_DEFAULT_VERSION)?
            .negotiate_version()
            .await
            .map_err(|_| anyhow!("Cannot negotiate with the selected local Docker daemon"))?;

        let work = self.work.path();
        let path = work.join("context");
        let hash = self.source_hash.clone();
        tokio::task::spawn_blocking(move || snapshot::verify(&path, &hash)).await??;
        ensure!(
            read_plan(work, self.railpack).await?.0 == self.plan_hash,
            "Prepared build plan changed"
        );

        let scratch = tempfile::tempdir_in(work)?;
        let mut cmd = command("buildctl", work, scratch.path())?;
        cmd.args(["--addr", &endpoint, "build", "--local", "context=context"]);
        if self.railpack {
            cmd.args([
                "--local",
                "dockerfile=plan",
                "--frontend=gateway.v0",
                "--opt",
                &format!("source={FRONTEND}"),
                "--opt",
                &format!("build-arg:cache-key=kaien-{}", &self.source_hash[7..]),
            ]);
        } else {
            cmd.args(["--local", "dockerfile=context", "--frontend=dockerfile.v0"]);
        }
        cmd.args(["--output", &format!("type=docker,name={tag}")]);
        let archive = scratch.path().join("image.tar");
        timeout(Duration::from_secs(1800), export(cmd, &archive))
            .await
            .context("BuildKit timed out after 30 minutes")??;
        timeout(Duration::from_secs(300), load(&docker, &tag, &archive))
            .await
            .context("Docker image load timed out")?
    }
}

async fn export(mut cmd: Command, archive: &Path) -> Result<()> {
    let mut child = cmd
        .stdout(Stdio::piped())
        .spawn()
        .context("Install buildctl on PATH")?;
    let mut output = child
        .stdout
        .take()
        .context("Missing BuildKit output")?
        .take(MAX_ARCHIVE + 1);
    let mut file = tokio::fs::File::create_new(archive).await?;
    let size = tokio::io::copy(&mut output, &mut file).await?;
    ensure!(size <= MAX_ARCHIVE, "Docker image archive exceeds 4 GiB");
    ensure!(
        child.wait().await?.success() && size > 0,
        "BuildKit failed. Check the dedicated builder, network access and build instructions"
    );
    Ok(())
}

async fn load(docker: &Docker, tag: &str, archive: &Path) -> Result<String> {
    let stream = ReaderStream::with_capacity(tokio::fs::File::open(archive).await?, 64 * 1024);
    let mut load = docker.import_image_stream(ImportImageOptions::default(), stream, None);
    while let Some(info) = load
        .try_next()
        .await
        .map_err(|_| anyhow!("Docker image load failed"))?
    {
        ensure!(info.error_detail.is_none(), "Docker image load failed");
    }
    docker
        .inspect_image(tag)
        .await
        .ok()
        .and_then(|image| image.id)
        .filter(|id| kaien_state::fleet::is_digest(id))
        .context("Docker did not return a local image ID for the loaded image")
}
