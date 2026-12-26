use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, MutexGuard};
use std::time::Duration;

use serde::Serialize;

use crate::connection::Extensions;
use crate::contract::{
    Call, ConnectionId, Kind, Outcome, OutcomeKind, ProtocolNumber, RuntimeError, WireFormat,
};

/// A boxed, `Send` future.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A clock for call timeouts: a future that completes after the duration.
/// With tokio, [`tokio::timer`](crate::transport::tokio::timer).
pub type Timer = Arc<dyn Fn(Duration) -> BoxFuture<'static, ()> + Send + Sync>;

/// A reply that owns its bytes: what an async call returns, since it crosses
/// from the driver to the calling task. [`outcome`](Self::outcome) borrows
/// it as the blocking driver's [`Outcome`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnedOutcome {
    Ok(Vec<u8>),
    Err { id: u16, body: Vec<u8> },
    Fault,
}

impl OwnedOutcome {
    pub fn outcome(&self) -> Outcome<'_> {
        match self {
            OwnedOutcome::Ok(payload) => Outcome::Ok(payload),
            OwnedOutcome::Err { id, body } => Outcome::Err { id: *id, body },
            OwnedOutcome::Fault => Outcome::Fault,
        }
    }
}

impl From<Outcome<'_>> for OwnedOutcome {
    fn from(outcome: Outcome<'_>) -> Self {
        match outcome {
            Outcome::Ok(payload) => OwnedOutcome::Ok(payload.to_vec()),
            Outcome::Err { id, body } => OwnedOutcome::Err {
                id,
                body: body.to_vec(),
            },
            Outcome::Fault => OwnedOutcome::Fault,
        }
    }
}

/// What an async handler produced: the [`Reply`](crate::contract::Reply) of
/// the blocking side, owned, so it can be returned from a future.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    outcome: OutcomeKind,
    error: Option<RuntimeError>,
    body: Vec<u8>,
}

impl Answer {
    fn new(outcome: OutcomeKind, error: Option<RuntimeError>, body: Vec<u8>) -> Self {
        Self {
            outcome,
            error,
            body,
        }
    }

    /// A success: `payload` is the serialised return value.
    pub fn ok(payload: Vec<u8>) -> Self {
        Self::new(OutcomeKind::Ok, None, payload)
    }

    /// A raised schema error: `body` is the serialised error struct, `id`
    /// its ordinal.
    pub fn err(id: u16, body: Vec<u8>) -> Self {
        Self::new(OutcomeKind::Err(id), None, body)
    }

    /// A failure the schema doesn't describe.
    pub fn fault() -> Self {
        Self::new(OutcomeKind::Fault, None, Vec::new())
    }

    /// The call failed before its handler ran, for `error`: its params
    /// didn't decode, say. The caller hears a [`fault`](Self::fault), and
    /// `error` stays on this side, as
    /// [`Reply::failed`](crate::contract::Reply::failed).
    pub fn failed(error: RuntimeError) -> Self {
        Self::new(OutcomeKind::Fault, Some(error), Vec::new())
    }

    /// A one-way call's: nothing is sent back.
    pub fn none() -> Self {
        Self::new(OutcomeKind::None, None, Vec::new())
    }

    /// [`failed`](Self::failed), for a one-way call: nothing is sent back.
    pub fn dropped(error: RuntimeError) -> Self {
        Self::new(OutcomeKind::None, Some(error), Vec::new())
    }

    pub fn outcome(&self) -> OutcomeKind {
        self.outcome
    }

    /// Why the call [`failed`](Self::failed) or was
    /// [`dropped`](Self::dropped), if it was.
    pub fn error(&self) -> Option<RuntimeError> {
        self.error
    }

    pub(super) fn to_outcome(&self) -> Option<Outcome<'_>> {
        match self.outcome {
            OutcomeKind::None => None,
            OutcomeKind::Ok => Some(Outcome::Ok(&self.body)),
            OutcomeKind::Err(id) => Some(Outcome::Err {
                id,
                body: &self.body,
            }),
            OutcomeKind::Fault => Some(Outcome::Fault),
        }
    }
}

