use std::io::{self, ErrorKind, IoSlice, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::time::Instant;

use super::{Duration, Transport, Vec};
use crate::contract::stream::{self, DEFAULT_MAX_FRAME, PREFIX_CEILING, PREFIX_LEN};
use crate::contract::{RuntimeError, TransportCause, TransportOp};
use crate::handshake::DEFAULT_HANDSHAKE_TIMEOUT;

/// A [`Transport`] over a TCP byte stream. Each frame is `[len: u32 LE]
/// [frame bytes]` ([`contract::stream`](crate::contract::stream)); `recv`
/// reads exactly one.
///
/// Frames are held to a limit, by default
/// [`DEFAULT_MAX_FRAME`](crate::contract::stream::DEFAULT_MAX_FRAME)
/// ([`with_max_frame`](Self::with_max_frame) sets another):
/// - `send` refuses a frame over it with
///   [`RuntimeError::FrameTooLarge`] and writes nothing;
/// - `recv` refuses a length prefix over it with
///   [`RuntimeError::FrameTooLarge`] before allocating or reading the
///   body. The stream is out of step past that prefix, so the `Tcp`
///   shuts the socket down, and every later call returns
///   [`RuntimeError::Transport`] with [`TransportCause::Shut`].
///
/// A [`recv_timeout`](Transport::recv_timeout) that times out part-way
/// through a frame keeps what it read, and the next receive picks the
/// frame up where it stopped: a timed-out call leaves the stream in step.
///
/// A send that fails part-way through a frame, or may have, shuts the socket
/// down: the peer can't tell where the next frame would start. A plain `send`
/// waits as long as it takes, unless
/// [`with_send_timeout`](Self::with_send_timeout) gives every send a limit.
///
/// A handshake over it has [`DEFAULT_HANDSHAKE_TIMEOUT`] in all
/// ([`with_handshake_timeout`](Self::with_handshake_timeout) sets another,
/// or none), after which it is [`RuntimeError::Timeout`]: a peer on the
/// other end that never answers, one running no handshake or not speaking
/// Comline at all, doesn't hang the connect.
///
/// It sets `TCP_NODELAY` on the stream, so a small frame goes out at once
/// instead of waiting on the peer's acknowledgement of the last one;
/// `stream().set_nodelay(false)` turns it back off. Each frame, prefix
/// and all, is one write either way.
pub struct Tcp {
    stream: TcpStream,
    len: [u8; PREFIX_LEN],
    /// How much of the frame being received has been read, prefix
    /// included: past [`PREFIX_LEN`], `partial` holds its body.
    got: usize,
    /// A frame's body, sized to its length, read up to `got` when a
    /// timeout interrupted it.
    partial: Vec<u8>,
    max_frame: usize,
    handshake_timeout: Option<Duration>,
    send_timeout: Option<Duration>,
    closed: bool,
    /// The last operation's raw OS error, if it failed with one
    /// ([`Transport::os_error`]).
    os_error: Option<i32>,
}

impl Tcp {
    /// Wrap an established stream (e.g. from `TcpListener::accept`), and
    /// set `TCP_NODELAY` on it.
    pub fn new(stream: TcpStream) -> Self {
        // Best-effort: a socket refusing it still works, only slower.
        let _ = stream.set_nodelay(true);
        Self {
            stream,
            len: [0; PREFIX_LEN],
            got: 0,
            partial: Vec::new(),
            max_frame: DEFAULT_MAX_FRAME,
            handshake_timeout: Some(DEFAULT_HANDSHAKE_TIMEOUT),
            send_timeout: None,
            closed: false,
            os_error: None,
        }
    }

    /// Connect to `addr`. How long an unanswered connect waits is the
    /// operating system's to say; [`connect_timeout`](Self::connect_timeout)
    /// says it instead.
    pub fn connect(addr: impl ToSocketAddrs) -> Result<Self, RuntimeError> {
        TcpStream::connect(addr)
            .map(Self::new)
            .map_err(|e| RuntimeError::io(TransportOp::Connect, &e))
    }

    /// Connect to `addr`, giving each address it resolves to at most
    /// `timeout` to answer, and taking the first that does. When none
    /// does, the error is the last address's.
    pub fn connect_timeout(
        addr: impl ToSocketAddrs,
        timeout: Duration,
    ) -> Result<Self, RuntimeError> {
        // An address that doesn't resolve, or resolves to nothing.
        let mut error = RuntimeError::Transport {
            cause: TransportCause::Refused,
            op: TransportOp::Connect,
        };
        let addrs = addr.to_socket_addrs().map_err(|_| error)?;
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, timeout) {
                Ok(stream) => return Ok(Self::new(stream)),
                Err(e) => error = RuntimeError::io(TransportOp::Connect, &e),
            }
        }
        Err(error)
    }

    /// Hold frames to `max_frame` bytes instead of
    /// [`DEFAULT_MAX_FRAME`](crate::contract::stream::DEFAULT_MAX_FRAME),
    /// lower or higher. A limit above what the `u32` prefix can declare
    /// ([`PREFIX_CEILING`](crate::contract::stream::PREFIX_CEILING)) is
    /// refused with [`RuntimeError::FrameTooLarge`].
    ///
    /// Both ends need a limit at least as large as the frames they
    /// exchange: a peer refusing a frame closes the connection.
    pub fn with_max_frame(mut self, max_frame: usize) -> Result<Self, RuntimeError> {
        if max_frame > PREFIX_CEILING {
            return Err(RuntimeError::FrameTooLarge);
        }
        self.max_frame = max_frame;
        Ok(self)
    }

    /// Give a handshake over this transport `timeout` in all instead of
    /// [`DEFAULT_HANDSHAKE_TIMEOUT`], or with `None` as long as it takes.
    pub fn with_handshake_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.handshake_timeout = timeout;
        self
    }

    /// Give every send over this transport at most `timeout`, or with `None`,
    /// the default, as long as it takes. Past it is
    /// [`RuntimeError::Timeout`], as for
    /// [`send_timeout`](Transport::send_timeout), whose own `timeout` applies
    /// when it's shorter.
    ///
    /// It's how a server gives up on a peer that doesn't read its replies:
    /// serving then ends with that error. It covers one-way calls too.
    pub fn with_send_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.send_timeout = timeout;
        self
    }

    /// The wrapped stream.
    pub fn stream(&self) -> &TcpStream {
        &self.stream
    }

    /// The frame length a received prefix declares, or, over the limit,
    /// the end of this transport.
    fn frame_len(&mut self) -> Result<usize, RuntimeError> {
        match stream::frame_len(self.len, self.max_frame) {
            Some(len) => Ok(len),
            None => {
                self.shut();
                Err(RuntimeError::FrameTooLarge)
            }
        }
    }

    /// Close this transport, with its stream out of step.
    fn shut(&mut self) {
        self.closed = true;
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    /// Start `op`, unless this transport is closed. An OS error kept from an
    /// earlier one isn't this one's.
    fn open(&mut self, op: TransportOp) -> Result<(), RuntimeError> {
        self.os_error = None;
        if self.closed {
            Err(RuntimeError::shut(op))
        } else {
            Ok(())
        }
    }
}

