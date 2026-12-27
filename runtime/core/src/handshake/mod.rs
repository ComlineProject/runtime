//! The connection handshake, a declared axis beside format and envelope.
//!
//! What runs when a connection opens is a [`Handshake`]: Comline's own
//! `comline.handshake@1` ([`Handshake1`]), `none` ([`NoHandshake`]), or a custom
//! one for a peer that speaks its own hello. A schema picks it per protocol;
//! generated code hands it to [`Client::connect_with`](crate::client::Client::connect_with)
//! / [`Server::serve_with`](crate::serve::Server::serve_with).
//!
//! An [`AsyncConnection`](crate::connection::AsyncConnection) (the
//! `async` feature) runs an [`AsyncHandshake`] instead, over its
//! [`AsyncTransport`], through
//! [`AsyncConnection::connect_with`](crate::connection::AsyncConnection::connect_with)
//! / [`accept_with`](crate::connection::AsyncConnection::accept_with).
//! [`Handshake1`] and [`NoHandshake`] implement both traits and send
//! the same bytes either way. A custom handshake implements whichever its
//! connections need, or both.
//!
//! A handshake that doesn't establish schema and wire agreement gives those
//! guarantees up, which the schema has to say (`@unverified`).
//!
//! **Deadline.** A blocking handshake runs within its transport's
//! [`handshake_timeout`](crate::transport::Transport::handshake_timeout)
//! ([`DEFAULT_HANDSHAKE_TIMEOUT`] on a [`Tcp`](crate::transport::Tcp)), one
//! budget for every frame it waits on; an async one within the
//! [`AsyncConnectionBuilder`](crate::connection::AsyncConnectionBuilder)'s.
//! A peer that doesn't answer in time is [`RuntimeError::Timeout`]. The
//! handshake itself doesn't see the deadline: its reads simply end.
//!
//! **Observed.** An [`Observer`](crate::observe::Observer) set before the
//! handshake hears that it started, each frame it sent or received, and how it
//! ended, whichever handshake it is: the frames are seen on the transport it's
//! given.

#[cfg(feature = "async")]
use crate::transport::AsyncTransport;
use crate::contract::{ConnectionId, RuntimeError};
use crate::observe::{self, Observation, Observer};
use crate::transport::Transport;

use per_protocol::PackageFacts;
#[cfg(feature = "async")]
use core::future::Future;
use core::time::Duration;

#[cfg(feature = "std")]
mod deadline;
mod v1;
pub mod v2;
pub mod per_protocol;
mod none;
mod watched;

#[cfg(feature = "std")]
use deadline::Deadline;
use watched::Watched;
#[cfg(feature = "async")]
pub(crate) use watched::WatchedAsync;

pub use v1::Handshake1;
pub use none::NoHandshake;

/// How long a handshake may take where a deadline is on by default: on a
/// [`Tcp`](crate::transport::Tcp), and on an
/// [`AsyncConnectionBuilder`](crate::connection::AsyncConnectionBuilder)
/// with a timer. Long enough for a slow link, short enough that a peer
/// that will never answer is noticed.
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// What one end knows when a connection opens, handed to its [`Handshake`]:
/// the schema fingerprint the generated code was built from, the names of the
/// format and envelope it speaks, and its transport capability bits.
///
/// `#[non_exhaustive]`: more facts follow (the package version, per-protocol
/// lines) as handshakes that use them do. Build one with [`Facts::new`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Facts<'a> {
    /// Fingerprint of the frozen IR (a generated `IR_HASH`).
    pub ir_hash: u64,
    /// The [`WireFormat::name`](crate::contract::WireFormat::name), e.g. `json@1`.
    pub wire_format: &'a str,
    /// The [`Envelope::name`](crate::contract::Envelope::name), e.g. `comline.call@1`.
    pub envelope: &'a str,
    /// Transport capability bits (reliable / ordered / duplex / …).
    pub capabilities: u32,
}

impl<'a> Facts<'a> {
    pub fn new(ir_hash: u64, wire_format: &'a str, envelope: &'a str) -> Self {
        Self {
            ir_hash,
            wire_format,
            envelope,
            capabilities: 0,
        }
    }

