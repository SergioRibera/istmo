//! Flows handed to Rust over a Unix socket pair.
//!
//! For each flow the provider receives, [`FlowBridge`] creates a
//! `UnixStream` pair, keeps one end in a [`Flow`] for the app's
//! [`FlowHandler`] and gives the other to the native side, which pumps
//! the `NEAppProxyFlow` through it. Both directions carry frames:
//!
//! ```text
//! frame = u32 big-endian body length, body
//! TCP body = bytes of the stream; an empty body ends this direction
//! UDP body = u8 host length, host (UTF-8), u16 big-endian port, payload
//! ```
//!
//! Closing the Rust end (dropping the flow) closes the native flow.

use std::future::Future;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, BorrowedFd, IntoRawFd, OwnedFd};
use std::os::unix::net::UnixStream;

use crate::StopReason;
use crate::flow_proxy::{
    FlowEndpoint, FlowInfo, FlowTransport, ProxyError, ProxyHandler, ProxyKind,
};

/// Largest frame body accepted from the native side. TCP chunks and UDP
/// datagrams are far smaller; a larger length means a corrupt stream.
const MAX_FRAME: usize = 1 << 20;

/// Largest TCP chunk written in one frame.
const MAX_CHUNK: usize = 64 * 1024;

/// Reads frames from one end of the pair.
#[derive(Debug)]
struct FrameReader(UnixStream);

impl FrameReader {
    /// The next frame body; `None` once the native side closed its end.
    fn next(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut header = [0u8; 4];
        match self.0.read_exact(&mut header) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(err) => return Err(err),
        }
        let len = usize::try_from(u32::from_be_bytes(header)).unwrap_or(usize::MAX);
        if len > MAX_FRAME {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("flow frame of {len} bytes exceeds {MAX_FRAME}"),
            ));
        }
        let mut body = vec![0; len];
        self.0.read_exact(&mut body)?;
        Ok(Some(body))
    }
}

/// Writes frames to one end of the pair.
#[derive(Debug)]
struct FrameWriter(UnixStream);

impl FrameWriter {
    fn send(&mut self, body: &[u8]) -> io::Result<()> {
        let len = u32::try_from(body.len()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "flow frame larger than 4 GiB")
        })?;
        self.0.write_all(&len.to_be_bytes())?;
        self.0.write_all(body)
    }
}

/// Byte stream side of a TCP flow: `Read` yields what the app sent.
#[derive(Debug)]
pub struct TcpFlowReader {
    frames: FrameReader,
    pending: Vec<u8>,
    offset: usize,
    eof: bool,
}

impl Read for TcpFlowReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.offset == self.pending.len() {
            if self.eof {
                return Ok(0);
            }
            match self.frames.next()? {
                Some(body) if !body.is_empty() => {
                    self.pending = body;
                    self.offset = 0;
                }
                // An empty body (the app closed its write side) or the
                // native end gone: end of stream.
                Some(_) | None => self.eof = true,
            }
        }
        let available = &self.pending[self.offset..];
        let n = available.len().min(buf.len());
        buf[..n].copy_from_slice(&available[..n]);
        self.offset += n;
        Ok(n)
    }
}

/// Byte stream side of a TCP flow: `Write` sends to the app.
#[derive(Debug)]
pub struct TcpFlowWriter {
    frames: FrameWriter,
    shut: bool,
}

impl TcpFlowWriter {
    /// End this direction (`closeWriteWithError(nil)` on the flow); the
    /// app reads end of stream. Further writes fail.
    ///
    /// # Errors
    /// The native side is gone.
    pub fn shutdown(&mut self) -> io::Result<()> {
        if !self.shut {
            self.shut = true;
            self.frames.send(&[])?;
        }
        Ok(())
    }
}

impl Write for TcpFlowWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.shut {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "flow write side shut down",
            ));
        }
        if buf.is_empty() {
            return Ok(0);
        }
        let n = buf.len().min(MAX_CHUNK);
        self.frames.send(&buf[..n])?;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.frames.0.flush()
    }
}

