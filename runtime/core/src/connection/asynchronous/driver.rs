use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::{Context, Poll};

use alloc::collections::BTreeMap;
use futures_channel::{mpsc, oneshot};
use futures_util::stream::FuturesUnordered;
use futures_util::{FutureExt, StreamExt};

use crate::connection::blocking::call_index;
use crate::connection::{Event, Extensions, State};
use crate::contract::{
    ConnectionEnvelope, ConnectionId, Kind, Outcome, OutcomeKind, ProtocolNumber, RequestCall,
    RuntimeError, TransportCause, TransportOp, WireFormat,
};
use crate::observe::{self, Direction, Observation, Observer, Recovery};
use crate::transport::AsyncTransport;

use super::backlog::{Backlog, Held, Unsent};
use super::gone::Gone;
use super::handle::AsyncHandle;
use super::peer::{Answer, AsyncDispatch, BoxFuture, OwnedOutcome, Timer};

/// What the driver and every handle share.
pub(super) struct Shared<W, F, O> {
    pub(super) format: W,
    pub(super) envelope: F,
    pub(super) id: ConnectionId,
    pub(super) calls: Mutex<Calls<O>>,
    pub(super) commands: mpsc::UnboundedSender<Command>,
    /// The handles that keep the connection alive, and the connection
    /// itself until it runs: the last one gone ends it.
    pub(super) handles: AtomicUsize,
    pub(super) extensions: Mutex<Extensions>,
    /// Calls to the peer that handlers are waiting on.
    pub(super) handlers_waiting: AtomicUsize,
    pub(super) timer: OnceLock<Timer>,
    /// The largest frame this side sends.
    pub(super) max_frame: AtomicUsize,
    /// What [`caller_gone`](super::AsyncPeer::caller_gone) waits on.
    pub(super) gone: Gone,
    pub(super) unsent: Unsent,
}

/// Lock what a handler may have panicked holding. The calls stay whole: only
/// a call's own params, encoded before anything is recorded, can panic there.
/// The extensions are the application's, like the rest of what its handlers
/// share.
pub(super) fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<W, F, O> Shared<W, F, O> {
    pub(super) fn max_frame(&self) -> usize {
        self.max_frame.load(Ordering::Relaxed)
    }
}

impl<W, F, O: Observer> Shared<W, F, O> {
    /// Hand `observation` to the observer, if it observes at all. Takes the
    /// lock on the calls: what holds it already observes through
    /// [`Calls::observer`].
    fn observe(&self, observation: Observation<'_>) {
        if O::EVENTS {
            observe::emit(&mut lock(&self.calls).observer, self.id, observation);
        }
    }
}

pub(super) struct Calls<O> {
    pub(super) state: State,
    pub(super) waiting: BTreeMap<u64, oneshot::Sender<OwnedOutcome>>,
    /// Why the connection ended, once it has.
    pub(super) ended_by: Option<TransportCause>,
    /// What `run` returned, once it has.
    pub(super) outcome: Option<Result<(), RuntimeError>>,
    /// Handles' [`closed`](AsyncHandle::closed) futures, waiting on it.
    pub(super) closers: Vec<oneshot::Sender<Result<(), RuntimeError>>>,
    /// What watches the connection: here, so that what it sees is in order,
    /// whichever thread it happens on.
    pub(super) observer: O,
}

impl<O> Calls<O> {
    /// What a call gets once the connection has ended, or its driver is
    /// gone without saying why.
    pub(super) fn ended(&self, op: TransportOp) -> RuntimeError {
        RuntimeError::Transport {
            cause: self.ended_by.unwrap_or(TransportCause::Shut),
            op,
        }
    }
}

impl<O: Observer> Calls<O> {
    /// Observe a call of this side's failing with `error`, and return it.
    pub(super) fn call_failed(
        &mut self,
        id: ConnectionId,
        request_id: Option<u64>,
        error: RuntimeError,
    ) -> RuntimeError {
        observe::emit(
            &mut self.observer,
            id,
            Observation::CallFailed { request_id, error },
        );
        error
    }

