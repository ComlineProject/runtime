use alloc::boxed::Box;
use alloc::vec::Vec;
use core::time::Duration;

use serde::Serialize;

use crate::contract::{
    Call, Call2Envelope, ConnectionEnvelope, ConnectionId, Dispatch, Frame, Kind, Outcome,
    OutcomeKind, Peer, ProtocolNumber, Reply, Request, RequestCall, RuntimeError, WireFormat,
};
use crate::handshake::v2::Negotiated;
use crate::handshake::{self, Facts, Handshake, Handshake1};
use crate::observe::{self, Direction, Observation, Observer, Recovery};
use crate::transport::Transport;

use crate::connection::extensions::{next_connection_id, Extensions};
use crate::connection::state::{Event, State};

/// One end of a connection, over a blocking [`Transport`]. Generic over the
/// [`ConnectionEnvelope`]; defaults to `comline.call@2`.
///
/// Register what this side provides with [`provide`](Self::provide), then
/// either [`serve`](Self::serve) the peer, or call it through the [`Peer`]
/// methods: a call waits for its reply and serves the peer's requests
/// meanwhile. Handlers get a [`Handle`] to call the peer back.
///
/// One side does one thing at a time: a request is handled to the end before
/// the next frame is read, and a call made while serving finishes before the
/// request that made it. To call the peer from another thread or task while
/// this one serves, use the async driver
/// ([`AsyncConnection`](crate::connection::AsyncConnection)).
///
/// An [`Observer`] watches it when one is set ([`observed`](Self::observed));
/// the default, `()`, observes nothing and costs nothing.
pub struct Connection<T, W, F = Call2Envelope, O = ()> {
    link: Link<T, W, F, O>,
    providers: Providers<T, W, F, O>,
    /// What the connection's handshake agreed, when it negotiated protocol by
    /// protocol (`comline.handshake@2`): what [`provide`](Self::provide) checks against.
    agreed: Option<Negotiated>,
}

/// The parts of a [`Connection`] a handler borrows mutably while the
/// providers stay borrowed for nested requests.
struct Link<T, W, F, O> {
    transport: T,
    format: W,
    envelope: F,
    state: State,
    id: ConnectionId,
    extensions: Extensions,
    send: Vec<u8>,
    recv: Vec<u8>,
    body: Vec<u8>,
    observer: O,
}

/// This side's providers, by protocol number.
struct Providers<T, W, F, O> {
    table: Vec<Option<BoxedProvider<T, W, F, O>>>,
}

impl<T, W, F, O> Providers<T, W, F, O> {
    /// The provider a request is for, and its call's index there.
    fn find(
        &self,
        protocol: Option<ProtocolNumber>,
        call: RequestCall<'_>,
    ) -> Option<Found<'_, T, W, F, O>> {
        let numbers = match protocol {
            Some(number) => usize::from(number)..usize::from(number) + 1,
            None => 0..self.table.len(),
        };
        numbers.into_iter().find_map(|number| {
            let provider = self.table.get(number)?.as_deref()?;
            let index = call_index(call, provider.calls())?;
            Some((ProtocolNumber::try_from(number).ok()?, provider, index))
        })
    }
}

/// A request's provider: its protocol number, the provider, and the call's
/// index there.
type Found<'a, T, W, F, O> = (ProtocolNumber, &'a dyn Provider<T, W, F, O>, u16);

/// `call`'s index among `calls`: its id, or its name's position.
pub(crate) fn call_index(call: RequestCall<'_>, calls: &[&str]) -> Option<u16> {
    match call {
        RequestCall::Id(id) => Some(id),
        RequestCall::Name(name) => calls.iter().position(|c| *c == name).map(|i| i as u16),
    }
}

type BoxedProvider<T, W, F, O> = Box<dyn Provider<T, W, F, O>>;

