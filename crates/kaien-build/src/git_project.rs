//! Read an exact Git tree into a fresh private directory without checking out
//! filters, hooks, user configuration, submodules or untracked working files.
mod impact;
mod published;
use anyhow::{bail, ensure, Context, Result};
use git2::{Cred, FetchOptions, RemoteCallbacks, RemoteRedirect, Repository, Tree};
use kaien_state::models::GitSource;
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};
use tempfile::TempDir;

pub struct Checkout {
    pub root: TempDir,
    pub identity: Value,
}

fn segment(part: &str) -> bool {
    !matches!(part, "" | "." | "..")
        && part.len() <= 255
        && part
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}

const DENGEL: &str = "https://git.dengel.dev/";
const PAGE: &str = "https://dengel.dev/";
const GITHUB: &str = "https://github.com/";

pub fn is_dengel(url: &str) -> bool {
    let Some((host, _)) = url.strip_prefix("https://").and_then(|s| s.split_once('/')) else {
        return false;
    };
    let host = host
        .split(':')
        .next()
        .unwrap_or_default()
        .trim_end_matches('.');
    host.eq_ignore_ascii_case("git.dengel.dev") || host.eq_ignore_ascii_case("dengel.dev")
}

// Match the public owner and repository handles accepted by Dengel Git.
// Only an approved snapshot's main ref is exposed to anonymous readers.
fn handle(part: &str) -> bool {
    (1..=63).contains(&part.len())
        && !part.starts_with('-')
        && !part.ends_with('-')
        && part
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn github(
    repository: &str,
    branch: Option<String>,
    subdirectory: Option<String>,
) -> Result<GitSource> {
    direct(repository, Some("github"), branch, subdirectory)
}

/// Resolve a public selection without consulting Git URL helpers or fetching.
/// A bare owner/repo with no provider preserves the original GitHub API.
pub fn direct(
    repository: &str,
    provider: Option<&str>,
    branch: Option<String>,
    subdirectory: Option<String>,
) -> Result<GitSource> {
    let path = repository.strip_suffix('/').unwrap_or(repository);
    let known = [(PAGE, "dengel"), (DENGEL, "dengel"), (GITHUB, "github")]
        .into_iter()
        .find_map(|(prefix, host)| path.strip_prefix(prefix).map(|name| (name, host)));
    let (path, host) = match known {
        Some((path, host)) => {
            ensure!(
                provider.is_none_or(|p| p == host),
                "Repository URL and provider disagree"
            );
            (path, host)
        }
        None => (path, provider.unwrap_or("github")),
    };
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = path
        .split_once('/')
        .context("Expected owner/repository or a public HTTPS repository URL")?;
    let branch = branch.unwrap_or_else(|| "main".into());
    let origin = match host {
        "dengel" => {
            ensure!(
                handle(owner) && handle(name),
                "Expected a public Dengel Git owner/repository"
            );
            ensure!(
                branch == "main",
                "Dengel Git publishes the reviewed main branch only"
            );
            DENGEL
        }
        "github" => {
            ensure!(
                segment(owner)
                    && segment(name)
                    && !owner.contains('.')
                    && !owner.starts_with('-')
                    && !name.starts_with('-'),
                "Expected a public github.com repository without credentials"
            );
            GITHUB
        }
        _ => bail!("Choose dengel or github"),
    };
    let src = GitSource {
        deployment_windows: None,
        impact: None,
        repository: format!("{origin}{owner}/{name}.git"),
        branch,
        subdirectory: subdirectory.unwrap_or_else(|| ".".into()),
        env_file: None,
        token_file: None,
        auto_deploy: false,
        webhook_secret_file: None,
    };
    metadata(&src)?;
    Ok(src)
}

pub fn metadata(src: &GitSource) -> Result<Value> {
    let remote = &src.repository;
    if src.deployment_windows.is_some() {
        ensure!(
            src.auto_deploy && (is_dengel(remote) || src.webhook_secret_file.is_some()),
            "Deployment windows require automatic publication tracking or a signed push source"
        );
        src.validate_windows()?;
    }
    if is_dengel(remote) {
        ensure!(
            remote.starts_with(DENGEL),
            "Use the git.dengel.dev clone URL in the controller config"
        );
        if src.auto_deploy {
            let path = remote
                .strip_prefix(DENGEL)
                .and_then(|path| path.strip_suffix(".git"))
                .and_then(|slug| slug.split_once('/'));
            ensure!(path.is_some_and(|(owner,name)|handle(owner)&&handle(name))
                && src.token_file.is_none() && src.webhook_secret_file.is_none(),
                "Automatic Dengel Git requires a public clone URL without credentials or webhook secrets");
        }
        if src.token_file.is_none() {
            ensure!(
                src.branch == "main",
                "Public Dengel Git exposes published main only"
            );
        }
    }
    let repository = if Path::new(remote).is_absolute() {
        ensure!(
            src.token_file.is_none(),
            "Local Git cannot use remote credentials"
        );
        "local"
    } else {
        let url = remote
            .strip_prefix("https://")
            .and_then(|u| u.split_once('/'))
            .context("Configure an absolute Git path or HTTPS repository")?;
        ensure!(
            !url.0.is_empty()
                && url
                    .0
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b))
                && url.1.split('/').all(segment),
            "Configure a credential-free HTTPS Git URL"
        );
        remote.as_str()
    };
    ensure!(
        !src.branch.starts_with('-')
            && src.branch.len() <= 255
            && src.branch.split('/').all(segment)
            && git2::Reference::is_valid_name(&format!("refs/heads/{}", src.branch)),
        "Expected a branch name"
    );
    ensure!(
        src.subdirectory == "."
            || (src.subdirectory.len() <= 1024
                && src
                    .subdirectory
                    .split('/')
                    .all(|part| segment(part) && !part.eq_ignore_ascii_case(".git"))),
        "Choose a repository-relative directory"
    );
    let mut metadata = json!({"repository":repository,"branch":src.branch,"subdirectory":src.subdirectory,"auto_deploy":src.auto_deploy,"pinned":src.auto_deploy || src.env_file.is_some() || src.token_file.is_some()});
    if let Some(windows) = &src.deployment_windows {
        metadata["deployment_windows"] = json!(windows);
    }
    Ok(metadata)
}

