//! Watching what a connection does, without changing it.
//!
//! An [`Observer`] is handed an [`Observation`] at each step a driver takes:
//! frames sent and received, calls made and answered, requests served, and
//! the failures the drivers otherwise recover from silently. It can't change
//! what happens. It's a generic parameter on [`Connection`], [`Server`] and
//! [`Client`], `()` by default, which observes nothing: every hook sits behind
//! [`Observer::EVENTS`], so a driver without an observer compiles to what it
//! did without hooks. [`Connection::builder`], [`Client::builder`] and
//! [`Server::observed`] set one.
//!
//! **No clock.** The runtime never reads the time for an observer.
//! Observations arrive in the order things happen, and the observer
//! timestamps them as they arrive: a native one reads `Instant`, a
//! simulator its virtual clock. A duration is a pair of observations, such
//! as [`Encoding`](Observation::Encoding) and the
//! [`CallSent`](Observation::CallSent) after it.
//!
//! **Codes, not text.** A failure is observed as its [`RuntimeError`], the
//! numbers the runtime already has, never a formatted message: whoever reads
//! the observation turns it into words. Nothing is allocated or formatted to
//! observe.
//!
//! **Payloads only on request.** Frame bytes reach only an observer that
//! sets [`Observer::PAYLOAD`]; any other is never handed them.
//!
//! [`Connection`]: crate::connection::Connection
//! [`Server`]: crate::serve::Server
//! [`Client`]: crate::client::Client
//! [`Connection::builder`]: crate::connection::Connection::builder
//! [`Client::builder`]: crate::client::Client::builder
//! [`Server::observed`]: crate::serve::Server::observed

use crate::contract::{ConnectionId, OutcomeKind, ProtocolNumber, Reply, RuntimeError};

/// What watches a connection. See the [module docs](self).
pub trait Observer {
    /// Whether the driver calls [`observe`](Self::observe) at all. `false`
    /// compiles every hook away; `()` sets it.
    const EVENTS: bool = true;
    /// Whether [`Frame`](Observation::Frame) observations carry the frame's
    /// bytes. Only an observer that sets it is handed them.
    const PAYLOAD: bool = false;

    /// One step on connection `connection`. Anything kept from
    /// `observation` has to be copied: it borrows the driver's buffers.
    fn observe(&mut self, connection: ConnectionId, observation: &Observation<'_>);
}

/// Observes nothing, and costs nothing: the default.
impl Observer for () {
    const EVENTS: bool = false;

    fn observe(&mut self, _: ConnectionId, _: &Observation<'_>) {}
}

/// An observer borrowed, so the caller keeps it and reads it afterwards.
impl<O: Observer> Observer for &mut O {
    const EVENTS: bool = O::EVENTS;
    const PAYLOAD: bool = O::PAYLOAD;

    fn observe(&mut self, connection: ConnectionId, observation: &Observation<'_>) {
        (**self).observe(connection, observation);
    }
}

/// Which way a frame went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Sent,
    Received,
}

/// One step a driver took. Request ids are the connection's own, so a call
/// and its reply, or a request and its handling, line up by them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Observation<'a> {
    /// A whole frame crossed the transport. `bytes` is the frame only for
    /// an observer with [`PAYLOAD`](Observer::PAYLOAD), `None` otherwise.
    Frame {
        direction: Direction,
        len: usize,
        bytes: Option<&'a [u8]>,
    },

    /// The transport failed. `os_error` is the operating system's error
    /// number behind it, when the transport has one
    /// ([`Transport::os_error`](crate::transport::Transport::os_error)).
    TransportFailed {
        error: RuntimeError,
        os_error: Option<i32>,
    },

    /// The peer closed the transport: what a serve loop stops on.
    Closed,

    /// This side starts framing a call. The [`CallSent`](Self::CallSent)
    /// or [`CallFailed`](Self::CallFailed) after it ends it.
    Encoding,

    /// A call was framed and is about to be sent: `len` is its frame's.
    /// `protocol` is `None` on a driver whose envelope names none
    /// ([`Client`](crate::client::Client)).
    CallSent {
        request_id: u64,
        protocol: Option<ProtocolNumber>,
        call: u16,
        one_way: bool,
        len: usize,
    },

    /// The reply to `request_id` arrived.
    ReplyReceived {
        request_id: u64,
        outcome: OutcomeKind,
    },

    /// A call this side made ended without a reply: it didn't encode, was
    /// too large to send, timed out, or the transport or the reply failed.
    /// `request_id` is `None` when the call never got one.
    CallFailed {
        request_id: Option<u64>,
        error: RuntimeError,
    },

    /// The peer's request arrived, for `call` of `protocol`, provided here or
    /// not ([`Recovery::UnknownCall`] follows if not). `protocol` is `None` on
    /// a driver whose envelope names none ([`Server`](crate::serve::Server)),
    /// and both are for a call by a name this side doesn't have.
    RequestReceived {
        request_id: u64,
        protocol: Option<ProtocolNumber>,
        call: Option<u16>,
    },

    /// This side is done with the request `request_id`, and answers it with
    /// `outcome`: [`OutcomeKind::None`] for a one-way call. A reply, if any,
    /// follows as a [`Frame`](Self::Frame).
    Handled {
        request_id: u64,
        outcome: OutcomeKind,
    },