    /// The connection ended: the calls still waiting fail.
    fn fail_waiting(&mut self, id: ConnectionId) {
        let error = self.ended(TransportOp::Recv);
        // Dropping the senders is what tells the callers.
        let waiting = std::mem::take(&mut self.waiting);
        if O::EVENTS {
            for &request_id in waiting.keys() {
                self.call_failed(id, Some(request_id), error);
            }
        }
    }

    /// The connection ended, with `outcome`: calls still waiting fail, and
    /// every `closed` future resolves. Only the first end counts.
    fn finish(
        &mut self,
        id: ConnectionId,
        cause: TransportCause,
        outcome: Result<(), RuntimeError>,
    ) {
        if self.outcome.is_some() {
            return;
        }
        self.ended_by = Some(cause);
        self.outcome = Some(outcome);
        self.fail_waiting(id);
        for closer in self.closers.drain(..) {
            let _ = closer.send(outcome);
        }
    }
}

/// Ends the connection for every handle: with what `run` returned, or,
/// dropped before that (never run, or `run`'s future dropped), as shut.
pub(super) struct End<W, F, O: Observer>(pub(super) Arc<Shared<W, F, O>>);

impl<W, F, O: Observer> End<W, F, O> {
    pub(super) fn finish(&self, cause: TransportCause, outcome: Result<(), RuntimeError>) {
        lock(&self.0.calls).finish(self.0.id, cause, outcome);
        self.0.gone.set();
    }
}

impl<W, F, O: Observer> Drop for End<W, F, O> {
    fn drop(&mut self) {
        self.finish(
            TransportCause::Shut,
            Err(RuntimeError::shut(TransportOp::Recv)),
        );
    }
}

pub(super) enum Command {
    Frame(Vec<u8>),
    Close,
}

/// A protocol's provider, with its handlers' futures boxed so different
/// protocols' dispatchers fit one table.
pub(super) trait Provider<W, F, O>: Send + Sync {
    fn calls(&self) -> &'static [&'static str];
    fn dispatch(
        self: Arc<Self>,
        call: Kind,
        params: Vec<u8>,
        peer: AsyncHandle<W, F, O>,
    ) -> BoxFuture<'static, Result<Answer, RuntimeError>>;
}

impl<D, W, F, O> Provider<W, F, O> for D
where
    D: AsyncDispatch,
    W: WireFormat + Send + Sync + 'static,
    F: ConnectionEnvelope + Send + Sync + 'static,
    O: Observer + Send + 'static,
{
    fn calls(&self) -> &'static [&'static str] {
        AsyncDispatch::calls(self)
    }

    fn dispatch(
        self: Arc<Self>,
        call: Kind,
        params: Vec<u8>,
        peer: AsyncHandle<W, F, O>,
    ) -> BoxFuture<'static, Result<Answer, RuntimeError>> {
        Box::pin(async move { AsyncDispatch::dispatch(&*self, call, &params, &peer).await })
    }
}

pub(super) type Providers<W, F, O> = Vec<Option<Arc<dyn Provider<W, F, O>>>>;

/// A request's provider: its protocol number, the provider, and the call's
/// index there.
type Found<W, F, O> = (ProtocolNumber, Arc<dyn Provider<W, F, O>>, u16);

/// The provider a request is for: by number, or, when the envelope names only
/// the call, the protocol that has a call by that name.
fn find<W, F, O>(
    providers: &Providers<W, F, O>,
    protocol: Option<ProtocolNumber>,
    call: RequestCall<'_>,
) -> Option<Found<W, F, O>> {
    let numbers = match protocol {
        Some(number) => usize::from(number)..usize::from(number) + 1,
        None => 0..providers.len(),
    };
    numbers.into_iter().find_map(|number| {
        let provider = providers.get(number)?.as_ref()?;
        let index = call_index(call, provider.calls())?;
        Some((
            ProtocolNumber::try_from(number).ok()?,
            Arc::clone(provider),
            index,
        ))
    })
}