fn open(src: &GitSource, storage: &Path, reference: &str) -> Result<Repository> {
    if Path::new(&src.repository).is_absolute() {
        return Repository::open(&src.repository).context("Cannot open configured Git repository");
    }
    let repo = Repository::init_bare(storage)?;
    if src.repository.starts_with(DENGEL) && src.token_file.is_none() {
        published::fetch(&src.repository, &repo)?;
        return Ok(repo);
    }
    let start = Instant::now();
    let mut cb = RemoteCallbacks::new();
    cb.transfer_progress(move |p| {
        p.received_bytes() <= 256 << 20
            && p.total_objects() <= 100_000
            && start.elapsed() < Duration::from_secs(90)
    });
    if let Some(path) = &src.token_file {
        let token = crate::private_input(path)?;
        let mut used = false;
        cb.credentials(move |url, _, allowed| {
            if used
                || url != src.repository
                || !allowed.contains(git2::CredentialType::USER_PASS_PLAINTEXT)
            {
                return Err(git2::Error::from_str("Git authentication refused"));
            }
            used = true;
            Cred::userpass_plaintext("x-access-token", &token)
        });
    }
    let mut opts = FetchOptions::new();
    opts.depth(1)
        .follow_redirects(RemoteRedirect::None)
        .download_tags(git2::AutotagOption::None)
        .remote_callbacks(cb);
    let spec = format!("+{reference}:{reference}");
    repo.remote_anonymous(&src.repository)?
        .fetch(&[spec.as_str()], Some(&mut opts), None)
        .context("Cannot fetch the selected branch. Check access and repository size")?;
    Ok(repo)
}

#[derive(Default)]
struct Limits {
    entries: usize,
    bytes: usize,
}

