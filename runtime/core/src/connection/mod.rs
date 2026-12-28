//! Connections: calls in both directions over one transport.
//!
//! [`Client`](crate::client::Client) and [`Server`](crate::serve::Server)
//! work in lockstep: one end asks, the other answers. On a [`Connection`]
//! either end can call the other, a side waiting for a reply keeps serving
//! the peer's requests (so calls nest: a handler can call back the peer that
//! called it), and several protocols share the connection, each under its
//! [`ProtocolNumber`]. It needs a [`ConnectionEnvelope`], whose frames say
//! whether they're a request or a reply: [`Call2Envelope`] (`comline.call@2`),
//! or [`JsonRpcEnvelope`](crate::envelope::JsonRpcEnvelope), whose requests name
//! only their method, so the protocol is the one this side provides with a
//! call by that name.
//!
//! Two layers:
//! - [`State`] is the transport-independent core: it hands out request ids,
//!   tracks the calls waiting for a reply, and turns a received frame into an
//!   [`Event`]. It does no I/O, so a blocking, an async or a `no_std` driver
//!   can share it.
//! - [`Connection`] is the blocking driver: it owns the transport, routes
//!   requests to the providers registered on it, and replies to the calls
//!   waiting on them.
//!
//! Who dialled and who answered only matters for the handshake
//! ([`connect`](Connection::connect) runs the consumer's side,
//! [`accept`](Connection::accept) the provider's); after that both ends are
//! the same.
//!
//! [`ProtocolNumber`]: crate::contract::ProtocolNumber
//! [`ConnectionEnvelope`]: crate::contract::ConnectionEnvelope
//! [`Call2Envelope`]: crate::contract::Call2Envelope
#![cfg_attr(
    feature = "async",
    doc = r#"
# Async

The `async` feature adds a driver for connections on any executor.
[`Connection`] is blocking: one thread serves, and calls the peer only
between requests. An [`AsyncConnection`] is a future the application
spawns ([`run`](AsyncConnection::run)) plus cloneable [`AsyncHandle`]s,
so any task can call the peer while the connection serves it. It shares
the transport-independent [`State`] with the blocking driver, and needs
nothing from an executor but polling: handlers run inside `run`'s
future, not as spawned tasks.

- **Transport:** anything that's a [`Stream`] of frames and a [`Sink`]
  for them ([`AsyncTransport`]). [`async_duplex`] is in-memory; the
  `tokio` feature adds TCP (`transport::tokio::Tcp`).
- **Handshake:** [`connect`](AsyncConnection::connect) /
  [`accept`](AsyncConnection::accept) run `comline.handshake@1`;
  [`connect_with`](AsyncConnection::connect_with) /
  [`accept_with`](AsyncConnection::accept_with) run any
  [`AsyncHandshake`], a custom one included, as the blocking
  [`Connection`]'s do a [`Handshake`](crate::handshake::Handshake).
  [`builder`](AsyncConnection::builder) sets a connection up before its
  handshake runs: its clock, the handshake's deadline, its limits,
  one by one or from a [`ConnectionOptions`], which a package's generated
  `connect`, `accept` and `serve` take.
- **Providers** implement [`AsyncDispatch`]; their handlers get an
  [`AsyncPeer`] to call back the peer that called them.
- **Order:** the peer's requests are handled one at a time, in order,
  except while every running handler waits on a call to the peer: then
  the next starts, since it may be that call's nested request.
  [`concurrent`](AsyncConnection::concurrent) lets several run at once.
  What a handler sends the peer before it returns goes out before its
  reply, as on a blocking connection.
- **Timeouts** need a clock, which the executor has:
  [`set_timer`](AsyncConnection::set_timer), or the builder's
  [`timer`](AsyncConnectionBuilder::timer). Without one,
  [`AsyncPeer::call_with_timeout`] waits. Dropping a call's future gives up
  on it too, so the executor's own timeout works as well.
- **A peer that leaves** doesn't stop the handlers running for it, and
  [`run`](AsyncConnection::run) waits for them. One that waits on something
  other than the peer awaits [`AsyncPeer::caller_gone`] beside it, to hear
  that nobody waits for its answer any more.
- **Handshake deadline:** with the builder's timer, the handshake has
  [`DEFAULT_HANDSHAKE_TIMEOUT`] in all
  ([`handshake_timeout`](AsyncConnectionBuilder::handshake_timeout) sets
  another, or none), after which it is [`RuntimeError::Timeout`]; a peer
  that never answers doesn't hang the connect. Without a timer the
  handshake waits as long as it takes, unless the executor's own timeout
  drops it.
- **Frame limits:** a call over the connection's limit
  ([`set_max_frame`](AsyncConnection::set_max_frame), by default
  [`DEFAULT_MAX_FRAME`]) fails alone with
  [`RuntimeError::FrameTooLarge`] before anything is queued, and a
  handler's reply over it is sent as a fault. A frame over the transport's
  limit arriving from the peer ends [`run`](AsyncConnection::run) with
  that error.
- **What piles up is limited** too, by default to [`Backlog::DEFAULT`] each
  way: the peer's requests that aren't answered yet
  ([`set_max_unanswered`](AsyncConnection::set_max_unanswered)), which past
  it are refused with a fault, and this side's own frames that aren't sent
  yet ([`set_max_unsent`](AsyncConnection::set_max_unsent)), past which a
  call is [`RuntimeError::Busy`](crate::contract::RuntimeError::Busy).
- **Observed** by an [`Observer`](crate::observe::Observer) when the builder is
  given [one](AsyncConnectionBuilder::observer): the handshake, every frame and
  call, and what the driver recovers from.

[`Stream`]: futures_util::Stream
[`Sink`]: futures_util::Sink
[`AsyncTransport`]: crate::transport::AsyncTransport
[`async_duplex`]: crate::transport::async_duplex
[`AsyncHandshake`]: crate::handshake::AsyncHandshake
[`DEFAULT_MAX_FRAME`]: crate::contract::stream::DEFAULT_MAX_FRAME
[`DEFAULT_HANDSHAKE_TIMEOUT`]: crate::handshake::DEFAULT_HANDSHAKE_TIMEOUT
[`RuntimeError::FrameTooLarge`]: crate::contract::RuntimeError::FrameTooLarge
[`RuntimeError::Timeout`]: crate::contract::RuntimeError::Timeout
"#
)]

#[cfg(feature = "async")]
mod asynchronous;
mod blocking;
pub(crate) mod extensions;
mod state;
#[cfg(test)]
mod tests;

#[cfg(feature = "async")]
pub use asynchronous::{
    Answer, AsyncConnection, AsyncConnectionBuilder, AsyncDispatch, AsyncHandle, AsyncPeer,
    Backlog, BoxFuture, ConnectionOptions, OwnedOutcome, Timer, WeakHandle,
};
pub use blocking::{Connection, ConnectionBuilder, Handle, DEFAULT_MAX_NESTED};
pub use extensions::Extensions;
pub use state::{Event, State};