impl Transport for Tcp {
    fn send(&mut self, frame: &[u8]) -> Result<(), RuntimeError> {
        if let Some(timeout) = self.send_timeout {
            return self.send_timeout(frame, timeout);
        }
        self.open(TransportOp::Send)?;
        let prefix = self.prefix(frame)?;

        // One write, not two: a second small write waits on the first's
        // acknowledgement under Nagle, which the peer delays.
        let mut started = false;
        write_all_vectored(
            &mut self.stream,
            &mut [IoSlice::new(&prefix), IoSlice::new(frame)],
            &mut started,
        )
        .and_then(|()| self.stream.flush())
        .map_err(|e| {
            self.os_error = e.raw_os_error();
            if started || may_have_sent(&e) {
                self.shut();
            }
            RuntimeError::io(TransportOp::Send, &e)
        })
    }

    /// Sets a write timeout for each write the frame takes, to what's left
    /// of `timeout`, then clears it.
    fn send_timeout(&mut self, frame: &[u8], timeout: Duration) -> Result<(), RuntimeError> {
        self.open(TransportOp::Send)?;
        let prefix = self.prefix(frame)?;

        let timeout = self.send_timeout.map_or(timeout, |t| t.min(timeout));
        let outcome = self.write_within(&prefix, frame, timeout);
        let _ = self.stream.set_write_timeout(None);

        outcome
    }

