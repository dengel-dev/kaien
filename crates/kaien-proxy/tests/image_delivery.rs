//! Real Linux proxy acceptance test. Requires curl with HTTP/2 support.
#![cfg(target_os = "linux")]

use axum::{
    body::Body,
    http::{HeaderMap, Response},
    routing::get,
    Router,
};
use kaien_proxy::{linux::run_pingora_proxy, ProxyHandle};
use std::{
    fs,
    net::{SocketAddr, TcpListener},
    path::Path,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
    time::Duration,
};

const LOGO: &[u8] = include_bytes!("../../../ui/static/dengel-logo.png");
const ICON: &[u8] = include_bytes!("../../../ui/static/favicon.svg");
const PUBLIC: &str = "public, max-age=3600, immutable";

// Encoded fixture bodies both decompress to "hello world".
const BR: &[u8] = &[
    11, 5, 128, 104, 101, 108, 108, 111, 32, 119, 111, 114, 108, 100, 3,
];
const GZIP: &[u8] = &[
    31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 203, 72, 205, 201, 201, 87, 40, 207, 47, 202, 73, 1, 0, 133,
    17, 74, 13, 11, 0, 0, 0,
];
const BUNDLE: &str = "/assets/bundle.ABCD1234.js";
static BUNDLE_CALLS: AtomicUsize = AtomicUsize::new(0);

