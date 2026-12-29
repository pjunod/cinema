//! Connections to other Cinemas, direct or through the Tailscale node this
//! process runs itself.
use std::{
    io::{Error, ErrorKind, Result},
    pin::Pin,
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

/// The control socket of this process's own Tailscale node, and the process
/// that must answer on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeSocket {
    pub path: std::path::PathBuf,
    pub pid: u32,
}

/// One connected peer.
#[derive(Debug)]
pub enum PeerStream {
    Tcp(TcpStream),
    /// A connection the own node made, carried over its control socket.
    #[cfg(unix)]
    Node(tokio::net::UnixStream),
}
impl PeerStream {
    pub(crate) fn set_nodelay(&self) -> Result<()> {
        match self {
            Self::Tcp(stream) => stream.set_nodelay(true),
            #[cfg(unix)]
            Self::Node(_) => Ok(()),
        }
    }
}
impl From<TcpStream> for PeerStream {
    fn from(stream: TcpStream) -> Self {
        Self::Tcp(stream)
    }
}
macro_rules! forward {
    ($self:ident, $stream:ident => $call:expr) => {
        match $self.get_mut() {
            PeerStream::Tcp(inner) => {
                let $stream = Pin::new(inner);
                $call
            }
            #[cfg(unix)]
            PeerStream::Node(inner) => {
                let $stream = Pin::new(inner);
                $call
            }
        }
    };
}
impl AsyncRead for PeerStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<Result<()>> {
        forward!(self, stream => stream.poll_read(cx, buffer))
    }
}
impl AsyncWrite for PeerStream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<Result<usize>> {
        forward!(self, stream => stream.poll_write(cx, bytes))
    }
    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffers: &[std::io::IoSlice<'_>],
    ) -> Poll<Result<usize>> {
        forward!(self, stream => stream.poll_write_vectored(cx, buffers))
    }
    fn is_write_vectored(&self) -> bool {
        match self {
            Self::Tcp(stream) => stream.is_write_vectored(),
            #[cfg(unix)]
            Self::Node(stream) => stream.is_write_vectored(),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        forward!(self, stream => stream.poll_flush(cx))
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        forward!(self, stream => stream.poll_shutdown(cx))
    }
}

/// Nothing on the node's socket can carry sharing: it is absent, another
/// process answers, or it stopped mid-request. Reported as no private source,
/// so a stopped node can never be mistaken for an unreachable peer.
fn closed() -> Error {
    Error::from(ErrorKind::AddrNotAvailable)
}
/// The node's control socket. It lies in a directory only Cinema's user can
/// enter, and the process that answers must be this process's own child.
#[cfg(unix)]
async fn control(node: &NodeSocket) -> Result<tokio::net::UnixStream> {
    let stream = tokio::net::UnixStream::connect(&node.path)
        .await
        .map_err(|_| closed())?;
    let peer = stream.peer_cred().ok().and_then(|peer| peer.pid());
    if peer.and_then(|pid| u32::try_from(pid).ok()) != Some(node.pid) {
        return Err(closed());
    }
    Ok(stream)
}
/// Send one request and read the response head, byte by byte: what follows it
/// may already belong to a peer. Returns the status and the lowercase head.
#[cfg(unix)]
async fn exchange(stream: &mut tokio::net::UnixStream, request: &str) -> Result<(u16, String)> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    const HEAD: usize = 4096;
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|_| closed())?;
    let mut head = Vec::with_capacity(128);
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() == HEAD {
            return Err(closed());
        }
        head.push(stream.read_u8().await.map_err(|_| closed())?);
    }
    let head = String::from_utf8_lossy(&head).to_ascii_lowercase();
    let status = head
        .split_ascii_whitespace()
        .nth(1)
        .and_then(|status| status.parse().ok())
        .ok_or_else(closed)?;
    Ok((status, head))
}
/// One GET on the control socket. HTTP/1.0, so the body is plain bytes until
/// the node closes.
#[cfg(unix)]
async fn ask(node: &NodeSocket, path: &str) -> Result<(u16, Vec<u8>)> {
    use tokio::io::AsyncReadExt;
    const BODY: u64 = 16 * 1024 * 1024;
    let mut stream = control(node).await?;
    let request = format!("GET {path} HTTP/1.0\r\nHost: local-tailscaled.sock\r\n\r\n");
    let (status, _) = exchange(&mut stream, &request).await?;
    let mut body = Vec::new();
    stream
        .take(BODY)
        .read_to_end(&mut body)
        .await
        .map_err(|_| closed())?;
    Ok((status, body))
}

