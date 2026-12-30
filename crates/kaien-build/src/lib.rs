pub mod git_project;
pub mod source;
pub mod static_site;

#[cfg(test)]
mod regression;

use anyhow::{Context, Result};
use bollard::{
    query_parameters::{BuildImageOptionsBuilder, CreateImageOptionsBuilder},
    Docker,
};
use futures_util::StreamExt;
use git2::{FetchOptions, Repository};
use kaien_state::models::BuildConfig;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tracing::info;
use uuid::Uuid;

/// Clone a git repository or fetch latest if it already exists locally.
///
/// Returns the checkout path and the resolved commit SHA. The SHA is what makes
/// a deployment attestable: without it a receipt can only say "built from the
/// main branch at 14:32", which names a moving target rather than an artefact.
/// It was previously computed during the fast-forward and discarded, so only
/// webhook-triggered deploys — a minority — recorded any commit at all.
pub async fn clone_or_fetch(
    url: &str,
    branch: &str,
    desired_commit: Option<&str>,
    app_id: Uuid,
    data_dir: &Path,
) -> Result<(PathBuf, String)> {
    // Keyed by a digest of URL and branch, not the repository basename.
    // Keying by basename meant github.com/a/api and gitlab.com/b/api shared one
    // checkout with no origin check, so two apps could silently build each
    // other's code, and two branches of one repo fought over the same tree.
    let repo_name = url
        .split('/')
        .next_back()
        .unwrap_or("repo")
        .trim_end_matches(".git");
    let digest = Sha256::digest(format!("{url}\0{branch}").as_bytes());
    let repo_path = data_dir.join("repos").join(format!(
        "{}-{}-{}",
        app_id,
        repo_name,
        hex::encode(&digest[..8])
    ));

    tokio::fs::create_dir_all(&repo_path).await?;

    let commit = tokio::task::spawn_blocking({
        let url = url.to_string();
        let branch = branch.to_string();
        let desired_commit = desired_commit.map(str::to_string);
        let repo_path = repo_path.clone();
        move || -> Result<String> {
            if repo_path.join(".git").exists() {
                info!("Fetching latest from {}", url);
                let repo = Repository::open(&repo_path).context("failed to open repo")?;

                // Belt and braces alongside the hashed path: never build from a
                // checkout whose origin is not the URL we were asked for.
                if let Ok(origin) = repo.find_remote("origin") {
                    if let Ok(existing) = origin.url() {
                        if existing != url {
                            anyhow::bail!(
                                "checkout at {} has origin {} but {} was requested",
                                repo_path.display(),
                                existing,
                                url
                            );
                        }
                    }
                }
                let mut remote = repo.find_remote("origin")?;
                let mut opts = FetchOptions::new();
                remote.fetch(&[&branch], Some(&mut opts), None)?;

                let fetch_head = repo.find_reference("FETCH_HEAD")?;
                let fetched = repo.reference_to_annotated_commit(&fetch_head)?.id();
                checkout_target(&repo, &branch, fetched, desired_commit.as_deref())
            } else {
                info!("Cloning {} branch={}", url, branch);
                let mut builder = git2::build::RepoBuilder::new();
                builder.branch(&branch);
                let repo = builder.clone(&url, &repo_path)?;
                let fetched = repo.head()?.peel_to_commit()?.id();
                checkout_target(&repo, &branch, fetched, desired_commit.as_deref())
            }
        }
    })
    .await??;

    Ok((repo_path, commit))
}

/// Put exactly the requested revision on disk. A force-pushed branch must move
/// backwards as well as forwards, and a webhook commit must be reachable from
/// the branch that was fetched.
fn checkout_target(
    repo: &Repository,
    branch: &str,
    fetched: git2::Oid,
    desired_commit: Option<&str>,
) -> Result<String> {
    let target = if let Some(commit) = desired_commit {
        let target = git2::Oid::from_str(commit).context("invalid requested commit SHA")?;
        repo.find_commit(target)
            .context("requested commit was not fetched from the configured repository")?;
        if target != fetched && !repo.graph_descendant_of(fetched, target)? {
            anyhow::bail!(
                "requested commit {target} is not reachable from fetched branch {branch}"
            );
        }
        repo.set_head_detached(target)?;
        target
    } else {
        let refname = format!("refs/heads/{branch}");
        repo.reference(&refname, fetched, true, "synchronize fetched branch")?;
        repo.set_head(&refname)?;
        fetched
    };

    repo.checkout_head(Some(git2::build::CheckoutBuilder::default().force()))?;
    let actual = repo.head()?.peel_to_commit()?.id();
    if actual != target {
        anyhow::bail!("checkout resolved to {actual}, expected {target}");
    }
    Ok(actual.to_string())
}

