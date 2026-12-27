//! Consumer-side calling: the mirror of [`Server`](crate::serve::Server).
//!
//! A [`Client`] owns a [`Transport`], a [`WireFormat`] and a [`Envelope`], hands
//! out request ids, and reuses its send / receive buffers across calls (§4.6 —
//! no per-call allocation on the frame path). One call is: hand the params to
//! the envelope (which serialises them with the format), send, block for the
//! response, hand back the [`Outcome`] borrowing the receive buffer.
//!
//! The generated `<Proto>Client` stub wraps this: it knows each function's
//! ordinal *and* name (it passes a [`Call`]), its params / result / error
//! types, and turns the returned `(Outcome, &W)` into `Result<R,
//! CallError<E>>`.

use alloc::vec::Vec;

use core::time::Duration;

use serde::Serialize;

use crate::connection::extensions::next_connection_id;
use crate::contract::{
    Call, Call1Envelope, ConnectionId, Envelope, Outcome, RuntimeError, WireFormat,
};
use crate::handshake::{self, Facts, Handshake, Handshake1};
use crate::observe::{self, DefaultObserver, Direction, Observation, Observer};
use crate::transport::{TimeLimit, Transport};

/// A calling endpoint bound to one transport. Generic over the [`Envelope`];
/// defaults to the `comline.call` envelope.
///
/// An [`Observer`] watches it, set before its handshake
/// ([`builder`](Self::builder)), or else the [`DefaultObserver`].
pub struct Client<T, W, F = Call1Envelope, O = DefaultObserver> {
    transport: T,
    format: W,
    envelope: F,
    next_id: u64,
    /// A reply to an earlier call may still arrive: one that timed out, or a
    /// one-way one, whose provider answers it with a fault when it fails
    /// (see `Server::serve_one`).
    strays: bool,
    request: Vec<u8>,
    response: Vec<u8>,
    id: ConnectionId,
    observer: O,
}

impl<T: Transport, W: WireFormat> Client<T, W, Call1Envelope> {
    /// Bind a client to a transport **without a handshake**, with the
    /// `comline.call` envelope. Use when the peer can't take part (a legacy server);
    /// a wire-format or schema mismatch then surfaces later as a decode /
    /// envelope error instead of up front. [`connect`](Self::connect) is the
    /// checked path.
    pub fn new_unverified(transport: T, format: W) -> Self {
        Self::with_envelope_unverified(transport, format, Call1Envelope)
    }

    /// Bind + run the `comline.handshake@1` handshake with the `comline.call` envelope.
    pub fn connect(transport: T, format: W, ir_hash: u64) -> Result<Self, RuntimeError> {
        Self::connect_with_envelope(transport, format, Call1Envelope, ir_hash)
    }
}

impl<T: Transport, W: WireFormat, F: Envelope> Client<T, W, F> {
    /// Set a client over `transport` up before its handshake runs, e.g. what
    /// observes it.
    pub fn builder(transport: T, format: W, envelope: F) -> ClientBuilder<T, W, F> {
        ClientBuilder {
            transport,
            format,
            envelope,
            observer: DefaultObserver::default(),
        }
    }

    /// [`new_unverified`](Client::new_unverified) with another envelope.
    pub fn with_envelope_unverified(transport: T, format: W, envelope: F) -> Self {
        Self::builder(transport, format, envelope).unverified()
    }

    /// Bind + run the `comline.handshake@1` handshake ([`Handshake1`]) with
    /// `envelope`: refuse (`RuntimeError::Handshake`) on a schema / wire-format
    /// / envelope mismatch.
    pub fn connect_with_envelope(
        transport: T,
        format: W,
        envelope: F,
        ir_hash: u64,
    ) -> Result<Self, RuntimeError> {
        Self::connect_with(transport, format, envelope, &mut Handshake1, ir_hash)
    }

    /// Bind + run `handshake`'s consumer side before the first call:
    /// [`ClientBuilder::connect`]. What generated code emits for a protocol
    /// that declares its handshake.
    pub fn connect_with<H: Handshake>(
        transport: T,
        format: W,
        envelope: F,
        handshake: &mut H,
        ir_hash: u64,
    ) -> Result<Self, RuntimeError> {
        Self::builder(transport, format, envelope).connect(handshake, ir_hash)
    }
}

/// A [`Client`] before its handshake: what it's set up with before a single
/// frame moves. [`Client::builder`] makes one.
///
/// ```ignore
/// let mut client = Client::builder(transport, Packed, Call1Envelope)
///     .observer(Counter::default())
///     .connect(&mut Handshake1, IR_HASH)?;
/// ```
pub struct ClientBuilder<T, W, F = Call1Envelope, O = DefaultObserver> {
    transport: T,
    format: W,
    envelope: F,
    observer: O,
}