impl Limits {
    fn export(&mut self, repo: &Repository, tree: &Tree<'_>, root: &Path, depth: u8) -> Result<()> {
        ensure!(depth <= 64, "Git tree too deep");
        for item in tree.iter() {
            self.entries += 1;
            ensure!(self.entries <= 20000, "Too many Git entries");
            let name = item.name().context("Expected UTF-8 filenames")?;
            ensure!(
                !matches!(name, "" | "." | "..")
                    && !name.eq_ignore_ascii_case(".git")
                    && !name.contains(['/', '\\'])
                    && !name.contains(char::is_control),
                "Invalid Git filename"
            );
            let path = root.join(name);
            match item.filemode() {
                0o040000 => {
                    fs::create_dir(&path)?;
                    self.export(repo, &repo.find_tree(item.id())?, &path, depth + 1)?;
                }
                mode @ (0o100644 | 0o100755) => {
                    let (size, kind) = repo.odb()?.read_header(item.id())?;
                    ensure!(
                        kind == git2::ObjectType::Blob
                            && size <= 64 << 20
                            && self.bytes + size <= 256 << 20,
                        "Git checkout too large"
                    );
                    self.bytes += size;
                    let blob = repo.find_blob(item.id())?;
                    let mut file = fs::OpenOptions::new()
                        .create_new(true)
                        .write(true)
                        .open(path)?;
                    std::io::Write::write_all(&mut file, blob.content())?;
                    file.set_permissions(fs::Permissions::from_mode(mode as u32 & 0o755))?;
                }
                _ => bail!("Git source cannot include symlinks or submodules"),
            }
        }
        Ok(())
    }
}

fn checkout(src: GitSource, pr: Option<u64>) -> Result<Checkout> {
    let mut identity = metadata(&src)?;
    let reference = match pr {
        Some(number) => format!("refs/pull/{number}/head"),
        None => format!("refs/heads/{}", src.branch),
    };
    let storage = tempfile::tempdir()?;
    let repo = open(&src, storage.path(), &reference)?;
    let branch = repo
        .find_reference(&reference)
        .context("Branch unavailable")?;
    let commit = branch.peel_to_commit()?;
    let tree = commit.tree()?;
    let selected = if src.subdirectory == "." {
        tree.clone()
    } else {
        let entry = tree
            .get_path(Path::new(&src.subdirectory))
            .context("Git subdirectory missing")?;
        ensure!(entry.filemode() == 0o040000, "Expected a Git directory");
        repo.find_tree(entry.id())?
    };
    let root = tempfile::tempdir()?;
    Limits::default().export(&repo, &selected, root.path(), 0)?;
    identity["commit"] = json!(commit.id().to_string());
    identity["tree"] = json!(tree.id().to_string());
    if let Some(graph) = &src.impact {
        identity["impact"] = if src.env_file.is_some() {
            json!({"fallback":"external inputs"})
        } else {
            impact::fingerprint(&repo, &tree, &src.subdirectory, graph)
                .unwrap_or_else(|_| json!({"fallback":"unresolved dependencies"}))
        };
    }
    identity["selected_tree"] = json!(selected.id().to_string());
    Ok(Checkout { root, identity })
}

/// Check the one published public ref without downloading a pack. Never use
/// caller-supplied URLs, aliases with tokens, or GitHub push credentials here.
pub async fn published_main(src: &GitSource) -> Result<String> {
    ensure!(
        src.auto_deploy && is_dengel(&src.repository),
        "Expected an automatic Dengel Git alias"
    );
    metadata(src)?;
    let url = src.repository.clone();
    tokio::task::spawn_blocking(move || published::head(&url))
        .await
        .context("Publication check interrupted")?
}

/// Resolve the configured branch tip with the same bounded fetch and credentials
/// as deployment, without exporting a worktree or interpreting its contents.
pub async fn branch_tip(src: GitSource) -> Result<String> {
    metadata(&src)?;
    tokio::time::timeout(
        Duration::from_secs(95),
        tokio::task::spawn_blocking(move || {
            let reference = format!("refs/heads/{}", src.branch);
            let storage = tempfile::tempdir()?;
            let repo = open(&src, storage.path(), &reference)?;
            let tip = repo
                .find_reference(&reference)?
                .peel_to_commit()?
                .id()
                .to_string();
            Ok(tip)
        }),
    )
    .await
    .context("Git branch fetch timed out")?
    .context("Git branch check interrupted")?
}

