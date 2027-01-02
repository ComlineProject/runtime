use std::io::{self, ErrorKind, IoSlice, Write};
use std::time::Instant;

use super::{ByteStream, Duration, Transport, Vec};
use crate::contract::stream::{self, DEFAULT_MAX_FRAME, PREFIX_CEILING, PREFIX_LEN};
use crate::contract::{RuntimeError, TransportCause, TransportOp};
use crate::handshake::DEFAULT_HANDSHAKE_TIMEOUT;

/// The most that goes out behind a frame's length in one buffer, prefix
/// included, on a stream that doesn't gather writes: a whole TLS record.
const JOINED: usize = 16 * 1024;

/// A [`Transport`] over any [`ByteStream`]: [`Tcp`](super::Tcp) is this over a
/// `TcpStream`, and [`over`](Self::over) takes any other. Each frame is `[len: u32 LE]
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
///   body. The stream is out of step past that prefix, so this
///   shuts it down, and every later call returns
///   [`RuntimeError::Transport`] with
///   [`TransportCause::Shut`](crate::contract::TransportCause::Shut).
///
/// A [`recv_timeout`](Transport::recv_timeout) that times out part-way
/// through a frame keeps what it read, and the next receive picks the
/// frame up where it stopped: a timed-out call leaves the stream in step.
///
/// A send that fails part-way through a frame, or may have, shuts the stream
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
/// The timeouts are the stream's own, so over [`NoTimeouts`](super::NoTimeouts)
/// there are none, the handshake's included.
pub struct Framed<S> {
    stream: S,
    len: [u8; PREFIX_LEN],
    /// How much of the frame being received has been read, prefix
    /// included: past [`PREFIX_LEN`], `partial` holds its body.
    got: usize,
    /// A frame's body, sized to its length, read up to `got` when a
    /// timeout interrupted it.
    partial: Vec<u8>,
    /// A frame's length and its first bytes, on a stream that doesn't gather
    /// writes.
    joined: Vec<u8>,
    max_frame: usize,
    handshake_timeout: Option<Duration>,
    send_timeout: Option<Duration>,
    closed: bool,
    /// The last operation's raw OS error, if it failed with one
    /// ([`Transport::os_error`]).
    os_error: Option<i32>,
}

