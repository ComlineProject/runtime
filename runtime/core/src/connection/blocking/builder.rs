use alloc::vec::Vec;

use crate::connection::extensions::{next_connection_id, Extensions};
use crate::connection::state::State;
use crate::contract::{Call2Envelope, ConnectionEnvelope, ConnectionId, RuntimeError, WireFormat};
use crate::handshake::v2::Negotiated;
use crate::handshake::{self, Facts, Handshake};
use crate::observe::{DefaultObserver, Observer};
use crate::transport::Transport;

use super::{Connection, Link, Providers, DEFAULT_MAX_NESTED};

/// A [`Connection`] before its handshake: what it's set up with before a
/// single frame moves. [`Connection::builder`] makes one.
///
/// ```ignore
/// let mut conn = Connection::builder(transport, Packed, Call2Envelope)
///     .observer(Counter::default())
///     .connect(&mut Handshake1, CONNECTION_IR_HASH)?;
/// ```
///
/// The handshake's deadline and the frame limit are the transport's
/// ([`Transport::handshake_timeout`], [`Transport::max_frame`]).
pub struct ConnectionBuilder<T, W, F = Call2Envelope, O = DefaultObserver> {
    transport: T,
    format: W,
    envelope: F,
    observer: O,
    max_nested: usize,
}

impl<T: Transport, W: WireFormat, F: ConnectionEnvelope> Connection<T, W, F> {
    /// Set a connection over `transport` up before its handshake runs, e.g.
    /// what observes it.
    pub fn builder(transport: T, format: W, envelope: F) -> ConnectionBuilder<T, W, F> {
        ConnectionBuilder {
            transport,
            format,
            envelope,
            observer: DefaultObserver::default(),
            max_nested: DEFAULT_MAX_NESTED,
        }
    }
}

impl<T: Transport, W: WireFormat, F: ConnectionEnvelope, O: Observer>
    ConnectionBuilder<T, W, F, O>
{
    /// Watch the connection with `observer`, its handshake included, in place
    /// of one set before.
    ///
    /// The connection owns it ([`Connection::observer`]), and a handshake
    /// that fails leaves no connection: pass `&mut observer` to keep it
    /// either way.
    pub fn observer<P: Observer>(self, observer: P) -> ConnectionBuilder<T, W, F, P> {
        ConnectionBuilder {
            transport: self.transport,
            format: self.format,
            envelope: self.envelope,
            observer,
            max_nested: self.max_nested,
        }
    }

    /// Handle at most `limit` of the peer's requests inside one another, as
    /// [`Connection::set_max_nested`].
    pub fn max_nested(mut self, limit: usize) -> Self {
        self.max_nested = limit.max(1);
        self
    }

    /// Dial with `handshake` ([`Handshake::initiate`]), within the
    /// transport's [`handshake_timeout`](Transport::handshake_timeout): a
    /// peer that doesn't answer in time is `Err(RuntimeError::Timeout)`.
    pub fn connect<H: Handshake>(
        mut self,
        handshake: &mut H,
        ir_hash: u64,
    ) -> Result<Connection<T, W, F, O>, RuntimeError> {
        let local = Facts::new(ir_hash, self.format.name(), self.envelope.name());
        let id = next_connection_id();
        handshake::initiate(
            handshake,
            &mut self.transport,
            &local,
            &mut self.observer,
            id,
        )?;
        Ok(self.build(id, handshake.agreed().cloned()))
    }

    /// Answer with `handshake` ([`Handshake::respond`]), within the
    /// transport's [`handshake_timeout`](Transport::handshake_timeout), as
    /// [`connect`](Self::connect).
    pub fn accept<H: Handshake>(
        mut self,
        handshake: &mut H,
        ir_hash: u64,
    ) -> Result<Connection<T, W, F, O>, RuntimeError> {
        let local = Facts::new(ir_hash, self.format.name(), self.envelope.name());
        let id = next_connection_id();
        handshake::respond(
            handshake,
            &mut self.transport,
            &local,
            &mut self.observer,
            id,
        )?;
        Ok(self.build(id, handshake.agreed().cloned()))
    }

    /// The connection **without a handshake**: a mismatch then surfaces
    /// later, as a decode or envelope error.
    pub fn unverified(self) -> Connection<T, W, F, O> {
        self.build(next_connection_id(), None)
    }

    fn build(self, id: ConnectionId, agreed: Option<Negotiated>) -> Connection<T, W, F, O> {
        Connection {
            link: Link {
                transport: self.transport,
                format: self.format,
                envelope: self.envelope,
                state: State::default(),
                id,
                extensions: Extensions::default(),
                send: Vec::new(),
                recv: Vec::new(),
                body: Vec::new(),
                observer: self.observer,
                max_nested: self.max_nested,
            },
            providers: Providers { table: Vec::new() },
            agreed,
        }
    }
}
