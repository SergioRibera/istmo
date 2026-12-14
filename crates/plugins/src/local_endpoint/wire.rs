//! Frames and deadline-bounded connections shared by both ends and both
//! platforms.
//!
//! A frame is a 4-byte magic naming its kind, the protocol version byte
//! and the body length (`u32`, little endian), then the body. Version 1
//! request/reply frames (`ISTL`) are unchanged from the first protocol;
//! the other kinds are refused by peers that predate them.

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use super::EndpointError;

pub(super) const PROTOCOL_VERSION: u8 = 1;
pub(super) const HEADER_LEN: usize = 4 + 1 + 4;

/// Initial body buffer: a length announced in the header is only
/// allocated as its bytes arrive.
const INITIAL_BODY: usize = 64 * 1024;

/// What a frame carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// A request (to the server) or its reply (to the client); also the
    /// server's acceptance of a subscription, carrying its snapshot.
    Message,
    /// Client → server: subscribe to events; the body names what to.
    Subscribe,
    /// Server → subscriber: one event.
    Event,
    /// Server → client: the server is at capacity, retry later. Empty.
    Busy,
}

impl Kind {
    const fn magic(self) -> [u8; 4] {
        match self {
            Self::Message => *b"ISTL",
            Self::Subscribe => *b"ISTS",
            Self::Event => *b"ISTE",
            Self::Busy => *b"ISTB",
        }
    }

    fn from_magic(magic: [u8; 4]) -> Option<Self> {
        [Self::Message, Self::Subscribe, Self::Event, Self::Busy]
            .into_iter()
            .find(|kind| kind.magic() == magic)
    }
}

/// A whole `Busy` frame, small enough to be written to a fresh socket
/// without blocking.
pub(super) const BUSY_FRAME: [u8; HEADER_LEN] = {
    let magic = Kind::Busy.magic();
    [
        magic[0],
        magic[1],
        magic[2],
        magic[3],
        PROTOCOL_VERSION,
        0,
        0,
        0,
        0,
    ]
};

pub(super) fn check_len(len: usize, max: u32) -> Result<u32, EndpointError> {
    u32::try_from(len)
        .ok()
        .filter(|&fits| fits <= max)
        .ok_or(EndpointError::TooLarge { len, max })
}

/// The bytes of one frame.
pub(super) fn encode(kind: Kind, body: &[u8], max: u32) -> Result<Vec<u8>, EndpointError> {
    let len = check_len(body.len(), max)?;
    let mut frame = Vec::with_capacity(HEADER_LEN + body.len());
    frame.extend_from_slice(&kind.magic());
    frame.push(PROTOCOL_VERSION);
    frame.extend_from_slice(&len.to_le_bytes());
    frame.extend_from_slice(body);
    Ok(frame)
}

/// Whether a write failed because the peer closed the connection.
pub(super) fn hung_up(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::NotConnected
    )
}

/// Write one frame.
pub(super) fn write_frame(
    stream: &mut impl Write,
    kind: Kind,
    body: &[u8],
    max: u32,
) -> Result<(), EndpointError> {
    let frame = encode(kind, body, max)?;
    stream
        .write_all(&frame)
        .and_then(|()| stream.flush())
        .map_err(EndpointError::read("sending a message"))
}

/// A frame header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Header {
    pub(super) kind: Kind,
    pub(super) len: u32,
}

/// Read a frame header. A length over `max` is refused before anything
/// is allocated for it.
pub(super) fn read_header(stream: &mut impl Read, max: u32) -> Result<Header, EndpointError> {
    let mut header = [0_u8; HEADER_LEN];
    stream
        .read_exact(&mut header)
        .map_err(EndpointError::read("reading a message"))?;
    let [m0, m1, m2, m3, version, l0, l1, l2, l3] = header;
    let kind = Kind::from_magic([m0, m1, m2, m3]).ok_or(EndpointError::Protocol("bad magic"))?;
    if version != PROTOCOL_VERSION {
        return Err(EndpointError::Protocol("unsupported protocol version"));
    }
    let len = u32::from_le_bytes([l0, l1, l2, l3]);
    if len > max {
        return Err(EndpointError::TooLarge {
            len: len as usize,
            max,
        });
    }
    Ok(Header { kind, len })
}

/// Read the `len`-byte body that follows a header.
pub(super) fn read_body(stream: &mut impl Read, len: u32) -> Result<Vec<u8>, EndpointError> {
    let len = len as usize;
    let mut body = Vec::with_capacity(len.min(INITIAL_BODY));
    let read = stream
        .take(len as u64)
        .read_to_end(&mut body)
        .map_err(EndpointError::read("reading a message"))?;
    if read == len {
        Ok(body)
    } else {
        // The stream ended early.
        Err(EndpointError::NoReply)
    }
}

/// Read one frame.
pub(super) fn read_frame(
    stream: &mut impl Read,
    max: u32,
) -> Result<(Kind, Vec<u8>), EndpointError> {
    let header = read_header(stream, max)?;
    Ok((header.kind, read_body(stream, header.len)?))
}

/// What waiting on a connection found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Readiness {
    /// Bytes are waiting to be read.
    Readable,
    /// The peer closed its end (or the connection failed).
    Closed,
    /// Nothing happened within the wait.
    Idle,
}