impl<T: Transport, W: WireFormat, F: Envelope, O: Observer> ClientBuilder<T, W, F, O> {
    /// Watch the client with `observer`, its handshake included, in place of
    /// one set before.
    ///
    /// The client owns it ([`Client::observer`]), and a handshake that fails
    /// leaves no client: pass `&mut observer` to keep it either way.
    pub fn observer<P: Observer>(self, observer: P) -> ClientBuilder<T, W, F, P> {
        ClientBuilder {
            transport: self.transport,
            format: self.format,
            envelope: self.envelope,
            observer,
        }
    }

    /// The client, once `handshake`'s consumer side ran
    /// ([`Handshake::initiate`]).
    ///
    /// The handshake runs within the transport's
    /// [`handshake_timeout`](Transport::handshake_timeout): a peer that
    /// doesn't answer in time is `Err(RuntimeError::Timeout)`.
    pub fn connect<H: Handshake>(
        mut self,
        handshake: &mut H,
        ir_hash: u64,
    ) -> Result<Client<T, W, F, O>, RuntimeError> {
        let local = Facts::new(ir_hash, self.format.name(), self.envelope.name());
        let id = next_connection_id();
        handshake::initiate(
            handshake,
            &mut self.transport,
            &local,
            &mut self.observer,
            id,
        )?;
        Ok(self.build(id))
    }

    /// The client **without a handshake**, as
    /// [`new_unverified`](Client::new_unverified).
    pub fn unverified(self) -> Client<T, W, F, O> {
        self.build(next_connection_id())
    }

    fn build(self, id: ConnectionId) -> Client<T, W, F, O> {
        Client {
            transport: self.transport,
            format: self.format,
            envelope: self.envelope,
            next_id: 0,
            strays: false,
            request: Vec::new(),
            response: Vec::new(),
            id,
            observer: self.observer,
        }
    }
}

impl<T: Transport, W: WireFormat, F: Envelope, O: Observer> Client<T, W, F, O> {
    /// The id this client's connection is observed under.
    pub fn id(&self) -> ConnectionId {
        self.id
    }

    /// The client's observer, e.g. to read what it counted.
    pub fn observer(&self) -> &O {
        &self.observer
    }

    pub fn observer_mut(&mut self) -> &mut O {
        &mut self.observer
    }

