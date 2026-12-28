//! Watching what a connection does, without changing it.
//!
//! An [`Observer`] is handed an [`Observation`] at each step a driver takes:
//! frames sent and received, calls made and answered, requests served, and
//! the failures the drivers otherwise recover from silently. It can't change
//! what happens. It's a generic parameter on [`Connection`], [`Server`] and
//! [`Client`], and on [`AsyncConnection`]. [`Connection::builder`],
//! [`Client::builder`], [`Server::observed`] and [`AsyncConnection::builder`]
//! set one, before the handshake, which is observed too.
//!
//! **Without one, debug builds have [`DefaultObserver`]:** it prints the failures that
//! nothing else tells the program of, and records what the connection does if the
//! environment asks for it. A release build does that only on a connection that's given
//! `FromEnv`.
//!
//! **An observer that switches them off costs nothing.** Every hook sits behind
//! [`Observer::EVENTS`], so with `()`, and by default in a release build, a driver
//! compiles to what it did without hooks.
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
//! **On an [`AsyncConnection`], under its lock.** Its handles and its driver
//! run on any thread, so an observation is made holding the lock on the
//! connection's calls: they arrive one at a time, in the order things
//! happened. An observer there is short, since the connection's other callers
//! wait for it, and never calls the connection, which would wait for itself.
//!
//! **Dropped with the connection.** A connection owns its observer and drops it
//! when this side is done, however it ends, so an observer that needs to know
//! implements `Drop`. One shared by several connections gives each a handle
//! that does. Two cases differ:
//!
//! - an [`AsyncConnection`]'s handles still reach its observer once it ended,
//!   so it's dropped with the last of them, weak ones included;
//! - a [`Server`] keeps its observer from one connection to the next, where a
//!   new id says the last one ended.
//!
//! [`Connection`]: crate::connection::Connection
//! [`AsyncConnection`]: crate::connection::AsyncConnection
//! [`AsyncConnection::builder`]: crate::connection::AsyncConnection::builder
//! [`Server`]: crate::serve::Server
//! [`Client`]: crate::client::Client
//! [`Connection::builder`]: crate::connection::Connection::builder
//! [`Client::builder`]: crate::client::Client::builder
//! [`Server::observed`]: crate::serve::Server::observed

use core::fmt;

use crate::contract::{ConnectionId, OutcomeKind, ProtocolNumber, Reply, RuntimeError};
#[cfg(feature = "alloc")]
use crate::handshake::{
    per_protocol::{Negotiated, PackageFacts},
    Facts,
};

mod by_default;
#[cfg(feature = "std")]
mod from_env;

pub use by_default::DefaultObserver;
#[cfg(feature = "std")]
pub(crate) use from_env::say;
#[cfg(feature = "std")]
pub use from_env::FromEnv;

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

/// Observes nothing, and costs nothing.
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

/// An observer that's there or not: `None` observes nothing. For one that's
/// switched on without another build, such as by a setting read at start.
impl<O: Observer> Observer for Option<O> {
    const EVENTS: bool = O::EVENTS;
    const PAYLOAD: bool = O::PAYLOAD;

    #[inline(always)]
    fn observe(&mut self, connection: ConnectionId, observation: &Observation<'_>) {
        if let Some(observer) = self {
            observer.observe(connection, observation);
        }
    }
}

/// Two observers of one connection, such as one that counts and one that records. The
/// first hears of everything first, and frames' bytes only reach one that has
/// [`PAYLOAD`](Observer::PAYLOAD). For more, one of the two can be a pair itself.
impl<A: Observer, B: Observer> Observer for (A, B) {
    const EVENTS: bool = A::EVENTS || B::EVENTS;
    const PAYLOAD: bool = A::PAYLOAD || B::PAYLOAD;

    #[inline(always)]
    fn observe(&mut self, connection: ConnectionId, observation: &Observation<'_>) {
        pass(&mut self.0, connection, observation);
        pass(&mut self.1, connection, observation);
    }
}