/// A [`Dispatch`] with its generic method fixed to this connection's types,
/// so different protocols' dispatchers fit one table.
trait Provider<T, W, F, O> {
    fn calls(&self) -> &'static [&'static str];
    fn dispatch(
        &self,
        call: Kind,
        params: &[u8],
        reply: &mut Reply,
        peer: &mut Handle<'_, T, W, F, O>,
    ) -> Result<(), RuntimeError>;
}

impl<D, T, W, F, O> Provider<T, W, F, O> for D
where
    D: Dispatch,
    T: Transport,
    W: WireFormat,
    F: ConnectionEnvelope,
    O: Observer,
{
    fn calls(&self) -> &'static [&'static str] {
        Dispatch::calls(self)
    }

    fn dispatch(
        &self,
        call: Kind,
        params: &[u8],
        reply: &mut Reply,
        peer: &mut Handle<'_, T, W, F, O>,
    ) -> Result<(), RuntimeError> {
        self.dispatch_with(call, params, reply, peer)
    }
}

/// What a handler on a [`Connection`] is given: the connection it was called
/// on, to call the peer back or reach its [`Extensions`]. While a call made
/// through it waits, the peer's requests keep being served.
pub struct Handle<'a, T, W, F, O = ()> {
    link: &'a mut Link<T, W, F, O>,
    providers: &'a Providers<T, W, F, O>,
}

impl<T: Transport, W: WireFormat> Connection<T, W, Call2Envelope> {
    /// Dial: run the `comline.handshake@1` handshake's consumer side over `transport`,
    /// with `comline.call@2`. Refuses (`RuntimeError::Handshake`) on a schema,
    /// format or envelope mismatch.
    pub fn connect(transport: T, format: W, ir_hash: u64) -> Result<Self, RuntimeError> {
        Self::connect_with(transport, format, Call2Envelope, &mut Handshake1, ir_hash)
    }

    /// Answer: run the `comline.handshake@1` handshake's provider side over
    /// `transport`, with `comline.call@2`.
    pub fn accept(transport: T, format: W, ir_hash: u64) -> Result<Self, RuntimeError> {
        Self::accept_with(transport, format, Call2Envelope, &mut Handshake1, ir_hash)
    }

    /// A connection over `transport` **without a handshake**, with
    /// `comline.call@2`. A mismatch then surfaces later as a decode or envelope
    /// error.
    pub fn new_unverified(transport: T, format: W) -> Self {
        Self::with_envelope_unverified(transport, format, Call2Envelope)
    }
}

impl<T: Transport, W: WireFormat, F: ConnectionEnvelope> Connection<T, W, F> {
    /// [`new_unverified`](Connection::new_unverified) with another envelope.
    pub fn with_envelope_unverified(transport: T, format: W, envelope: F) -> Self {
        Self {
            link: Link {
                transport,
                format,
                envelope,
                state: State::default(),
                id: next_connection_id(),
                extensions: Extensions::default(),
                send: Vec::new(),
                recv: Vec::new(),
                body: Vec::new(),
                observer: (),
            },
            providers: Providers { table: Vec::new() },
            agreed: None,
        }
    }

    /// The same connection, watched by `observer`.
    ///
    /// # Panics
    ///
    /// If anything is already [provided](Self::provide): set the observer
    /// first, since the providers' handles carry its type.
    pub fn observed<O: Observer>(self, observer: O) -> Connection<T, W, F, O> {
        assert!(
            self.providers.table.is_empty(),
            "set a connection's observer before providing on it"
        );
        let Link {
            transport,
            format,
            envelope,
            state,
            id,
            extensions,
            send,
            recv,
            body,
            observer: (),
        } = self.link;
        Connection {
            link: Link {
                transport,
                format,
                envelope,
                state,
                id,
                extensions,
                send,
                recv,
                body,
                observer,
            },
            providers: Providers { table: Vec::new() },
            agreed: self.agreed,
        }
    }