/// A TCP flow: a byte stream to the app that opened it, toward
/// [`FlowInfo::remote`]. Read and write it directly, or
/// [`split`](Self::split) it for one thread per direction.
#[derive(Debug)]
pub struct TcpFlow {
    info: FlowInfo,
    reader: TcpFlowReader,
    writer: TcpFlowWriter,
}

impl TcpFlow {
    #[must_use]
    pub const fn info(&self) -> &FlowInfo {
        &self.info
    }

    /// End the write direction; see [`TcpFlowWriter::shutdown`].
    ///
    /// # Errors
    /// The native side is gone.
    pub fn shutdown(&mut self) -> io::Result<()> {
        self.writer.shutdown()
    }

    /// The two directions, for two threads.
    #[must_use]
    pub fn split(self) -> (FlowInfo, TcpFlowReader, TcpFlowWriter) {
        (self.info, self.reader, self.writer)
    }
}

impl Read for TcpFlow {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.reader.read(buf)
    }
}

impl Write for TcpFlow {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.writer.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

/// One UDP datagram and the far end it came from or goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Datagram {
    pub endpoint: FlowEndpoint,
    pub payload: Vec<u8>,
}

impl Datagram {
    fn encode(&self) -> io::Result<Vec<u8>> {
        let host = self.endpoint.host.as_bytes();
        let host_len = u8::try_from(host.len()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "endpoint host longer than 255 bytes",
            )
        })?;
        let mut body = Vec::with_capacity(3 + host.len() + self.payload.len());
        body.push(host_len);
        body.extend_from_slice(host);
        body.extend_from_slice(&self.endpoint.port.to_be_bytes());
        body.extend_from_slice(&self.payload);
        Ok(body)
    }

    fn decode(body: &[u8]) -> io::Result<Self> {
        let invalid = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what.to_owned());
        let (&host_len, rest) = body
            .split_first()
            .ok_or_else(|| invalid("empty datagram frame"))?;
        let host_len = usize::from(host_len);
        let host = rest
            .get(..host_len)
            .ok_or_else(|| invalid("truncated datagram host"))?;
        let port = rest
            .get(host_len..host_len + 2)
            .ok_or_else(|| invalid("truncated datagram port"))?;
        let host = std::str::from_utf8(host).map_err(|_| invalid("datagram host is not UTF-8"))?;
        Ok(Self {
            endpoint: FlowEndpoint::new(host, u16::from_be_bytes([port[0], port[1]])),
            payload: rest[host_len + 2..].to_vec(),
        })
    }
}

/// Receiving side of a UDP flow.
#[derive(Debug)]
pub struct UdpFlowReceiver(FrameReader);

impl UdpFlowReceiver {
    /// The next datagram the app sent, with its destination; `None` once
    /// the flow closed.
    ///
    /// # Errors
    /// The socket failed or the native side sent a malformed frame.
    pub fn recv(&mut self) -> io::Result<Option<Datagram>> {
        match self.0.next()? {
            Some(body) if !body.is_empty() => Datagram::decode(&body).map(Some),
            Some(_) | None => Ok(None),
        }
    }
}

/// Sending side of a UDP flow.
#[derive(Debug)]
pub struct UdpFlowSender(FrameWriter);

impl UdpFlowSender {
    /// Deliver `datagram` to the app, as coming from `datagram.endpoint`.
    ///
    /// # Errors
    /// The native side is gone, or the host is longer than 255 bytes.
    pub fn send(&mut self, datagram: &Datagram) -> io::Result<()> {
        self.0.send(&datagram.encode()?)
    }
}

/// A UDP flow: datagrams of the app that opened it, each with its far end.
#[derive(Debug)]
pub struct UdpFlow {
    info: FlowInfo,
    receiver: UdpFlowReceiver,
    sender: UdpFlowSender,
}

impl UdpFlow {
    #[must_use]
    pub const fn info(&self) -> &FlowInfo {
        &self.info
    }

    /// See [`UdpFlowReceiver::recv`].
    ///
    /// # Errors
    /// The socket failed or the native side sent a malformed frame.
    pub fn recv(&mut self) -> io::Result<Option<Datagram>> {
        self.receiver.recv()
    }

