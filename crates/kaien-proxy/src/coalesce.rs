//! Combine a short HTTP/1 header and body *before* TLS encryption.
//! The existing L4 write buffer only groups already encrypted records.
use super::KaienProxy;
use async_trait::async_trait;
use pingora_core::{
    apps::ServerApp,
    protocols::{
        raw_connect::ProxyDigest,
        tls::{SslDigest, TlsRef},
        GetProxyDigest, GetSocketDigest, GetTimingDigest, Peek, Shutdown, SocketDigest, Ssl,
        Stream, TimingDigest, UniqueID, UniqueIDType, ALPN,
    },
    server::ShutdownWatch,
};
use pingora_proxy::HttpProxy;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{ready, Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufWriter, ReadBuf};

pub(super) struct App {
    proxy: Arc<HttpProxy<KaienProxy>>,
    enabled: bool,
}

impl App {
    pub(super) fn new(proxy: HttpProxy<KaienProxy>, enabled: bool) -> Self {
        Self {
            proxy: Arc::new(proxy),
            enabled,
        }
    }
}

fn applies(tls: bool, protocol: Option<ALPN>) -> bool {
    tls && matches!(protocol, None | Some(ALPN::H1))
}

#[async_trait]
impl ServerApp for App {
    async fn process_new(
        self: &Arc<Self>,
        stream: Stream,
        shutdown: &ShutdownWatch,
    ) -> Option<Stream> {
        let stream: Stream =
            if self.enabled && applies(stream.get_ssl().is_some(), stream.selected_alpn_proto()) {
                Box::new(Writer::new(stream))
            } else {
                stream
            };
        // Pingora owns request parsing, keepalive and the entire HTTP/2 path.
        self.proxy.process_new(stream, shutdown).await
    }

    async fn cleanup(&self) {
        self.proxy.cleanup().await;
    }
}

// Stay below the existing 1460-byte L4 buffer even with two TLS record
// headers and tags. Never buffer more than two writes between flushes.
const LIMIT: usize = 1280;

#[derive(Debug)]
struct Writer {
    out: BufWriter<Stream>,
    writes: u8,
}

impl Writer {
    fn new(stream: Stream) -> Self {
        Self {
            out: BufWriter::with_capacity(LIMIT, stream),
            writes: 0,
        }
    }
}

impl AsyncWrite for Writer {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.writes < 2 && buf.len() <= LIMIT - self.out.buffer().len() {
            let n = ready!(Pin::new(&mut self.out).poll_write(cx, buf))?;
            self.writes += 1;
            return Poll::Ready(Ok(n));
        }
        // Large responses and streams bypass the additional buffer. Flush
        // pending data first, even when the next write is small.
        if self.writes != 3 {
            if self.writes != 0 {
                ready!(Pin::new(&mut self.out).poll_flush(cx))?;
            }
            self.writes = 3;
        }
        Pin::new(self.out.get_mut()).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(Pin::new(&mut self.out).poll_flush(cx))?;
        self.writes = 0;
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.out).poll_shutdown(cx)
    }
}

impl AsyncRead for Writer {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(self.out.get_mut()).poll_read(cx, buf)
    }
}

#[async_trait]
impl Shutdown for Writer {
    async fn shutdown(&mut self) {
        let _ = self.out.flush().await;
        Shutdown::shutdown(&mut **self.out.get_mut()).await;
    }
}

#[async_trait]
impl Peek for Writer {
    async fn try_peek(&mut self, buf: &mut [u8]) -> io::Result<bool> {
        self.out.get_mut().try_peek(buf).await
    }
}

impl UniqueID for Writer {
    fn id(&self) -> UniqueIDType {
        self.out.get_ref().id()
    }
}

impl Ssl for Writer {
    fn get_ssl(&self) -> Option<&TlsRef> {
        self.out.get_ref().get_ssl()
    }
    fn get_ssl_digest(&self) -> Option<Arc<SslDigest>> {
        self.out.get_ref().get_ssl_digest()
    }
    fn selected_alpn_proto(&self) -> Option<ALPN> {
        self.out.get_ref().selected_alpn_proto()
    }
}

impl GetTimingDigest for Writer {
    fn get_timing_digest(&self) -> Vec<Option<TimingDigest>> {
        self.out.get_ref().get_timing_digest()
    }
    fn get_read_pending_time(&self) -> Duration {
        self.out.get_ref().get_read_pending_time()
    }
    fn get_write_pending_time(&self) -> Duration {
        self.out.get_ref().get_write_pending_time()
    }
}

impl GetSocketDigest for Writer {
    fn get_socket_digest(&self) -> Option<Arc<SocketDigest>> {
        self.out.get_ref().get_socket_digest()
    }
    fn set_socket_digest(&mut self, digest: SocketDigest) {
        self.out.get_mut().set_socket_digest(digest);
    }
}

impl GetProxyDigest for Writer {
    fn get_proxy_digest(&self) -> Option<Arc<ProxyDigest>> {
        self.out.get_ref().get_proxy_digest()
    }
    fn set_proxy_digest(&mut self, digest: ProxyDigest) {
        self.out.get_mut().set_proxy_digest(digest);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pingora_core::protocols::http::ServerSession;
    use pingora_http::ResponseHeader;
    use tokio::io::{duplex, AsyncReadExt};

    #[test]
    fn only_tls_http1_uses_writer() {
        assert!(applies(true, Some(ALPN::H1)));
        assert!(applies(true, None));
        assert!(!applies(true, Some(ALPN::H2)));
        assert!(!applies(true, Some(ALPN::H2H1)));
        assert!(!applies(false, None));
    }

    #[tokio::test]
    async fn pingora_flushes_early_hints_and_stream_headers() {
        let (mut client, io) = duplex(4096);
        let mut server = ServerSession::new_http1(Box::new(Writer::new(Box::new(io))));
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: app.test\r\n\r\n")
            .await
            .unwrap();
        assert!(server.read_request().await.unwrap());
        for status in [103u16, 200] {
            let header = ResponseHeader::build(status, None).unwrap();
            server
                .write_response_header(Box::new(header))
                .await
                .unwrap();
            let mut buf = [0; 4096];
            let n = tokio::time::timeout(Duration::from_secs(2), client.read(&mut buf))
                .await
                .unwrap()
                .unwrap();
            assert!(buf[..n].starts_with(format!("HTTP/1.1 {status}").as_bytes()));
            assert!(buf[..n].ends_with(b"\r\n\r\n"));
        }
    }

    #[tokio::test]
    async fn pair_combines_and_large_writes_preserve_order_under_backpressure() {
        let (mut client, io) = duplex(4);
        let mut writer = Writer::new(Box::new(io));
        writer.write_all(b"abc").await.unwrap();
        writer.write_all(b"defg").await.unwrap();
        assert_eq!(writer.out.buffer(), b"abcdefg");
        let body = vec![b'x'; 2 * LIMIT];
        let mut received = vec![0; body.len() + 10];
        tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(
                async {
                    writer.flush().await.unwrap();
                    writer.write_all(b"hdr").await.unwrap();
                    writer.write_all(&body).await.unwrap();
                    assert!(writer.out.buffer().is_empty());
                },
                async {
                    client.read_exact(&mut received).await.unwrap();
                },
            );
        })
        .await
        .unwrap();
        assert_eq!(&received[..10], b"abcdefghdr");
        assert_eq!(&received[10..], body.as_slice());
    }
}