    /// Dial with `handshake` ([`Handshake::initiate`]), within the
    /// transport's [`handshake_timeout`](Transport::handshake_timeout): a
    /// peer that doesn't answer in time is `Err(RuntimeError::Timeout)`.
    pub fn connect_with<H: Handshake>(
        mut transport: T,
        format: W,
        envelope: F,
        handshake: &mut H,
        ir_hash: u64,
    ) -> Result<Self, RuntimeError> {
        let local = Facts::new(ir_hash, format.name(), envelope.name());
        handshake::initiate(handshake, &mut transport, &local)?;
        let agreed = handshake.agreed().cloned();
        let mut conn = Self::with_envelope_unverified(transport, format, envelope);
        conn.agreed = agreed;
        Ok(conn)
    }

    /// Answer with `handshake` ([`Handshake::respond`]), within the
    /// transport's [`handshake_timeout`](Transport::handshake_timeout), as
    /// [`connect_with`](Self::connect_with).
    pub fn accept_with<H: Handshake>(
        mut transport: T,
        format: W,
        envelope: F,
        handshake: &mut H,
        ir_hash: u64,
    ) -> Result<Self, RuntimeError> {
        let local = Facts::new(ir_hash, format.name(), envelope.name());
        handshake::respond(handshake, &mut transport, &local)?;
        let agreed = handshake.agreed().cloned();
        let mut conn = Self::with_envelope_unverified(transport, format, envelope);
        conn.agreed = agreed;
        Ok(conn)
    }
}

impl<T: Transport, W: WireFormat, F: ConnectionEnvelope, O: Observer> Connection<T, W, F, O> {
    /// Provide `protocol` on this connection: the peer's requests to it go to
    /// `dispatcher`. Replaces one already registered for it.
    ///
    /// On a connection whose handshake ran `comline.handshake@2`, a protocol the
    /// handshake didn't accept is refused with [`RuntimeError::Unavailable`],
    /// and nothing is registered: one this end's Hello didn't list (a Hello
    /// for a subset leaves protocols out), or one the peer refused
    /// ([`Negotiated::check_provide`]). A connection with no such handshake
    /// (`comline.handshake@1`, `none`, or [`new_unverified`](Connection::new_unverified))
    /// has nothing to check against and takes any protocol.
    ///
    /// Direction isn't checked here: a Hello entry says nothing about who
    /// implements a protocol, so the generated code checks that a side
    /// provides only what it provides.
    pub fn provide<D: Dispatch + 'static>(
        &mut self,
        protocol: ProtocolNumber,
        dispatcher: D,
    ) -> Result<(), RuntimeError> {
        if let Some(agreed) = &self.agreed {
            agreed.check_provide(protocol)?;
        }
        let index = usize::from(protocol);
        if self.providers.table.len() <= index {
            self.providers.table.resize_with(index + 1, || None);
        }
        self.providers.table[index] = Some(Box::new(dispatcher));
        Ok(())
    }

    /// Handle the peer's next frame. `Ok(true)`: one was handled;
    /// `Ok(false)`: the transport closed ([`RuntimeError::is_closed`]); a
    /// reset or other transport failure is an error. A frame over the transport's limit
    /// is [`RuntimeError::FrameTooLarge`], and the transport is closed after
    /// it.
    pub fn serve_one(&mut self) -> Result<bool, RuntimeError> {
        match self.link.transport.recv(&mut self.link.recv) {
            Ok(()) => self.link.received(),
            Err(error) if error.is_closed() => {
                observe::emit(&mut self.link.observer, self.link.id, Observation::Closed);
                return Ok(false);
            }
            Err(error) => return Err(self.link.transport_failed(error)),
        }
        self.link.handle_frame(&self.providers)?;
        Ok(true)
    }

    /// Serve the peer until the transport closes.
    pub fn serve(&mut self) -> Result<(), RuntimeError> {
        while self.serve_one()? {}
        Ok(())
    }

    /// The underlying transport, e.g. to close it or read its peer address.
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.link.transport
    }

    /// Consume the connection, returning its transport.
    pub fn into_transport(self) -> T {
        self.link.transport
    }

    /// The connection's observer, e.g. to read what it counted.
    pub fn observer(&self) -> &O {
        &self.link.observer
    }

    pub fn observer_mut(&mut self) -> &mut O {
        &mut self.link.observer
    }
}

