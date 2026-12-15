//! Exercise real HTTP/1.1 keepalive over the Linux Pingora TLS listener.
#![cfg(target_os = "linux")]

use axum::{
    body::{to_bytes, Body},
    extract::{ConnectInfo, Request, State},
    http::Response,
    Router,
};
use kaien_proxy::{linux::run_pingora_proxy, ProxyHandle};
use std::{
    fs,
    net::{SocketAddr, TcpListener},
    path::Path,
    process::Command,
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn reply(
    State(revision): State<&'static str>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
) -> Response<Body> {
    let (parts, body) = request.into_parts();
    let data = to_bytes(body, 1024).await.unwrap();
    let head = Response::builder()
        .header("x-origin-port", peer.port().to_string())
        .header("set-cookie", "first=one")
        .header("set-cookie", "second=two")
        .header("cache-control", "no-store");
    let payload = format!(
        "{revision} {} {} {}",
        parts.headers["host"].to_str().unwrap(),
        parts.method,
        parts.uri.path_and_query().unwrap()
    );
    let (head, body) = match parts.uri.path() {
        "/encoded" => {
            assert_eq!(parts.headers["accept-encoding"], "x-test");
            (
                head.header("content-encoding", "x-test"),
                Body::from("opaque"),
            )
        }
        "/forwarded" => {
            let h = &parts.headers;
            assert_eq!(h.get_all("x-forwarded-for").iter().count(), 1);
            assert_eq!(h["x-forwarded-for"], "127.0.0.1");
            assert!(!h.contains_key("x-real-ip") && !h.contains_key("cf-connecting-ip"));
            assert_eq!(h["x-trace-id"], "synthetic");
            (head, Body::from(payload))
        }
        "/stream" => {
            // Unknown body length forces HTTP/1.1 chunked transfer at the origin.
            let stream = Body::from(payload.repeat(2000)).into_data_stream();
            (head, Body::from_stream(stream))
        }
        "/empty" => (head.status(204), Body::empty()),
        "/unchanged" => (head.status(304), Body::empty()),
        "/unavailable" => (head.status(503), Body::from("down")),
        "/echo" => (head, Body::from(data)),
        _ => (head, Body::from(payload)),
    };
    head.body(body).unwrap()
}

async fn origin(revision: &'static str) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().fallback(reply).with_state(revision);
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    addr
}

struct Client<'a> {
    dir: &'a Path,
    port: u16,
}

impl Client<'_> {
    fn curl(&self, host: &str) -> Command {
        let mut cmd = Command::new("curl");
        cmd.current_dir(self.dir)
            .args([
                "-q",
                "-sS",
                "--noproxy",
                "*",
                "--max-time",
                "5",
                "--http1.1",
            ])
            .args(["--cacert", "default.crt", "-H", &format!("Host: {host}")])
            .args(["--resolve", &format!("{host}:{}:127.0.0.1", self.port)]);
        cmd
    }

    fn fetch(
        &self,
        host: &str,
        path: &str,
        args: &[&str],
        status: &str,
        body: Option<&str>,
    ) -> String {
        fs::write(self.dir.join("body"), []).unwrap();
        let out = self
            .curl(host)
            .args(args)
            .args(["--dump-header", "-", "--output", "body"])
            .arg(format!("https://{host}:{}{path}", self.port))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let headers = String::from_utf8(out.stdout).unwrap().to_ascii_lowercase();
        assert!(headers.starts_with(status), "{path}: {headers}");
        if let Some(expected) = body {
            let actual = fs::read(self.dir.join("body")).unwrap();
            assert!(actual == expected.as_bytes(), "unexpected bytes for {path}");
        }
        headers
    }

    fn get(&self, host: &str, path: &str, version: &str) -> String {
        self.fetch(
            host,
            path,
            &[],
            "http/1.1 200",
            Some(&format!("{version} {host} GET {path}")),
        )
    }

    fn framing(&self) {
        // curl reuses one downstream TLS connection through both bodyless
        // responses, the chunked response and a final length-delimited reply.
        let mut cmd = self.curl("app.test");
        cmd.args(["--write-out", "%{http_code}/%{num_connects} "]);
        let cases = [
            ("/empty", String::new()),
            ("/unchanged", String::new()),
            ("/stream", "v1 app.test GET /stream".repeat(2000)),
            ("/end?seq=4", "v1 app.test GET /end?seq=4".into()),
        ];
        for (i, (path, _)) in cases.iter().enumerate() {
            let name = format!("body-{i}");
            fs::write(self.dir.join(&name), []).unwrap();
            cmd.args([
                "--output",
                &name,
                "--url",
                &format!("https://app.test:{}{path}", self.port),
            ]);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, b"204/1 304/0 200/0 200/0 ");
        for (i, (path, expected)) in cases.iter().enumerate() {
            let actual = fs::read(self.dir.join(format!("body-{i}"))).unwrap();
            assert!(actual == expected.as_bytes(), "wrong body for {path}");
        }
    }
}

fn origin_port(headers: &str) -> &str {
    headers
        .lines()
        .find_map(|s| s.strip_prefix("x-origin-port: "))
        .unwrap()
}