/// A peer request waiting to start.
pub(super) struct Incoming<W, F, O> {
    protocol: ProtocolNumber,
    request_id: u64,
    /// The frame asked for no reply.
    one_way: bool,
    target: Option<(Arc<dyn Provider<W, F, O>>, u16)>,
    params: Vec<u8>,
}

/// How many bytes of refusals may wait to be written: past it, the peer isn't
/// reading them, and the connection ends.
const MAX_REFUSALS: usize = 1 << 20;

/// A frame waiting to be written, by what it frees once it is.
pub(super) enum Outgoing {
    /// A call or notification of this side's.
    Own(Vec<u8>),
    /// The answer to a request of the peer's.
    Reply(Vec<u8>),
    /// The fault that answers a request over the limit.
    Refusal(Vec<u8>),
}

/// A handler that ended: how long its request was, and its reply frame, if any.
pub(super) struct Served {
    len: usize,
    reply: Option<Vec<u8>>,
}

pub(super) struct Driver<T, W, F, O> {
    pub(super) transport: T,
    pub(super) shared: Arc<Shared<W, F, O>>,
    pub(super) commands: mpsc::UnboundedReceiver<Command>,
    pub(super) providers: Providers<W, F, O>,
    pub(super) limit: usize,
    pub(super) queue: VecDeque<Incoming<W, F, O>>,
    pub(super) running: FuturesUnordered<BoxFuture<'static, Served>>,
    pub(super) outbox: VecDeque<Outgoing>,
    /// The peer's requests, from their arrival until their replies are
    /// written.
    pub(super) unanswered: Held,
    pub(super) max_unanswered: Backlog,
    /// Bytes of [`Refusal`](Outgoing::Refusal)s in `outbox`.
    pub(super) refusals: usize,
    pub(super) unflushed: bool,
    pub(super) closing: bool,
    /// The peer closed: nothing more to read, but what it sent still runs.
    pub(super) peer_gone: bool,
}