    /// Make `call` with `params`, block for the response, and return its
    /// [`Outcome`] (borrowing this client's receive buffer) with the format
    /// to decode it: `Ok(payload)` for the stub to read as `R`, or
    /// `Err { id, body }` to map through the generated error table.
    ///
    /// `call` is `impl Into<Call>` — a bare `u16` for `comline.call`-only callers,
    /// or `Call::new(id, name)` from a generated stub (a name-oriented envelope
    /// needs the name).
    ///
    /// Borrows `self` mutably for as long as the result is held: the previous
    /// response must be decoded (or dropped) before the next call.
    ///
    /// A request over the transport's [`max_frame`](Transport::max_frame) is
    /// [`RuntimeError::FrameTooLarge`], and nothing is sent. A *reply* over
    /// the limit is refused by the transport with the same error, and closes
    /// it: the next call then returns [`RuntimeError::Transport`] with
    /// [`TransportCause::Shut`](crate::contract::TransportCause::Shut).
    pub fn call<C, P>(&mut self, call: C, params: &P) -> Result<(Outcome<'_>, &W), RuntimeError>
    where
        C: Into<Call>,
        P: Serialize + ?Sized,
    {
        self.request_response(call.into(), params, None)
    }

    /// [`call`](Self::call), but give up after `timeout` in all, sending the
    /// request and waiting for the response — `Err(RuntimeError::Timeout)`.
    /// What a generated stub emits for a `@timeout_ms` function annotation.
    /// Honoured only by transports that override [`Transport::send_timeout`]
    /// and [`Transport::recv_timeout`] (the `std` ones do); others block.
    ///
    /// A request sent only in part closes the transport
    /// ([`Transport::send_timeout`]): the next call then says so.
    pub fn call_with_timeout<C, P>(
        &mut self,
        call: C,
        params: &P,
        timeout: Duration,
    ) -> Result<(Outcome<'_>, &W), RuntimeError>
    where
        C: Into<Call>,
        P: Serialize + ?Sized,
    {
        self.request_response(call.into(), params, Some(timeout))
    }

    fn request_response<P>(
        &mut self,
        call: Call,
        params: &P,
        timeout: Option<Duration>,
    ) -> Result<(Outcome<'_>, &W), RuntimeError>
    where
        P: Serialize + ?Sized,
    {
        let limit = TimeLimit::start(timeout);
        let request_id = self.frame_call(call, params, false)?;
        self.send(request_id, limit.left())?;

        loop {
            self.response.clear();
            let received = match limit.left() {
                None => self.transport.recv(&mut self.response).map(|()| true),
                Some(left) => self.transport.recv_timeout(&mut self.response, left),
            };
            match received {
                Ok(true) => observe::emit(
                    &mut self.observer,
                    self.id,
                    observe::frame::<O>(Direction::Received, &self.response),
                ),
                Ok(false) => {
                    self.strays = true;
                    return Err(self.call_failed(Some(request_id), RuntimeError::Timeout));
                }
                Err(error) => {
                    let error = self.transport_failed(error);
                    return Err(self.call_failed(Some(request_id), error));
                }
            }
            if !(self.strays && self.is_stray(request_id)) {
                break;
            }
            observe::emit(&mut self.observer, self.id, Observation::StaleReply);
        }

        let error = match self.envelope.decode_response(&self.response) {
            Some((echoed, outcome)) if echoed == request_id => {
                // Replies come in order: any stray came before this one.
                self.strays = false;
                observe::emit(
                    &mut self.observer,
                    self.id,
                    Observation::ReplyReceived {
                        request_id,
                        outcome: outcome.kind(),
                    },
                );
                return Ok((outcome, &self.format));
            }
            // One outstanding call at a time, and strays were skipped above, so
            // a mismatched id is a corrupt frame.
            Some(_) => RuntimeError::Envelope,
            None if self.envelope.is_peer_refusal(&self.response) => RuntimeError::PeerRefused,
            None => RuntimeError::Envelope,
        };
        // Not `call_failed`: the arm returning `outcome` keeps `self.response`
        // borrowed.
        observe::emit(
            &mut self.observer,
            self.id,
            Observation::FrameRefused { error },
        );
        observe::emit(
            &mut self.observer,
            self.id,
            Observation::CallFailed {
                request_id: Some(request_id),
                error,
            },
        );
        Err(error)
    }

    /// Fire a **one-way** call: frame it, send, return. No response is awaited
    /// — for `_return: None` schema functions, whose generated dispatcher
    /// writes no [`Outcome`] and whose peer [`Server`] therefore sends nothing
    /// back. `Ok(())` means the frame left the transport.
    pub fn notify<C, P>(&mut self, call: C, params: &P) -> Result<(), RuntimeError>
    where
        C: Into<Call>,
        P: Serialize + ?Sized,
    {
        let request_id = self.frame_call(call.into(), params, true)?;
        self.strays = true;
        self.send(request_id, None)
    }

    /// Whether the frame in `self.response` replies to a call made before
    /// `request_id`.
    fn is_stray(&self, request_id: u64) -> bool {
        self.envelope
            .decode_response(&self.response)
            .is_some_and(|(echoed, _)| echoed < request_id)
    }

    /// Frame a call into `self.request` and return its request id. One over
    /// the transport's limit is refused, giving its request id back: nothing
    /// was sent, and the client keeps working.
    fn frame_call<P: Serialize + ?Sized>(
        &mut self,
        call: Call,
        params: &P,
        one_way: bool,
    ) -> Result<u64, RuntimeError> {
        observe::emit(&mut self.observer, self.id, Observation::Encoding);
        let request_id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);

        self.request.clear();
        if let Err(error) =
            self.envelope
                .encode_request(call, request_id, params, &self.format, &mut self.request)
        {
            return Err(self.call_failed(None, error));
        }
        if self.request.len() > self.transport.max_frame() {
            self.next_id = request_id;
            return Err(self.call_failed(None, RuntimeError::FrameTooLarge));
        }
        observe::emit(
            &mut self.observer,
            self.id,
            Observation::CallSent {
                request_id,
                protocol: None,
                call: call.id,
                one_way,
                len: self.request.len(),
            },
        );
        Ok(request_id)
    }

    /// Send the call framed as `request_id`, within `left`.
    fn send(&mut self, request_id: u64, left: Option<Duration>) -> Result<(), RuntimeError> {
        let sent = match left {
            None => self.transport.send(&self.request),
            Some(left) => self.transport.send_timeout(&self.request, left),
        };
        if let Err(error) = sent {
            let error = self.transport_failed(error);
            return Err(self.call_failed(Some(request_id), error));
        }
        observe::emit(
            &mut self.observer,
            self.id,
            observe::frame::<O>(Direction::Sent, &self.request),
        );
        Ok(())
    }

    /// Observe the transport failing with `error`, and return it.
    #[inline(always)]
    fn transport_failed(&mut self, error: RuntimeError) -> RuntimeError {
        if O::EVENTS {
            let os_error = self.transport.os_error();
            self.observer
                .observe(self.id, &Observation::TransportFailed { error, os_error });
        }
        error
    }

    /// Observe a call failing with `error`, and return it.
    #[inline(always)]
    fn call_failed(&mut self, request_id: Option<u64>, error: RuntimeError) -> RuntimeError {
        observe::emit(
            &mut self.observer,
            self.id,
            Observation::CallFailed { request_id, error },
        );
        error
    }

    /// The underlying transport, e.g. to close it or read its peer address.
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// Consume the client, returning its transport.
    pub fn into_transport(self) -> T {
        self.transport
    }
}