/// One end of a connection whose every operation is bounded in time, so
/// no peer can park a thread of the other end.
pub(super) trait Connection: Send + 'static {
    /// Read at most `buf.len()` bytes, giving up at `deadline` with
    /// [`io::ErrorKind::TimedOut`]. `Ok(0)` is the end of the stream.
    fn read_until(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<usize>;

    /// Write some of `buf`, giving up at `deadline` with
    /// [`io::ErrorKind::TimedOut`].
    fn write_until(&mut self, buf: &[u8], deadline: Instant) -> io::Result<usize>;

    /// Wait up to `wait` for bytes or a hang-up. A zero wait only looks.
    fn readiness(&mut self, wait: Duration) -> io::Result<Readiness>;

    /// After the last reply: give the peer until `deadline` to read it
    /// before the connection is closed (Windows discards unread pipe
    /// data on close; sockets keep it).
    fn finish(&mut self, deadline: Instant) {
        let _ = deadline;
    }
}

/// Time left until `deadline`, or a [`io::ErrorKind::TimedOut`] error.
pub(super) fn remaining(deadline: Instant) -> io::Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err(io::Error::new(io::ErrorKind::TimedOut, "deadline"))
    } else {
        Ok(left)
    }
}

/// A [`Connection`] seen as `Read + Write` with one deadline for every
/// call, so a peer moving a byte at a time cannot stretch an exchange
/// past it.
pub(super) struct Timed<'a, C: ?Sized> {
    conn: &'a mut C,
    deadline: Instant,
}

/// The instant `budget` from now; a budget too large to add means "no
/// practical limit".
pub(super) fn deadline_after(budget: Duration) -> Instant {
    let now = Instant::now();
    now.checked_add(budget)
        .or_else(|| now.checked_add(Duration::from_secs(86_400 * 365)))
        .unwrap_or(now)
}

impl<'a, C: Connection + ?Sized> Timed<'a, C> {
    /// `conn` with a deadline `budget` from now.
    pub(super) fn within(conn: &'a mut C, budget: Duration) -> Self {
        Self::until(conn, deadline_after(budget))
    }

    /// `conn` with the deadline `deadline`.
    pub(super) const fn until(conn: &'a mut C, deadline: Instant) -> Self {
        Self { conn, deadline }
    }
}

impl<C: Connection + ?Sized> Read for Timed<'_, C> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        remaining(self.deadline)?;
        self.conn.read_until(buf, self.deadline)
    }
}

impl<C: Connection + ?Sized> Write for Timed<'_, C> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        remaining(self.deadline)?;
        self.conn.write_until(buf, self.deadline)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    const MAX: u32 = 1 << 20;

    fn round_trip(kind: Kind, body: &[u8]) {
        let mut buf = Vec::new();
        write_frame(&mut buf, kind, body, MAX).unwrap();
        assert_eq!(
            read_frame(&mut Cursor::new(buf), MAX).unwrap(),
            (kind, body.to_vec())
        );
    }

    #[test]
    fn frames_round_trip() {
        round_trip(Kind::Message, b"payload");
        round_trip(Kind::Message, b"");
        round_trip(Kind::Subscribe, b"topics");
        round_trip(Kind::Event, &[7; 300]);
        assert_eq!(
            read_frame(&mut Cursor::new(BUSY_FRAME), MAX).unwrap(),
            (Kind::Busy, Vec::new())
        );
    }

    #[test]
    fn version_one_request_frames_are_unchanged() {
        let frame = encode(Kind::Message, b"hi", MAX).unwrap();
        assert_eq!(frame, b"ISTL\x01\x02\x00\x00\x00hi");
    }

    #[test]
    fn rejects_bad_frames() {
        let bad_magic = b"NOPE\x01\x00\x00\x00\x00".to_vec();
        assert!(matches!(
            read_frame(&mut Cursor::new(bad_magic), MAX),
            Err(EndpointError::Protocol("bad magic"))
        ));
        let huge = [
            b"ISTL".as_slice(),
            &[PROTOCOL_VERSION],
            &u32::MAX.to_le_bytes(),
        ]
        .concat();
        assert!(matches!(
            read_frame(&mut Cursor::new(huge), MAX),
            Err(EndpointError::TooLarge { .. })
        ));
        let other_version = [b"ISTL".as_slice(), &[0], &0_u32.to_le_bytes()].concat();
        assert!(matches!(
            read_frame(&mut Cursor::new(other_version), MAX),
            Err(EndpointError::Protocol("unsupported protocol version"))
        ));
        let truncated = [
            b"ISTL".as_slice(),
            &[PROTOCOL_VERSION],
            &8_u32.to_le_bytes(),
            b"abc",
        ]
        .concat();
        assert!(matches!(
            read_frame(&mut Cursor::new(truncated), MAX),
            Err(EndpointError::NoReply)
        ));
        assert!(matches!(
            write_frame(&mut Vec::new(), Kind::Message, &[0; 9], 8),
            Err(EndpointError::TooLarge { len: 9, max: 8 })
        ));
    }

    #[test]
    fn a_huge_announced_length_is_not_allocated_up_front() {
        // 1 GiB announced, 3 bytes sent: the read fails without first
        // reserving the gigabyte.
        let frame = [
            b"ISTL".as_slice(),
            &[PROTOCOL_VERSION],
            &(1_u32 << 30).to_le_bytes(),
            b"abc",
        ]
        .concat();
        assert!(matches!(
            read_frame(&mut Cursor::new(frame), u32::MAX),
            Err(EndpointError::NoReply)
        ));
    }
}