    /// See [`UdpFlowSender::send`].
    ///
    /// # Errors
    /// The native side is gone, or the host is longer than 255 bytes.
    pub fn send(&mut self, datagram: &Datagram) -> io::Result<()> {
        self.sender.send(datagram)
    }

    /// The two directions, for two threads.
    #[must_use]
    pub fn split(self) -> (FlowInfo, UdpFlowReceiver, UdpFlowSender) {
        (self.info, self.receiver, self.sender)
    }
}

/// A flow the provider handed over. Dropping it closes the flow.
#[derive(Debug)]
pub enum Flow {
    Tcp(TcpFlow),
    Udp(UdpFlow),
}

impl Flow {
    /// Wrap `stream` (the Rust end of the pair) for a flow described by
    /// `info`.
    ///
    /// # Errors
    /// The socket could not be duplicated for the second direction.
    pub fn new(info: FlowInfo, stream: UnixStream) -> io::Result<Self> {
        let write = stream.try_clone()?;
        let reader = FrameReader(stream);
        let writer = FrameWriter(write);
        Ok(match info.transport {
            FlowTransport::Tcp => Self::Tcp(TcpFlow {
                info,
                reader: TcpFlowReader {
                    frames: reader,
                    pending: Vec::new(),
                    offset: 0,
                    eof: false,
                },
                writer: TcpFlowWriter {
                    frames: writer,
                    shut: false,
                },
            }),
            FlowTransport::Udp => Self::Udp(UdpFlow {
                info,
                receiver: UdpFlowReceiver(reader),
                sender: UdpFlowSender(writer),
            }),
        })
    }

    #[must_use]
    pub const fn info(&self) -> &FlowInfo {
        match self {
            Self::Tcp(flow) => &flow.info,
            Self::Udp(flow) => &flow.info,
        }
    }
}

impl AsFd for TcpFlow {
    /// The socket under the flow, to register with a poller. Read and
    /// write through the flow, never the socket: it carries frames.
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.reader.frames.0.as_fd()
    }
}

impl AsFd for UdpFlow {
    /// The socket under the flow, to register with a poller. Read and
    /// write through the flow, never the socket: it carries frames.
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.receiver.0.0.as_fd()
    }
}

/// What the app implements in the provider extension: start, stop and
/// every new flow. Register it through [`FlowBridge`]:
///
/// ```ignore
/// istmo::runtime!(
///     plugins: [istmo_vpn::flow_proxy::ProxyProviderClient],
///     hosts: [istmo_vpn::flow_proxy::ProxyHandler => istmo_vpn::flow_proxy::FlowBridge::new(MyProxy)],
/// );
/// ```
pub trait FlowHandler: Send + Sync + 'static {
    /// The system starts the provider. `options` are the
    /// `istmo.options` bytes of the provider configuration
    /// ([`DnsProxyProfile::options`](crate::flow_proxy::DnsProxyProfile::options), or
    /// the MDM payload's vendor configuration for an app proxy).
    fn start(
        &self,
        kind: ProxyKind,
        options: Vec<u8>,
    ) -> impl Future<Output = Result<(), ProxyError>> + Send;

    /// The provider is stopping; drop every flow.
    fn stop(&self, kind: ProxyKind, reason: StopReason) -> impl Future<Output = ()> + Send;

    /// A new flow. Take it and return at once (hand it to a thread or a
    /// task); an error closes it.
    ///
    /// # Errors
    /// The flow is refused.
    fn flow(&self, flow: Flow) -> Result<(), ProxyError>;
}

/// Adapts a [`FlowHandler`] to the [`ProxyHandler`] contract the native
/// provider calls: creates the socket pair of each flow.
#[derive(Debug, Default)]
pub struct FlowBridge<H>(H);

impl<H: FlowHandler> FlowBridge<H> {
    pub const fn new(handler: H) -> Self {
        Self(handler)
    }

    #[must_use]
    pub const fn handler(&self) -> &H {
        &self.0
    }
}

