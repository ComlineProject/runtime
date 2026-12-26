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
    ConnectionEnvelope, ConnectionId, Kind, Outcome, ProtocolNumber, RuntimeError, TransportCause,
    TransportOp, WireFormat,
};

use crate::transport::AsyncTransport;

use super::backlog::{Backlog, Held, Unsent};
use super::gone::Gone;
use super::handle::AsyncHandle;
use super::peer::{Answer, AsyncDispatch, BoxFuture, OwnedOutcome, Timer};

/// What the driver and every handle share.
pub(super) struct Shared<W, F> {
    pub(super) format: W,
    pub(super) envelope: F,
    pub(super) id: ConnectionId,
    pub(super) calls: Mutex<Calls>,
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

impl<W, F> Shared<W, F> {
    pub(super) fn max_frame(&self) -> usize {
        self.max_frame.load(Ordering::Relaxed)
    }
}

pub(super) struct Calls {
    pub(super) state: State,
    pub(super) waiting: BTreeMap<u64, oneshot::Sender<OwnedOutcome>>,
    /// Why the connection ended, once it has.
    pub(super) ended_by: Option<TransportCause>,
    /// What `run` returned, once it has.
    pub(super) outcome: Option<Result<(), RuntimeError>>,
    /// Handles' [`closed`](AsyncHandle::closed) futures, waiting on it.
    pub(super) closers: Vec<oneshot::Sender<Result<(), RuntimeError>>>,
}

impl Calls {
    /// What a call gets once the connection has ended, or its driver is
    /// gone without saying why.
    pub(super) fn ended(&self, op: TransportOp) -> RuntimeError {
        RuntimeError::Transport {
            cause: self.ended_by.unwrap_or(TransportCause::Shut),
            op,
        }
    }

    /// The connection ended, with `outcome`: calls still waiting fail, and
    /// every `closed` future resolves. Only the first end counts.
    fn finish(&mut self, cause: TransportCause, outcome: Result<(), RuntimeError>) {
        if self.outcome.is_some() {
            return;
        }
        self.ended_by = Some(cause);
        self.outcome = Some(outcome);
        // Dropping the senders fails the calls still waiting.
        self.waiting.clear();
        for closer in self.closers.drain(..) {
            let _ = closer.send(outcome);
        }
    }
}

/// Ends the connection for every handle: with what `run` returned, or,
/// dropped before that (never run, or `run`'s future dropped), as shut.
pub(super) struct End<W, F>(pub(super) Arc<Shared<W, F>>);

impl<W, F> End<W, F> {
    pub(super) fn finish(&self, cause: TransportCause, outcome: Result<(), RuntimeError>) {
        lock(&self.0.calls).finish(cause, outcome);
        self.0.gone.set();
    }
}

impl<W, F> Drop for End<W, F> {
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
pub(super) trait Provider<W, F>: Send + Sync {
    fn calls(&self) -> &'static [&'static str];
    fn dispatch(
        self: Arc<Self>,
        call: Kind,
        params: Vec<u8>,
        peer: AsyncHandle<W, F>,
    ) -> BoxFuture<'static, Result<Answer, RuntimeError>>;
}

impl<D, W, F> Provider<W, F> for D
where
    D: AsyncDispatch,
    W: WireFormat + Send + Sync + 'static,
    F: ConnectionEnvelope + Send + Sync + 'static,
{
    fn calls(&self) -> &'static [&'static str] {
        AsyncDispatch::calls(self)
    }

    fn dispatch(
        self: Arc<Self>,
        call: Kind,
        params: Vec<u8>,
        peer: AsyncHandle<W, F>,
    ) -> BoxFuture<'static, Result<Answer, RuntimeError>> {
        Box::pin(async move { AsyncDispatch::dispatch(&*self, call, &params, &peer).await })
    }
}

pub(super) type Providers<W, F> = Vec<Option<Arc<dyn Provider<W, F>>>>;

/// A peer request waiting to start.
pub(super) struct Incoming<W, F> {
    protocol: ProtocolNumber,
    request_id: u64,
    /// The frame asked for no reply.
    one_way: bool,
    target: Option<(Arc<dyn Provider<W, F>>, u16)>,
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

pub(super) struct Driver<T, W, F> {
    pub(super) transport: T,
    pub(super) shared: Arc<Shared<W, F>>,
    pub(super) commands: mpsc::UnboundedReceiver<Command>,
    pub(super) providers: Providers<W, F>,
    pub(super) limit: usize,
    pub(super) queue: VecDeque<Incoming<W, F>>,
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

impl<T, W, F> Driver<T, W, F>
where
    T: AsyncTransport,
    W: WireFormat + Send + Sync + 'static,
    F: ConnectionEnvelope + Send + Sync + 'static,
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
            let mut progressed = false;

