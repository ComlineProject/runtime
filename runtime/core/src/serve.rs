//! Provider-side serving: read a request frame, dispatch it, write the
//! response frame.

use alloc::vec::Vec;

use crate::connection::extensions::next_connection_id;
use crate::contract::{
    Call1Envelope, ConnectionId, Dispatch, Envelope, Kind, OutcomeKind, Reply, RequestCall,
    RuntimeError, WireFormat,
};
use crate::handshake::{self, Facts, Handshake, Handshake1};
use crate::observe::{self, DefaultObserver, Direction, Observation, Observer, Recovery};
use crate::panics;
use crate::transport::Transport;

/// Serves one protocol implementation over a [`Transport`], reusing its buffers
/// across calls (§4.6 — no per-call allocation on the frame path). Generic over
/// the [`Envelope`]; defaults to the `comline.call` envelope.
///
/// An [`Observer`] watches it, set with [`observed`](Self::observed), or else the
/// [`DefaultObserver`].
/// Each transport given to [`serve`](Self::serve), [`serve_with`](Self::serve_with)
/// or [`serve_unverified`](Self::serve_unverified) is a connection of its own,
/// with its own [`id`](Self::id); [`serve_one`](Self::serve_one) goes on under
/// the current one.
pub struct Server<D, W, F = Call1Envelope, O = DefaultObserver> {
    dispatch: D,
    format: W,
    envelope: F,
    recv: Vec<u8>,
    body: Vec<u8>,
    response: Vec<u8>,
    id: ConnectionId,
    observer: O,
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
            id: next_connection_id(),
            observer: DefaultObserver::default(),
        }
    }

    /// The same server, watched by `observer`.
    pub fn observed<O: Observer>(self, observer: O) -> Server<D, W, F, O> {
        Server {
            dispatch: self.dispatch,
            format: self.format,
            envelope: self.envelope,
            recv: self.recv,
            body: self.body,
            response: self.response,
            id: self.id,
            observer,
        }
    }
}

impl<D: Dispatch, W: WireFormat, F: Envelope, O: Observer> Server<D, W, F, O> {
    /// The id the connection being served is observed under.
    pub fn id(&self) -> ConnectionId {
        self.id
    }

    /// The server's observer, e.g. to read what it counted.
    pub fn observer(&self) -> &O {
        &self.observer
    }

    pub fn observer_mut(&mut self) -> &mut O {
        &mut self.observer
    }

    /// Observe `transport` failing with `error`, and return it.
    #[inline(always)]
    fn transport_failed<T: Transport>(
        &mut self,
        transport: &T,
        error: RuntimeError,
    ) -> RuntimeError {
        if O::EVENTS {
            let os_error = transport.os_error();
            self.observer
                .observe(self.id, &Observation::TransportFailed { error, os_error });
        }
        error
    }

    /// Handle one call. `Ok(true)` — a call was served; `Ok(false)` — the
    /// transport closed.
    ///
    /// A request over the transport's limit is
    /// [`RuntimeError::FrameTooLarge`] (the transport is closed after it). A
    /// reply over the limit is sent as a fault instead, so the caller hears
    /// [`RuntimeError::Provider`], and an observer hears
    /// [`Recovery::ReplyTooLarge`].
    pub fn serve_one<T: Transport>(&mut self, transport: &mut T) -> Result<bool, RuntimeError> {
        match transport.recv(&mut self.recv) {
            Ok(()) => observe::emit(
                &mut self.observer,
                self.id,
                observe::frame::<O>(Direction::Received, &self.recv),
            ),
            Err(error) if error.is_closed() => {
                observe::emit(&mut self.observer, self.id, Observation::Closed);
                return Ok(false);
            }
            Err(error) => return Err(self.transport_failed(transport, error)),
        }

        let Some(req) = self.envelope.decode_request(&self.recv) else {
            let error = RuntimeError::Envelope;
            observe::emit(
                &mut self.observer,
                self.id,
                Observation::FrameRefused { error },
            );
            return Err(error);
        };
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
        observe::emit(
            &mut self.observer,
            self.id,
            Observation::RequestReceived {
                request_id,
                protocol: None,
                call: idx,
            },
        );

        self.body.clear();
        // An error the dispatcher returns, or a panic, fails *this call*, not
        // the connection: a fault answers it, so the caller doesn't wait out its
        // timeout for a reply that was never coming, and the loop goes on to
        // the next call.
        //
        // What this can't see is the call's arity: a *one-way* call that
        // errors here is answered too, and its caller finds that fault ahead of
        // the reply to its next call. `Client` skips it; one that doesn't is a
        // reply behind from then on. The dispatcher is the layer that knows. A
        // generated one records `reply.failed(error)` for a request/response
        // call and `reply.dropped(error)` for a one-way one, which leaves an
        // unknown call and an answer that doesn't encode to be errors. An
        // unknown call already means the two ends disagree about the schema,
        // which is what the connection `Handshake` exists to catch up front.
        let (outcome, recovery) = {
            let mut reply = Reply::new(&mut self.body);
            let dispatched = match idx {
                Some(idx) => panics::catch(|| {
                    self.dispatch
                        .dispatch(Kind::Id(idx), req.params, &self.format, &mut reply)
                }),
                None => Some(Err(RuntimeError::UnknownCall)),
            };
            observe::settle(dispatched, &reply)
        };
        if let Some(recovery) = recovery {
            observe::emit(
                &mut self.observer,
                self.id,
                Observation::Recovered {
                    request_id,
                    recovery,
                },
            );
        }
        observe::emit(
            &mut self.observer,
            self.id,
            Observation::Handled {
                request_id,
                outcome,
            },
        );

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
            observe::emit(
                &mut self.observer,
                self.id,
                Observation::Recovered {
                    request_id,
                    recovery: Recovery::ReplyTooLarge {
                        len: self.response.len(),
                    },
                },
            );
            self.response.clear();
            self.envelope
                .encode_response_fault(request_id, &mut self.response);
        }
        if let Err(error) = transport.send(&self.response) {
            return Err(self.transport_failed(transport, error));
        }
        observe::emit(
            &mut self.observer,
            self.id,
            observe::frame::<O>(Direction::Sent, &self.response),
        );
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
        self.id = next_connection_id();
        self.serve_calls(transport)
    }

    /// Serve calls until the transport closes, under the current id.
    fn serve_calls<T: Transport>(&mut self, transport: &mut T) -> Result<(), RuntimeError> {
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
        self.id = next_connection_id();
        let local = Facts::new(ir_hash, self.format.name(), self.envelope.name());
        handshake::respond(handshake, transport, &local, &mut self.observer, self.id)?;
        self.serve_calls(transport)
    }
}