    /// Something went wrong that the driver recovered from without telling
    /// anyone else.
    Recovered { request_id: u64, recovery: Recovery },

    /// A reply to a call nobody waits on any more (it timed out), dropped.
    StaleReply,

    /// A frame that couldn't be read: not the envelope's, or the peer
    /// saying it couldn't read this side's ([`RuntimeError::PeerRefused`]).
    FrameRefused { error: RuntimeError },
}

/// How a driver recovered, in an [`Observation::Recovered`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Recovery {
    /// The call failed before its handler ran, for `0`: its params didn't
    /// decode, or failed their checks ([`Reply::failed`],
    /// [`Reply::dropped`]). The caller hears a fault, or nothing if the call
    /// was one-way.
    ParamsRefused(RuntimeError),

    /// The dispatcher returned the error `0`: from a generated one, the
    /// handler ran, and what it answered didn't encode. The caller hears a
    /// fault.
    HandlerFailed(RuntimeError),

    /// The handler, or its dispatcher, panicked. The caller hears a fault.
    /// Needs `std`: without it, a panic isn't caught.
    HandlerPanicked,

    /// This side provides no such protocol or call: the caller hears a
    /// fault.
    UnknownCall,

    /// The reply, `len` bytes, was over the transport's limit: a fault was
    /// sent instead.
    ReplyTooLarge { len: usize },

    /// The request arrived while as many as the connection allows were being
    /// handled inside one another
    /// ([`Connection::set_max_nested`](crate::connection::Connection::set_max_nested)):
    /// its handler didn't run. The caller hears a fault, or nothing if its
    /// frame said the call was one-way.
    NestedTooDeep,
}

/// Counts what happens on the connections it observes: bytes and frames
/// each way, calls, requests and failures. A production observer that
/// keeps only numbers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counter {
    pub frames_sent: u64,
    pub frames_received: u64,
    pub bytes_sent: u64,
    pub bytes_received: u64,

    /// Calls this side sent, one-way ones included.
    pub calls: u64,

    /// Replies to them received.
    pub replies: u64,

    /// Calls that ended without a reply.
    pub calls_failed: u64,

    /// Requests from the peer.
    pub requests: u64,

    /// Failures recovered from: refused params, handlers that failed or
    /// panicked, unknown calls, replies too large to send, requests nested too
    /// deep.
    pub recovered: u64,

    /// Frames that couldn't be read, and stale replies dropped.
    pub refused: u64,
    pub transport_failures: u64,
}

impl Observer for Counter {
    fn observe(&mut self, _: ConnectionId, observation: &Observation<'_>) {
        match *observation {
            Observation::Frame {
                direction: Direction::Sent,
                len,
                ..
            } => {
                self.frames_sent += 1;
                self.bytes_sent += len as u64;
            }
            Observation::Frame {
                direction: Direction::Received,
                len,
                ..
            } => {
                self.frames_received += 1;
                self.bytes_received += len as u64;
            }
            Observation::CallSent { .. } => self.calls += 1,
            Observation::ReplyReceived { .. } => self.replies += 1,
            Observation::CallFailed { .. } => self.calls_failed += 1,
            Observation::RequestReceived { .. } => self.requests += 1,
            Observation::Recovered { .. } => self.recovered += 1,
            Observation::StaleReply | Observation::FrameRefused { .. } => self.refused += 1,
            Observation::TransportFailed { .. } => self.transport_failures += 1,
            Observation::Closed | Observation::Encoding | Observation::Handled { .. } => {}
        }
    }
}

/// Hand `observation` to `observer`, if it observes at all. Drivers call
/// this, not [`Observer::observe`], so the check compiles away with `()`.
#[inline(always)]
pub(crate) fn emit<O: Observer>(
    observer: &mut O,
    connection: ConnectionId,
    observation: Observation<'_>,
) {
    if O::EVENTS {
        observer.observe(connection, &observation);
    }
}

/// What a call comes to once its dispatcher returned `dispatched`, or, with
/// `None`, panicked: the
/// outcome to answer with, and what the driver recovered from, if anything.
#[inline(always)]
pub(crate) fn settle(
    dispatched: Option<Result<(), RuntimeError>>,
    reply: &Reply<'_>,
) -> (OutcomeKind, Option<Recovery>) {
    match dispatched {
        Some(Ok(())) => (reply.outcome(), reply.error().map(Recovery::ParamsRefused)),
        // Also what a dispatcher returns for a call id it doesn't have.
        Some(Err(RuntimeError::UnknownCall)) => (OutcomeKind::Fault, Some(Recovery::UnknownCall)),
        Some(Err(error)) => (OutcomeKind::Fault, Some(Recovery::HandlerFailed(error))),
        None => (OutcomeKind::Fault, Some(Recovery::HandlerPanicked)),
    }
}

/// `frame`, for an observer that takes payloads.
#[inline(always)]
pub(crate) fn payload<O: Observer>(frame: &[u8]) -> Option<&[u8]> {
    if O::PAYLOAD { Some(frame) } else { None }
}

/// A frame observation.
#[inline(always)]
pub(crate) fn frame<O: Observer>(direction: Direction, frame: &[u8]) -> Observation<'_> {
    Observation::Frame {
        direction,
        len: frame.len(),
        bytes: payload::<O>(frame),
    }
}