async fn run() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["app.test".into(), "other.test".into()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    fs::write(dir.join("default.crt"), cert.pem()).unwrap();
    fs::write(dir.join("default.key"), key.serialize_pem()).unwrap();

    let routes = ProxyHandle::new();
    let a = origin("v1").await;
    let b = origin("v2").await;
    routes.add_route("app.test,other.test".into(), a).await;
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
    let c = Client {
        dir,
        port: secure.port(),
    };
    let first = c.get("app.test", "/api?item=a%2Fb", "v1");
    assert!(first.contains("set-cookie: first=one"));
    assert!(first.contains("set-cookie: second=two"));
    let next = c.get("app.test", "/api?item=b", "v1");
    assert_eq!(origin_port(&first), origin_port(&next));
    let other = c.get("other.test", "/api", "v1");
    assert_ne!(origin_port(&first), origin_port(&other));
    let metrics = routes.proxy_metrics();
    assert_eq!(metrics["fast_http1"], true);
    assert_eq!(metrics["fast_http1_requests"], 3);
    assert_eq!(metrics["upstream_responses"], 3);
    assert_eq!(metrics["upstream_reused"], 1);

    c.fetch(
        "app.test",
        "/forwarded",
        &[
            "-H",
            "X-Forwarded-For: 192.0.2.1",
            "-H",
            "X-Forwarded-For: 192.0.2.2",
            "-H",
            "X-Real-IP: 192.0.2.3",
            "-H",
            "CF-Connecting-IP: 192.0.2.4",
            "-H",
            "X-Trace-Id: synthetic",
        ],
        "http/1.1 200",
        Some("v1 app.test GET /forwarded"),
    );
    c.framing();
    c.fetch(
        "app.test",
        "/unavailable",
        &[],
        "http/1.1 503",
        Some("down"),
    );
    assert_eq!(routes.proxy_metrics()["fast_http1_requests"], 9);

    // Bodies and HTTP/2 take the ordinary forwarding path.
    for method in ["POST", "GET"] {
        c.fetch(
            "app.test",
            "/echo",
            &["-X", method, "--data-binary", "request-data"],
            "http/1.1 200",
            Some("request-data"),
        );
    }
    c.fetch(
        "app.test",
        "/api",
        &["--http2"],
        "http/2 200",
        Some("v1 app.test GET /api"),
    );
    assert_eq!(routes.proxy_metrics()["fast_http1_requests"], 9);

    for (protocol, status) in [("--http1.1", "http/1.1 200"), ("--http2", "http/2 200")] {
        let headers = c.fetch(
            "app.test",
            "/encoded",
            &[protocol, "-H", "Accept-Encoding: x-test"],
            status,
            Some("opaque"),
        );
        assert!(headers.contains("content-encoding: x-test"));
    }

    routes.add_route("app.test/api".into(), b).await;
    c.get("app.test", "/api/one", "v2");
    c.get("app.test", "/apix", "v1");
    routes.swap_upstream("app.test/api", a).await;
    c.get("app.test", "/api/two", "v1");
    routes.remove_upstream("other.test").await;
    c.fetch("other.test", "/api", &[], "http/1.1 502", None);
    routes.add_route("other.test".into(), a).await;
    let readded = c.get("other.test", "/api", "v1");
    assert_ne!(origin_port(&other), origin_port(&readded));

    // An origin closing mid-body must never produce a complete 200 response.
    let broken = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    routes
        .add_route("app.test/broken".into(), broken.local_addr().unwrap())
        .await;
    let serve = tokio::spawn(async move {
        let (mut socket, _) = broken.accept().await.unwrap();
        let mut buf = [0; 1024];
        assert_ne!(socket.read(&mut buf).await.unwrap(), 0);
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\nbad")
            .await
            .unwrap();
        socket.shutdown().await.unwrap();
    });
    let out = c
        .curl("app.test")
        .args(["--write-out", "%{http_code}", "--output", "body"])
        .arg(format!("https://app.test:{}/broken", c.port))
        .output()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), serve)
        .await
        .expect("proxy never forwarded the broken response fixture")
        .unwrap();
    assert!(out.stdout == b"502" || (!out.status.success() && out.status.code() != Some(28)));
    c.get("app.test", "/healthy", "v1");
    let metrics = routes.proxy_metrics();
    assert!(metrics["responses_5xx"].as_u64().unwrap() >= 1);
    assert!(metrics["proxy_errors"].as_u64().unwrap() >= 1);
}

#[test]
#[ignore = "requires Linux and HTTP/2 curl"]
fn fast_http1() {
    // Set the option in a private child. Pingora's run_forever lives
    // until the child exits and must not affect other tests.
    if std::env::var_os("KAIEN_TEST_FAST_CHILD").is_none() {
        assert!(Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "fast_http1"])
            .env("KAIEN_TEST_FAST_CHILD", "1")
            .env("KAIEN_PROXY_FAST_HTTP1", "1")
            .env("KAIEN_PROXY_WORKERS", "1")
            .env("KAIEN_PROXY_CACHE_ASSETS", "")
            .env_remove("KAIEN_PROXY_CACHE_MANIFEST")
            .env_remove("KAIEN_PROXY_CACHE_WARM")
            .status()
            .unwrap()
            .success());
        return;
    }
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