async fn origin(version: &'static str, image: &'static [u8], mime: &'static str) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/assets/logo",
        get(move |headers: HeaderMap| async move {
            let reply = Response::builder()
                .header("Content-Type", mime)
                .header("ETag", version)
                .header("Accept-Ranges", "bytes")
                .header("Vary", "Accept");
            if headers.contains_key("authorization") {
                return reply
                    .header("Cache-Control", "private, no-store")
                    .body(Body::from("private"))
                    .unwrap();
            }
            let reply = reply.header("Cache-Control", PUBLIC);
            if headers.get("if-none-match").is_some_and(|v| v == version) {
                return reply.status(304).body(Body::empty()).unwrap();
            }
            if headers.get("range").is_some_and(|v| v == "bytes=32-63") {
                return reply
                    .status(206)
                    .header("Content-Range", format!("bytes 32-63/{}", image.len()))
                    .body(Body::from(&image[32..64]))
                    .unwrap();
            }
            reply.body(Body::from(image)).unwrap()
        }),
    );
    let app = app.route(
        BUNDLE,
        get(move |headers: HeaderMap| async move {
            BUNDLE_CALLS.fetch_add(1, SeqCst);
            let reply = Response::builder()
                .header("Cache-Control", PUBLIC)
                .header("Vary", "Accept-Encoding")
                .header("ETag", version);
            match headers.get("accept-encoding").and_then(|v| v.to_str().ok()) {
                Some("br") => reply
                    .header("Content-Encoding", "br")
                    .body(Body::from(BR))
                    .unwrap(),
                Some("gzip") => reply
                    .header("Content-Encoding", "gzip")
                    .body(Body::from(GZIP))
                    .unwrap(),
                _ => reply.body(Body::from("hello world")).unwrap(),
            }
        }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

struct Client<'a> {
    port: u16,
    dir: &'a Path,
    protocol: &'a str,
}

impl Client<'_> {
    fn request(&self, host: &str, header: &str, status: u16, body: &[u8]) -> String {
        self.fetch(host, "/assets/logo", &[header], status, body)
    }
    fn fetch(&self, host: &str, path: &str, headers: &[&str], status: u16, body: &[u8]) -> String {
        let port = self.port;
        // curl can leave an existing destination untouched on a bodyless 304.
        fs::write(self.dir.join("body"), []).unwrap();
        let output = Command::new("curl")
            .current_dir(self.dir)
            .args([
                "-q",
                "--silent",
                "--show-error",
                "--noproxy",
                "*",
                "--max-time",
                "8",
                "--cacert",
                "default.crt",
                "--dump-header",
                "-",
                "--output",
                "body",
                &format!("--http{}", self.protocol),
                "--resolve",
                &format!("{host}:{port}:127.0.0.1"),
                "-H",
                &format!("Host: {host}"),
            ])
            .args(headers.iter().flat_map(|h| ["-H", *h]))
            .arg(format!("https://{host}:{port}{path}"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let headers = String::from_utf8(output.stdout)
            .unwrap()
            .to_ascii_lowercase();
        assert!(
            headers.starts_with(&format!("http/{} {status}", self.protocol)),
            "{headers}"
        );
        let bytes = fs::read(self.dir.join("body")).unwrap();
        assert_eq!(bytes.len(), body.len());
        assert!(bytes == body, "unexpected response bytes");
        headers
    }
}

#[test]
#[ignore = "requires Linux and curl with HTTP/2, runs a real Pingora listener"]
fn https_images() {
    // Pingora's run_forever outlives the async portion of this test. Use a
    // separate integration test process and avoid waiting on that thread.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let outcome = std::panic::catch_unwind(|| rt.block_on(run()));
    rt.shutdown_background();
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

#[test]
#[ignore = "requires Linux and curl with HTTP/2, isolated manifest and listener"]
fn warm_manifest_and_variants() {
    // Configure the child before any worker thread exists.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("manifest.json");
    fs::write(&file, r#"{"src.js":{"file":"assets/bundle.ABCD1234.js"}}"#).unwrap();
    assert!(Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "https_images"])
        .env("KAIEN_TEST_WARM", "1")
        .env("KAIEN_PROXY_CACHE_ASSETS", "")
        .env(
            "KAIEN_PROXY_CACHE_MANIFEST",
            format!("other.test={}", file.display())
        )
        .env("KAIEN_PROXY_CACHE_WARM", "br")
        .status()
        .unwrap()
        .success());
}

async fn check_manifest(routes: &ProxyHandle, port: u16, dir: &Path, replacement: SocketAddr) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while BUNDLE_CALLS.load(SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("warmup did not contact the registered origin");
    for protocol in ["1.1", "2"] {
        let c = Client {
            port,
            dir,
            protocol,
        };
        for (enc, body) in [("br", BR), ("gzip", GZIP), ("br", BR), ("gzip", GZIP)] {
            let req = format!("Accept-Encoding: {enc}");
            let head = c.fetch("other.test", BUNDLE, &[&req], 200, body);
            assert!(head.contains(&format!("content-encoding: {enc}")));
        }
        let head = c.fetch(
            "other.test",
            BUNDLE,
            &["Accept-Encoding: br", "If-None-Match: W/\"v2\""],
            304,
            &[],
        );
        assert!(!head.contains("content-length:"));
        assert!(head.contains("etag: \"v2\""));
    }
    assert_eq!(routes.proxy_metrics()["cache_hits"], 9);
    assert_eq!(BUNDLE_CALLS.load(SeqCst), 2);
    // A route change must discard the previous validators and warm the
    // replacement without needing a client request to initiate the fill.
    routes.swap_upstream("other.test", replacement).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while BUNDLE_CALLS.load(SeqCst) < 3 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("warmup did not follow replacement");
    let c = Client {
        port,
        dir,
        protocol: "2",
    };
    let head = c.fetch("other.test", BUNDLE, &["Accept-Encoding: br"], 200, BR);
    assert!(head.contains("etag: \"v1\""));
    assert_eq!(BUNDLE_CALLS.load(SeqCst), 3);
    assert_eq!(routes.proxy_metrics()["cache_hits"], 10);
}

async fn run() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["images.test".into(), "other.test".into()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    fs::write(dir.join("default.crt"), cert.pem()).unwrap();
    fs::write(dir.join("default.key"), key.serialize_pem()).unwrap();

    let routes = ProxyHandle::new();
    let first = origin("\"v1\"", LOGO, "image/png").await;
    let second = origin("\"v2\"", ICON, "image/svg+xml").await;
    routes
        .add_route("other.test,images.test".into(), second)
        .await;
    for i in 0..1000 {
        routes.add_route(format!("app-{i}.test"), second).await;
    }
    let http = TcpListener::bind("127.0.0.1:0").unwrap();
    let tls = TcpListener::bind("127.0.0.1:0").unwrap();
    let (plain, secure) = (http.local_addr().unwrap(), tls.local_addr().unwrap());
    drop((http, tls));
    run_pingora_proxy(routes.clone(), plain, secure, dir.to_owned(), vec![])
        .await
        .unwrap();
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(secure).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    if std::env::var("KAIEN_TEST_WARM").as_deref() == Ok("1") {
        return check_manifest(&routes, secure.port(), dir, first).await;
    }

    for protocol in ["1.1", "2"] {
        routes.add_route("images.test/assets".into(), first).await;
        let c = Client {
            port: secure.port(),
            dir,
            protocol,
        };
        let hits = routes.proxy_metrics()["cache_hits"].as_u64().unwrap();
        let full = c.request("images.test", "Accept: image/png", 200, LOGO);
        for value in [
            "content-type: image/png",
            "etag: \"v1\"",
            "vary: accept",
            "cache-control: public, max-age=3600",
        ] {
            assert!(full.contains(value), "{full}");
        }
        c.request("images.test", "If-None-Match: \"v1\"", 304, &[]);
        let partial = c.request("images.test", "Range: bytes=32-63", 206, &LOGO[32..64]);
        assert!(partial.contains(&format!("content-range: bytes 32-63/{}", LOGO.len())));
        let private = c.request(
            "images.test",
            "Authorization: Bearer synthetic",
            200,
            b"private",
        );
        assert!(private.contains("cache-control: private, no-store"));
        c.request("images.test", "Accept: image/png", 200, LOGO);
        if std::env::var("KAIEN_PROXY_CACHE_ASSETS").as_deref() == Ok("images.test/assets/logo") {
            assert_eq!(
                routes.proxy_metrics()["cache_hits"],
                hits + 1,
                "{protocol} {}",
                routes.proxy_metrics()
            );
        }
        let other = c.request("other.test", "If-None-Match: \"v1\"", 200, ICON);
        assert!(other.contains("etag: \"v2\""));
        routes.swap_upstream("images.test/assets", second).await;
        c.request("images.test", "Accept: image/png", 200, ICON);
        assert!(routes.proxy_metrics()["upstream_reused"].as_u64().unwrap() > 0);
        let updated = c.request("images.test", "If-None-Match: \"v1\"", 200, ICON);
        assert!(updated.contains("content-type: image/svg+xml"));
        assert!(updated.contains("etag: \"v2\""));
    }
}