impl<T: Transport, W: WireFormat, F: ConnectionEnvelope, O: Observer> Peer
    for Connection<T, W, F, O>
{
    type Format = W;

    fn format(&self) -> &W {
        &self.link.format
    }

    fn id(&self) -> ConnectionId {
        self.link.id
    }

    fn call<P: Serialize + ?Sized>(
        &mut self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
    ) -> Result<(Outcome<'_>, &W), RuntimeError> {
        self.link
            .call(&self.providers, protocol, call, params, None)
    }

    fn call_with_timeout<P: Serialize + ?Sized>(
        &mut self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
        timeout: Duration,
    ) -> Result<(Outcome<'_>, &W), RuntimeError> {
        self.link
            .call(&self.providers, protocol, call, params, Some(timeout))
    }

    fn notify<P: Serialize + ?Sized>(
        &mut self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
    ) -> Result<(), RuntimeError> {
        self.link.notify(protocol, call, params)
    }

    fn extensions(&mut self) -> &mut Extensions {
        &mut self.link.extensions
    }
}

impl<T: Transport, W: WireFormat, F: ConnectionEnvelope, O: Observer> Peer
    for Handle<'_, T, W, F, O>
{
    type Format = W;

    fn format(&self) -> &W {
        &self.link.format
    }

    fn id(&self) -> ConnectionId {
        self.link.id
    }

    fn call<P: Serialize + ?Sized>(
        &mut self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
    ) -> Result<(Outcome<'_>, &W), RuntimeError> {
        self.link.call(self.providers, protocol, call, params, None)
    }

    fn call_with_timeout<P: Serialize + ?Sized>(
        &mut self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
        timeout: Duration,
    ) -> Result<(Outcome<'_>, &W), RuntimeError> {
        self.link
            .call(self.providers, protocol, call, params, Some(timeout))
    }

    fn notify<P: Serialize + ?Sized>(
        &mut self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
    ) -> Result<(), RuntimeError> {
        self.link.notify(protocol, call, params)
    }

    fn extensions(&mut self) -> &mut Extensions {
        &mut self.link.extensions
    }
}

