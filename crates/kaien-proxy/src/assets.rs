//! Cache exact public URLs only. Readers use immutable snapshots; at most
//! 64 representations x 256 KiB are indexed, with eight fills in flight.
mod warm;

use anyhow::{ensure, Result};
use arc_swap::ArcSwap;
use axum::body::Bytes;
use axum::http::HeaderValue;
use dashmap::DashMap;
use pingora_http::{RequestHeader, ResponseHeader};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};

const MAX_BYTES: usize = 256 * 1024;
const MAX_TTL: u64 = 3600;
const MAX_ENTRIES: usize = 64;
const JOIN_TIMEOUT: Duration = Duration::from_millis(100);

type Flights = DashMap<Key, watch::Receiver<()>>;

pub struct Assets {
    names: HashSet<String>,
    discovered: ArcSwap<(u64, HashSet<String>)>,
    entries: ArcSwap<HashMap<Key, Arc<Entry>>>,
    flights: Arc<Flights>,
    slots: Arc<Semaphore>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Key {
    url: String,
    generation: u64,
    accept: Option<HeaderValue>,
    encoding: Option<HeaderValue>,
}

// Every exit, including a rejected header, upstream failure or cancelled
// request, releases the slot and closes the channel to wake all waiters.
pub struct Reservation {
    key: Key,
    flights: Arc<Flights>,
    _permit: OwnedSemaphorePermit,
    _signal: watch::Sender<()>,
}
impl Drop for Reservation {
    fn drop(&mut self) {
        self.flights.remove(&self.key);
    }
}

struct Entry {
    head: ResponseHeader,
    body: Bytes,
    inserted: Instant,
    age: u64,
    lifetime: u64,
}

pub struct Fill {
    reservation: Reservation,
    entry: Entry,
    expected: usize,
    data: Vec<u8>,
}

fn weak_tag(value: &str) -> Option<&str> {
    let opaque = value
        .strip_prefix("W/")
        .unwrap_or(value)
        .strip_prefix('"')?
        .strip_suffix('"')?;
    opaque
        .bytes()
        .all(|b| b == b'!' || (0x23..=0x7e).contains(&b))
        .then_some(opaque)
}

fn valid_name(name: &str) -> bool {
    let Some((host, path)) = name.split_once('/') else {
        return false;
    };
    host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
        && !path.is_empty()
        && name.len() <= 1024
        && host
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b".-".contains(&c))
        && path
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-/".contains(&c))
        && path.split('/').all(|s| !matches!(s, "" | "." | ".."))
}

impl Assets {
    pub fn new(list: &str) -> Result<Self> {
        let mut names = HashSet::new();
        if !list.is_empty() {
            for name in list.split(',').map(str::trim) {
                ensure!(valid_name(name), "invalid public asset host or path");
                names.insert(name.to_string());
            }
        }
        ensure!(names.len() <= MAX_ENTRIES, "at most 64 cache assets");
        Ok(Self {
            names,
            discovered: ArcSwap::from_pointee((0, HashSet::new())),
            entries: ArcSwap::from_pointee(HashMap::new()),
            flights: Arc::default(),
            slots: Arc::new(Semaphore::new(8)),
        })
    }

    pub fn len(&self) -> usize {
        self.names.len() + self.discovered.load().1.len()
    }

    pub fn key(&self, r: &RequestHeader, host: &str, generation: u64) -> Option<Key> {
        if r.method != "GET"
            || r.uri.query().is_some()
            || r.uri.scheme().is_some_and(|s| s.as_str() != "https")
            || host.len() + r.uri.path().len() > 1024
        {
            return None;
        }
        // Unknown headers might carry identity, conditions or a variant.
        for (k, v) in r.headers.iter() {
            if v.len() > 1024 || r.headers.get_all(k).iter().count() != 1 {
                return None;
            }
            match k.as_str() {
                "host" | "user-agent" | "accept" | "accept-encoding" => {}
                "if-none-match" if v == "*" || weak_tag(v.to_str().ok()?).is_some() => {}
                "if-modified-since" if httpdate::parse_http_date(v.to_str().ok()?).is_ok() => {}
                "connection" if v.as_bytes().eq_ignore_ascii_case(b"keep-alive") => {}
                _ => return None,
            }
        }
        let url = format!("{}{}", host, r.uri.path());
        if !self.names.contains(&url) {
            let discovered = self.discovered.load();
            if discovered.0 != generation || !discovered.1.contains(&url) {
                return None;
            }
        }
        let field = |k: &str| r.headers.get(k).cloned();
        Some(Key {
            url,
            generation,
            accept: field("accept"),
            encoding: field("accept-encoding"),
        })
    }

