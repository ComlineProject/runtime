use alloc::boxed::Box;
use alloc::vec::Vec;
use core::time::Duration;

use serde::Serialize;

use crate::contract::{
    Call, Call2Envelope, ConnectionEnvelope, ConnectionId, Dispatch, Frame, Kind, Outcome,
    OutcomeKind, Peer, ProtocolNumber, Reply, Request, RequestCall, RuntimeError, WireFormat,
};
use crate::handshake::v2::Negotiated;
use crate::handshake::{Handshake, Handshake1};
use crate::observe::{self, DefaultObserver, Direction, Observation, Observer, Recovery};
use crate::panics;
use crate::transport::{TimeLimit, Transport};

use crate::connection::extensions::Extensions;
use crate::connection::state::{Event, State};

mod builder;

pub use builder::ConnectionBuilder;

/// How many of the peer's requests a [`Connection`] handles inside one
/// another, unless it's set up otherwise
/// ([`ConnectionBuilder::max_nested`], [`Connection::set_max_nested`]).
///
/// Each one takes stack: on a 2 MiB thread, Rust's default, this leaves
/// 64 KiB for each.
pub const DEFAULT_MAX_NESTED: usize = 32;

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
/// Nor does it read while it sends. When both ends send more than the
/// medium's buffers hold at the same time, each waits for the other to read:
/// for good, unless a timeout ends it
/// ([`call_with_timeout`](Peer::call_with_timeout), or the transport's own,
/// as [`Tcp::with_send_timeout`](crate::transport::Tcp::with_send_timeout)).
/// The async driver reads while it sends.
///
/// **Nested requests are limited.** While a handler waits on a call to the
/// peer, the peer's next request is handled inside it, on the same stack.
/// Past [`DEFAULT_MAX_NESTED`] of them ([`set_max_nested`](Self::set_max_nested)
/// sets another limit) a request is answered with a fault and its handler
/// doesn't run, so the peer doesn't decide how much stack is used.
///
/// An [`Observer`] watches it, set before its handshake
/// ([`builder`](Self::builder)), or else the [`DefaultObserver`].
pub struct Connection<T, W, F = Call2Envelope, O = DefaultObserver> {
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
    /// How many of the peer's requests may be handled inside one another.
    max_nested: usize,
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
pub struct Handle<'a, T, W, F, O = DefaultObserver> {
    link: &'a mut Link<T, W, F, O>,
    providers: &'a Providers<T, W, F, O>,
    /// How many requests are being handled, this handler's included. Passed
    /// down instead of counted on the link, so a handler that panics can't
    /// leave it wrong.
    nested: usize,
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
        Self::builder(transport, format, envelope).unverified()
    }

    /// Dial with `handshake`: [`ConnectionBuilder::connect`].
    pub fn connect_with<H: Handshake>(
        transport: T,
        format: W,
        envelope: F,
        handshake: &mut H,
        ir_hash: u64,
    ) -> Result<Self, RuntimeError> {
        Self::builder(transport, format, envelope).connect(handshake, ir_hash)
    }

    /// Answer with `handshake`: [`ConnectionBuilder::accept`].
    pub fn accept_with<H: Handshake>(
        transport: T,
        format: W,
        envelope: F,
        handshake: &mut H,
        ir_hash: u64,
    ) -> Result<Self, RuntimeError> {
        Self::builder(transport, format, envelope).accept(handshake, ir_hash)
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
        self.link.handle_frame(&self.providers, 0)?;
        Ok(true)
    }

    /// Serve the peer until the transport closes.
    pub fn serve(&mut self) -> Result<(), RuntimeError> {
        while self.serve_one()? {}
        Ok(())
    }

    /// Handle at most `limit` of the peer's requests inside one another
    /// (at least 1), instead of [`DEFAULT_MAX_NESTED`]. Only a request that
    /// arrives while a handler waits on a call to the peer nests.
    ///
    /// Past it, a request is answered with a fault, or dropped if its frame
    /// says it's one-way, without running its handler, and an observer hears
    /// [`Recovery::NestedTooDeep`]. The connection goes on. Raise it only as
    /// far as the stack of the thread that serves allows.
    pub fn set_max_nested(&mut self, limit: usize) {
        self.link.max_nested = limit.max(1);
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
            .call(&self.providers, 0, protocol, call, params, None)
    }

    fn call_with_timeout<P: Serialize + ?Sized>(
        &mut self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
        timeout: Duration,
    ) -> Result<(Outcome<'_>, &W), RuntimeError> {
        self.link
            .call(&self.providers, 0, protocol, call, params, Some(timeout))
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
        self.link
            .call(self.providers, self.nested, protocol, call, params, None)
    }

    fn call_with_timeout<P: Serialize + ?Sized>(
        &mut self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
        timeout: Duration,
    ) -> Result<(Outcome<'_>, &W), RuntimeError> {
        self.link.call(
            self.providers,
            self.nested,
            protocol,
            call,
            params,
            Some(timeout),
        )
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
    /// Call the peer, from inside `nested` of its requests.
    fn call<P: Serialize + ?Sized>(
        &mut self,
        providers: &Providers<T, W, F, O>,
        nested: usize,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
        timeout: Option<Duration>,
    ) -> Result<(Outcome<'_>, &W), RuntimeError> {
        let limit = TimeLimit::start(timeout);
        let request_id = self.frame_call(protocol, call, params, true)?;
        let sent = match limit.left() {
            None => self.transport.send(&self.send),
            Some(left) => self.transport.send_timeout(&self.send, left),
        };
        if let Err(error) = sent {
            self.state.abandon(request_id);
            let error = self.transport_failed(error);
            return Err(self.call_failed(Some(request_id), error));
        }
        self.sent();
        self.wait(providers, nested, request_id, limit)?;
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
    ///
    /// The time is checked here before each read, not only by the read:
    /// serving a request takes time too, and a read that finds a frame
    /// waiting doesn't time out.
    fn wait(
        &mut self,
        providers: &Providers<T, W, F, O>,
        nested: usize,
        request_id: u64,
        limit: TimeLimit,
    ) -> Result<(), RuntimeError> {
        loop {
            let received = match limit.left() {
                None => self.transport.recv(&mut self.recv).map(|()| true),
                Some(left) if left.is_zero() => Ok(false),
                Some(left) => self.transport.recv_timeout(&mut self.recv, left),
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
            match self.handle_frame(providers, nested) {
                Ok(Some(id)) if id == request_id => return Ok(()),
                Ok(_) => {}
                Err(error) => return Err(self.call_failed(Some(request_id), error)),
            }
        }
    }

    /// Act on the frame in `self.recv`: serve a request, or report which
    /// waiting call a reply completes (leaving it in `self.recv`). `nested`
    /// of the peer's requests are being handled already.
    fn handle_frame(
        &mut self,
        providers: &Providers<T, W, F, O>,
        nested: usize,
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
                .serve_request(providers, nested, protocol, request, one_way)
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
        nested: usize,
        protocol: Option<ProtocolNumber>,
        request: Request<'_>,
        one_way: bool,
    ) -> Result<(), RuntimeError> {
        let mut body = core::mem::take(&mut self.body);
        body.clear();
        // What the request is for: what it resolved to here, or, when this
        // side doesn't provide it, the numbers in its frame.
        let target = providers.find(protocol, request.call);
        let protocol = target.map(|(number, ..)| number).or(protocol);
        let call = match (target, request.call) {
            (Some((.., index)), _) => Some(index),
            (None, RequestCall::Id(id)) => Some(id),
            (None, RequestCall::Name(_)) => None,
        };
        observe::emit(
            &mut self.observer,
            self.id,
            Observation::RequestReceived {
                request_id: request.request_id,
                protocol,
                call,
            },
        );
        let (outcome, recovery) = match target {
            Some((_, provider, index)) if nested < self.max_nested => {
                let mut reply = Reply::new(&mut body);
                let mut handle = Handle {
                    link: self,
                    providers,
                    nested: nested + 1,
                };
                let dispatched = panics::catch(|| {
                    provider.dispatch(Kind::Id(index), request.params, &mut reply, &mut handle)
                });
                observe::settle(dispatched, &reply)
            }
            // One level deeper takes more stack, and the peer decides how
            // many there are.
            Some(_) => (OutcomeKind::Fault, Some(Recovery::NestedTooDeep)),
            // A protocol or call this side doesn't provide: the caller
            // hears a fault, as for an unknown call (see
            // `Server::serve_one`).
            None => (OutcomeKind::Fault, Some(Recovery::UnknownCall)),
        };
        if let Some(recovery) = recovery {
            observe::emit(
                &mut self.observer,
                self.id,
                Observation::Recovered {
                    request_id: request.request_id,
                    recovery,
                },
            );
        }
        observe::emit(
            &mut self.observer,
            self.id,
            Observation::Handled {
                request_id: request.request_id,
                outcome: if one_way { OutcomeKind::None } else { outcome },
            },
        );
        let protocol = protocol.unwrap_or_default();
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