    fn recv(&mut self, buf: &mut Vec<u8>) -> Result<(), RuntimeError> {
        self.open(TransportOp::Recv)?;

        if self.recv_within(buf)? {
            Ok(())
        } else {
            // Only a read timeout set on the stream itself gets here.
            Err(RuntimeError::io(
                TransportOp::Recv,
                &io::Error::from(ErrorKind::TimedOut),
            ))
        }
    }

    /// Sets a read timeout for the length-prefix and body reads, then
    /// clears it. A timeout part-way through a frame keeps what was read,
    /// for the next receive to resume.
    ///
    /// A zero `timeout` is the shortest the socket has, since it refuses
    /// zero itself: it takes what has arrived.
    fn recv_timeout(&mut self, buf: &mut Vec<u8>, timeout: Duration) -> Result<bool, RuntimeError> {
        self.open(TransportOp::Recv)?;
        let timeout = timeout.max(Duration::from_nanos(1));
        self.stream.set_read_timeout(Some(timeout)).map_err(|e| {
            self.os_error = e.raw_os_error();
            RuntimeError::io(TransportOp::Recv, &e)
        })?;

        let outcome = self.recv_within(buf);
        let _ = self.stream.set_read_timeout(None);

        outcome
    }

    fn max_frame(&self) -> usize {
        self.max_frame
    }

    fn handshake_timeout(&self) -> Option<Duration> {
        self.handshake_timeout
    }

    fn os_error(&self) -> Option<i32> {
        self.os_error
    }
}

impl Tcp {
    /// `frame`'s length prefix, or its refusal, over the limit.
    fn prefix(&self, frame: &[u8]) -> Result<[u8; PREFIX_LEN], RuntimeError> {
        let mut prefix = [0u8; PREFIX_LEN];
        stream::put_prefix(
            frame.len(),
            self.max_frame,
            &mut crate::contract::SliceBuf::new(&mut prefix),
        )?;
        Ok(prefix)
    }