/// Resolve an image reference to its content-addressed digest.
///
/// A tag is mutable — `kaien-<app>:<build>` can be repointed at any time — so a
/// receipt naming only a tag attests to nothing durable. The digest names the
/// bytes that actually ran.
pub async fn image_digest(image_ref: &str, docker: &Docker) -> Option<String> {
    match docker.inspect_image(image_ref).await {
        Ok(info) => info.id,
        Err(e) => {
            tracing::warn!("Could not resolve a digest for {image_ref}: {e}");
            None
        }
    }
}

/// Build a Docker image from a local repository path.
/// Returns the image tag (e.g. "kaien-<app-id>:<build-id>").
pub async fn build_image(
    repo_path: &Path,
    build_config: &BuildConfig,
    app_id: Uuid,
    log_id: Uuid,
    docker: &Docker,
    log_fn: &mut impl FnMut(&str),
) -> Result<String> {
    let tag = format!("kaien-{}:{}", app_id, log_id);
    let dockerfile = build_config.dockerfile.as_deref().unwrap_or("Dockerfile");

    info!("Building image {} from {}", tag, repo_path.display());

    // Tar the build context.
    //
    // `.git` is excluded unconditionally: it was previously included, putting
    // the repository's entire history — and any credential ever committed to it
    // — inside the build context and potentially into the image. `.dockerignore`
    // is honoured, which it previously was not, so the documented way to keep
    // files out of a build actually works.
    let tar_path = repo_path.with_extension("tar");
    let tar_path_clone = tar_path.clone();
    let repo_path_clone = repo_path.to_path_buf();
    let dockerfile_path = PathBuf::from(dockerfile);
    tokio::task::spawn_blocking(move || -> Result<()> {
        let ignore = DockerIgnore::load(&repo_path_clone)?;
        let file = std::fs::File::create(&tar_path_clone)?;
        let mut builder = tar::Builder::new(file);
        append_context(
            &mut builder,
            &repo_path_clone,
            &repo_path_clone,
            &ignore,
            &dockerfile_path,
        )?;
        builder.finish()?;
        Ok(())
    })
    .await??;

    let mut options = BuildImageOptionsBuilder::default()
        .dockerfile(dockerfile)
        .t(tag.as_str())
        .rm(true);
    let build_args: HashMap<String, String> = build_config.build_args.iter().cloned().collect();
    if !build_args.is_empty() {
        options = options.buildargs(&build_args);
    }
    if let Some(target) = build_config.build_target.as_deref() {
        options = options.target(target);
    }
    let options = options.build();

    // Streamed from disk rather than read into a Vec first: the whole archive
    // was previously buffered in memory, so peak usage scaled with repo size.
    let tar_file = tokio::fs::File::open(&tar_path).await?;
    let stream =
        tokio_util::io::ReaderStream::new(tar_file).filter_map(|chunk| async move { chunk.ok() });
    let body = bollard::body_stream(stream);

    let result: Result<()> = async {
        let mut stream = docker.build_image(options, None, Some(body));
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(info) => {
                    if let Some(stream_line) = info.stream {
                        let line = stream_line.trim();
                        if !line.is_empty() {
                            log_fn(line);
                        }
                    }
                    if let Some(err_detail) = info.error_detail {
                        anyhow::bail!("Docker build error: {:?}", err_detail);
                    }
                }
                Err(e) => anyhow::bail!("Docker build stream error: {}", e),
            }
        }
        Ok(())
    }
    .await;

    if let Err(error) = tokio::fs::remove_file(&tar_path).await {
        tracing::warn!(
            "Could not remove temporary build context {}: {error}",
            tar_path.display()
        );
    }
    result?;

    info!("Built image {}", tag);
    Ok(tag)
}

/// Only an immutable registry reference may reuse cached content on a pull
/// failure. A mutable tag could still point to yesterday's working image.
fn cache_allowed(reference: &str) -> bool {
    reference
        .split_once('@')
        .is_some_and(|(image, digest)| !image.is_empty() && kaien_state::fleet::is_digest(digest))
}

