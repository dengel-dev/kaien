//! Stage a bounded set of static files in a fresh Docker build context.

use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use tempfile::TempDir;

const MAX_FILES: usize = 256;
const MAX_BYTES: usize = 1024 * 1024;
pub const SERVER_IMAGE: &str =
    "nginx@sha256:25a0ee122bb000ec1286aa01f6dd34c8e01fb1a2c730e723398c513093cdc2c8";

fn dockerfile() -> String {
    format!(
        "FROM {SERVER_IMAGE}\n\
         RUN rm -rf /usr/share/nginx/html && mkdir -p /usr/share/nginx/html\n\
         COPY public/ /usr/share/nginx/html/\n\
         EXPOSE 80\n"
    )
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    pub path: String,
    pub base64: String,
}

fn validate_path(path: &str) -> Result<()> {
    ensure!(
        !path.is_empty() && path.len() <= 240,
        "Invalid asset path length"
    );
    let parts: Vec<_> = path.split('/').collect();
    ensure!(
        parts.len() <= 32,
        "Use at most 32 path components per asset"
    );
    for part in &parts {
        ensure!(
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with('.')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')),
            "Invalid asset path component"
        );
        ensure!(
            !crate::source::snapshot::excluded(part),
            "Excluded asset path component"
        );
        let lower = part.to_ascii_lowercase();
        let stem = lower.split('.').next().unwrap_or_default();
        ensure!(
            !matches!(
                stem,
                "api"
                    | "server"
                    | "servers"
                    | "ssr"
                    | "src"
                    | "functions"
                    | "node_modules"
                    | "dockerfile"
                    | "docker"
                    | "compose"
                    | "docker-compose"
                    | "kubernetes"
                    | "k8s"
                    | "nginx"
                    | "credentials"
                    | "secrets"
                    | "secret"
                    | "package"
                    | "tsconfig"
                    | "vite"
                    | "next"
                    | "nuxt"
                    | "svelte"
                    | "vercel"
                    | "netlify"
                    | "procfile"
                    | "makefile"
                    | "requirements"
                    | "gemfile"
                    | "middleware"
                    | "backend"
            ),
            "Reserved asset path component"
        );
    }
    let filename = parts.last().context("Missing asset name")?;
    let extension = filename
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase());
    ensure!(
        extension.as_deref().is_some_and(|ext| matches!(
            ext,
            "html"
                | "htm"
                | "css"
                | "js"
                | "mjs"
                | "json"
                | "txt"
                | "xml"
                | "pdf"
                | "eot"
                | "wav"
                | "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "webp"
                | "avif"
                | "svg"
                | "ico"
                | "woff"
                | "woff2"
                | "ttf"
                | "otf"
                | "mp4"
                | "webm"
                | "mp3"
                | "ogg"
                | "wasm"
        )),
        "Unsupported static asset extension"
    );
    Ok(())
}

