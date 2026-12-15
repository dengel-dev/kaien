//! Optional one-way HTTP/1 relay for bodyless TLS GET requests.
//!
//! The request has no payload to pump concurrently with the response. Drive
//! Pingora's HTTP/1 client and downstream writer in the same task instead.
//! Reuse is limited to plaintext connections returned by HttpSession::reuse.
#[path = "plain.rs"]
mod plain;

use super::{normalize_host, KaienProxy, Request};
use axum::http::{header, Method, StatusCode, Version};
use pingora_core::{
    protocols::{
        http::{authority::validate_request_authority, v1::client::HttpSession},
        Stream,
    },
    Error, ErrorType, Result,
};
use pingora_http::{RequestHeader, ResponseHeader};
use pingora_proxy::Session;
use std::collections::VecDeque;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Waker};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;

type Key = (SocketAddr, u64);

struct Idle {
    key: Key,
    since: Instant,
    stream: Stream,
}

// Workers push and pop on every request. Keep neighbouring queue locks and
// indices on distinct cache lines just like the per-worker metrics.
#[repr(align(128))]
#[derive(Default)]
struct Shard {
    slots: Mutex<VecDeque<Idle>>,
}

pub(super) struct Relay {
    shards: Arc<[Shard]>,
    per_shard: usize,
    idle: Duration,
}

impl Relay {
    pub(super) fn new(threads: usize, per_shard: usize, idle: Option<Duration>) -> Self {
        let shards: Arc<[Shard]> = (0..threads).map(|_| Shard::default()).collect();
        let idle = idle.unwrap_or(Duration::from_secs(60));
        // One periodic sweep for the service, rather than a task per release.
        // Checkout separately checks the exact deadline, including between ticks.
        let weak = Arc::downgrade(&shards);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let Some(shards) = weak.upgrade() else { return };
                for shard in shards.iter() {
                    let mut slots = shard.slots.lock().unwrap();
                    while slots.front().is_some_and(|s| s.since.elapsed() >= idle) {
                        slots.pop_front();
                    }
                }
            }
        });
        Self {
            shards,
            per_shard,
            idle,
        }
    }

    fn shard(&self) -> &Shard {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        thread_local! {
            static WORKER: usize = NEXT.fetch_add(1, Relaxed);
        }
        WORKER.with(|i| &self.shards[*i % self.shards.len()])
    }

    fn take(&self, key: Key) -> Option<Stream> {
        let local = self.shard();
        if let Some(stream) = self.take_from(local, key, true) {
            return Some(stream);
        }
        // Tasks can return an idle socket on a different worker from the
        // next checkout. Never hold two locks or wait for a busy neighbour.
        self.shards
            .iter()
            .filter(|s| !std::ptr::eq(*s, local))
            .find_map(|s| self.take_from(s, key, false))
    }

    fn take_from(&self, shard: &Shard, key: Key, local: bool) -> Option<Stream> {
        loop {
            let slot = {
                let mut slots = if local {
                    shard.slots.lock().unwrap()
                } else {
                    shard.slots.try_lock().ok()?
                };
                let i = slots.iter().rposition(|s| s.key == key)?;
                slots.remove(i)?
            };
            let mut stream = slot.stream;
            if slot.since.elapsed() < self.idle && idle_stream(&mut stream) {
                return Some(stream);
            }
        }
    }

    fn put(&self, key: Key, stream: Stream) {
        let mut slots = self.shard().slots.lock().unwrap();
        if slots.len() == self.per_shard {
            slots.pop_front();
        }
        slots.push_back(Idle {
            key,
            since: Instant::now(),
            stream,
        });
    }
}

// As in Pingora's connector, poll a single byte without yielding. EOF,
// unexpected bytes and errors all disqualify an idle stream. The cooperative
// task budget must not turn a ready read into a false Pending.
fn idle_stream(stream: &mut Stream) -> bool {
    let mut byte = [0];
    let read = tokio::task::unconstrained(stream.read(&mut byte));
    std::pin::pin!(read)
        .poll(&mut Context::from_waker(Waker::noop()))
        .is_pending()
}

// Inspect the parsed header names once. Keep ambiguous requests on
// Pingora's normal path, including duplicate Host and Connection fields.
fn relay_host(r: &RequestHeader) -> Option<&str> {
    if r.method != Method::GET
        || r.version != Version::HTTP_11
        || r.uri.authority().is_some()
        || !r.raw_path().starts_with(b"/")
    {
        return None;
    }
    let mut host = None;
    let mut connection = false;
    for (name, value) in &r.headers {
        match name.as_str() {
            "host" if host.is_none() => host = Some(value.to_str().ok()?),
            "connection"
                if !connection
                    && (value.as_bytes().eq_ignore_ascii_case(b"keep-alive")
                        || value.as_bytes().eq_ignore_ascii_case(b"close")) =>
            {
                connection = true
            }
            "host"
            | "connection"
            | "content-length"
            | "transfer-encoding"
            | "expect"
            | "te"
            | "trailer"
            | "upgrade"
            | "proxy-connection"
            | "http2-settings"
            | "proxy-authorization"
            | "proxy-authenticate" => return None,
            _ => {}
        }
    }
    host.filter(|h| !h.is_empty())
}