/// Only an exact repository match on an authenticated Dengel operation
/// can select an operator credential. Never consult ambient Docker config.
fn credentials(
    auth: Option<&kaien_state::models::RegistryAuth>,
    image: &str,
) -> Result<Option<bollard::auth::DockerCredentials>> {
    let Some(auth) = auth else {
        return Ok(None);
    };
    let (registry, _) = image
        .split_once('/')
        .context("Expected explicit registry hostname")?;
    anyhow::ensure!(
        !registry.is_empty()
            && (registry.contains('.') || registry.contains(':') || registry == "localhost")
            && !auth.username.is_empty(),
        "Invalid registry configuration"
    );
    let password = private_input(&auth.password_file)?;
    Ok(Some(bollard::auth::DockerCredentials {
        username: Some(auth.username.clone()),
        password: Some(password),
        serveraddress: Some(registry.into()),
        ..Default::default()
    }))
}

pub fn private_input(path: &Path) -> Result<String> {
    use rustix::fs::{open, Mode, OFlags};
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    anyhow::ensure!(path.is_absolute(), "Use an absolute credential file");
    let file = std::fs::File::from(
        open(
            path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .context("Cannot open private credential file")?,
    );
    let meta = file.metadata()?;
    anyhow::ensure!(
        meta.is_file() && meta.nlink() == 1 && meta.mode() & 0o077 == 0 && meta.len() <= 16384,
        "Expected a private regular file (0600)"
    );
    let mut value = String::new();
    file.take(16385).read_to_string(&mut value)?;
    let value = value.trim_end_matches(['\r', '\n']);
    anyhow::ensure!(
        !value.is_empty() && value.len() <= 16384 && !value.contains(char::is_control),
        "Invalid credential file"
    );
    Ok(value.into())
}

/// Pull a Docker image from a registry.
pub async fn pull_image(
    auth: Option<&kaien_state::models::RegistryAuth>,
    registry: Option<&str>,
    image: &str,
    tag: &str,
    docker: &Docker,
    log_fn: &mut impl FnMut(&str),
) -> Result<String> {
    if let Some(name) = image.strip_prefix("local://") {
        anyhow::ensure!(
            registry.is_none() && !name.is_empty() && !tag.is_empty() && !name.contains('@'),
            "Explicit local images require a name and tag without a registry"
        );
        let local = format!("{name}:{tag}");
        let inspection = docker
            .inspect_image(&local)
            .await
            .context("Resolving explicit local image")?;
        log_fn("Using explicitly configured local image");
        return inspection.id.context("Local image has no ID");
    }
    let full_image = match registry {
        Some(reg) => format!("{}/{}", reg, image),
        None => image.to_string(),
    };
    let full_ref = if tag.is_empty() {
        full_image.clone()
    } else {
        format!("{}:{}", full_image, tag)
    };
    info!("Pulling {}", full_ref);

    let mut options = CreateImageOptionsBuilder::default().from_image(full_image.as_str());
    if !tag.is_empty() {
        options = options.tag(tag);
    }
    let options = options.build();

    let mut stream = docker.create_image(Some(options), None, credentials(auth, image)?);

    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(info) => {
                if let Some(status) = info.status {
                    if !status.contains("Waiting") && !status.contains("Pulling from") {
                        log_fn(&status);
                    }
                }
            }
            Err(e) => {
                let e = if auth.is_some() {
                    "Authenticated registry pull failed".to_owned()
                } else {
                    e.to_string()
                };
                anyhow::ensure!(
                    cache_allowed(&full_ref),
                    "Registry pull failed for {full_ref}. Refusing a cached mutable tag: {e}"
                );
                match docker.inspect_image(&full_ref).await {
                    Ok(cached) => {
                        anyhow::ensure!(
                            cached
                                .repo_digests
                                .as_ref()
                                .is_some_and(|list| list.contains(&full_ref)),
                            "Cached image does not carry the requested repository digest"
                        );
                        tracing::warn!(
                            "Registry pull failed for {}, using local image: {}",
                            full_ref,
                            e
                        );
                        log_fn("Registry pull failed, using local image");
                        return Ok(full_ref);
                    }
                    Err(inspect_err) => {
                        tracing::error!(
                            "Registry pull failed: {}. Local inspect also failed: {}",
                            e,
                            inspect_err
                        );
                        anyhow::bail!(
                            "Docker pull error: {} (local inspect error: {})",
                            e,
                            inspect_err
                        );
                    }
                }
            }
        }
    }

    info!("Pulled {}", full_ref);
    Ok(full_ref)
}