/// Hand `observation` to `observer` as if it were the only one: only if it observes,
/// and without the bytes it doesn't ask for.
#[inline(always)]
fn pass<O: Observer>(observer: &mut O, connection: ConnectionId, observation: &Observation<'_>) {
    match *observation {
        _ if !O::EVENTS => {}
        Observation::Frame {
            direction,
            len,
            bytes: Some(_),
        } if !O::PAYLOAD => {
            let frame = Observation::Frame {
                direction,
                len,
                bytes: None,
            };
            observer.observe(connection, &frame);
        }
        _ => observer.observe(connection, observation),
    }
}

/// An observer shared: one for several connections, or one the caller still
/// has when an async handshake is refused, which leaves no connection to read
/// it from. Each observation takes the lock.
#[cfg(feature = "std")]
impl<O: Observer> Observer for std::sync::Arc<std::sync::Mutex<O>> {
    const EVENTS: bool = O::EVENTS;
    const PAYLOAD: bool = O::PAYLOAD;

    fn observe(&mut self, connection: ConnectionId, observation: &Observation<'_>) {
        self.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .observe(connection, observation);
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
    /// The connection's handshake starts: `name` is the handshake's, and
    /// `local` what this side brings to it. Its frames follow as
    /// [`Frame`](Self::Frame)s, then [`HandshakeDone`](Self::HandshakeDone) or
    /// [`HandshakeFailed`](Self::HandshakeFailed). A connection opened without
    /// one has none of these. Needs `alloc`, as handshakes do.
    ///
    /// `package` is this side's package, from a handshake that knows it
    /// ([`Handshake::package`](crate::handshake::Handshake::package)); `None`
    /// from any other. It's what finds the schema: `local`'s IR hash can only
    /// check it's the right one, since generated code passes a digest of all
    /// the package's schemas.
    #[cfg(feature = "alloc")]
    HandshakeStarted {
        name: &'a str,
        local: &'a Facts<'a>,
        package: Option<&'a PackageFacts<'a>>,
    },

    /// The handshake succeeded. `agreed` is what came of each protocol, its
    /// number and why it was refused if it was, from a handshake that
    /// negotiates protocol by protocol; `None` from any other. Needs `alloc`,
    /// as handshakes do.
    #[cfg(feature = "alloc")]
    HandshakeDone { agreed: Option<&'a Negotiated> },

    /// The handshake failed: either side refused, the transport failed, or its
    /// deadline passed ([`RuntimeError::Timeout`]). There is no connection.
    HandshakeFailed { error: RuntimeError },

    /// A whole frame crossed the transport. `bytes` is the frame only for
    /// an observer with [`PAYLOAD`](Observer::PAYLOAD), `None` otherwise.
    ///
    /// An async driver observes a frame as sent when it hands it to the
    /// transport, which may write it later.
    Frame {
        direction: Direction,
        len: usize,
        bytes: Option<&'a [u8]>,
    },

    /// The transport failed. `os_error` is the operating system's error
    /// number behind it, when the transport has one
    /// ([`Transport::os_error`](crate::transport::Transport::os_error)); an
    /// async transport has no way to say it.
    TransportFailed {
        error: RuntimeError,
        os_error: Option<i32>,
    },

    /// The peer closed the transport: what a serve loop stops on.
    Closed,

    /// This side starts framing a call. The [`CallSent`](Self::CallSent)
    /// or [`CallFailed`](Self::CallFailed) after it ends it.
    Encoding,

    /// A call was framed and is about to be sent, or on an async connection
    /// queued: `len` is its frame's.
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

    /// Nobody waits for the reply to `request_id` any more: the call's future
    /// was dropped, as an executor's own timeout does. The reply, if it still
    /// comes, is a [`StaleReply`](Self::StaleReply). Only an async connection's
    /// calls end so.
    CallAbandoned { request_id: u64 },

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

    /// This side ended the connection over what the peer did, with `error`:
    /// [`RuntimeError::Busy`] when it went too far past the limit on its
    /// unanswered requests
    /// ([`AsyncConnection::set_max_unanswered`](crate::connection::AsyncConnection::set_max_unanswered)).
    CutOff { error: RuntimeError },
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

    /// The request arrived while as many as an async connection allows, or as
    /// many bytes of them, weren't answered yet
    /// ([`AsyncConnection::set_max_unanswered`](crate::connection::AsyncConnection::set_max_unanswered)):
    /// its handler didn't run. The caller hears a fault.
    TooManyUnanswered,
}

/// What went wrong, of a request that whoever shows this has named: `its handler
/// panicked`.
impl fmt::Display for Recovery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Recovery::ParamsRefused(error) => write!(f, "its arguments were refused: {error}"),
            Recovery::HandlerFailed(error) => write!(f, "its handler failed: {error}"),
            Recovery::HandlerPanicked => f.write_str("its handler panicked"),
            Recovery::UnknownCall => f.write_str("nothing here provides that call"),
            Recovery::ReplyTooLarge { len } => {
                write!(f, "its reply was over the limit, with {len} bytes")
            }
            Recovery::NestedTooDeep => f.write_str("too many requests were inside one another"),
            Recovery::TooManyUnanswered => f.write_str("too many requests were unanswered"),
        }
    }
}