    pub fn lookup(&self, key: &Key, req: &RequestHeader) -> Option<(ResponseHeader, Bytes)> {
        let entries = self.entries.load();
        let e = entries.get(key)?;
        let age = e.age.saturating_add(e.inserted.elapsed().as_secs());
        if age >= e.lifetime {
            return None;
        }
        let mut head = e.head.clone();
        head.insert_header("age", age.to_string()).ok()?;

        // A single, valid If-None-Match takes precedence over modification time.
        // Unsupported conditions always go to the origin.
        let unchanged = if let Some(tag) = req.headers.get("if-none-match") {
            tag == "*"
                || weak_tag(tag.to_str().ok()?)?
                    == weak_tag(head.headers.get("etag")?.to_str().ok()?)?
        } else if let Some(since) = req.headers.get("if-modified-since") {
            let modified = head.headers.get("last-modified")?.to_str().ok()?;
            httpdate::parse_http_date(modified).ok()?
                <= httpdate::parse_http_date(since.to_str().ok()?).ok()?
        } else {
            false
        };

        if unchanged {
            head.set_status(304).ok()?;
            head.set_reason_phrase(None).ok()?;
            for h in [
                "content-length",
                "content-encoding",
                "content-type",
                "accept-ranges",
            ] {
                head.remove_header(h);
            }
            return Some((head, Bytes::new()));
        }
        Some((head, e.body.clone()))
    }

    /// After a miss, elect one leader. Waiters re-check the cache once and
    /// pass through to origin on timeout or a failed fill, without queuing.
    pub async fn reserve(&self, key: Key) -> Option<Reservation> {
        use dashmap::mapref::entry::Entry;
        let mut done = match self.flights.entry(key.clone()) {
            Entry::Occupied(o) => o.get().clone(),
            Entry::Vacant(v) => {
                let permit = self.slots.clone().try_acquire_owned().ok()?;
                let (signal, done) = watch::channel(());
                v.insert(done);
                return Some(Reservation {
                    key,
                    flights: self.flights.clone(),
                    _permit: permit,
                    _signal: signal,
                });
            }
        };
        let _ = tokio::time::timeout(JOIN_TIMEOUT, done.changed()).await;
        None
    }

    pub fn start(&self, reservation: Reservation, head: &ResponseHeader) -> Option<Fill> {
        if head.status != 200 || head.headers.len() > 32 {
            return None;
        }
        let headers = &head.headers;
        for (k, v) in headers.iter() {
            if v.len() > 1024 || headers.get_all(k).iter().count() != 1 {
                return None;
            }
            match k.as_str() {
                "content-length"
                | "content-type"
                | "cache-control"
                | "date"
                | "etag"
                | "last-modified"
                | "accept-ranges"
                | "server"
                | "age"
                | "strict-transport-security"
                | "x-content-type-options"
                | "content-security-policy" => {}
                "connection" if v.as_bytes().eq_ignore_ascii_case(b"keep-alive") => {}
                "content-encoding" if matches!(v.to_str().ok()?, "gzip" | "br" | "identity") => {}
                "vary"
                    if v.to_str().ok()?.split(',').all(|n| {
                        matches!(
                            n.trim().to_ascii_lowercase().as_str(),
                            "accept" | "accept-encoding"
                        )
                    }) => {}
                _ => return None,
            }
        }
        let expected = headers.get("content-length")?.to_str().ok()?.parse().ok()?;
        if !(1..=MAX_BYTES).contains(&expected) {
            return None;
        }
        let mut public = false;
        let mut immutable = false;
        let mut ttl = None;
        for item in headers.get("cache-control")?.to_str().ok()?.split(',') {
            let item = item.trim().to_ascii_lowercase();
            match item.as_str() {
                "public" => public = true,
                "immutable" => immutable = true,
                _ if ttl.is_none() => {
                    ttl = Some(item.strip_prefix("max-age=")?.parse::<u64>().ok()?)
                }
                _ => return None,
            }
        }
        let lifetime = ttl?.min(MAX_TTL);
        let date = httpdate::parse_http_date(headers.get("date")?.to_str().ok()?).ok()?;
        let age =
            SystemTime::now()
                .duration_since(date)
                .ok()?
                .as_secs()
                .max(match headers.get("age") {
                    Some(v) => v.to_str().ok()?.parse().ok()?,
                    None => 0,
                });
        if !public || !immutable || age >= lifetime {
            return None;
        }
        let mut head = head.clone();
        head.remove_header("connection");
        Some(Fill {
            entry: Entry {
                head,
                body: Bytes::new(),
                inserted: Instant::now(),
                age,
                lifetime,
            },
            expected,
            data: Vec::with_capacity(expected),
            reservation,
        })
    }