    pub fn with_capabilities(self, capabilities: u32) -> Self {
        Self {
            capabilities,
            ..self
        }
    }
}

/// What runs on a connection before the first call.
///
/// The consumer side [`initiate`](Self::initiate)s, the provider side
/// [`respond`](Self::respond)s; for a symmetric handshake the two are the
/// same. Either refuses the connection with `Err` (by convention
/// [`RuntimeError::Handshake`] with
/// [`HandshakeCause::Other`](crate::contract::HandshakeCause::Other)).
pub trait Handshake {
    /// The handshake's versioned name: [`HANDSHAKE_1`](crate::contract::HANDSHAKE_1),
    /// [`HANDSHAKE_NONE`](crate::contract::HANDSHAKE_NONE), or a namespaced custom one (`com.acme.hello@1`).
    fn name(&self) -> &str;

    /// Run the consumer's side over `transport`.
    fn initiate<T: Transport>(
        &mut self,
        transport: &mut T,
        local: &Facts<'_>,
    ) -> Result<(), RuntimeError>;

    /// Run the provider's side over `transport`.
    fn respond<T: Transport>(
        &mut self,
        transport: &mut T,
        local: &Facts<'_>,
    ) -> Result<(), RuntimeError>;

    /// What the handshake agreed protocol by protocol, once it has run and
    /// succeeded: only a handshake that compares schemas per protocol
    /// ([`per_protocol`]) negotiates that way, so the default is `None`. A connection opened with this handshake
    /// ([`Connection::connect_with`](crate::connection::Connection::connect_with),
    /// `accept_with`) keeps it, and its `provide` refuses a protocol the
    /// handshake didn't accept. With `None` there is nothing to check
    /// against, and `provide` takes any protocol.
    fn agreed(&self) -> Option<&per_protocol::Negotiated> {
        None
    }

    /// This side's package, for an observer: its id and version find the
    /// schema a connection speaks. Only a handshake that states them knows,
    /// so the default is `None`.
    fn package(&self) -> Option<PackageFacts<'_>> {
        None
    }
}

/// Run `handshake`'s consumer side over `transport`, within the transport's
/// [`handshake_timeout`](Transport::handshake_timeout), watched by `observer`.
/// What every blocking dial does.
pub(crate) fn initiate<H: Handshake, T: Transport, O: Observer>(
    handshake: &mut H,
    transport: &mut T,
    local: &Facts<'_>,
    observer: &mut O,
    id: ConnectionId,
) -> Result<(), RuntimeError> {
    if !O::EVENTS {
        return dial(handshake, transport, local);
    }

    started(observer, id, handshake.name(), local, handshake.package());
    let mut watched = Watched::new(transport, &mut *observer, id);
    let ran = dial(handshake, &mut watched, local);

    ended(observer, id, ran, handshake.agreed())
}

/// Run `handshake`'s provider side over `transport`, as [`initiate`].
pub(crate) fn respond<H: Handshake, T: Transport, O: Observer>(
    handshake: &mut H,
    transport: &mut T,
    local: &Facts<'_>,
    observer: &mut O,
    id: ConnectionId,
) -> Result<(), RuntimeError> {
    if !O::EVENTS {
        return answer(handshake, transport, local);
    }

    started(observer, id, handshake.name(), local, handshake.package());
    let mut watched = Watched::new(transport, &mut *observer, id);
    let ran = answer(handshake, &mut watched, local);

    ended(observer, id, ran, handshake.agreed())
}

fn dial<H: Handshake, T: Transport>(
    handshake: &mut H,
    transport: &mut T,
    local: &Facts<'_>,
) -> Result<(), RuntimeError> {
    #[cfg(feature = "std")]
    if let Some(mut timed) = Deadline::start(transport) {
        return handshake.initiate(&mut timed, local);
    }
    handshake.initiate(transport, local)
}

fn answer<H: Handshake, T: Transport>(
    handshake: &mut H,
    transport: &mut T,
    local: &Facts<'_>,
) -> Result<(), RuntimeError> {
    #[cfg(feature = "std")]
    if let Some(mut timed) = Deadline::start(transport) {
        return handshake.respond(&mut timed, local);
    }
    handshake.respond(transport, local)
}

