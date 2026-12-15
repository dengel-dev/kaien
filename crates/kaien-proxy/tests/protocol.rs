//! Exercise a cutover while TLS streams and an upgraded connection are live.
//! The direct-origin smoke test also runs on macOS. Only the ignored Linux
//! test exercises Pingora, including the shared TLS transport in fast mode.
use axum::{
    body::{to_bytes, Body, Bytes, HttpBody},
    extract::{ws::Message, State, WebSocketUpgrade},
    routing::{get, post},
    Router,
};
use hyper::body::Frame;
use std::{
    convert::Infallible,
    future::Future,
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    sync::Semaphore,
};

const SIZE: usize = 8 * 1024 * 1024 + 17;

#[derive(Clone)]
struct Origin {
    revision: &'static str,
    release: Arc<Semaphore>,
}

// Deliberately withhold the last frame until the client has seen the first.
// A buffered response cannot pass by eventually returning the correct bytes.
struct Events {
    first: Option<Bytes>,
    last: Option<Pin<Box<dyn Future<Output = Bytes> + Send>>>,
}

impl HttpBody for Events {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let bytes = if let Some(first) = self.first.take() {
            first
        } else if let Some(last) = self.last.as_mut() {
            let bytes = std::task::ready!(last.as_mut().poll(cx));
            self.last = None;
            bytes
        } else {
            return Poll::Ready(None);
        };
        Poll::Ready(Some(Ok(Frame::data(bytes))))
    }
}

async fn events(State(origin): State<Origin>) -> Body {
    Body::new(Events {
        first: Some(format!("{}-start\n", origin.revision).into()),
        last: Some(Box::pin(async move {
            origin.release.acquire().await.unwrap().forget();
            format!("{}-end\n", origin.revision).into()
        })),
    })
}

async fn socket(ws: WebSocketUpgrade, State(origin): State<Origin>) -> axum::response::Response {
    ws.on_upgrade(move |mut ws| async move {
        while let Some(Ok(Message::Text(text))) = ws.recv().await {
            if ws
                .send(Message::Text(format!("{}-{text}", origin.revision)))
                .await
                .is_err()
            {
                return;
            }
        }
    })
}

async fn serve(revision: &'static str, release: Arc<Semaphore>) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = Router::new()
        .route("/", get(move || async move { revision }))
        .route("/events", get(events))
        .route("/socket", get(socket))
        .route(
            "/echo",
            post(|body: Body| async move { to_bytes(body, SIZE).await.unwrap() }),
        )
        .with_state(Origin { revision, release });
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    addr
}