    /// Write `prefix` and `frame` within `timeout`. Failing with part of them
    /// written, or maybe so, closes this transport.
    fn write_within(
        &mut self,
        prefix: &[u8],
        frame: &[u8],
        timeout: Duration,
    ) -> Result<(), RuntimeError> {
        // A timeout too long to count to is none.
        let until = Instant::now().checked_add(timeout);
        let mut slices = [IoSlice::new(prefix), IoSlice::new(frame)];
        let mut bufs = &mut slices[..];
        let mut started = false;

        let error = loop {
            if bufs.is_empty() {
                return Ok(());
            }
            let left = until.map(|until| until.saturating_duration_since(Instant::now()));
            if left.is_some_and(|left| left.is_zero()) {
                break RuntimeError::Timeout;
            }
            let written = self
                .stream
                .set_write_timeout(left)
                .and_then(|()| self.stream.write_vectored(bufs));
            match written {
                Ok(0) => {
                    let e = io::Error::from(ErrorKind::WriteZero);
                    break RuntimeError::io(TransportOp::Send, &e);
                }
                Ok(n) => {
                    started = true;
                    IoSlice::advance_slices(&mut bufs, n);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if timed_out(&e) => {
                    // Windows doesn't say how much of it was sent.
                    started |= cfg!(windows);
                    break RuntimeError::Timeout;
                }
                Err(e) => {
                    started |= may_have_sent(&e);
                    self.os_error = e.raw_os_error();
                    break RuntimeError::io(TransportOp::Send, &e);
                }
            }
        };

        if started {
            self.shut();
        }
        Err(error)
    }

    /// Read the rest of the frame being received into `buf`: `Ok(false)`
    /// if the stream's read timeout passed first. `read_exact` won't do,
    /// as it doesn't say how much it read before the timeout.
    fn recv_within(&mut self, buf: &mut Vec<u8>) -> Result<bool, RuntimeError> {
        if self.got < PREFIX_LEN {
            while self.got < PREFIX_LEN {
                match read(
                    &mut self.stream,
                    &mut self.len[self.got..],
                    &mut self.os_error,
                )? {
                    Some(n) => self.got += n,
                    None => return Ok(false),
                }
            }
            let len = self.frame_len()?;
            buf.clear();
            buf.resize(len, 0);
        } else {
            // The body a timeout interrupted.
            core::mem::swap(buf, &mut self.partial);
        }

        while self.got - PREFIX_LEN < buf.len() {
            match read(
                &mut self.stream,
                &mut buf[self.got - PREFIX_LEN..],
                &mut self.os_error,
            )? {
                Some(n) => self.got += n,
                None => {
                    core::mem::swap(buf, &mut self.partial);
                    return Ok(false);
                }
            }
        }

        self.got = 0;

        Ok(true)
    }
}

/// One read into `into`: how many bytes, or `None` when the read timeout
/// passed. The stream ending is [`RuntimeError::closed`]; a failure keeps
/// its raw OS error in `os_error`.
fn read(
    stream: &mut TcpStream,
    into: &mut [u8],
    os_error: &mut Option<i32>,
) -> Result<Option<usize>, RuntimeError> {
    loop {
        match stream.read(into) {
            Ok(0) => return Err(RuntimeError::closed(TransportOp::Recv)),
            Ok(n) => return Ok(Some(n)),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Ok(None)
            }
            Err(e) => {
                *os_error = e.raw_os_error();
                return Err(RuntimeError::io(TransportOp::Recv, &e));
            }
        }
    }
}

/// Whether a write failed by the socket's write timeout. Unix says
/// `WouldBlock`, and keeps `TimedOut` for a connection that died.
fn timed_out(error: &io::Error) -> bool {
    match error.kind() {
        ErrorKind::WouldBlock => true,
        ErrorKind::TimedOut => cfg!(windows),
        _ => false,
    }
}

/// Whether a write that failed with `error`, and not by its timeout, may have
/// sent some of its bytes without saying so. Linux says how many it sent, and
/// keeps the error for the next write. macOS only gives the error: one it has
/// in practice is `ENOBUFS`, part-way through a large frame (runtime#268).
///
/// Once the stream has ended, no frame follows that could be out of step.
fn may_have_sent(error: &io::Error) -> bool {
    !cfg!(any(target_os = "linux", target_os = "android"))
        && TransportCause::of(error) != TransportCause::Reset
}

/// `Write::write_all_vectored`, which isn't stable yet. It sets `started` once
/// some of `bufs` is written.
fn write_all_vectored(
    stream: &mut TcpStream,
    mut bufs: &mut [IoSlice<'_>],
    started: &mut bool,
) -> io::Result<()> {
    IoSlice::advance_slices(&mut bufs, 0);

    while !bufs.is_empty() {
        match stream.write_vectored(bufs) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(n) => {
                *started = true;
                IoSlice::advance_slices(&mut bufs, n);
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }

    Ok(())
}