impl<T, W, F, O> Driver<T, W, F, O>
where
    T: AsyncTransport,
    W: WireFormat + Send + Sync + 'static,
    F: ConnectionEnvelope + Send + Sync + 'static,
    O: Observer + Send + 'static,
{
    pub(super) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), RuntimeError>> {
        let ended = self.drive(cx);
        if let Poll::Ready(Err(_)) = ended {
            // The connection failed, and the handlers still running are
            // dropped with it. This is their turn to clean up.
            self.shared.gone.set();
            while let Poll::Ready(Some(_)) = self.running.poll_next_unpin(cx) {}
        }
        ended
    }

    fn drive(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), RuntimeError>> {
        // Whether the peer's requests are at their limit, and nothing here can
        // answer one right now.
        let mut stuck = false;
        loop {
            let mut progressed = self.take_commands(cx);

            if !self.closing && !self.peer_gone {
                loop {
                    // At the limit, handlers and writes get a turn before
                    // anything is refused: a peer that's only fast isn't.
                    if self.is_full() && !stuck {
                        break;
                    }
                    match Pin::new(&mut self.transport).poll_next(cx) {
                        Poll::Ready(Some(Ok(frame))) => {
                            progressed = true;
                            self.receive(&frame)?;
                            // One at a time while stuck: a reply may have let
                            // a handler go on.
                            if stuck {
                                break;
                            }
                        }
                        Poll::Ready(Some(Err(error))) => {
                            return Poll::Ready(Err(self.transport_failed(error)));
                        }
                        // The peer is gone, but the requests it sent, even
                        // with the close, still run.
                        Poll::Ready(None) => {
                            progressed = true;
                            self.peer_left();
                            break;
                        }
                        Poll::Pending => break,
                    }
                }
            }

            let mut worked = self.start_queued();
            let closing = self.closing;

            while let Poll::Ready(Some(served)) = self.running.poll_next_unpin(cx) {
                worked = true;
                self.unanswered.bytes -= served.len;
                match served.reply {
                    Some(reply) => {
                        // What its handler sent the peer goes before it.
                        if self.shared.unsent.any() {
                            self.take_commands(cx);
                        }
                        self.unanswered.bytes += reply.len();
                        self.outbox.push_back(Outgoing::Reply(reply));
                    }
                    None => self.unanswered.frames -= 1,
                }
            }

            if self.closing && !closing {
                // A handler closed it: the others get their last turn first.
                continue;
            }

            let unanswered = self.unanswered.frames;
            let written = self.poll_write(cx);
            worked |= self.unanswered.frames < unanswered;
            match written {
                Poll::Ready(Ok(())) => {
                    if self.closing {
                        return Pin::new(&mut self.transport).poll_close(cx).map(|_| Ok(()));
                    }
                }
                // A send that finds the peer gone is a closed stream: what
                // it can't take any more is dropped. A reset, or a frame
                // the transport refused, is an error.
                Poll::Ready(Err(error)) if error.is_closed() => {
                    while let Some(frame) = self.outbox.pop_front() {
                        self.settle(&frame);
                    }
                    self.unflushed = false;
                    if !self.peer_gone {
                        self.peer_left();
                    }
                }
                Poll::Ready(Err(error)) => {
                    return Poll::Ready(Err(self.transport_failed(error)));
                }
                Poll::Pending if self.refusals > MAX_REFUSALS => {
                    let error = RuntimeError::Busy;
                    self.shared.observe(Observation::CutOff { error });
                    return Poll::Ready(Err(error));
                }
                Poll::Pending => {}
            }

            if self.peer_gone
                && self.queue.is_empty()
                && self.running.is_empty()
                && self.outbox.is_empty()
                && !self.unflushed
            {
                return Poll::Ready(Ok(()));
            }

            // Nothing was read when it was full, so it can't wait yet: the
            // transport hasn't been asked to wake it.
            let now_stuck = self.is_full() && !worked;
            progressed |= worked || (now_stuck && !stuck);
            stuck = now_stuck;
            if !progressed {
                return Poll::Pending;
            }
        }
    }

    /// Queue the frames this side's calls have sent, up to a close. Whether
    /// there was anything.
    ///
    /// Always inlined: every pass runs it, and as a call it costs each of the
    /// peer's requests about 2% more instructions.
    #[inline(always)]
    fn take_commands(&mut self, cx: &mut Context<'_>) -> bool {
        let mut taken = false;
        while let Poll::Ready(command) = self.commands.poll_next_unpin(cx) {
            taken = true;
            match command {
                Some(Command::Frame(frame)) => self.outbox.push_back(Outgoing::Own(frame)),
                Some(Command::Close) | None => {
                    self.closing = true;
                    // Handlers run once more before it closes.
                    self.shared.gone.set();
                    break;
                }
            }
        }
        taken
    }

    /// The peer closed. Calls to it fail, waiting or not, so a handler that
    /// calls it back ends instead of waiting forever, and one that waits on
    /// something else is told.
    fn peer_left(&mut self) {
        self.peer_gone = true;
        let mut calls = lock(&self.shared.calls);
        calls.ended_by = Some(TransportCause::Closed);
        observe::emit(&mut calls.observer, self.shared.id, Observation::Closed);
        calls.fail_waiting(self.shared.id);
        drop(calls);
        self.shared.gone.set();
    }

    /// Observe the transport failing with `error`, and return it.
    fn transport_failed(&self, error: RuntimeError) -> RuntimeError {
        self.shared.observe(Observation::TransportFailed {
            error,
            os_error: None,
        });
        error
    }

    fn is_full(&self) -> bool {
        self.max_unanswered.is_full(self.unanswered)
    }

    /// `frame` has been written, or never will be: what it held is free.
    fn settle(&mut self, frame: &Outgoing) {
        match frame {
            Outgoing::Own(frame) => self.shared.unsent.written(frame.len()),
            Outgoing::Reply(frame) => {
                self.unanswered.frames -= 1;
                self.unanswered.bytes -= frame.len();
            }
            Outgoing::Refusal(frame) => self.refusals -= frame.len(),
        }
    }

    /// Route one received frame: a reply to its waiting call, a request to
    /// the queue, or, over the limit, a fault back to its caller. A one-way
    /// request has nobody to tell, so it ends the connection instead of being
    /// lost unseen.
    fn receive(&mut self, frame: &[u8]) -> Result<(), RuntimeError> {
        let full = self.is_full();
        let id = self.shared.id;
        let mut calls = lock(&self.shared.calls);
        observe::emit(
            &mut calls.observer,
            id,
            observe::frame::<O>(Direction::Received, frame),
        );

        let event = match calls.state.receive(&self.shared.envelope, frame) {
            Ok(event) => event,
            Err(error) => {
                observe::emit(&mut calls.observer, id, Observation::FrameRefused { error });
                return Err(error);
            }
        };
        match event {
            Event::Reply {
                request_id,
                outcome,
            } => {
                observe::emit(
                    &mut calls.observer,
                    id,
                    Observation::ReplyReceived {
                        request_id,
                        outcome: outcome.kind(),
                    },
                );
                if let Some(waiter) = calls.waiting.remove(&request_id) {
                    // The caller may have given up meanwhile.
                    let _ = waiter.send(outcome.into());
                }
            }
            Event::Stale => {
                observe::emit(&mut calls.observer, id, Observation::StaleReply);
            }
            Event::Request {
                protocol,
                request,
                one_way,
            } => {
                let request_id = request.request_id;
                // One over the limit is looked up only to say what it was for.
                let found = if full && !O::EVENTS {
                    None
                } else {
                    find(&self.providers, protocol, request.call)
                };
                if O::EVENTS {
                    let call = match (&found, request.call) {
                        (Some((.., index)), _) => Some(*index),
                        (None, RequestCall::Id(id)) => Some(id),
                        (None, RequestCall::Name(_)) => None,
                    };
                    let requested = Observation::RequestReceived {
                        request_id,
                        protocol: found.as_ref().map(|(number, ..)| *number).or(protocol),
                        call,
                    };
                    observe::emit(&mut calls.observer, id, requested);
                }

                if full && one_way {
                    let error = RuntimeError::Busy;
                    observe::emit(&mut calls.observer, id, Observation::CutOff { error });
                    return Err(error);
                }
                if full {
                    observe::emit(
                        &mut calls.observer,
                        id,
                        Observation::Recovered {
                            request_id,
                            recovery: Recovery::TooManyUnanswered,
                        },
                    );
                    observe::emit(
                        &mut calls.observer,
                        id,
                        Observation::Handled {
                            request_id,
                            outcome: OutcomeKind::Fault,
                        },
                    );
                    let mut refusal = Vec::new();
                    self.shared.envelope.encode_reply(
                        protocol.unwrap_or_default(),
                        request_id,
                        &Outcome::Fault,
                        &mut refusal,
                    );
                    self.refusals += refusal.len();
                    self.outbox.push_back(Outgoing::Refusal(refusal));
                    return Ok(());
                }

                self.unanswered.frames += 1;
                self.unanswered.bytes += request.params.len();
                self.queue.push_back(Incoming {
                    protocol: found
                        .as_ref()
                        .map(|(number, ..)| *number)
                        .or(protocol)
                        .unwrap_or_default(),
                    request_id,
                    one_way,
                    target: found.map(|(_, provider, index)| (provider, index)),
                    params: request.params.to_vec(),
                });
            }
        }
        Ok(())
    }

    /// Start queued requests while fewer than `limit` run, or while every
    /// running handler waits on the peer (the next may be what it waits for).
    fn start_queued(&mut self) -> bool {
        let mut started = false;
        while !self.queue.is_empty() {
            let running = self.running.len();
            let all_waiting = self.shared.handlers_waiting.load(Ordering::SeqCst) >= running;
            if running >= self.limit && !all_waiting {
                break;
            }
            let incoming = self.queue.pop_front().unwrap();
            self.running.push(self.serve(incoming));
            started = true;
        }
        started
    }

    fn serve(&self, incoming: Incoming<W, F, O>) -> BoxFuture<'static, Served> {
        let shared = Arc::clone(&self.shared);
        let len = incoming.params.len();
        Box::pin(async move {
            let reply = answer(shared, incoming).await;
            Served { len, reply }
        })
    }

    fn poll_write(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), RuntimeError>> {
        while !self.outbox.is_empty() {
            match Pin::new(&mut self.transport).poll_ready(cx) {
                Poll::Ready(Ok(())) => {}
                other => return other,
            }
            let frame = self.outbox.pop_front().unwrap();
            self.settle(&frame);
            let (Outgoing::Own(frame) | Outgoing::Reply(frame) | Outgoing::Refusal(frame)) = frame;
            self.shared
                .observe(observe::frame::<O>(Direction::Sent, &frame));
            Pin::new(&mut self.transport).start_send(frame)?;
            self.unflushed = true;
        }
        if self.unflushed {
            match Pin::new(&mut self.transport).poll_flush(cx) {
                Poll::Ready(Ok(())) => self.unflushed = false,
                other => return other,
            }
        }
        Poll::Ready(Ok(()))
    }
}

