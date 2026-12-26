use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll};

use alloc::collections::BTreeMap;
use futures_channel::{mpsc, oneshot};
use futures_util::stream::FuturesUnordered;
use futures_util::StreamExt;

use crate::connection::blocking::call_index;
use crate::connection::{Event, Extensions, State};
use crate::contract::{
    ConnectionEnvelope, ConnectionId, Kind, Outcome, ProtocolNumber, RuntimeError, TransportCause,
    TransportOp, WireFormat,
};

use crate::transport::AsyncTransport;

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
        self.0.calls.lock().unwrap().finish(cause, outcome);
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

pub(super) struct Driver<T, W, F> {
    pub(super) transport: T,
    pub(super) shared: Arc<Shared<W, F>>,
    pub(super) commands: mpsc::UnboundedReceiver<Command>,
    pub(super) providers: Providers<W, F>,
    pub(super) limit: usize,
    pub(super) queue: VecDeque<Incoming<W, F>>,
    /// Handlers running, each yielding its reply frame, if any.
    pub(super) running: FuturesUnordered<BoxFuture<'static, Option<Vec<u8>>>>,
    pub(super) outbox: VecDeque<Vec<u8>>,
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
        loop {
            let mut progressed = false;

            while let Poll::Ready(command) = self.commands.poll_next_unpin(cx) {
                progressed = true;
                match command {
                    Some(Command::Frame(frame)) => self.outbox.push_back(frame),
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
                    match Pin::new(&mut self.transport).poll_next(cx) {
                        Poll::Ready(Some(Ok(frame))) => {
                            progressed = true;
                            self.receive(&frame)?;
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

            progressed |= self.start_queued();

            while let Poll::Ready(Some(reply)) = self.running.poll_next_unpin(cx) {
                progressed = true;
                self.outbox.extend(reply);
            }

            match self.poll_write(cx) {
                Poll::Ready(Ok(())) => {
                    if self.closing {
                        return Pin::new(&mut self.transport).poll_close(cx).map(|_| Ok(()));
                    }
                }
                // A send that finds the peer gone is a closed stream: what
                // it can't take any more is dropped. A reset, or a frame
                // the transport refused, is an error.
                Poll::Ready(Err(error)) if error.is_closed() => {
                    self.outbox.clear();
                    self.unflushed = false;
                    if !self.peer_gone {
                        self.peer_left();
                    }
                }
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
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
        let mut calls = self.shared.calls.lock().unwrap();
        calls.ended_by = Some(TransportCause::Closed);
        // Dropping the senders fails the calls still waiting.
        calls.waiting.clear();
        drop(calls);
        self.shared.gone.set();
    }

    /// Route one received frame: a reply to its waiting call, a request to
    /// the queue.
    fn receive(&mut self, frame: &[u8]) -> Result<(), RuntimeError> {
        let mut calls = self.shared.calls.lock().unwrap();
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

    fn serve(&self, incoming: Incoming<W, F>) -> BoxFuture<'static, Option<Vec<u8>>> {
        let shared = Arc::clone(&self.shared);
        Box::pin(async move {
            let answer = match incoming.target {
                Some((provider, index)) => {
                    let peer = AsyncHandle {
                        shared: Arc::clone(&shared),
                        from_handler: true,
                        owns: false,
                    };
                    provider
                        .dispatch(Kind::Id(index), incoming.params, peer)
                        .await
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
            shared.envelope.encode_reply(
                incoming.protocol,
                incoming.request_id,
                &outcome,
                &mut frame,
            );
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
        })
    }

    fn poll_write(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), RuntimeError>> {
        while !self.outbox.is_empty() {
            match Pin::new(&mut self.transport).poll_ready(cx) {
                Poll::Ready(Ok(())) => {}
                other => return other,
            }
            let frame = self.outbox.pop_front().unwrap();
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
