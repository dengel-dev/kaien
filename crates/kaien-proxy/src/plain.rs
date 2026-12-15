//! Unbuffered TCP transport for the relay's resolved, plaintext origin.
//! Pingora still owns HTTP framing, keepalive and the response read buffer.
use async_trait::async_trait;
use pingora_core::{
    protocols::{
        raw_connect::ProxyDigest, GetProxyDigest, GetSocketDigest, GetTimingDigest, Peek, Shutdown,
        SocketDigest, Ssl, Stream, TimingDigest, UniqueID, UniqueIDType,
    },
    Error, ErrorType, Result,
};
use std::io::{self, IoSlice};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;

#[derive(Debug)]
struct Plain(TcpStream);

pub(super) async fn connect(addr: SocketAddr) -> Result<Stream> {
    let socket = TcpStream::connect(addr).await.map_err(|e| {
        let kind = match e.kind() {
            io::ErrorKind::ConnectionRefused => ErrorType::ConnectRefused,
            io::ErrorKind::TimedOut => ErrorType::ConnectTimedout,
            _ => ErrorType::ConnectError,
        };
        Error::because(kind, "connecting to plaintext origin", e)
    })?;
    socket.set_nodelay(true).map_err(|e| {
        Error::because(
            ErrorType::ConnectError,
            "setting TCP_NODELAY on plaintext origin",
            e,
        )
    })?;
    Ok(Box::new(Plain(socket)))
}

impl AsyncRead for Plain {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl AsyncWrite for Plain {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.0.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

#[async_trait]
impl Shutdown for Plain {
    async fn shutdown(&mut self) {
        if let Err(e) = self.0.shutdown().await {
            tracing::debug!("shutting down plaintext origin: {e}");
        }
    }
}

impl UniqueID for Plain {
    #[cfg(unix)]
    fn id(&self) -> UniqueIDType {
        use std::os::fd::AsRawFd;
        self.0.as_raw_fd()
    }

    #[cfg(windows)]
    fn id(&self) -> UniqueIDType {
        use std::os::windows::io::AsRawSocket;
        self.0.as_raw_socket() as usize
    }
}

// No TLS or proxy protocol. Idle validation reads directly and rejects
// unexpected bytes, so this transport does not support peek and rewind.
impl Ssl for Plain {}
impl Peek for Plain {}

// The relay tracks peer identity in its pool key and header latency in
// Kaien metrics. Its HTTP/1 client does not consult connection digests.
// Returning an empty Vec avoids a second allocation on every checkout.
impl GetTimingDigest for Plain {
    fn get_timing_digest(&self) -> Vec<Option<TimingDigest>> {
        Vec::new()
    }
}

impl GetProxyDigest for Plain {
    fn get_proxy_digest(&self) -> Option<Arc<ProxyDigest>> {
        None
    }
}

impl GetSocketDigest for Plain {
    fn get_socket_digest(&self) -> Option<Arc<SocketDigest>> {
        None
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn direct_socket_keeps_identity_and_half_close() {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut stream = connect(listener.local_addr().unwrap()).await.unwrap();
            let (mut peer, _) = listener.accept().await.unwrap();
            let tcp = &stream.as_ref().as_any().downcast_ref::<Plain>().unwrap().0;
            assert_eq!(stream.id(), tcp.as_raw_fd());
            assert!(tcp.nodelay().unwrap());
            assert_eq!(stream.is_write_vectored(), tcp.is_write_vectored());
            stream.write_all(b"request").await.unwrap();
            stream.flush().await.unwrap();
            Shutdown::shutdown(stream.as_mut()).await;
            let mut sent = Vec::new();
            peer.read_to_end(&mut sent).await.unwrap();
            assert_eq!(sent, b"request");
            peer.write_all(b"response").await.unwrap();
            let mut reply = [0; 8];
            stream.read_exact(&mut reply).await.unwrap();
            assert_eq!(&reply, b"response");
        })
        .await
        .unwrap();
    }
}