/// The other end of an async connection, as this side's code sees it: what
/// a generated async sender calls through, and what an async handler is
/// given. [`AsyncHandle`](crate::connection::AsyncHandle) implements it.
pub trait AsyncPeer: Send + Sync {
    /// The wire format both ends agreed on.
    type Format: WireFormat + Send + Sync;

    /// The format, to decode a reply or a request's params with.
    fn format(&self) -> &Self::Format;

    /// This connection's id.
    fn id(&self) -> ConnectionId;

    /// Call `call` on the peer's `protocol`. The request is sent before the
    /// future is first polled; awaiting it waits for the reply. Dropping the
    /// future gives up on the call, and a late reply is dropped.
    ///
    /// [`RuntimeError::Busy`] when too much of this side's waits to be sent
    /// ([`AsyncConnection::set_max_unsent`](crate::connection::AsyncConnection::set_max_unsent)).
    fn call<P: Serialize + ?Sized>(
        &self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
    ) -> impl Future<Output = Result<OwnedOutcome, RuntimeError>> + Send;

    /// [`call`](Self::call), but give up after `timeout` with
    /// [`RuntimeError::Timeout`], using the connection's
    /// [`Timer`](crate::connection::AsyncConnection::set_timer). Without one it waits.
    fn call_with_timeout<P: Serialize + ?Sized>(
        &self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
        timeout: Duration,
    ) -> impl Future<Output = Result<OwnedOutcome, RuntimeError>> + Send;

    /// Send a one-way call: no reply is awaited.
    ///
    /// [`RuntimeError::Busy`], as for [`call`](Self::call), when the peer
    /// reads slower than this side sends. What to do then is the caller's to
    /// say: drop this one, merge it with the next, or try again later.
    fn notify<P: Serialize + ?Sized>(
        &self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
    ) -> Result<(), RuntimeError>;

    /// Wait until nobody waits for this handler's answer any more: the peer
    /// closed or died, the connection failed, or this side is closing it. At
    /// once if that has already happened.
    ///
    /// For a handler that waits on something other than the peer: a device,
    /// a lock, another service. The runtime doesn't stop a handler because
    /// its peer left, so one whose wait never ends would keep the connection
    /// from ending. Awaiting both lets it stop, and clean up first:
    ///
    /// ```ignore
    /// select! {
    ///     frame = device.next_frame() => Ok(frame),
    ///     _ = peer.caller_gone() => { device.stop(); Err(Stopped) }
    /// }
    /// ```
    ///
    /// - **Clean up without awaiting.** After the peer closed, the handler
    ///   may go on for as long as it likes. When this side closes or the
    ///   connection fails, it is dropped at its next `await` that has to
    ///   wait.
    /// - **A one-way call's caller may leave right after sending it,** and
    ///   the work is still wanted. Don't stop it for this.
    /// - **It isn't told that the caller gave up on this one call,** by a
    ///   timeout for instance: the envelopes have no way to say so.
    /// - **A peer whose machine or network went away** counts as gone only
    ///   once the transport notices.
    ///
    /// Outside a handler, it completes when the peer has gone or the
    /// connection ends.
    fn caller_gone(&self) -> impl Future<Output = ()> + Send;

    /// Typed data the application keeps on this connection. A lock: drop
    /// the guard before awaiting. A handler that panicked holding it doesn't
    /// stop others from taking it.
    fn extensions(&self) -> MutexGuard<'_, Extensions>;
}

/// The provider side of a protocol on an [`AsyncConnection`](crate::connection::AsyncConnection): the async
/// counterpart of [`Dispatch`](crate::contract::Dispatch). The generated
/// `<Proto>AsyncDispatcher` implements it. A handler that panics fails its own
/// call, as described there.
pub trait AsyncDispatch: Send + Sync + 'static {
    /// The protocol's function names, in declaration order.
    fn calls(&self) -> &'static [&'static str];

    /// Run the handler for `call` with its encoded `params`, decoded with
    /// `peer.format()`.
    fn dispatch<'a, P: AsyncPeer>(
        &'a self,
        call: Kind,
        params: &'a [u8],
        peer: &'a P,
    ) -> impl Future<Output = Result<Answer, RuntimeError>> + Send + 'a;
}