/// Run `incoming`'s handler, and frame its reply, if it has one.
async fn answer<W, F, O>(
    shared: Arc<Shared<W, F, O>>,
    incoming: Incoming<W, F, O>,
) -> Option<Vec<u8>>
where
    W: WireFormat + Send + Sync + 'static,
    F: ConnectionEnvelope + Send + Sync + 'static,
    O: Observer + Send + 'static,
{
    let request_id = incoming.request_id;
    let (answer, recovery) = match incoming.target {
        Some((provider, index)) => {
            let peer = AsyncHandle {
                shared: Arc::clone(&shared),
                from_handler: true,
                owns: false,
            };
            // A panic fails this call, not the connection. As `panics::catch`.
            let dispatched =
                AssertUnwindSafe(provider.dispatch(Kind::Id(index), incoming.params, peer))
                    .catch_unwind()
                    .await;
            match dispatched {
                Ok(Ok(answer)) => {
                    let refused = answer.error().map(Recovery::ParamsRefused);
                    (answer, refused)
                }
                Ok(Err(error)) => (Answer::fault(), Some(observe::failure(Some(error)))),
                Err(_) => (Answer::fault(), Some(observe::failure(None))),
            }
        }
        // A protocol or call this side doesn't have: the caller
        // hears a fault.
        None => (Answer::fault(), Some(Recovery::UnknownCall)),
    };
    if let Some(recovery) = recovery {
        shared.observe(Observation::Recovered {
            request_id,
            recovery,
        });
    }
    shared.observe(Observation::Handled {
        request_id,
        outcome: if incoming.one_way {
            OutcomeKind::None
        } else {
            answer.outcome()
        },
    });

    if incoming.one_way {
        return None;
    }
    let outcome = answer.to_outcome()?;
    let mut frame = Vec::new();
    shared
        .envelope
        .encode_reply(incoming.protocol, request_id, &outcome, &mut frame);
    if frame.len() > shared.max_frame() {
        // Too large to send: the caller hears a fault, not silence.
        shared.observe(Observation::Recovered {
            request_id,
            recovery: Recovery::ReplyTooLarge { len: frame.len() },
        });
        frame.clear();
        shared
            .envelope
            .encode_reply(incoming.protocol, request_id, &Outcome::Fault, &mut frame);
    }
    Some(frame)
}