/// Ask the own node to connect to `target` and hand over that connection.
///
/// The node opens no proxy port: any program could use one. This is the same
/// request `tailscale nc` makes on the control socket.
///
/// The node dials an address that is no device of its tailnet through the
/// host's ordinary network, so it is first asked whether it knows the device.
#[cfg(unix)]
pub(crate) async fn through_node(
    node: &NodeSocket,
    target: std::net::SocketAddr,
) -> Result<PeerStream> {
    use tokio::io::AsyncReadExt;
    match ask(node, &format!("/localapi/v0/whois?addr={}", target.ip())).await? {
        (200, _) => {}
        (404, _) => return Err(Error::from(ErrorKind::HostUnreachable)),
        _ => return Err(closed()),
    }
    let mut stream = control(node).await?;
    let request = format!(
        "POST /localapi/v0/dial HTTP/1.1\r\nHost: local-tailscaled.sock\r\nUpgrade: ts-dial\r\nConnection: upgrade\r\nDial-Host: {}\r\nDial-Port: {}\r\nContent-Length: 0\r\n\r\n",
        target.ip(),
        target.port()
    );
    let (status, head) = exchange(&mut stream, &request).await?;
    match status {
        101 => return Ok(PeerStream::Node(stream)),
        502 => {}
        _ => return Err(closed()),
    }
    // The node tried and failed; only its text says why.
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0; length.min(512)];
    if stream.read_exact(&mut body).await.is_err() {
        body.clear();
    }
    let text = String::from_utf8_lossy(&body).to_ascii_lowercase();
    let says = |words: &[&str]| words.iter().any(|word| text.contains(word));
    Err(Error::from(if says(&["refused"]) {
        ErrorKind::ConnectionRefused
    } else if says(&["timeout", "timed out", "deadline exceeded"]) {
        ErrorKind::TimedOut
    } else if says(&["no route", "unreachable"]) {
        ErrorKind::HostUnreachable
    } else {
        ErrorKind::Other
    }))
}
/// The addresses of the device the own node knows as `name`. No DNS is asked:
/// the node would send the question over the host's network.
#[cfg(unix)]
pub(crate) async fn addresses(node: &NodeSocket, name: &str) -> Result<Vec<std::net::IpAddr>> {
    let (200, body) = ask(node, "/localapi/v0/status").await? else {
        return Err(closed());
    };
    let status: serde_json::Value = serde_json::from_slice(&body).map_err(|_| closed())?;
    let name = name.trim_end_matches('.');
    Ok(status["Peer"]
        .as_object()
        .into_iter()
        .flat_map(|peers| peers.values())
        .find(|peer| {
            peer["DNSName"]
                .as_str()
                .is_some_and(|known| known.trim_end_matches('.').eq_ignore_ascii_case(name))
        })
        .and_then(|peer| peer["TailscaleIPs"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|ip| ip.as_str()?.parse().ok())
        .collect())
}
#[cfg(not(unix))]
pub(crate) async fn through_node(
    _node: &NodeSocket,
    _target: std::net::SocketAddr,
) -> Result<PeerStream> {
    // Cinema runs its own node only on Linux and macOS.
    Err(closed())
}
#[cfg(not(unix))]
pub(crate) async fn addresses(_node: &NodeSocket, _name: &str) -> Result<Vec<std::net::IpAddr>> {
    Err(closed())
}