/// Counts what happens on the connections it observes: bytes and frames
/// each way, calls, requests and failures. A production observer that
/// keeps only numbers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counter {
    /// Handshakes that failed, whoever refused. Their frames are counted below,
    /// as those of the ones that succeeded are.
    pub handshakes_failed: u64,

    pub frames_sent: u64,
    pub frames_received: u64,
    pub bytes_sent: u64,
    pub bytes_received: u64,

    /// Calls this side sent, one-way ones included.
    pub calls: u64,

    /// Replies to them received.
    pub replies: u64,

    /// Calls that ended without a reply, abandoned ones included.
    pub calls_failed: u64,

    /// Requests from the peer.
    pub requests: u64,

    /// Failures recovered from: refused params, handlers that failed or
    /// panicked, unknown calls, replies too large to send, requests nested too
    /// deep or over the limit on unanswered ones.
    pub recovered: u64,

    /// Frames that couldn't be read, stale replies dropped, and peers cut off.
    pub refused: u64,
    pub transport_failures: u64,
}

impl Observer for Counter {
    /// Always inlined: a driver knows which observation it makes, so all that's
    /// left of this at each is the count it adds to. Left to the compiler, some
    /// of them are a call instead, which costs several times more.
    #[inline(always)]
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
            Observation::CallFailed { .. } | Observation::CallAbandoned { .. } => {
                self.calls_failed += 1
            }
            Observation::RequestReceived { .. } => self.requests += 1,
            Observation::Recovered { .. } => self.recovered += 1,
            Observation::StaleReply
            | Observation::FrameRefused { .. }
            | Observation::CutOff { .. } => self.refused += 1,
            Observation::TransportFailed { .. } => self.transport_failures += 1,
            Observation::HandshakeFailed { .. } => self.handshakes_failed += 1,
            #[cfg(feature = "alloc")]
            Observation::HandshakeStarted { .. } | Observation::HandshakeDone { .. } => {}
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
        Some(Err(error)) => (OutcomeKind::Fault, Some(failure(Some(error)))),
        None => (OutcomeKind::Fault, Some(failure(None))),
    }
}

/// What a dispatcher that returned `error`, or, with `None`, panicked, is
/// observed as.
#[inline(always)]
pub(crate) fn failure(error: Option<RuntimeError>) -> Recovery {
    match error {
        // Also what a dispatcher returns for a call id it doesn't have.
        Some(RuntimeError::UnknownCall) => Recovery::UnknownCall,
        Some(error) => Recovery::HandlerFailed(error),
        None => Recovery::HandlerPanicked,
    }
}

/// What a transport failing with `error` is observed as.
pub(crate) fn transport_ended(error: RuntimeError, os_error: Option<i32>) -> Observation<'static> {
    if error.is_closed() {
        Observation::Closed
    } else {
        Observation::TransportFailed { error, os_error }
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
