//! Observe only message starts on a reusable, client-side WebSocket.
//! Tungstenite still owns validation, framing, fragmentation and delivery.
//! A message may span many frames and control frames may interleave. The
//! counter stays outstanding from the first opcode until application dequeue.
use super::*;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context as TaskContext, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_rustls::{
    rustls::{pki_types::ServerName, ClientConfig, RootCertStore},
    TlsConnector,
};

#[derive(Default, Clone)]
pub(crate) struct Boundary(Arc<AtomicUsize>);
impl Boundary {
    pub(crate) fn clear(&self) -> bool {
        self.0.load(Ordering::Acquire) == 0
    }
    pub(crate) fn consumed(&self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Default)]
struct Observer {
    boundary: Boundary,
    upgrade: usize,
    header: [u8; 10],
    filled: usize,
    remaining: u64,
}
impl Observer {
    fn observe(&mut self, mut data: &[u8]) {
        // No extensions are negotiated. Only unmasked server frames are
        // valid. An impossible opcode or mask makes reuse unsafe permanently.
        while let Some((&b, tail)) = data.split_first() {
            if self.upgrade < 4 {
                self.upgrade = if b == b"\r\n\r\n"[self.upgrade] {
                    self.upgrade + 1
                } else {
                    usize::from(b == b'\r')
                };
                data = tail;
                continue;
            }
            if self.remaining > 0 {
                let take = self.remaining.min(data.len() as u64);
                self.remaining -= take;
                data = &data[take as usize..];
                continue;
            }
            if self.filled == 0 && (!matches!(b & 15, 0 | 9 | 10) || b & 0x70 != 0)
                || self.filled == 1 && b & 128 != 0
            {
                self.boundary.0.fetch_add(1, Ordering::Release);
            }
            self.header[self.filled] = b;
            self.filled += 1;
            data = tail;
            if self.filled < 2 {
                continue;
            }
            let len = self.header[1] & 127;
            self.remaining = match (len, self.filled) {
                (126, 4) => u16::from_be_bytes(self.header[2..4].try_into().unwrap()) as u64,
                (127, 10) => u64::from_be_bytes(self.header[2..].try_into().unwrap()),
                (126 | 127, _) => continue,
                _ => len as u64,
            };
            self.filled = 0;
        }
    }
}

pub(crate) struct Observed {
    socket: MaybeTlsStream<TcpStream>,
    reader: Observer,
}
impl AsyncRead for Observed {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        let start = buf.filled().len();
        let result = Pin::new(&mut this.socket).poll_read(cx, buf);
        this.reader.observe(&buf.filled()[start..]);
        result
    }
}
impl AsyncWrite for Observed {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.socket).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.socket).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.socket).poll_shutdown(cx)
    }
}

/// Place the observer above TLS and below the WebSocket codec. Match
/// tokio-tungstenite's webpki roots, SNI, HTTP CONNECT and no-client-cert policy.
pub(crate) async fn connect(
    request: Request,
    boundary: Boundary,
) -> Result<(WebSocketStream<Observed>, Response), TungsteniteError> {
    let url = Url::parse(&request.uri().to_string())
        .map_err(|_| TungsteniteError::Url(UrlError::UnsupportedUrlScheme))?;
    let host = url
        .host_str()
        .ok_or(TungsteniteError::Url(UrlError::NoHostName))?
        .trim_matches(['[', ']']);
    let port = url
        .port_or_known_default()
        .ok_or(TungsteniteError::Url(UrlError::UnsupportedUrlScheme))?;
    let tcp = match outbound_proxy_config().map_err(invalid_proxy_websocket_error)? {
        Some(proxy) => websocket_proxy_tcp(&request, &proxy).await?,
        None => TcpStream::connect((host, port)).await?,
    };
    let socket = match url.scheme() {
        "ws" => MaybeTlsStream::Plain(tcp),
        "wss" => {
            let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            let config = ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth();
            let server = ServerName::try_from(host.to_owned())
                .map_err(|_| TungsteniteError::Url(UrlError::NoHostName))?;
            MaybeTlsStream::Rustls(
                TlsConnector::from(Arc::new(config))
                    .connect(server, tcp)
                    .await?,
            )
        }
        _ => return Err(TungsteniteError::Url(UrlError::UnsupportedUrlScheme)),
    };
    let socket = Observed {
        socket,
        reader: Observer {
            boundary,
            ..Default::default()
        },
    };
    tokio_tungstenite::client_async(request, socket).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn websocket_boundary_tracks_interleaved_and_coalesced_late_fragments() {
        let mut reader = Observer::default();
        reader.observe(b"HTTP/1.1 101 Switching Protocols\r\n\r");
        reader.observe(b"\n\x81\x02ok\x01");
        reader.boundary.consumed();
        assert!(!reader.boundary.clear());
        reader.observe(b"\x03old\x89\x00\x80\x02!!");
        assert!(!reader.boundary.clear());
        reader.boundary.consumed();
        assert!(reader.boundary.clear());
        for byte in [0x82, 126, 0, 128] {
            reader.observe(&[byte]);
        }
        reader.observe(&[1; 128]);
        reader.observe(&[0x8a, 1, 0xff]);
        reader.boundary.consumed();
        assert!(reader.boundary.clear());
    }
}
