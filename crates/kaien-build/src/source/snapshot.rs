//! Copy only regular files from an open directory. Never reopen an untrusted
//! path relative to the process working directory, including ignore files.
use anyhow::{ensure, Context, Result};
use ignore::gitignore::GitignoreBuilder;
use rustix::fs::{open, openat, Dir, Mode, OFlags};
use sha2::{Digest, Sha256};
use std::fs::{self, File, Permissions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use tempfile::TempDir;

const MAX_FILE: u64 = 64 << 20;
const MAX_CONTEXT: u64 = 256 << 20;
const MAX_ENTRIES: usize = 20_000;
const MAX_DEPTH: usize = 64;
pub(super) const READ: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOFOLLOW);

pub(super) fn excluded(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let name = lower.as_str();
    matches!(
        name,
        ".git"
            | ".hg"
            | ".svn"
            | ".ssh"
            | ".aws"
            | ".kube"
            | ".docker"
            | ".gnupg"
            | ".config"
            | ".netrc"
            | ".npmrc"
            | ".pypirc"
            | ".yarnrc"
            | ".yarnrc.yml"
            | ".git-credentials"
            | ".gitconfig"
            | ".kaien"
            | "kaien.toml"
            | "kaien.yaml"
            | "kaien.yml"
            | "score.yaml"
            | "score.yml"
            | "dengel.toml"
            | "credentials"
            | "credentials.json"
            | "credentials.toml"
            | "secret"
            | "secrets"
            | ".secrets"
            | "node_modules"
            | "target"
            | ".venv"
            | "__pycache__"
            | ".ds_store"
    ) || name.starts_with(".env")
        || name.starts_with("kaien.db")
        || name.starts_with("id_rsa")
        || name.starts_with("id_ed25519")
        || name.starts_with("id_ecdsa")
        || name.starts_with("id_dsa")
        || [".env", ".pem", ".key", ".p12", ".pfx", ".jks", ".kdbx"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

pub(super) fn filters(root: &File) -> Result<super::super::DockerIgnore> {
    let mut builder = GitignoreBuilder::new(".");
    for file in [".gitignore", ".dockerignore"] {
        let fd = match openat(root, file, READ, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(rustix::io::Errno::NOENT) => continue,
            Err(_) => anyhow::bail!("Cannot open source ignore file"),
        };
        let meta = fd.metadata()?;
        ensure!(
            meta.is_file() && meta.nlink() == 1,
            "Invalid source ignore file"
        );
        let mut rules = String::new();
        fd.take(65537).read_to_string(&mut rules)?;
        ensure!(rules.len() <= 65536, "Source ignore file exceeds 64 KiB");
        for rule in rules.lines() {
            builder
                .add_line(None, rule)
                .map_err(|_| anyhow::anyhow!("Invalid source ignore rule"))?;
        }
    }
    Ok(super::super::DockerIgnore {
        matcher: builder
            .build()
            .map_err(|_| anyhow::anyhow!("Invalid source ignore rules"))?,
    })
}

pub(super) fn freeze(root: &Path) -> Result<(TempDir, String)> {
    let input = File::from(open(root, READ | OFlags::DIRECTORY, Mode::empty())?);
    let work = tempfile::Builder::new()
        .prefix("kaien-source-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir()?;
    ensure!(
        !work
            .path()
            .canonicalize()?
            .starts_with(root.canonicalize()?),
        "Choose a source directory outside the temporary workspace"
    );
    let context = work.path().join("context");
    fs::create_dir(&context)?;
    let mut tree = Tree::default();
    tree.visit(
        &input,
        Path::new(""),
        Some((&context, &filters(&input)?)),
        0,
    )?;
    ensure!(tree.files > 0, "Empty source context");
    Ok((work, tree.digest()))
}

pub(super) fn verify(context: &Path, expected: &str) -> Result<()> {
    let input = File::from(open(context, READ | OFlags::DIRECTORY, Mode::empty())?);
    let mut tree = Tree::default();
    tree.visit(&input, Path::new(""), None, 0)?;
    ensure!(
        tree.digest() == expected,
        "Source snapshot changed during preparation"
    );
    Ok(())
}

#[derive(Default)]
struct Tree {
    hash: Sha256,
    entries: usize,
    files: usize,
    size: u64,
}

impl Tree {
    fn digest(self) -> String {
        format!("sha256:{}", hex::encode(self.hash.finalize()))
    }

    fn visit(
        &mut self,
        dir: &File,
        parent: &Path,
        copy: Option<(&Path, &super::super::DockerIgnore)>,
        depth: usize,
    ) -> Result<()> {
        ensure!(depth <= MAX_DEPTH, "Source exceeds 64 directory levels");
        let mut names = Vec::new();
        for entry in Dir::read_from(dir)? {
            let item = entry?;
            let name = item.file_name().to_str()?;
            if name == "." || name == ".." {
                continue;
            }
            self.entries += 1;
            ensure!(self.entries <= MAX_ENTRIES, "Source exceeds 20000 entries");
            if copy.is_none() || !excluded(name) {
                names.push(name.to_owned());
            }
        }
        names.sort_unstable();
        for name in names {
            let path = parent.join(&name);
            let meta = rustix::fs::statat(dir, &name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)?;
            let kind = rustix::fs::FileType::from_raw_mode(meta.st_mode);
            let is_dir = kind == rustix::fs::FileType::Directory;
            if let Some((_, ignore)) = copy {
                let required =
                    path == Path::new("Dockerfile") || path == Path::new(".dockerignore");
                if !required && ignore.is_ignored(&path, is_dir) {
                    continue;
                }
            }
            ensure!(
                is_dir || kind == rustix::fs::FileType::RegularFile,
                "Source contains a link or special file"
            );
            let input = File::from(openat(dir, &name, READ, Mode::empty())?);
            let meta = input.metadata()?;
            ensure!(
                meta.is_dir() == is_dir && (is_dir || meta.is_file() && meta.nlink() == 1),
                "Source contains a hard link or changed during preparation"
            );

            // Length framing plus the kind separates boundaries and distinguishes empty directories.
            let bytes = path.as_os_str().as_encoded_bytes();
            self.hash.update((bytes.len() as u64).to_be_bytes());
            self.hash.update(bytes);
            self.hash.update([u8::from(is_dir)]);
            let dest = copy.map(|(base, _)| base.join(&path));
            if is_dir {
                if let Some(dest) = dest {
                    // The enclosing workspace stays 0700. Normalize staged
                    // directory modes for non-root images even under umask 077.
                    fs::create_dir(&dest)?;
                    fs::set_permissions(dest, Permissions::from_mode(0o755))?;
                }
                self.visit(&input, &path, copy, depth + 1)?;
            } else {
                self.files += 1;
                let len = meta.len();
                ensure!(
                    len <= MAX_FILE && self.size + len <= MAX_CONTEXT,
                    "Source exceeds 64 MiB per file or 256 MiB total"
                );
                self.size += len;
                let executable = meta.mode() & 0o111 != 0;
                self.hash.update([u8::from(executable)]);
                self.hash.update(len.to_be_bytes());
                let mut out = dest.map(File::create_new).transpose()?;
                if let Some(file) = out.as_ref() {
                    file.set_permissions(Permissions::from_mode(if executable {
                        0o755
                    } else {
                        0o644
                    }))?;
                }
                self.transfer(input, &mut out, len)?;
            }
        }
        Ok(())
    }

    fn transfer(&mut self, input: File, out: &mut Option<File>, len: u64) -> Result<()> {
        let mut reader = input.take(len);
        let mut buf = [0; 32768];
        while reader.limit() > 0 {
            let count = reader.read(&mut buf)?;
            ensure!(count > 0, "Source changed while reading");
            self.hash.update(&buf[..count]);
            if let Some(writer) = out {
                writer.write_all(&buf[..count])?;
            }
        }
        ensure!(
            reader
                .into_inner()
                .metadata()
                .context("Reading source metadata")?
                .len()
                == len,
            "Source changed while reading"
        );
        Ok(())
    }
}