impl<S: ByteStream> Framed<S> {
    /// Carry frames over `stream`. For TCP, [`Tcp::new`](super::Tcp::new) sets
    /// `TCP_NODELAY` too.
    pub fn over(stream: S) -> Self {
        Self {
            stream,
            len: [0; PREFIX_LEN],
            got: 0,
            partial: Vec::new(),
            joined: Vec::new(),
            max_frame: DEFAULT_MAX_FRAME,
            handshake_timeout: Some(DEFAULT_HANDSHAKE_TIMEOUT),
            send_timeout: None,
            closed: false,
            os_error: None,
        }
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
    pub fn stream(&self) -> &S {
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
        self.stream.shut_down();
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

impl<S: ByteStream> Transport for Framed<S> {
    fn send(&mut self, frame: &[u8]) -> Result<(), RuntimeError> {
        if let Some(timeout) = self.send_timeout {
            return self.send_timeout(frame, timeout);
        }
        self.open(TransportOp::Send)?;
        let prefix = self.prefix(frame)?;

        let gathers = self.stream.gathers_writes();
        let mut parts = parts(&prefix, frame, gathers, &mut self.joined);

        let mut started = false;
        write_all_vectored(&mut self.stream, &mut parts, &mut started)
            .and_then(|()| self.stream.flush())
            .map_err(|e| {
                self.os_error = e.raw_os_error();

                if started || may_have_sent(&e) {
                    self.shut();
                }

                RuntimeError::io(TransportOp::Send, &e)
            })
    }

    /// Sets a write timeout for each write the frame takes, and for the flush,
    /// to what's left of `timeout`, then clears it.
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

        if self.recv_within(buf, RecvDeadline::None)? {
            Ok(())
        } else {
            // Only a read timeout set on the stream itself gets here.
            Err(RuntimeError::io(
                TransportOp::Recv,
                &io::Error::from(ErrorKind::TimedOut),
            ))
        }
    }

    /// Sets a read timeout before each read to what's left of `timeout`,
    /// then clears it. A timeout part-way through a frame keeps what was
    /// read, for the next receive to resume.
    ///
    /// A zero `timeout` is the shortest the stream has, since a socket refuses
    /// zero: it takes what has arrived.
    fn recv_timeout(&mut self, buf: &mut Vec<u8>, timeout: Duration) -> Result<bool, RuntimeError> {
        self.open(TransportOp::Recv)?;
        let until = Instant::now().checked_add(timeout);

        let outcome = self.recv_within(buf, RecvDeadline::Until(until));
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

impl<S: ByteStream> Framed<S> {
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
        let gathers = self.stream.gathers_writes();
        let mut parts = parts(prefix, frame, gathers, &mut self.joined);
        let mut bufs = &mut parts[..];
        let mut started = false;

        let error = loop {
            let left = until.map(|until| until.saturating_duration_since(Instant::now()));

            // `None` once the stream has passed on all it was given.
            let step = if bufs.is_empty() {
                // With no time left it still gets a moment: most streams have
                // nothing to flush, and the frame is already sent.
                let left = left.map(|left| left.max(Duration::from_nanos(1)));
                self.stream
                    .set_write_timeout(left)
                    .and_then(|()| self.stream.flush())
                    .map(|()| None)
            } else if left.is_some_and(|left| left.is_zero()) {
                break RuntimeError::Timeout;
            } else {
                self.stream
                    .set_write_timeout(left)
                    .and_then(|()| self.stream.write_vectored(bufs))
                    .map(Some)
            };

            match step {
                Ok(None) => return Ok(()),
                Ok(Some(0)) => {
                    let e = io::Error::from(ErrorKind::WriteZero);
                    break RuntimeError::io(TransportOp::Send, &e);
                }
                Ok(Some(n)) => {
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
    /// if the read deadline passed first. `read_exact` won't do, as it
    /// doesn't say how much it read before the timeout.
    fn recv_within(
        &mut self,
        buf: &mut Vec<u8>,
        deadline: RecvDeadline,
    ) -> Result<bool, RuntimeError> {
        let mut first_read = true;

        if self.got < PREFIX_LEN {
            while self.got < PREFIX_LEN {
                match read_with_deadline(
                    &mut self.stream,
                    &mut self.len[self.got..],
                    deadline,
                    &mut first_read,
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
            match read_with_deadline(
                &mut self.stream,
                &mut buf[self.got - PREFIX_LEN..],
                deadline,
                &mut first_read,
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

#[derive(Clone, Copy)]
enum RecvDeadline {
    /// Blocking `recv`: leave whatever read timeout the stream already has.
    None,
    /// `recv_timeout`: `None` when the timeout overflowed `Instant` (wait forever).
    Until(Option<Instant>),
}

/// `frame` behind its length, to write in one go: as two writes, the second
/// waits under Nagle for the peer to acknowledge the first, which it delays.
///
/// A stream that doesn't gather writes takes one buffer at a time, so its first
/// one is `joined`, with the length and up to [`JOINED`] bytes in all.
fn parts<'a>(
    prefix: &'a [u8],
    frame: &'a [u8],
    gathers: bool,
    joined: &'a mut Vec<u8>,
) -> [IoSlice<'a>; 2] {
    if gathers {
        return [IoSlice::new(prefix), IoSlice::new(frame)];
    }

    let (start, rest) = frame.split_at(frame.len().min(JOINED - prefix.len()));
    joined.clear();
    joined.extend_from_slice(prefix);
    joined.extend_from_slice(start);

    [IoSlice::new(joined), IoSlice::new(rest)]
}

/// One read into `into`, updating the stream's read timeout to what's left
/// of `deadline` before each read so a slow trickle cannot extend it.
/// Returns `Ok(None)` when the deadline elapses; the stream ending is
/// [`RuntimeError::closed`]; a failure keeps its raw OS error in `os_error`.
fn read_with_deadline(
    stream: &mut impl ByteStream,
    into: &mut [u8],
    deadline: RecvDeadline,
    first_read: &mut bool,
    os_error: &mut Option<i32>,
) -> Result<Option<usize>, RuntimeError> {
    loop {
        match deadline {
            RecvDeadline::None => {}
            RecvDeadline::Until(None) => {
                if *first_read {
                    stream.set_read_timeout(None).map_err(|e| {
                        *os_error = e.raw_os_error();
                        RuntimeError::io(TransportOp::Recv, &e)
                    })?;
                    *first_read = false;
                }
            }
            RecvDeadline::Until(Some(until)) => {
                let left = until.saturating_duration_since(Instant::now());
                if !*first_read && left.is_zero() {
                    return Ok(None);
                }
                let next = left.max(Duration::from_nanos(1));
                stream.set_read_timeout(Some(next)).map_err(|e| {
                    *os_error = e.raw_os_error();
                    RuntimeError::io(TransportOp::Recv, &e)
                })?;
                *first_read = false;
            }
        }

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

/// Whether a write failed by the stream's write timeout. A Unix socket says
/// `WouldBlock`, and keeps `TimedOut` for a connection that died.
fn timed_out(error: &io::Error) -> bool {
    match error.kind() {
        ErrorKind::WouldBlock => true,
        ErrorKind::TimedOut => cfg!(windows),
        _ => false,
    }
}

/// Whether a write that failed with `error`, and not by its timeout, may have
/// sent some of its bytes without saying so, though [`Write`] promises it hasn't.
/// Linux says how many it sent, and keeps the error for the next write. macOS
/// only gives the error: one it has in practice is `ENOBUFS`, part-way through a
/// large frame (runtime#268).
///
/// Once the stream has ended, no frame follows that could be out of step.
fn may_have_sent(error: &io::Error) -> bool {
    !cfg!(any(target_os = "linux", target_os = "android"))
        && TransportCause::of(error) != TransportCause::Reset
}

/// `Write::write_all_vectored`, which isn't stable yet. It sets `started` once
/// some of `bufs` is written.
fn write_all_vectored(
    stream: &mut impl Write,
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