impl<H: FlowHandler> ProxyHandler for FlowBridge<H> {
    async fn start(&self, kind: ProxyKind, options: Vec<u8>) -> Result<(), ProxyError> {
        self.0.start(kind, options).await
    }

    async fn stop(&self, kind: ProxyKind, reason: StopReason) {
        self.0.stop(kind, reason).await;
    }

    async fn open_flow(&self, flow: FlowInfo) -> Result<i32, ProxyError> {
        let (rust, native) = UnixStream::pair()
            .map_err(|err| ProxyError::Platform(format!("flow socket pair: {err}")))?;
        let flow = Flow::new(flow, rust)
            .map_err(|err| ProxyError::Platform(format!("flow socket: {err}")))?;
        self.0.flow(flow)?;
        // The native side adopts the descriptor and closes it.
        Ok(OwnedFd::from(native).into_raw_fd())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(transport: FlowTransport) -> FlowInfo {
        FlowInfo {
            kind: ProxyKind::App,
            transport,
            remote: Some(FlowEndpoint::new("example.com", 443)),
            remote_hostname: None,
            source_app: None,
        }
    }

    /// The native side of the pair, framing by hand as the Swift pump does.
    fn frame(body: &[u8]) -> Vec<u8> {
        let mut out = u32::try_from(body.len()).unwrap().to_be_bytes().to_vec();
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn tcp_reads_frames_as_a_stream_and_writes_chunks() {
        let (rust, mut native) = UnixStream::pair().unwrap();
        let Flow::Tcp(mut flow) = Flow::new(info(FlowTransport::Tcp), rust).unwrap() else {
            panic!("tcp flow");
        };
        native.write_all(&frame(b"hel")).unwrap();
        native.write_all(&frame(b"lo")).unwrap();
        native.write_all(&frame(b"")).unwrap();
        let mut got = String::new();
        flow.read_to_string(&mut got).unwrap();
        assert_eq!(got, "hello");

        flow.write_all(b"pong").unwrap();
        flow.shutdown().unwrap();
        assert!(flow.write(b"late").is_err());
        drop(flow);
        let mut raw = Vec::new();
        native.read_to_end(&mut raw).unwrap();
        assert_eq!(raw, [frame(b"pong"), frame(b"")].concat());
    }

    #[test]
    fn udp_datagrams_carry_their_endpoint() {
        let (rust, mut native) = UnixStream::pair().unwrap();
        let Flow::Udp(mut flow) = Flow::new(info(FlowTransport::Udp), rust).unwrap() else {
            panic!("udp flow");
        };
        let query = Datagram {
            endpoint: FlowEndpoint::new("2001:db8::53", 53),
            payload: vec![1, 2, 3],
        };
        native.write_all(&frame(&query.encode().unwrap())).unwrap();
        assert_eq!(flow.recv().unwrap(), Some(query.clone()));

        flow.send(&query).unwrap();
        let mut header = [0; 4];
        native.read_exact(&mut header).unwrap();
        let mut body = vec![0; u32::from_be_bytes(header) as usize];
        native.read_exact(&mut body).unwrap();
        assert_eq!(Datagram::decode(&body).unwrap(), query);

        drop(native);
        assert_eq!(flow.recv().unwrap(), None);
    }

    #[test]
    fn rejects_oversized_and_malformed_frames() {
        let (rust, mut native) = UnixStream::pair().unwrap();
        let Flow::Udp(mut flow) = Flow::new(info(FlowTransport::Udp), rust).unwrap() else {
            panic!("udp flow");
        };
        native.write_all(&frame(&[9, b'a'])).unwrap();
        assert_eq!(flow.recv().unwrap_err().kind(), io::ErrorKind::InvalidData);
        native
            .write_all(&u32::try_from(MAX_FRAME + 1).unwrap().to_be_bytes())
            .unwrap();
        assert_eq!(flow.recv().unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn endpoints_display_like_socket_addresses() {
        assert_eq!(FlowEndpoint::new("::1", 53).to_string(), "[::1]:53");
        assert_eq!(
            FlowEndpoint::new("example.com", 443).to_string(),
            "example.com:443"
        );
    }
}