    pub fn finish(&self, mut fill: Fill, generation: u64) {
        let key = &fill.reservation.key;
        if fill.data.len() != fill.expected || key.generation != generation {
            return;
        }
        fill.entry.body = fill.data.into();
        let entry = Arc::new(fill.entry);
        // Only cold successful fills copy the (bounded) index. Concurrent
        // readers don't contend for a lock, and byte buffers stay shared.
        self.entries.rcu(|old| {
            if old.keys().any(|k| k.generation > generation) {
                return old.clone();
            }
            let mut next = (**old).clone();
            next.retain(|k, _| k.generation == generation && k != key);
            if next.len() >= MAX_ENTRIES {
                if let Some(oldest) = next
                    .iter()
                    .min_by_key(|(_, e)| e.inserted)
                    .map(|(k, _)| k.clone())
                {
                    next.remove(&oldest);
                }
            }
            next.insert(key.clone(), entry.clone());
            Arc::new(next)
        });
    }
}

impl Fill {
    pub fn append(&mut self, chunk: &Bytes) -> bool {
        if chunk.len() > self.expected - self.data.len() {
            return false;
        }
        self.data.extend_from_slice(chunk);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> RequestHeader {
        RequestHeader::build("GET", b"/image.png", None).unwrap()
    }
    fn response() -> ResponseHeader {
        let mut h = ResponseHeader::build(200, None).unwrap();
        h.insert_header("content-length", "3").unwrap();
        h.insert_header("cache-control", "public, immutable, max-age=600")
            .unwrap();
        h.insert_header("date", httpdate::fmt_http_date(SystemTime::now()))
            .unwrap();
        h
    }

    #[test]
    fn exact_public_get_only() {
        for name in ["*.test/a", "a.test/../a", "a.test/", "a.test/a?b"] {
            assert!(Assets::new(name).is_err());
        }
        let a = Assets::new("a.test/image.png").unwrap();
        assert!(Assets::new("")
            .unwrap()
            .key(&request(), "a.test", 1)
            .is_none());
        assert!(a.key(&request(), "b.test", 1).is_none());
        assert!(a
            .key(
                &RequestHeader::build("GET", b"/image.png?x", None).unwrap(),
                "a.test",
                1
            )
            .is_none());
        assert!(a
            .key(
                &RequestHeader::build("HEAD", b"/image.png", None).unwrap(),
                "a.test",
                1
            )
            .is_none());
        for header in [
            "authorization",
            "cookie",
            "if-none-match",
            "range",
            "cache-control",
            "x-token",
        ] {
            let mut r = request();
            r.insert_header(header, "test").unwrap();
            assert!(a.key(&r, "a.test", 1).is_none());
        }
    }

    #[tokio::test]
    async fn only_complete_fresh_responses_for_same_route_and_variant() {
        let a = Assets::new("a.test/image.png,b.test/image.png").unwrap();
        let k = a.key(&request(), "a.test", 1).unwrap();
        for (name, value) in [
            ("cache-control", "public, max-age=600"),
            ("cache-control", "public, immutable, max-age=600, no-store"),
            ("cache-control", "private, immutable, max-age=10"),
            ("cache-control", "public, immutable, max-age=0"),
            ("vary", "cookie"),
            ("set-cookie", "test"),
            ("age", "600"),
            ("content-length", "262145"),
            ("content-range", "bytes 0-2/3"),
        ] {
            let mut h = response();
            h.insert_header(name, value).unwrap();
            assert!(
                a.start(a.reserve(k.clone()).await.unwrap(), &h).is_none(),
                "{name} {value}"
            );
        }
        let start = || async {
            a.start(a.reserve(k.clone()).await.unwrap(), &response())
                .unwrap()
        };
        a.finish(start().await, 1);
        assert!(a.lookup(&k, &request()).is_none());
        assert!(!start().await.append(&Bytes::from_static(b"long")));
        let complete = || async {
            let mut f = start().await;
            assert!(f.append(&Bytes::from_static(b"abc")));
            f
        };
        a.finish(complete().await, 2);
        assert!(a.lookup(&k, &request()).is_none());
        a.finish(complete().await, 1);
        assert_eq!(a.lookup(&k, &request()).unwrap().1, b"abc"[..]);
        let mut r = request();
        r.insert_header("accept-encoding", "gzip").unwrap();
        for other in [
            a.key(&r, "a.test", 1),
            a.key(&request(), "b.test", 1),
            a.key(&request(), "a.test", 2),
        ] {
            assert!(a.lookup(&other.unwrap(), &r).is_none());
        }
    }

    #[tokio::test]
    async fn reservations_wake_on_abort_or_success_and_time_out() {
        let a = Assets::new("a.test/image.png").unwrap();
        let k = a.key(&request(), "a.test", 1).unwrap();
        let leader = a.reserve(k.clone()).await.unwrap();
        // Queue before release without sleep races.
        let (follower, ()) = tokio::join!(biased; a.reserve(k.clone()), async { drop(leader); });
        assert!(follower.is_none());
        let next = a.reserve(k.clone()).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(2), a.reserve(k.clone()))
                .await
                .unwrap()
                .is_none()
        );
        let mut fill = a.start(next, &response()).unwrap();
        assert!(fill.append(&Bytes::from_static(b"abc")));
        let (follower, ()) =
            tokio::join!(biased; a.reserve(k.clone()), async { a.finish(fill,1); });
        assert!(follower.is_none());
        assert_eq!(a.lookup(&k, &request()).unwrap().1, b"abc"[..]);
        assert!(a.flights.is_empty());
        assert_eq!(a.slots.available_permits(), 8);
    }

    #[tokio::test]
    async fn cache_keeps_variants_and_revalidates_only_supported_conditions() {
        let a = Assets::new("a.test/image.png").unwrap();
        let modified = "Sun, 06 Nov 1994 08:49:37 GMT";
        for (enc, value) in [("gzip", b"aaa"), ("br", b"bbb")] {
            let mut r = request();
            r.insert_header("accept-encoding", enc).unwrap();
            let key = a.key(&r, "a.test", 1).unwrap();
            let mut h = response();
            h.insert_header("vary", "Accept-Encoding").unwrap();
            h.insert_header("content-encoding", enc).unwrap();
            h.insert_header("etag", format!("\"{enc}\"")).unwrap();
            h.insert_header("last-modified", modified).unwrap();
            let mut f = a.start(a.reserve(key).await.unwrap(), &h).unwrap();
            assert!(f.append(&Bytes::from_static(value)));
            a.finish(f, 1);
        }
        let mut r = request();
        r.insert_header("accept-encoding", "gzip").unwrap();
        let key = a.key(&r, "a.test", 1).unwrap();
        assert_eq!(a.lookup(&key, &r).unwrap().1, b"aaa"[..]);
        r.insert_header("if-modified-since", modified).unwrap();
        assert_eq!(a.lookup(&key, &r).unwrap().0.status, 304);
        for tag in ["W/\"gzip\"", "*", "\"gzip\""] {
            r.insert_header("if-none-match", tag).unwrap();
            let (h, b) = a.lookup(&a.key(&r, "a.test", 1).unwrap(), &r).unwrap();
            assert_eq!(h.status, 304);
            assert!(b.is_empty());
            assert!(!h.headers.contains_key("content-length"));
            assert_eq!(h.headers["vary"], "Accept-Encoding");
        }
        r.insert_header("if-none-match", "\"br\"").unwrap();
        assert_eq!(a.lookup(&key, &r).unwrap().0.status, 200);
        r.insert_header("if-none-match", "\"br\", \"gzip\"")
            .unwrap();
        assert!(a.key(&r, "a.test", 1).is_none());
        r.insert_header("if-none-match", "*").unwrap();
        r.append_header("if-none-match", "*").unwrap();
        assert!(a.key(&r, "a.test", 1).is_none());
    }
}