            while let Poll::Ready(command) = self.commands.poll_next_unpin(cx) {
                progressed = true;
                match command {
                    Some(Command::Frame(frame)) => self.outbox.push_back(Outgoing::Own(frame)),
                    Some(Command::Close) | None => {
                        self.closing = true;
                        // Handlers run once more below, before it closes.
                        self.shared.gone.set();
                        break;
                    }
                }
            }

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
                        Poll::Ready(Some(Err(error))) => return Poll::Ready(Err(error)),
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

            while let Poll::Ready(Some(served)) = self.running.poll_next_unpin(cx) {
                worked = true;
                self.unanswered.bytes -= served.len;
                match served.reply {
                    Some(reply) => {
                        self.unanswered.bytes += reply.len();
                        self.outbox.push_back(Outgoing::Reply(reply));
                    }
                    None => self.unanswered.frames -= 1,
                }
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
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Pending if self.refusals > MAX_REFUSALS => {
                    return Poll::Ready(Err(RuntimeError::Busy));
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

    /// The peer closed. Calls to it fail, waiting or not, so a handler that
    /// calls it back ends instead of waiting forever, and one that waits on
    /// something else is told.
    fn peer_left(&mut self) {
        self.peer_gone = true;
        let mut calls = lock(&self.shared.calls);
        calls.ended_by = Some(TransportCause::Closed);
        // Dropping the senders fails the calls still waiting.
        calls.waiting.clear();
        drop(calls);
        self.shared.gone.set();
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
        let mut calls = lock(&self.shared.calls);
        match calls.state.receive(&self.shared.envelope, frame)? {
            Event::Reply {
                request_id,
                outcome,
            } => {
                if let Some(waiter) = calls.waiting.remove(&request_id) {
                    // The caller may have given up meanwhile.
                    let _ = waiter.send(outcome.into());
                }
            }
            Event::Stale => {}
            Event::Request { one_way: true, .. } if full => return Err(RuntimeError::Busy),
            Event::Request {
                protocol, request, ..
            } if full => {
                let mut refusal = Vec::new();
                self.shared.envelope.encode_reply(
                    protocol.unwrap_or_default(),
                    request.request_id,
                    &Outcome::Fault,
                    &mut refusal,
                );
                self.refusals += refusal.len();
                self.outbox.push_back(Outgoing::Refusal(refusal));
            }
            Event::Request {
                protocol,
                request,
                one_way,
            } => {
                // By number, or, when the envelope names only the call, the
                // protocol that has a call by that name.
                let numbers = match protocol {
                    Some(number) => usize::from(number)..usize::from(number) + 1,
                    None => 0..self.providers.len(),
                };
                let found = numbers.into_iter().find_map(|number| {
                    let provider = self.providers.get(number)?.as_ref()?;
                    let index = call_index(request.call, provider.calls())?;
                    Some((
                        ProtocolNumber::try_from(number).ok()?,
                        Arc::clone(provider),
                        index,
                    ))
                });
                self.unanswered.frames += 1;
                self.unanswered.bytes += request.params.len();
                self.queue.push_back(Incoming {
                    protocol: found
                        .as_ref()
                        .map(|(number, ..)| *number)
                        .or(protocol)
                        .unwrap_or_default(),
                    request_id: request.request_id,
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

    fn serve(&self, incoming: Incoming<W, F>) -> BoxFuture<'static, Served> {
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
async fn answer<W, F>(shared: Arc<Shared<W, F>>, incoming: Incoming<W, F>) -> Option<Vec<u8>>
where
    W: WireFormat + Send + Sync + 'static,
    F: ConnectionEnvelope + Send + Sync + 'static,
{
    let answer = match incoming.target {
        Some((provider, index)) => {
            let peer = AsyncHandle {
                shared: Arc::clone(&shared),
                from_handler: true,
                owns: false,
            };
            // A panic fails this call, not the connection. As `panics::catch`.
            AssertUnwindSafe(provider.dispatch(Kind::Id(index), incoming.params, peer))
                .catch_unwind()
                .await
                .unwrap_or(Err(RuntimeError::Provider))
                .unwrap_or_else(|_| Answer::fault())
        }
        // A protocol or call this side doesn't have: the caller
        // hears a fault.
        None => Answer::fault(),
    };
    if incoming.one_way {
        return None;
    }
    let outcome = answer.to_outcome()?;
    let mut frame = Vec::new();
    shared
        .envelope
        .encode_reply(incoming.protocol, incoming.request_id, &outcome, &mut frame);
    if frame.len() > shared.max_frame() {
        // Too large to send: the caller hears a fault, not silence.
        frame.clear();
        shared.envelope.encode_reply(
            incoming.protocol,
            incoming.request_id,
            &Outcome::Fault,
            &mut frame,
        );
    }
    Some(frame)
}