async fn upgrade(read: &mut (impl AsyncRead + Unpin), write: &mut (impl AsyncWrite + Unpin)) {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    // RFC 6455 section 1.3 example handshake.
    let nonce = STANDARD.encode(b"the sample nonce");
    let request = format!("GET /socket HTTP/1.1\r\nHost: app.test\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {nonce}\r\n\r\n");
    write.write_all(request.as_bytes()).await.unwrap();
    let mut headers = Vec::new();
    while !headers.ends_with(b"\r\n\r\n") {
        assert!(headers.len() < 4096);
        headers.push(read.read_u8().await.unwrap());
    }
    let headers = String::from_utf8(headers).unwrap();
    assert!(headers.starts_with("HTTP/1.1 101 "), "{headers}");
    assert!(headers.lines().any(|line| {
        line.split_once(':').is_some_and(|(key, value)| {
            key.eq_ignore_ascii_case("sec-websocket-accept")
                && value.trim() == "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        })
    }));
}

async fn frame(
    read: &mut (impl AsyncRead + Unpin),
    write: &mut (impl AsyncWrite + Unpin),
    seq: u8,
) {
    // One masked text byte, followed by an unmasked text reply with origin ID.
    let mask = seq.wrapping_add(1);
    write
        .write_all(&[0x81, 0x81, mask, 2, 3, 4, seq ^ mask])
        .await
        .unwrap();
    let mut reply = [0; 6];
    read.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply, [0x81, 4, b'v', b'1', b'-', seq]);
}

#[tokio::test]
async fn fixture_stream_and_frames() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let gate = Arc::new(Semaphore::new(0));
        let addr = serve("v1", gate.clone()).await;
        let (mut read, mut write) = tokio::net::TcpStream::connect(addr)
            .await
            .unwrap()
            .into_split();
        upgrade(&mut read, &mut write).await;
        frame(&mut read, &mut write, b'a').await;
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(b"GET /events HTTP/1.1\r\nHost: app.test\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut lines = BufReader::new(stream).lines();
        while lines.next_line().await.unwrap().unwrap() != "v1-start" {}
        gate.add_permits(1);
        while lines.next_line().await.unwrap().unwrap() != "v1-end" {}
    })
    .await
    .unwrap();
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use kaien_proxy::{linux::run_pingora_proxy, ProxyHandle};
    use std::{fs, net::TcpListener, path::Path, process::Stdio};
    use tokio::process::Command;

    struct Client<'a> {
        dir: &'a Path,
        port: u16,
    }

    impl Client<'_> {
        fn curl(&self, http: &str, path: &str) -> Command {
            let mut cmd = Command::new("curl");
            cmd.kill_on_drop(true)
                .current_dir(self.dir)
                .args([
                    "-q",
                    "-fsS",
                    "--noproxy",
                    "*",
                    "--max-time",
                    "25",
                    "--no-buffer",
                ])
                .args(["--cacert", "default.crt", "-H", "Host: app.test"])
                .args(["--resolve", &format!("app.test:{}:127.0.0.1", self.port)])
                .args(["--write-out", "/%{http_version}/%{http_code}"])
                .arg(format!("--http{http}"))
                .arg(format!("https://app.test:{}{path}", self.port));
            cmd
        }

        async fn get(&self, http: &str, revision: &str) {
            let out = self.curl(http, "/").output().await.unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(out.stdout, format!("{revision}/{http}/200").as_bytes());
        }
    }

    async fn exercise() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec!["app.test".into()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        fs::write(dir.join("default.crt"), cert.pem()).unwrap();
        fs::write(dir.join("default.key"), key.serialize_pem()).unwrap();

        let gate = Arc::new(Semaphore::new(0));
        let a = serve("v1", gate.clone()).await;
        let b = serve("v2", gate.clone()).await;
        let routes = ProxyHandle::new();
        routes.add_route("app.test".into(), a).await;
        let (plain, tls) = {
            let http = TcpListener::bind("127.0.0.1:0").unwrap();
            let https = TcpListener::bind("127.0.0.1:0").unwrap();
            (http.local_addr().unwrap(), https.local_addr().unwrap())
        };
        run_pingora_proxy(routes.clone(), plain, tls, dir.to_owned(), vec![])
            .await
            .unwrap();
        while tokio::net::TcpStream::connect(tls).await.is_err() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let client = Client {
            dir,
            port: tls.port(),
        };
        let mut ws = Command::new("openssl")
            .current_dir(dir)
            .args([
                "s_client",
                "-quiet",
                "-connect",
                &tls.to_string(),
                "-alpn",
                "http/1.1",
                "-CAfile",
                "default.crt",
                "-servername",
                "app.test",
                "-verify_hostname",
                "app.test",
                "-verify_return_error",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut read = ws.stdout.take().unwrap();
        let mut write = ws.stdin.take().unwrap();
        upgrade(&mut read, &mut write).await;
        frame(&mut read, &mut write, b'a').await;

        let mut pending = Vec::new();
        for http in ["1.1", "2", "1.1", "2"] {
            let mut child = client
                .curl(http, "/events")
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut prefix = [0; 9];
            child
                .stdout
                .as_mut()
                .unwrap()
                .read_exact(&mut prefix)
                .await
                .unwrap();
            assert_eq!(&prefix, b"v1-start\n");
            pending.push((http, child));
        }
        // Keep all four responses and the upgraded tunnel active through
        // repeated publications. Each new lookup must see the latest route.
        let mut drains = Vec::new();
        for (next, previous, revision) in [(b, a, "v2"), (a, b, "v1"), (b, a, "v2")] {
            let drain = routes.swap_and_drain("app.test", next).await;
            assert_eq!(drain.previous(), Some(previous));
            if previous == a {
                assert!(!drain.wait(Duration::ZERO).await);
                drains.push(drain);
            }
            tokio::join!(client.get("1.1", revision), client.get("2", revision));
        }
        frame(&mut read, &mut write, b'b').await;
        gate.add_permits(pending.len());
        for (http, child) in pending {
            let out = child.wait_with_output().await.unwrap();
            assert!(out.status.success());
            assert_eq!(out.stdout, format!("v1-end\n/{http}/200").as_bytes());
        }

        let data: Vec<u8> = (0..SIZE).map(|i| (i ^ (i >> 16)) as u8).collect();
        fs::write(dir.join("payload"), &data).unwrap();
        for http in ["1.1", "2"] {
            let out = client
                .curl(http, "/echo")
                .args([
                    "--data-binary",
                    "@payload",
                    "-H",
                    "Expect:",
                    "--output",
                    "received",
                ])
                .output()
                .await
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(out.stdout, format!("/{http}/200").as_bytes());
            assert!(fs::read(dir.join("received")).unwrap() == data);
            fs::remove_file(dir.join("received")).unwrap();
        }
        frame(&mut read, &mut write, b'c').await;
        assert_eq!(drains.len(), 2);
        // Only the upgraded connection remains at the first origin.
        for drain in &drains {
            assert!(!drain.wait(Duration::ZERO).await);
        }
        ws.kill().await.unwrap();
        for drain in drains {
            assert!(drain.wait(Duration::from_secs(3)).await);
        }
        let metrics = routes.proxy_metrics();
        let fast = std::env::var("KAIEN_PROTOCOL_CHILD").unwrap() == "1";
        assert_eq!(metrics["coalesce"], fast);
        assert_eq!(metrics["fast_http1"], fast);
        assert_eq!(metrics["fast_http1_requests"], if fast { 5 } else { 0 });
        assert_eq!(metrics["responses_5xx"], 0);
    }

    #[test]
    #[ignore = "requires Linux, curl with HTTP/2 and openssl"]
    fn protocol_cutover() {
        if std::env::var_os("KAIEN_PROTOCOL_CHILD").is_none() {
            for mode in ["0", "1"] {
                assert!(
                    std::process::Command::new(std::env::current_exe().unwrap())
                        .args([
                            "--ignored",
                            "--exact",
                            "linux::protocol_cutover",
                            "--nocapture"
                        ])
                        .env("KAIEN_PROTOCOL_CHILD", mode)
                        .env("KAIEN_PROXY_FAST_HTTP1", mode)
                        .env("KAIEN_PROXY_COALESCE", mode)
                        .env("KAIEN_PROXY_WORKERS", "2")
                        .env("KAIEN_PROXY_CACHE_ASSETS", "")
                        .env_remove("KAIEN_PROXY_CACHE_MANIFEST")
                        .env_remove("KAIEN_PROXY_CACHE_WARM")
                        .status()
                        .unwrap()
                        .success(),
                    "failed mode {mode}"
                );
            }
            return;
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let result = std::panic::catch_unwind(|| {
            rt.block_on(async { tokio::time::timeout(Duration::from_secs(60), exercise()).await })
        });
        rt.shutdown_background();
        result.unwrap().expect("proxy qualification stalled");
    }
}