// HTTP/1 field names are case insensitive. Copy just the HTTP parts and
// let Pingora serialize field names, without duplicating and updating a
// second map of original spellings. Keep verbatim targets that cannot
// round-trip through http::Uri (including non-UTF-8 origin-form bytes).
fn upstream_header(head: &RequestHeader) -> RequestHeader {
    if head.raw_path_is_utf8()
        && head
            .uri
            .path_and_query()
            .is_some_and(|path| path.as_str().as_bytes() == head.raw_path())
    {
        RequestHeader::from(head.as_ref().clone())
    } else {
        head.clone()
    }
}

fn downstream_header(head: &ResponseHeader) -> Result<Box<ResponseHeader>> {
    let mut copy = Box::new(ResponseHeader::from(head.as_ref().clone()));
    copy.set_reason_phrase(head.get_reason_phrase())?;
    Ok(copy)
}

impl KaienProxy {
    pub(super) async fn forward_get(
        &self,
        relay: &Relay,
        session: &mut Session,
        ctx: &mut Request,
    ) -> Result<bool> {
        let r = session.req_header();
        let Some(host) = relay_host(r) else {
            return Ok(false);
        };
        let key = self
            .routes
            .load()
            .acquire(&normalize_host(host), r.uri.path());
        let Some((key, _origin)) = key else {
            return Ok(false);
        };

        if !session.is_body_empty() {
            return Ok(false);
        }
        let mut req = Box::new(upstream_header(session.req_header()));
        req.remove_header(&header::CONNECTION);
        req.remove_header("keep-alive");
        Self::set_forwarded_headers(session, &mut req)?;
        validate_request_authority(&req)?;

        let (stream, reused) = match relay.take(key) {
            Some(stream) => (stream, true),
            None => (plain::connect(key.0).await.map_err(Error::into_up)?, false),
        };
        let mut upstream = HttpSession::new(stream);
        let counters = self.metrics.local();
        counters.fast_requests.fetch_add(1, Relaxed);
        counters.connected.fetch_add(1, Relaxed);
        if reused {
            counters.reused.fetch_add(1, Relaxed);
        }
        ctx.started = Some(Instant::now());
        // Never replay a request once we have attempted to write to the origin.
        upstream
            .write_request_header(req)
            .await
            .map_err(Error::into_up)?;
        // A short origin round trip usually finishes before another TLS
        // read can do useful work. Defer the first idle probe by one timer
        // tick. The origin read is always polled immediately. Subsequent
        // informational headers and streaming reads probe without delay.
        let mut first = true;
        let mut end = loop {
            tokio::select! {
                biased;
                result = upstream.read_response() => { result.map_err(Error::into_up)?; },
                result = async {
                    if first {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    session.read_body_or_idle(true).await
                } => {
                    result.map_err(Error::into_down)?;
                    return Err(Error::new_down(ErrorType::ConnectionClosed));
                }
            }
            first = false;
            let end = upstream.is_body_done();
            let raw = upstream
                .resp_header()
                .ok_or_else(|| Error::new_up(ErrorType::InvalidHTTPHeader))?;
            if raw.status == StatusCode::SWITCHING_PROTOCOLS {
                return Err(Error::new_up(ErrorType::InvalidHTTPHeader));
            }
            let informational = raw.status.is_informational();
            self.observe_response(raw, ctx);
            let mut head = downstream_header(raw)?;
            // A close-delimited response must be reframed before it
            // can be sent on the persistent downstream connection.
            if !end
                && !informational
                && !head.headers.contains_key(header::CONTENT_LENGTH)
                && !head.headers.contains_key(header::TRANSFER_ENCODING)
            {
                head.set_version(Version::HTTP_11);
                head.insert_header(header::TRANSFER_ENCODING, "chunked")?;
            }
            session
                .write_response_header(head, end && !informational)
                .await
                .map_err(Error::into_down)?;
            if !informational {
                break end;
            }
        };
        // Same Pingora reader and downstream filters as the normal task API.
        // Consume one chunk at a time and retain cancellation on stalled reads.
        while !end {
            let data = tokio::select! {
                biased;
                result = upstream.read_body_bytes() => result.map_err(Error::into_up)?,
                result = session.read_body_or_idle(true) => {
                    result.map_err(Error::into_down)?;
                    return Err(Error::new_down(ErrorType::ConnectionClosed));
                }
            };
            end = upstream.is_body_done();
            session
                .write_response_body(data, end)
                .await
                .map_err(Error::into_down)?;
        }
        upstream.respect_keepalive();
        if let Some(stream) = upstream.reuse().await {
            relay.put(key, stream);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{duplex, AsyncWriteExt};

    #[test]
    fn restrict_relay_to_simple_http11_get() {
        let eligible = |r: &RequestHeader| relay_host(r).is_some();
        let mut get = RequestHeader::build("GET", b"/path?q=1", None).unwrap();
        get.set_version(Version::HTTP_11);
        assert!(!eligible(&get));
        get.insert_header("Host", "app.test").unwrap();
        assert_eq!(relay_host(&get), Some("app.test"));
        let mut duplicate = get.clone();
        duplicate.append_header("hOST", "another.test").unwrap();
        assert!(!eligible(&duplicate));
        for (name, value) in [
            ("content-length", "0"),
            ("content-length", "1"),
            ("transfer-encoding", "chunked"),
            ("expect", "100-continue"),
            ("upgrade", "websocket"),
            ("te", "trailers"),
            ("trailer", "digest"),
            ("proxy-connection", "keep-alive"),
            ("http2-settings", "test"),
            ("proxy-authorization", "test"),
            ("proxy-authenticate", "test"),
            ("connection", "upgrade"),
            ("connection", "keep-alive,x-extra"),
        ] {
            let mut r = get.clone();
            r.insert_header(name, value).unwrap();
            assert!(!eligible(&r), "{name}");
        }
        let mut r = get.clone();
        r.set_version(Version::HTTP_2);
        assert!(!eligible(&r));
        r.set_version(Version::HTTP_10);
        assert!(!eligible(&r));
        let mut r = get.clone();
        r.set_raw_path(b"https://app.test/path").unwrap();
        assert!(!eligible(&r));
        get.append_header("connection", "Keep-Alive").unwrap();
        assert!(eligible(&get));
        get.append_header("connection", "close").unwrap();
        assert!(!eligible(&get));
    }

    #[test]
    fn header_copies_preserve_targets_reason_and_duplicate_values() {
        let mut req = RequestHeader::build("GET", b"/path%2F?q=%F0", None).unwrap();
        req.append_header("X-Example", "first").unwrap();
        req.append_header("x-example", "second").unwrap();
        let copy = upstream_header(&req);
        assert!(!copy.has_case());
        assert_eq!(copy.raw_path(), req.raw_path());
        assert_eq!(copy.headers, req.headers);
        req.set_raw_path(b"/path\xff").unwrap();
        assert_eq!(upstream_header(&req).raw_path(), b"/path\xff");

        let mut resp = ResponseHeader::build(200, None).unwrap();
        resp.set_reason_phrase(Some("Synthetic")).unwrap();
        resp.append_header("Set-Cookie", "a=1").unwrap();
        resp.append_header("set-cookie", "b=2").unwrap();
        let copy = downstream_header(&resp).unwrap();
        assert!(!copy.has_case());
        assert_eq!(copy.get_reason_phrase(), Some("Synthetic"));
        assert_eq!(copy.headers, resp.headers);
    }

    async fn test_proxy(addr: SocketAddr) -> KaienProxy {
        use crate::{assets::Assets, ProxyHandle};
        let handle = ProxyHandle::new();
        handle.swap_upstream("app.test", addr).await;
        KaienProxy {
            fast: None,
            metrics: handle.metrics,
            assets: Arc::new(Assets::new("").unwrap()),
            idle: None,
            routes: handle.routes,
            trusted_proxies: vec![],
        }
    }

    #[tokio::test]
    async fn disconnect_cancels_stalled_header_and_body_reads() {
        for send_header in [false, true] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let proxy = test_proxy(listener.local_addr().unwrap()).await;
            let pool = Relay::new(1, 2, None);
            let (mut client, stream) = duplex(4096);
            let mut session = Session::new_h1(Box::new(stream));
            client
                .write_all(b"GET / HTTP/1.1\r\nHost: app.test\r\n\r\n")
                .await
                .unwrap();
            assert!(session.as_downstream_mut().read_request().await.unwrap());
            let origin = async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut wire = vec![];
                while !wire.ends_with(b"\r\n\r\n") {
                    wire.push(socket.read_u8().await.unwrap());
                }
                if send_header {
                    socket
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 42\r\n\r\n")
                        .await
                        .unwrap();
                    assert_eq!(client.read_u8().await.unwrap(), b'H');
                }
                drop(client);
                assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
            };
            let mut ctx = Request::default();
            let relay = proxy.forward_get(&pool, &mut session, &mut ctx);
            let ((), result) = tokio::time::timeout(Duration::from_secs(2), async {
                tokio::join!(origin, relay)
            })
            .await
            .unwrap();
            assert!(result.is_err());
            assert!(pool.shard().slots.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn plaintext_relay_sanitizes_and_reuses_one_connection_across_large_responses() {
        use tokio::io::{AsyncBufReadExt, BufReader};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = test_proxy(listener.local_addr().unwrap()).await;
        let pool = Relay::new(1, 2, None);
        let origin = async {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            for n in 1..=2 {
                let mut line = String::new();
                socket.read_line(&mut line).await.unwrap();
                assert_eq!(line, format!("GET /{n}?q=1 HTTP/1.1\r\n"));
                loop {
                    line.clear();
                    assert!(socket.read_line(&mut line).await.unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    assert!(!line.contains("192.0.2."));
                    assert!(!line.to_ascii_lowercase().starts_with("connection:"));
                }
                socket
                    .get_mut()
                    .write_all(b"HTTP/1.1 103 Early Hints\r\nLink: </file>\r\n\r\nHTTP/1.1 200 Custom\r\nContent-Length: 131072\r\n\r\n")
                    .await
                    .unwrap();
                socket.get_mut().write_all(&vec![n; 131072]).await.unwrap();
            }
        };
        let requests = async {
            for n in 1..=2 {
                let (mut client, stream) = duplex(256 * 1024);
                let mut session = Session::new_h1(Box::new(stream));
                let wire = format!("GET /{n}?q=1 HTTP/1.1\r\nHost: app.test\r\nConnection: close\r\nX-Forwarded-For: 192.0.2.1\r\nCF-Connecting-IP: 192.0.2.2\r\nX-Real-IP: 192.0.2.3\r\n\r\n");
                client.write_all(wire.as_bytes()).await.unwrap();
                assert!(session.as_downstream_mut().read_request().await.unwrap());
                assert!(proxy
                    .forward_get(&pool, &mut session, &mut Request::default())
                    .await
                    .unwrap());
                drop(session);
                let mut response = Vec::new();
                client.read_to_end(&mut response).await.unwrap();
                assert!(response.starts_with(b"HTTP/1.1 103"));
                let split = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                let response = &response[split..];
                assert!(response.starts_with(b"HTTP/1.1 200 Custom\r\n"));
                let split = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                assert_eq!(response.len() - split, 131072);
                assert!(response[split..].iter().all(|&b| b == n));
            }
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(origin, requests);
        })
        .await
        .unwrap();
        let metrics = proxy.metrics.snapshot();
        assert_eq!(metrics["upstream_reused"], 1);
        assert_eq!(metrics["upstream_responses"], 2);
    }

    #[tokio::test]
    async fn relay_pool_rejects_closed_unexpected_and_expired_streams() {
        let pool = Relay::new(1, 2, Some(Duration::from_secs(30)));
        let key = ("127.0.0.1:8080".parse().unwrap(), 1);
        let (stream, origin) = duplex(8);
        pool.put(key, Box::new(stream));
        drop(origin);
        assert!(pool.take(key).is_none());
        let (stream, mut origin) = duplex(8);
        pool.put(key, Box::new(stream));
        origin.write_all(b"stray").await.unwrap();
        assert!(pool.take(key).is_none());
        let (stream, _origin) = duplex(8);
        pool.put(key, Box::new(stream));
        pool.shard().slots.lock().unwrap()[0].since -= Duration::from_secs(31);
        assert!(pool.take(key).is_none());
    }

    #[tokio::test]
    async fn idle_migration_is_nonblocking_and_preserves_group_isolation() {
        let pool = Relay::new(2, 4, None);
        let other = pool
            .shards
            .iter()
            .find(|s| !std::ptr::eq(*s, pool.shard()))
            .unwrap();
        let key = ("127.0.0.1:8080".parse().unwrap(), 1);
        let (stream, _origin) = duplex(8);
        {
            let mut slots = other.slots.lock().unwrap();
            slots.push_back(Idle {
                key,
                since: Instant::now(),
                stream: Box::new(stream),
            });
            assert!(pool.take(key).is_none());
        }
        assert!(pool.take((key.0, 2)).is_none());
        assert!(pool.take(key).is_some());
        assert!(pool.take(key).is_none());
    }

    #[tokio::test]
    async fn relay_pool_is_bounded_and_partitioned_by_host_and_endpoint() {
        let pool = Relay::new(1, 2, None);
        let a = ("127.0.0.1:8080".parse().unwrap(), 1);
        let b = (a.0, 2);
        let c = ("127.0.0.1:8081".parse().unwrap(), 1);
        let mut origins = Vec::new();
        for key in [a, b, c] {
            let (stream, origin) = duplex(8);
            pool.put(key, Box::new(stream));
            origins.push(origin);
        }
        assert!(pool.take(a).is_none());
        assert!(pool.take(b).is_some());
        assert!(pool.take(c).is_some());
        assert!(pool.take(c).is_none());
    }
}
