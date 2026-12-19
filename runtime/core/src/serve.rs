//! Provider-side serving: read a request frame, dispatch it, write the
//! response frame.

use alloc::vec::Vec;

use crate::contract::{
    Call1Envelope, Dispatch, Envelope, Kind, OutcomeKind, Reply, RequestCall, RuntimeError,
    WireFormat,
};
use crate::handshake::{self, Facts, Handshake, Handshake1};
use crate::transport::Transport;

/// Serves one protocol implementation over a [`Transport`], reusing its buffers
/// across calls (§4.6 — no per-call allocation on the frame path). Generic over
/// the [`Envelope`]; defaults to the `comline.call` envelope.
pub struct Server<D, W, F = Call1Envelope> {
    dispatch: D,
    format: W,
    envelope: F,
    recv: Vec<u8>,
    body: Vec<u8>,
    response: Vec<u8>,
}

impl<D: Dispatch, W: WireFormat> Server<D, W, Call1Envelope> {
    pub fn new(dispatch: D, format: W) -> Self {
        Self::with_envelope(dispatch, format, Call1Envelope)
    }
}

impl<D: Dispatch, W: WireFormat, F: Envelope> Server<D, W, F> {
    pub fn with_envelope(dispatch: D, format: W, envelope: F) -> Self {
        Self {
            dispatch,
            format,
            envelope,
            recv: Vec::new(),
            body: Vec::new(),
            response: Vec::new(),
        }
    }

    /// Handle one call. `Ok(true)` — a call was served; `Ok(false)` — the
    /// transport closed.
    ///
    /// A request over the transport's limit is
    /// [`RuntimeError::FrameTooLarge`] (the transport is closed after it). A
    /// reply over the limit is sent as a fault instead, so the caller hears
    /// [`RuntimeError::Provider`]: this runtime doesn't log, so a provider
    /// that wants to know checks its replies' size itself.
    pub fn serve_one<T: Transport>(&mut self, transport: &mut T) -> Result<bool, RuntimeError> {
        match transport.recv(&mut self.recv) {
            Ok(()) => {}
            Err(error) if error.is_closed() => return Ok(false),
            Err(error) => return Err(error),
        }

        let req = self
            .envelope
            .decode_request(&self.recv)
            .ok_or(RuntimeError::Envelope)?;
        let request_id = req.request_id;

        // Whatever address the envelope carried, resolve it to an ordinal. An
        // address this side doesn't have is the caller's problem to hear about,
        // not a reason to stop serving — see `dispatched` below.
        let idx = match req.call {
            RequestCall::Id(id) => Some(id),
            RequestCall::Name(name) => self
                .dispatch
                .calls()
                .iter()
                .position(|c| *c == name)
                .map(|i| i as u16),
        };

        self.body.clear();
        let dispatched = {
            let mut reply = Reply::new(&mut self.body);
            match idx {
                Some(idx) => self
                    .dispatch
                    .dispatch(Kind::Id(idx), req.params, &self.format, &mut reply)
                    .map(|()| reply.outcome()),
                None => Err(RuntimeError::UnknownCall),
            }
        };

        // A dispatcher error is a failure of *this call* — an unknown ordinal,
        // params that would not decode — not of the connection. Answering it
        // with a fault keeps the caller from waiting out its timeout for a
        // reply that was never coming, and keeps the loop alive for the next
        // call. (Before this, the `?` here unwound out of `serve`, so one
        // malformed frame took the server down and the caller hung.)
        //
        // What this cannot see is the call's arity: a *one-way* call whose
        // params fail to decode errors here too, and its caller is not reading
        // a response, so a fault frame it never consumes would sit in front of
        // the next one. The dispatcher is the layer that knows — a generated
        // one records `reply.fault()` itself for a request/response call and
        // stays silent for a one-way one, which leaves only `UnknownCall` to
        // reach this fallback. An unknown call already means the two ends
        // disagree about the schema, which is what the connection `Handshake`
        // exists to catch up front.
        let outcome = dispatched.unwrap_or(OutcomeKind::Fault);

        self.response.clear();
        match outcome {
            // A one-way call (`_return: None`): nothing to reply.
            OutcomeKind::None => return Ok(true),
            OutcomeKind::Ok => {
                self.envelope
                    .encode_response_ok(request_id, &self.body, &mut self.response)
            }
            OutcomeKind::Err(id) => {
                self.envelope
                    .encode_response_err(request_id, id, &self.body, &mut self.response)
            }
            OutcomeKind::Fault => self
                .envelope
                .encode_response_fault(request_id, &mut self.response),
        }
        if self.response.len() > transport.max_frame() {
            // Too large to send: the caller hears a fault, not silence.
            self.response.clear();
            self.envelope
                .encode_response_fault(request_id, &mut self.response);
        }
        transport.send(&self.response)?;
        Ok(true)
    }

    /// Serve calls until the transport closes, **without a handshake**: pair
    /// with a [`Client::new_unverified`](crate::client::Client::new_unverified)
    /// peer, or a setup where a mismatch can't happen. [`serve`](Self::serve)
    /// is the checked path.
    pub fn serve_unverified<T: Transport>(
        &mut self,
        transport: &mut T,
    ) -> Result<(), RuntimeError> {
        while self.serve_one(transport)? {}
        Ok(())
    }

    /// Run the `comline.handshake@1` handshake ([`Handshake1`]) against the
    /// connecting peer — refuse (`RuntimeError::Handshake`) on a schema /
    /// wire-format / envelope mismatch — then serve calls until the transport
    /// closes.
    pub fn serve<T: Transport>(
        &mut self,
        transport: &mut T,
        ir_hash: u64,
    ) -> Result<(), RuntimeError> {
        self.serve_with(transport, &mut Handshake1, ir_hash)
    }

    /// Run `handshake`'s provider side ([`Handshake::respond`]), then serve
    /// calls until the transport closes. What generated code emits for a
    /// protocol that declares its handshake.
    ///
    /// The handshake runs within the transport's
    /// [`handshake_timeout`](Transport::handshake_timeout): a peer that
    /// doesn't answer in time is `Err(RuntimeError::Timeout)`. Drop the
    /// transport then: a deadline that ran out part-way through a frame
    /// leaves a byte stream out of step.
    pub fn serve_with<T: Transport, H: Handshake>(
        &mut self,
        transport: &mut T,
        handshake: &mut H,
        ir_hash: u64,
    ) -> Result<(), RuntimeError> {
        let local = Facts::new(ir_hash, self.format.name(), self.envelope.name());
        handshake::respond(handshake, transport, &local)?;
        self.serve_unverified(transport)
    }
}
