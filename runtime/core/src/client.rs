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

use crate::contract::{Call, Call1Envelope, Envelope, Outcome, RuntimeError, WireFormat};
use crate::handshake::{self, Facts, Handshake, Handshake1};
use crate::transport::Transport;

/// A calling endpoint bound to one transport. Generic over the [`Envelope`];
/// defaults to the `comline.call` envelope.
pub struct Client<T, W, F = Call1Envelope> {
    transport: T,
    format: W,
    envelope: F,
    next_id: u64,
    request: Vec<u8>,
    response: Vec<u8>,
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
    /// [`new_unverified`](Client::new_unverified) with another envelope.
    pub fn with_envelope_unverified(transport: T, format: W, envelope: F) -> Self {
        Self {
            transport,
            format,
            envelope,
            next_id: 0,
            request: Vec::new(),
            response: Vec::new(),
        }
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

    /// Bind + run `handshake`'s consumer side
    /// ([`Handshake::initiate`]) before the first call. What generated code
    /// emits for a protocol that declares its handshake.
    ///
    /// The handshake runs within the transport's
    /// [`handshake_timeout`](Transport::handshake_timeout): a peer that
    /// doesn't answer in time is `Err(RuntimeError::Timeout)`.
    pub fn connect_with<H: Handshake>(
        mut transport: T,
        format: W,
        envelope: F,
        handshake: &mut H,
        ir_hash: u64,
    ) -> Result<Self, RuntimeError> {
        let local = Facts::new(ir_hash, format.name(), envelope.name());
        handshake::initiate(handshake, &mut transport, &local)?;
        Ok(Self::with_envelope_unverified(transport, format, envelope))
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

    /// [`call`](Self::call), but give up after `timeout` waiting for the
    /// response — `Err(RuntimeError::Timeout)`. What a generated stub emits for
    /// a `@timeout_ms` function annotation. Honoured only by transports that
    /// override [`Transport::recv_timeout`] (the `std` ones do); others block.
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
        let request_id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);

        self.request.clear();
        self.envelope
            .encode_request(call, request_id, params, &self.format, &mut self.request)?;
        self.check_size(request_id)?;
        self.transport.send(&self.request)?;

        self.response.clear();
        match timeout {
            None => self.transport.recv(&mut self.response)?,
            Some(d) => {
                if !self.transport.recv_timeout(&mut self.response, d)? {
                    return Err(RuntimeError::Timeout);
                }
            }
        }

        let (echoed, outcome) = self
            .envelope
            .decode_response(&self.response)
            .ok_or_else(|| {
                if self.envelope.is_peer_refusal(&self.response) {
                    RuntimeError::PeerRefused
                } else {
                    RuntimeError::Envelope
                }
            })?;
        if echoed != request_id {
            // One outstanding call at a time, so a mismatched id is a stale or
            // corrupt frame, not reordering.
            return Err(RuntimeError::Envelope);
        }
        Ok((outcome, &self.format))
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
        let request_id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);

        self.request.clear();
        self.envelope.encode_request(
            call.into(),
            request_id,
            params,
            &self.format,
            &mut self.request,
        )?;
        self.check_size(request_id)?;
        self.transport.send(&self.request)
    }

    /// Refuse the framed request if it's over the transport's limit, giving
    /// its request id back: nothing was sent, and the client keeps working.
    fn check_size(&mut self, request_id: u64) -> Result<(), RuntimeError> {
        if self.request.len() > self.transport.max_frame() {
            self.next_id = request_id;
            return Err(RuntimeError::FrameTooLarge);
        }
        Ok(())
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
