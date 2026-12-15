//! Optional, operator-owned public asset manifest. Never serve files from disk.
//! A warm response has to pass the same policy as an ordinary cache fill.
use super::*;
use crate::handle::ProxyHandle;
use anyhow::bail;
use http_body_util::{BodyExt, Empty};
use hyper::{client::conn::http1, Request};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use std::io::Read;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::Ordering::Relaxed;

#[derive(Deserialize)]
struct Chunk {
    file: String,
    #[serde(default)]
    css: Vec<String>,
    #[serde(default)]
    assets: Vec<String>,
}

fn fingerprinted(path: &str) -> bool {
    let Some((base, ext)) = path.rsplit_once('.') else {
        return false;
    };
    if !matches!(
        ext,
        "js" | "mjs"
            | "css"
            | "woff"
            | "woff2"
            | "png"
            | "webp"
            | "svg"
            | "jpg"
            | "jpeg"
            | "avif"
            | "ico"
            | "gif"
    ) {
        return false;
    }
    let file = base.rsplit('/').next().unwrap_or_default();
    file.char_indices().any(|(i, c)| {
        if i == 0 || !matches!(c, '-' | '.') {
            return false;
        }
        let hash = &file[i + 1..];
        (8..=64).contains(&hash.len())
            && hash
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            && (hash.bytes().all(|b| b.is_ascii_hexdigit())
                || (hash.bytes().any(|b| b.is_ascii_uppercase())
                    && hash.bytes().any(|b| b.is_ascii_lowercase())))
    })
}

fn discover(spec: &str, manual: &HashSet<String>) -> Result<HashSet<String>> {
    let mut names = HashSet::new();
    if spec.is_empty() {
        return Ok(names);
    }
    let Some((host, file)) = spec.split_once('=') else {
        bail!("cache manifest needs host=/absolute/path")
    };
    ensure!(
        valid_name(&format!("{host}/x")) && !host.contains('/') && Path::new(file).is_absolute(),
        "invalid cache manifest setting"
    );
    let file = std::fs::File::open(file)?;
    ensure!(file.metadata()?.is_file(), "expected regular file");
    let mut data = Vec::new();
    const LIMIT: u64 = 512 * 1024;
    file.take(LIMIT + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= LIMIT, "cache manifest too large");
    let chunks: HashMap<String, Chunk> = serde_json::from_slice(&data)?;
    for chunk in chunks.into_values() {
        for path in std::iter::once(chunk.file)
            .chain(chunk.css)
            .chain(chunk.assets)
        {
            if !fingerprinted(&path) {
                continue;
            }
            let name = format!("{host}/{path}");
            ensure!(
                valid_name(&name) && !path.split('/').any(|p| p.starts_with('.')),
                "unsafe cache asset path"
            );
            if !manual.contains(&name) {
                names.insert(name);
                ensure!(
                    names.len() + manual.len() <= MAX_ENTRIES,
                    "at most 64 public cache assets"
                );
            }
        }
    }
    Ok(names)
}