impl<T: Transport, W: WireFormat, F: ConnectionEnvelope, O: Observer> Link<T, W, F, O> {
    fn call<P: Serialize + ?Sized>(
        &mut self,
        providers: &Providers<T, W, F, O>,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
        timeout: Option<Duration>,
    ) -> Result<(Outcome<'_>, &W), RuntimeError> {
        let request_id = self.frame_call(protocol, call, params, true)?;
        if let Err(error) = self.transport.send(&self.send) {
            self.state.abandon(request_id);
            let error = self.transport_failed(error);
            return Err(self.call_failed(Some(request_id), error));
        }
        self.sent();
        self.wait(providers, request_id, timeout)?;
        match self.envelope.decode(&self.recv) {
            Some(Frame::Reply { outcome, .. }) => {
                observe::emit(
                    &mut self.observer,
                    self.id,
                    Observation::ReplyReceived {
                        request_id,
                        outcome: outcome.kind(),
                    },
                );
                Ok((outcome, &self.format))
            }
            _ => {
                // Not `call_failed`: the arm above keeps `self.recv` borrowed.
                let error = RuntimeError::Envelope;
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
        }
    }

    fn notify<P: Serialize + ?Sized>(
        &mut self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
    ) -> Result<(), RuntimeError> {
        let request_id = self.frame_call(protocol, call, params, false)?;
        match self.transport.send(&self.send) {
            Ok(()) => {
                self.sent();
                Ok(())
            }
            Err(error) => {
                let error = self.transport_failed(error);
                Err(self.call_failed(Some(request_id), error))
            }
        }
    }

    /// Frame a call into `self.send` and return its request id. One over
    /// the transport's limit is taken back: no request id is spent, nothing
    /// waits and nothing is sent, so the connection keeps working.
    fn frame_call<P: Serialize + ?Sized>(
        &mut self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
        expects_reply: bool,
    ) -> Result<u64, RuntimeError> {
        observe::emit(&mut self.observer, self.id, Observation::Encoding);
        let request_id = match self.state.encode_request(
            &self.envelope,
            protocol,
            call,
            params,
            &self.format,
            expects_reply,
            &mut self.send,
        ) {
            Ok(request_id) => request_id,
            Err(error) => return Err(self.call_failed(None, error)),
        };
        if self.send.len() > self.transport.max_frame() {
            self.state.retract(request_id);
            return Err(self.call_failed(None, RuntimeError::FrameTooLarge));
        }
        observe::emit(
            &mut self.observer,
            self.id,
            Observation::CallSent {
                request_id,
                protocol: Some(protocol),
                call: call.id,
                one_way: !expects_reply,
                len: self.send.len(),
            },
        );
        Ok(request_id)
    }

    /// Observe the frame in `self.send` as sent.
    #[inline(always)]
    fn sent(&mut self) {
        observe::emit(
            &mut self.observer,
            self.id,
            observe::frame::<O>(Direction::Sent, &self.send),
        );
    }

    /// Observe the frame in `self.recv` as received.
    #[inline(always)]
    fn received(&mut self) {
        observe::emit(
            &mut self.observer,
            self.id,
            observe::frame::<O>(Direction::Received, &self.recv),
        );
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

    /// Observe a call of this side's failing with `error`, and return it.
    #[inline(always)]
    fn call_failed(&mut self, request_id: Option<u64>, error: RuntimeError) -> RuntimeError {
        observe::emit(
            &mut self.observer,
            self.id,
            Observation::CallFailed { request_id, error },
        );
        error
    }

    /// Read frames, serving the peer's requests, until the reply to
    /// `request_id` is in `self.recv`.
    fn wait(
        &mut self,
        providers: &Providers<T, W, F, O>,
        request_id: u64,
        timeout: Option<Duration>,
    ) -> Result<(), RuntimeError> {
        #[cfg(feature = "std")]
        let deadline = timeout.map(|t| std::time::Instant::now() + t);
        loop {
            let received = match timeout {
                None => self.transport.recv(&mut self.recv).map(|()| true),
                Some(_timeout) => {
                    #[cfg(feature = "std")]
                    let _timeout = deadline
                        .unwrap()
                        .saturating_duration_since(std::time::Instant::now());
                    self.transport.recv_timeout(&mut self.recv, _timeout)
                }
            };
            match received {
                Ok(true) => self.received(),
                Ok(false) => {
                    self.state.abandon(request_id);
                    return Err(self.call_failed(Some(request_id), RuntimeError::Timeout));
                }
                Err(error) => {
                    self.state.abandon(request_id);
                    let error = self.transport_failed(error);
                    return Err(self.call_failed(Some(request_id), error));
                }
            }
            match self.handle_frame(providers) {
                Ok(Some(id)) if id == request_id => return Ok(()),
                Ok(_) => {}
                Err(error) => return Err(self.call_failed(Some(request_id), error)),
            }
        }
    }

    /// Act on the frame in `self.recv`: serve a request, or report which
    /// waiting call a reply completes (leaving it in `self.recv`).
    fn handle_frame(
        &mut self,
        providers: &Providers<T, W, F, O>,
    ) -> Result<Option<u64>, RuntimeError> {
        // A handler may receive frames of its own (a nested call), so the
        // request's bytes move out of `recv` while it runs.
        let frame = core::mem::take(&mut self.recv);
        let handled = match self.state.receive(&self.envelope, &frame) {
            Ok(Event::Request {
                protocol,
                request,
                one_way,
            }) => self
                .serve_request(providers, protocol, request, one_way)
                .map(|()| None),
            Ok(Event::Reply { request_id, .. }) => Ok(Some(request_id)),
            Ok(Event::Stale) => {
                observe::emit(&mut self.observer, self.id, Observation::StaleReply);
                Ok(None)
            }
            Err(error) => {
                observe::emit(
                    &mut self.observer,
                    self.id,
                    Observation::FrameRefused { error },
                );
                Err(error)
            }
        };
        self.recv = frame;
        handled
    }

    fn serve_request(
        &mut self,
        providers: &Providers<T, W, F, O>,
        protocol: Option<ProtocolNumber>,
        request: Request<'_>,
        one_way: bool,
    ) -> Result<(), RuntimeError> {
        let mut body = core::mem::take(&mut self.body);
        body.clear();
        let target = providers.find(protocol, request.call);
        observe::emit(
            &mut self.observer,
            self.id,
            Observation::RequestReceived {
                request_id: request.request_id,
                protocol: target.map(|(number, ..)| number),
                call: target.map(|(.., index)| index),
            },
        );
        let outcome = {
            let mut reply = Reply::new(&mut body);
            let dispatched = match target {
                Some((_, provider, index)) => {
                    let mut handle = Handle {
                        link: self,
                        providers,
                    };
                    provider
                        .dispatch(Kind::Id(index), request.params, &mut reply, &mut handle)
                        .map(|()| reply.outcome())
                }
                // A protocol or call this side doesn't provide: the caller
                // hears a fault, as for an unknown call (see
                // `Server::serve_one`).
                None => Err(RuntimeError::UnknownCall),
            };
            match dispatched {
                Ok(outcome) => outcome,
                Err(error) => {
                    // A dispatcher answers a call id it doesn't have with
                    // `UnknownCall` too.
                    let recovery = match error {
                        RuntimeError::UnknownCall => Recovery::UnknownCall,
                        error => Recovery::HandlerFailed(error),
                    };
                    observe::emit(
                        &mut self.observer,
                        self.id,
                        Observation::Recovered {
                            request_id: request.request_id,
                            recovery,
                        },
                    );
                    OutcomeKind::Fault
                }
            }
        };
        observe::emit(
            &mut self.observer,
            self.id,
            Observation::Handled {
                request_id: request.request_id,
                outcome: if one_way { OutcomeKind::None } else { outcome },
            },
        );
        let protocol = target
            .map(|(number, ..)| number)
            .or(protocol)
            .unwrap_or_default();

        let outcome = match outcome {
            _ if one_way => None,
            OutcomeKind::None => None,
            OutcomeKind::Ok => Some(Outcome::Ok(&body)),
            OutcomeKind::Err(id) => Some(Outcome::Err { id, body: &body }),
            OutcomeKind::Fault => Some(Outcome::Fault),
        };
        let sent = match outcome {
            Some(outcome) => {
                self.state.encode_reply(
                    &self.envelope,
                    protocol,
                    request.request_id,
                    &outcome,
                    &mut self.send,
                );
                if self.send.len() > self.transport.max_frame() {
                    // Too large to send: the caller hears a fault, not
                    // silence, and an observer hears why.
                    observe::emit(
                        &mut self.observer,
                        self.id,
                        Observation::Recovered {
                            request_id: request.request_id,
                            recovery: Recovery::ReplyTooLarge {
                                len: self.send.len(),
                            },
                        },
                    );
                    self.state.encode_reply(
                        &self.envelope,
                        protocol,
                        request.request_id,
                        &Outcome::Fault,
                        &mut self.send,
                    );
                }
                match self.transport.send(&self.send) {
                    Ok(()) => {
                        self.sent();
                        Ok(())
                    }
                    Err(error) => Err(self.transport_failed(error)),
                }
            }
            None => Ok(()),
        };
        self.body = body;
        sent
    }
}