#[test]
fn registry_failures_never_reuse_mutable_or_malformed_tags() {
    let digest = "a".repeat(64);
    assert!(cache_allowed(&format!(
        "registry.test:5000/app@sha256:{digest}"
    )));
    for reference in [
        "app:latest",
        "app:1.0",
        "app@sha256:ab",
        &format!("app@sha256:{digest}:latest"),
        &format!("app:sha256:{digest}"),
        &format!("app@other@sha256:{digest}"),
    ] {
        assert!(!cache_allowed(reference));
    }
}

struct DockerIgnore {
    matcher: ignore::gitignore::Gitignore,
}

impl DockerIgnore {
    fn load(root: &Path) -> Result<Self> {
        let mut builder = ignore::gitignore::GitignoreBuilder::new(root);
        let dockerignore = root.join(".dockerignore");
        if dockerignore.exists() {
            if let Some(error) = builder.add(dockerignore) {
                return Err(error.into());
            }
        }
        Ok(Self {
            matcher: builder.build()?,
        })
    }

    fn is_ignored(&self, relative: &Path, is_dir: bool) -> bool {
        self.matcher
            .matched_path_or_any_parents(relative, is_dir)
            .is_ignore()
    }
}

/// Walk the checkout into a tar builder, skipping `.git` and ignored paths.
fn append_context<W: std::io::Write>(
    builder: &mut tar::Builder<W>,
    root: &Path,
    dir: &Path,
    ignore: &DockerIgnore,
    dockerfile: &Path,
) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();

        // Never ship the repository history into a build context.
        if relative.components().any(|c| c.as_os_str() == ".git") {
            continue;
        }
        let file_type = entry.file_type()?;
        // Docker always sends the selected Dockerfile and `.dockerignore`
        // even when a pattern matches them. Without this exception, a valid
        // context can reach the daemon without the file needed to build it.
        let required = relative == dockerfile || relative == Path::new(".dockerignore");
        if !required && ignore.is_ignored(&relative, file_type.is_dir()) {
            continue;
        }
        if file_type.is_dir() {
            append_context(builder, root, &path, ignore, dockerfile)?;
        } else if file_type.is_file() {
            let mut file = std::fs::File::open(&path)?;
            builder.append_file(&relative, &mut file)?;
        } else if file_type.is_symlink() {
            // Archive the link itself, never its target. Following it could
            // escape the checkout and include arbitrary host files.
            builder.append_path_with_name(&path, &relative)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dockerignore_matches_paths_directories_and_basenames() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".dockerignore"),
            "node_modules\ntarget\n**/secrets.env\n",
        )
        .unwrap();
        let ignore = DockerIgnore::load(dir.path()).unwrap();

        assert!(ignore.is_ignored(Path::new("node_modules"), true));
        assert!(ignore.is_ignored(Path::new("node_modules/left-pad/index.js"), false));
        assert!(ignore.is_ignored(Path::new("target/debug/app"), false));
        assert!(ignore.is_ignored(Path::new("secrets.env"), false));
        assert!(ignore.is_ignored(Path::new("config/secrets.env"), false));

        assert!(!ignore.is_ignored(Path::new("src/main.rs"), false));
        assert!(!ignore.is_ignored(Path::new("node_modules_notes.md"), false));
    }

    #[test]
    fn an_empty_dockerignore_excludes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let ignore = DockerIgnore::load(dir.path()).unwrap();
        assert!(!ignore.is_ignored(Path::new("src/main.rs"), false));
        assert!(!ignore.is_ignored(Path::new("anything"), false));
    }

    #[test]
    fn negation_patterns_reinclude_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".dockerignore"),
            "# comment\n\nnode_modules\n!node_modules/keep-me\n",
        )
        .unwrap();

        let ignore = DockerIgnore::load(dir.path()).unwrap();
        assert!(ignore.is_ignored(Path::new("node_modules/drop-me"), false));
        assert!(!ignore.is_ignored(Path::new("node_modules/keep-me"), false));
    }

    #[test]
    fn checkout_paths_differ_by_url_and_branch() {
        // Same basename, different origins: previously one shared directory.
        let key =
            |url: &str, branch: &str| hex::encode(&Sha256::digest(format!("{url}\0{branch}"))[..8]);

        assert_ne!(
            key("https://github.com/a/api", "main"),
            key("https://gitlab.com/b/api", "main"),
            "different repositories must not share a checkout"
        );
        assert_ne!(
            key("https://github.com/a/api", "main"),
            key("https://github.com/a/api", "develop"),
            "different branches must not fight over one checkout"
        );
        assert_eq!(
            key("https://github.com/a/api", "main"),
            key("https://github.com/a/api", "main"),
            "the same repo and branch must be stable across deploys"
        );
    }
}