/// Decode regular assets into a fresh context. The caller owns the directory
/// and must retain it until the snapshot has frozen the context.
pub fn stage(files: Vec<Asset>) -> Result<(TempDir, usize)> {
    ensure!(
        !files.is_empty() && files.len() <= MAX_FILES,
        "Expected 1..=256 assets"
    );
    let mut total = 0usize;
    let mut names = HashSet::new();
    let mut spellings = HashMap::<String, String>::new();
    let mut decoded = Vec::with_capacity(files.len());
    let mut has_index = false;
    for file in files {
        validate_path(&file.path)?;
        let folded = file.path.to_ascii_lowercase();
        ensure!(names.insert(folded), "Duplicate asset path");
        // Reject case aliases for directories as well as file/directory conflicts.
        let mut prefix = String::new();
        for part in file.path.split('/') {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            let key = prefix.to_ascii_lowercase();
            if let Some(previous) = spellings.insert(key, prefix.clone()) {
                ensure!(previous == prefix, "Conflicting asset path case");
            }
        }
        // Check the encoded bound before allocating decoded bytes.
        ensure!(
            file.base64.len() <= MAX_BYTES.div_ceil(3) * 4,
            "Asset exceeds size limit"
        );
        let bytes = STANDARD
            .decode(&file.base64)
            .context("Invalid base64 asset")?;
        total = total
            .checked_add(bytes.len())
            .context("Asset size overflow")?;
        ensure!(total <= MAX_BYTES, "Assets exceed size limit");
        if file.path == "index.html" {
            ensure!(!bytes.is_empty(), "index.html must be nonempty");
            has_index = true;
        }
        decoded.push((file.path, bytes));
    }
    ensure!(has_index, "Missing index.html");
    for (path, _) in &decoded {
        for parent in Path::new(path).ancestors().skip(1).filter_map(Path::to_str) {
            if !parent.is_empty() {
                ensure!(
                    !names.contains(&parent.to_ascii_lowercase()),
                    "Asset is also a directory"
                );
            }
        }
    }

    let context = tempfile::tempdir().context("Creating static build context")?;
    let public = context.path().join("public");
    std::fs::create_dir(&public)?;
    for (path, bytes) in decoded {
        let target = public.join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(target, bytes)?;
    }
    std::fs::write(context.path().join("Dockerfile"), dockerfile())?;
    Ok((context, total))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(path: &str, data: &[u8]) -> Asset {
        Asset {
            path: path.into(),
            base64: STANDARD.encode(data),
        }
    }

    #[test]
    fn stages_only_trusted_context_and_binary_assets() {
        let (dir, _) = stage(vec![
            asset("index.html", b"<h1>Home</h1>"),
            asset("assets/nested/site.js", b"console.log(1)"),
            asset("assets/site.css", b"body{}"),
            asset("assets/image.png", &[0, 255, 128]),
        ])
        .unwrap();
        assert_eq!(
            std::fs::read(dir.path().join("public/assets/image.png")).unwrap(),
            [0, 255, 128]
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("Dockerfile")).unwrap(),
            dockerfile()
        );
        assert!(dir.path().join("public/assets/nested/site.js").is_file());
        let path = dir.path().to_owned();
        drop(dir);
        assert!(!path.exists());
    }

    #[test]
    fn rejects_unsafe_paths() {
        for path in [
            "../escape.html",
            "/absolute.html",
            "a//b.js",
            "a/./b.js",
            "a\\b.js",
            ".env",
            "assets/.hidden.js",
            "Dockerfile",
            "docker-compose.yml",
            "api/index.html",
            "server/app.js",
            "src/main.js",
            "credentials.json",
            "private.key",
            "package.json",
            "nginx.conf",
            "a/../../b.html",
            "a%2fb.js",
            "C:/file.html",
        ] {
            assert!(
                stage(vec![asset("index.html", b"x"), asset(path, b"x")]).is_err(),
                "{path}"
            );
        }
    }

    #[test]
    fn rejects_duplicates_conflicts_and_invalid_payloads() {
        for paths in [
            vec!["index.html", "INDEX.HTML"],
            vec!["index.html", "A/x.js", "a/y.js"],
            vec!["index.html", "a.js", "a.js/b.js"],
        ] {
            assert!(stage(paths.iter().map(|p| asset(p, b"x")).collect()).is_err());
        }
        let deep = format!("{}main.js", "a/".repeat(32));
        assert!(stage(vec![asset("index.html", b"x"), asset(&deep, b"x")]).is_err());
        assert!(stage(vec![asset("index.html", b"")]).is_err());
        assert!(stage(vec![asset("other.html", b"x")]).is_err());
        assert!(stage(vec![Asset {
            path: "index.html".into(),
            base64: "!!".into()
        }])
        .is_err());
        assert!(serde_json::from_str::<Asset>(
            r#"{"path":"index.html","base64":"eA==","extra":1}"#
        )
        .is_err());
    }

    #[test]
    fn enforces_count_and_total_decoded_size() {
        assert!(stage(vec![]).is_err());
        assert!(stage(
            (0..257)
                .map(|i| asset(&format!("{i}.html"), b"x"))
                .collect()
        )
        .is_err());
        assert!(stage(vec![asset("index.html", &vec![0; MAX_BYTES])]).is_ok());
        assert!(stage(vec![
            asset("index.html", &vec![0; MAX_BYTES]),
            asset("a.js", b"x")
        ])
        .is_err());
    }
}