pub async fn resolve(src: GitSource) -> Result<Checkout> {
    metadata(&src)?;
    let published = is_dengel(&src.repository) && src.token_file.is_none();
    tokio::time::timeout(Duration::from_secs(95),tokio::task::spawn_blocking(move||checkout(src, None)))
        .await.context("Git fetch timed out")?.context("Git checkout interrupted")?
        .context(if published {"Cannot read published main. Check the Dengel Git project, publication and selected directory"} else {"Cannot read the selected Git branch and directory. Check permissions, size and unsupported links"})
}

/// Fetch only GitHub's server-owned pull request head ref. The caller must
/// independently authorize the repository and compare the resulting full SHA.
pub async fn resolve_pr(src: GitSource, number: u64) -> Result<Checkout> {
    ensure!(
        number > 0 && src.repository.starts_with(GITHUB),
        "Expected a GitHub pull request"
    );
    metadata(&src)?;
    tokio::time::timeout(
        Duration::from_secs(95),
        tokio::task::spawn_blocking(move || checkout(src, Some(number))),
    )
    .await
    .context("Git fetch timed out")?
    .context("Git checkout interrupted")?
    .context("Cannot read the pull request head")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn published_pages_and_clones_have_one_identity() {
        let clone = "https://git.dengel.dev/studio/my-app.git";
        for input in [
            "https://dengel.dev/studio/my-app",
            "https://dengel.dev/studio/my-app/",
            clone,
        ] {
            let src = direct(input, None, None, None).unwrap();
            assert_eq!(src.repository, clone);
            assert_eq!(src.branch, "main");
            assert!(github(input, None, None).is_err());
            assert!(direct(input, None, Some("proposal".into()), None).is_err());
        }
        assert_eq!(
            direct("studio/my-app", Some("dengel"), None, None)
                .unwrap()
                .repository,
            clone
        );
        assert_eq!(
            direct("studio/my-app", None, None, None)
                .unwrap()
                .repository,
            "https://github.com/studio/my-app.git"
        );
        for bad in [
            "https://git.dengel.dev.evil.invalid/org/app",
            "https://u@git.dengel.dev/org/app",
            "https://git.dengel.dev:443/org/app",
            "https://dengel.dev/org/app/pulls",
            "https://dengel.dev/org/app?ref=dev",
            "https://dengel.dev/org/%2e%2e",
            "org/-app",
            "org/app.git.git",
            "../app",
            "org/app_2",
            "org/app#fragment",
            "org/App",
            "https://github.com/org/app",
        ] {
            assert!(direct(bad, Some("dengel"), None, None).is_err(), "{bad}");
        }
        assert!(direct("owner/repo", Some("unknown"), None, None).is_err());
    }

    #[test]
    fn windows_require_automatic_publication_or_signed_push_sources() {
        let mut source = direct("studio/site", Some("dengel"), None, None).unwrap();
        source.deployment_windows = Some(vec![kaien_state::models::DeploymentWindow {
            days: vec![1],
            start: "09:00".into(),
            end: "17:00".into(),
        }]);
        assert!(metadata(&source).is_err());
        source.auto_deploy = true;
        assert!(metadata(&source).is_ok());
        source.repository = "https://github.com/studio/site.git".into();
        assert!(metadata(&source).is_err());
        source.webhook_secret_file = Some("/etc/kaien/push-secret".into());
        assert!(metadata(&source).is_ok());
    }

    #[test]
    fn only_a_canonical_public_alias_can_watch_dengel() {
        let mut src = direct("studio/site", Some("dengel"), None, None).unwrap();
        assert!(!src.auto_deploy);
        src.auto_deploy = true;
        let info = metadata(&src).unwrap();
        assert_eq!(info["pinned"], true);
        assert_eq!(info["auto_deploy"], true);
        for bad in [
            "https://dengel.dev/studio/site",
            "https://git.dengel.dev/studio/site",
            "https://git.dengel.dev/studio/site/other.git",
            "https://git.dengel.dev:443/studio/site.git",
            "https://GIT.DENGEL.DEV/studio/site.git",
        ] {
            let mut other = src.clone();
            other.repository = bad.into();
            assert!(is_dengel(bad) && metadata(&other).is_err(), "{bad}");
        }
        src.webhook_secret_file = Some("/ignored".into());
        assert!(metadata(&src).is_err());
        src.webhook_secret_file = None;
        src.token_file = Some("/ignored".into());
        assert!(metadata(&src).is_err());
        src.token_file = None;
        src.branch = "proposal".into();
        assert!(metadata(&src).is_err());
    }

    #[test]
    fn restrict_unconfigured_repositories_and_refs() {
        for value in [
            "https://example.com/o/r",
            "http://github.com/o/r",
            "https://github.com@other/o/r",
            "o/r/extra",
            "../x",
            "file:///tmp/x",
            "o/%2f",
            "o/r?token=bad",
        ] {
            assert!(github(value, None, None).is_err(), "{value}");
        }
        let mut src = github("https://github.com/owner/demo.git", None, None).unwrap();
        assert_eq!(src.repository, "https://github.com/owner/demo.git");
        for name in ["..", "main:side", "-b", "feat/.git/..", "a//b"] {
            src.branch = name.to_string();
            assert!(metadata(&src).is_err());
        }
        src.branch = "feature/test".into();
        for path in ["../other", "/absolute", "test/.git", "a//b"] {
            src.subdirectory = path.into();
            assert!(metadata(&src).is_err());
        }
    }

    #[test]
    fn pull_request_ref_is_frozen_independently_of_branch() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        let blob = repo.blob(b"reviewed").unwrap();
        let mut builder = repo.treebuilder(None).unwrap();
        builder.insert("app", blob, 0o100644).unwrap();
        let tree = repo.find_tree(builder.write().unwrap()).unwrap();
        let sig = git2::Signature::now("test", "test@example.invalid").unwrap();
        let first = repo
            .commit(Some("refs/heads/main"), &sig, &sig, "main", &tree, &[])
            .unwrap();
        let blob = repo.blob(b"proposal").unwrap();
        let mut builder = repo.treebuilder(None).unwrap();
        builder.insert("app", blob, 0o100644).unwrap();
        let tree = repo.find_tree(builder.write().unwrap()).unwrap();
        let proposal = repo
            .commit(
                Some("refs/pull/42/head"),
                &sig,
                &sig,
                "proposal",
                &tree,
                &[],
            )
            .unwrap();
        assert_ne!(first, proposal);
        let mut src = github("owner/demo", None, None).unwrap();
        src.repository = dir.path().to_str().unwrap().into();
        let c = checkout(src.clone(), Some(42)).unwrap();
        assert_eq!(c.identity["commit"], proposal.to_string());
        assert_eq!(fs::read(c.root.path().join("app")).unwrap(), b"proposal");
        assert!(checkout(src, Some(43)).is_err());
    }

    #[test]
    fn git_ref_does_not_read_working_copy_or_follow_links() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        let oid = repo.blob(b"one").unwrap();
        let mut sub = repo.treebuilder(None).unwrap();
        sub.insert("code", oid, 0o100755).unwrap();
        let mut root = repo.treebuilder(None).unwrap();
        root.insert("service", sub.write().unwrap(), 0o040000)
            .unwrap();
        root.insert("link", oid, 0o120000).unwrap();
        let tree = repo.find_tree(root.write().unwrap()).unwrap();
        let sig = git2::Signature::now("test", "test@example.invalid").unwrap();
        let id = repo
            .commit(Some("refs/heads/main"), &sig, &sig, "fixture", &tree, &[])
            .unwrap();
        fs::create_dir(dir.path().join("service")).unwrap();
        fs::write(dir.path().join("service/code"), b"dirty").unwrap();
        let mut src = github("owner/repo", None, None).unwrap();
        src.repository = dir.path().to_str().unwrap().into();
        assert!(checkout(src.clone(), None).is_err());
        src.subdirectory = "service".into();
        let c = checkout(src, None).unwrap();
        assert_eq!(c.identity["commit"], id.to_string());
        assert_eq!(c.identity["tree"], tree.id().to_string());
        assert_eq!(c.identity["repository"], "local");
        assert_eq!(fs::read(c.root.path().join("code")).unwrap(), b"one");
    }
}