impl Assets {
    pub fn configure(self, handle: ProxyHandle, manifest: String, warm: &str) -> Result<Arc<Self>> {
        let encoding = match warm {
            "0" => None,
            "1" => Some(None),
            "gzip" => Some(Some("gzip")),
            "br" => Some(Some("br")),
            _ => bail!("expected KAIEN_PROXY_CACHE_WARM=0, 1, br or gzip"),
        };
        let assets = Arc::new(self);
        if manifest.is_empty() && encoding.is_none() {
            return Ok(assets);
        }
        let generation = handle.routes.load().generation;
        let names = discover(&manifest, &assets.names)?;
        assets.discovered.store(Arc::new((generation, names)));

        let weak = Arc::downgrade(&assets);
        tokio::spawn(async move {
            let mut last = None;
            while let Some(cache) = weak.upgrade() {
                let current = handle.routes.load().generation;
                if last != Some(current) {
                    if cache.discovered.load().0 != current && !manifest.is_empty() {
                        let spec = manifest.clone();
                        let manual = cache.names.clone();
                        let next =
                            tokio::task::spawn_blocking(move || discover(&spec, &manual)).await;
                        let names = match next {
                            Ok(Ok(set)) => set,
                            _ => {
                                tracing::warn!("Failed to refresh public assets; manifest caching disabled for this deployment");
                                HashSet::new()
                            }
                        };
                        cache.discovered.store(Arc::new((current, names)));
                        handle.metrics.assets.store(cache.len() as u64, Relaxed);
                    }
                    if let Some(enc) = encoding {
                        let discovered = cache.discovered.load_full();
                        for name in cache.names.iter().chain(&discovered.1) {
                            if handle.routes.load().generation != current {
                                break;
                            }
                            let Some((host, path)) = name.split_once('/') else {
                                continue;
                            };
                            let path = format!("/{path}");
                            let addr = handle.routes.load().resolve(host, &path);
                            if let Some(addr) = addr.filter(|a| a.ip().is_loopback()) {
                                let task = cache.prefetch(&handle, current, host, &path, addr, enc);
                                // Best effort, one at a time. Never block route publication.
                                let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
                            }
                        }
                    }
                    last = Some(current);
                }
                drop(cache);
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
        Ok(assets)
    }

    async fn prefetch(
        &self,
        handle: &ProxyHandle,
        generation: u64,
        host: &str,
        path: &str,
        addr: SocketAddr,
        encoding: Option<&str>,
    ) -> Result<()> {
        let mut req = Request::get(path)
            .header("host", host)
            .header("accept", "*/*");
        if let Some(enc) = encoding {
            req = req.header("accept-encoding", enc);
        }
        let req = req.body(Empty::<Bytes>::new())?;
        let mut header = RequestHeader::build("GET", path.as_bytes(), None)?;
        for (k, v) in req.headers() {
            header.append_header(k, v.clone())?;
        }
        let Some(key) = self.key(&header, host, generation) else {
            return Ok(());
        };
        if self.lookup(&key, &header).is_some() {
            return Ok(());
        }
        let Some(reservation) = self.reserve(key).await else {
            return Ok(());
        };
        let io = TokioIo::new(tokio::net::TcpStream::connect(addr).await?);
        let (mut client, conn) = http1::handshake(io).await?;
        // Drive the connection inside the timeout, never follow redirects.
        let fetch = async {
            let response = client.send_request(req).await?;
            let mut head = ResponseHeader::build(response.status(), None)?;
            for (k, v) in response.headers() {
                head.append_header(k, v.clone())?;
            }
            let Some(mut fill) = self.start(reservation, &head) else {
                return Ok(());
            };
            let mut body = response.into_body();
            while let Some(frame) = body.frame().await {
                let Ok(bytes) = frame?.into_data() else {
                    return Ok(());
                };
                if !fill.append(&bytes) {
                    return Ok(());
                }
            }
            self.finish(fill, handle.routes.load().generation);
            Ok(())
        };
        tokio::pin!(conn, fetch);
        tokio::select! {
            result = &mut fetch => result,
            result = &mut conn => { result?; fetch.await }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manifest_requires_explicit_host_and_safe_fingerprinted_names() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("manifest.json");
        let spec = format!("cdn.test={}", file.display());
        let manual = HashSet::new();
        std::fs::write(&file,r#"{"index":{"file":"assets/app-abcDE345.js","css":["a.01234567.css"],"assets":["test.png","app-sha.js","login.01234567.html","beta.01234567.png"]}}"#).unwrap();
        let names = discover(&spec, &manual).unwrap();
        assert_eq!(names.len(), 3);
        assert!(names.contains("cdn.test/assets/app-abcDE345.js"));
        assert!(names.contains("cdn.test/a.01234567.css"));
        assert!(names.contains("cdn.test/beta.01234567.png"));
        assert!(discover("*.test=/some/file", &manual).is_err());
        assert!(discover("cdn.test=relative", &manual).is_err());
        for path in [
            "../app.01234567.js",
            "/other.01234567.js",
            "private/.env.01234567.js",
        ] {
            std::fs::write(
                &file,
                serde_json::json!({"index":{"file":path}}).to_string(),
            )
            .unwrap();
            assert!(discover(&spec, &manual).is_err());
        }
        let many: Vec<_> = (0..64).map(|i| format!("assets/a.{i:08x}.js")).collect();
        std::fs::write(
            &file,
            serde_json::json!({"index":{"file":"app.01234567.js","assets":many}}).to_string(),
        )
        .unwrap();
        assert!(discover(&spec, &manual).is_err());
    }
}