/// Observe the handshake `name` starting.
pub(crate) fn started<O: Observer>(
    observer: &mut O,
    id: ConnectionId,
    name: &str,
    local: &Facts<'_>,
    package: Option<PackageFacts<'_>>,
) {
    let started = Observation::HandshakeStarted {
        name,
        local,
        package: package.as_ref(),
    };
    observe::emit(observer, id, started);
}

/// Observe how a handshake `ran`, and return it.
pub(crate) fn ended<O: Observer>(
    observer: &mut O,
    id: ConnectionId,
    ran: Result<(), RuntimeError>,
    agreed: Option<&per_protocol::Negotiated>,
) -> Result<(), RuntimeError> {
    let observation = match ran {
        Ok(()) => Observation::HandshakeDone { agreed },
        Err(error) => Observation::HandshakeFailed { error },
    };
    observe::emit(observer, id, observation);

    ran
}

// ── async ──────────────────────────────────────────────────────────────────

/// What runs on an [`AsyncConnection`](crate::connection::AsyncConnection)
/// before the first call: the async counterpart of [`Handshake`], over an
/// [`AsyncTransport`]. Needs nothing from an executor but polling.
///
/// The consumer side [`initiate`](Self::initiate)s, the provider side
/// [`respond`](Self::respond)s; either refuses the connection with `Err` (by
/// convention [`RuntimeError::Handshake`] with
/// [`HandshakeCause::Other`](crate::contract::HandshakeCause::Other)). Implement it with `async fn`s:
///
/// ```ignore
/// impl AsyncHandshake for Hello {
///     fn name(&self) -> &str { "com.acme.hello@1" }
///
///     async fn initiate<T: AsyncTransport>(&mut self, transport: &mut T, local: &Facts<'_>)
///         -> Result<(), RuntimeError>
///     {
///         transport.send(b"HELLO".to_vec()).await?;
///         // ...
///         Ok(())
///     }
///     // respond likewise
/// }
/// ```
///
/// The futures are `Send`, so a connection opened with one can be dialled
/// from a spawned task.
#[cfg(feature = "async")]
pub trait AsyncHandshake {
    /// The handshake's versioned name, as [`Handshake::name`].
    fn name(&self) -> &str;

    /// Run the consumer's side over `transport`.
    fn initiate<T: AsyncTransport>(
        &mut self,
        transport: &mut T,
        local: &Facts<'_>,
    ) -> impl Future<Output = Result<(), RuntimeError>> + Send;

    /// Run the provider's side over `transport`.
    fn respond<T: AsyncTransport>(
        &mut self,
        transport: &mut T,
        local: &Facts<'_>,
    ) -> impl Future<Output = Result<(), RuntimeError>> + Send;

    /// What the handshake agreed protocol by protocol, once it has run and
    /// succeeded: only a handshake that compares schemas per protocol
    /// ([`per_protocol`]) negotiates that way, so the default is `None`. A connection opened with this handshake
    /// ([`AsyncConnection::connect_with`](crate::connection::AsyncConnection::connect_with),
    /// `accept_with`) keeps it, and its `provide` refuses a protocol the
    /// handshake didn't accept. With `None` there is nothing to check
    /// against, and `provide` takes any protocol.
    fn agreed(&self) -> Option<&per_protocol::Negotiated> {
        None
    }

    /// This side's package, for an observer: its id and version find the
    /// schema a connection speaks. Only a handshake that states them knows,
    /// so the default is `None`.
    fn package(&self) -> Option<PackageFacts<'_>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{HandshakeFrame, FORMAT_PACKED, ENVELOPE_CALL2};

    #[test]
    fn from_facts_is_new_with_the_facts() {
        let facts = Facts::new(0x0102_0304_0506_0708, FORMAT_PACKED, ENVELOPE_CALL2)
            .with_capabilities(0b101);
        assert_eq!(
            HandshakeFrame::from_facts(&facts),
            HandshakeFrame::new(
                0x0102_0304_0506_0708,
                FORMAT_PACKED,
                ENVELOPE_CALL2,
                0b101
            )
        );
    }
}
