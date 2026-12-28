use std::future::Future;
use std::sync::atomic::Ordering;
use std::sync::{Arc, MutexGuard};
use std::time::Duration;

use futures_channel::oneshot;
use futures_util::future::{select, Either};
use serde::Serialize;

use crate::connection::Extensions;
use crate::contract::{
    Call, Call2Envelope, ConnectionEnvelope, ConnectionId, ProtocolNumber, RuntimeError,
    TransportOp, WireFormat,
};
use crate::observe::{self, DefaultObserver, Observation, Observer};

use super::driver::{lock, Command, Shared};
use super::peer::{AsyncPeer, OwnedOutcome};

/// A handle to an [`AsyncConnection`](crate::connection::AsyncConnection): call the peer from any task. Cheap
/// to clone.
///
/// Handles keep the connection alive: once the last one is dropped, it
/// sends what's queued and ends. [`downgrade`](Self::downgrade) gives one
/// that doesn't. What a handler is given is one too, whose calls count as
/// nested, and which doesn't keep the connection alive, nor do its clones.
pub struct AsyncHandle<W, F = Call2Envelope, O = DefaultObserver> {
    pub(super) shared: Arc<Shared<W, F, O>>,
    pub(super) from_handler: bool,
    /// Counted in `Shared::handles`: keeps the connection alive.
    pub(super) owns: bool,
}

impl<W, F, O> Clone for AsyncHandle<W, F, O> {
    fn clone(&self) -> Self {
        if self.owns {
            self.shared.handles.fetch_add(1, Ordering::SeqCst);
        }
        Self {
            shared: Arc::clone(&self.shared),
            from_handler: self.from_handler,
            owns: self.owns,
        }
    }
}

impl<W, F, O> Drop for AsyncHandle<W, F, O> {
    fn drop(&mut self) {
        // The last handle that keeps it alive ends it, as `close` does.
        if self.owns && self.shared.handles.fetch_sub(1, Ordering::SeqCst) == 1 {
            let _ = self.shared.commands.unbounded_send(Command::Close);
        }
    }
}

impl<W, F, O> AsyncHandle<W, F, O>
where
    W: WireFormat + Send + Sync + 'static,
    F: ConnectionEnvelope + Send + Sync + 'static,
    O: Observer + Send + 'static,
{
    /// End the connection: [`run`](crate::connection::AsyncConnection::run) sends what's
    /// queued, closes the transport and returns.
    pub fn close(&self) {
        let _ = self.shared.commands.unbounded_send(Command::Close);
    }

    /// Wait for the connection to end, with what
    /// [`run`](crate::connection::AsyncConnection::run) returned; at once
    /// if it already has. A connection dropped before `run` returned (never
    /// run, or its future dropped) ends as
    /// [`RuntimeError::Transport`] with [`Shut`](crate::contract::TransportCause::Shut).
    ///
    /// The future holds no handle, so it doesn't keep the connection alive:
    /// take it, drop the handle, and await how it ended.
    pub fn closed(&self) -> impl Future<Output = Result<(), RuntimeError>> + Send + 'static {
        let mut calls = lock(&self.shared.calls);
        let ending = match calls.outcome {
            Some(outcome) => Err(outcome),
            None => {
                let (tx, rx) = oneshot::channel();
                calls.closers.push(tx);
                Ok(rx)
            }
        };
        drop(calls);
        async move {
            match ending {
                Err(outcome) => outcome,
                // The sender is dropped only once the connection ended.
                Ok(rx) => rx
                    .await
                    .unwrap_or(Err(RuntimeError::shut(TransportOp::Recv))),
            }
        }
    }

    /// A handle to the same connection that doesn't keep it alive: calls
    /// through it work while the connection does, and fail once it ended.
    pub fn downgrade(&self) -> WeakHandle<W, F, O> {
        WeakHandle(AsyncHandle {
            shared: Arc::clone(&self.shared),
            from_handler: self.from_handler,
            owns: false,
        })
    }

    /// Reach the connection's [`Observer`], e.g. to read what it counted: at
    /// any time, after the connection ended too. `with` runs under the lock
    /// observations are made under, so it is short and doesn't call the
    /// connection.
    pub fn with_observer<R>(&self, with: impl FnOnce(&mut O) -> R) -> R {
        with(&mut lock(&self.shared.calls).observer)
    }

    /// Frame a call and queue it for sending. One over the connection's
    /// limit is [`RuntimeError::FrameTooLarge`], and one that finds too much
    /// queued already is [`RuntimeError::Busy`], either with nothing spent.
    fn start<P: Serialize + ?Sized>(
        &self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
        expects_reply: bool,
    ) -> Result<Option<Started<W, F, O>>, RuntimeError> {
        let id = self.shared.id;
        let mut frame = Vec::new();
        let mut calls = lock(&self.shared.calls);
        if calls.ended_by.is_some() {
            let error = calls.ended(TransportOp::Send);
            return Err(calls.call_failed(id, None, error));
        }
        if self.shared.unsent.is_full() {
            return Err(calls.call_failed(id, None, RuntimeError::Busy));
        }
        observe::emit(&mut calls.observer, id, Observation::Encoding);
        let encoded = calls.state.encode_request(
            &self.shared.envelope,
            protocol,
            call,
            params,
            &self.shared.format,
            expects_reply,
            &mut frame,
        );
        let request_id = match encoded {
            Ok(request_id) => request_id,
            Err(error) => return Err(calls.call_failed(id, None, error)),
        };
        if frame.len() > self.shared.max_frame() {
            // Refused before it waits or is queued: this call fails alone.
            calls.state.retract(request_id);
            return Err(calls.call_failed(id, None, RuntimeError::FrameTooLarge));
        }
        observe::emit(
            &mut calls.observer,
            id,
            Observation::CallSent {
                request_id,
                protocol: Some(protocol),
                call: call.id,
                one_way: !expects_reply,
                len: frame.len(),
            },
        );
        let waiting = expects_reply.then(|| {
            let (tx, rx) = oneshot::channel();
            calls.waiting.insert(request_id, tx);
            if self.from_handler {
                // Counted before the frame goes out, so the driver sees it
                // when it next decides whether to start a queued request.
                self.shared.handlers_waiting.fetch_add(1, Ordering::SeqCst);
            }
            let guard = Waiting {
                shared: Arc::clone(&self.shared),
                request_id,
                counted: self.from_handler,
                done: false,
            };
            (guard, rx)
        });
        self.shared.unsent.add(frame.len());
        drop(calls);
        if self
            .shared
            .commands
            .unbounded_send(Command::Frame(frame))
            .is_err()
        {
            // The driver is gone; `waiting`'s guard cleans up, and takes
            // the lock, so it's released first.
            let mut calls = lock(&self.shared.calls);
            let error = calls.ended(TransportOp::Send);
            // The connection's end may have failed it already.
            if calls.waiting.remove(&request_id).is_some() || !expects_reply {
                calls.call_failed(id, Some(request_id), error);
            }
            drop(calls);
            return Err(error);
        }
        Ok(waiting)
    }

    fn call_inner<P: Serialize + ?Sized>(
        &self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
        timeout: Option<Duration>,
    ) -> impl Future<Output = Result<OwnedOutcome, RuntimeError>> + Send {
        let started = self.start(protocol, call, params, true);
        let sleep = timeout.and_then(|t| self.shared.timer.get().map(|timer| timer(t)));
        async move {
            let (mut guard, reply) = started?.expect("a call that expects a reply waits on it");
            let reply = match sleep {
                None => reply.await,
                Some(sleep) => match select(reply, sleep).await {
                    Either::Left((reply, _)) => reply,
                    Either::Right(_) => {
                        guard.give_up(Some(RuntimeError::Timeout));
                        return Err(RuntimeError::Timeout);
                    }
                },
            };
            // A dropped sender means the connection ended.
            let reply =
                reply.map_err(|_| lock(&guard.shared.calls).ended(TransportOp::Recv))?;
            guard.done = true;
            Ok(reply)
        }
    }
}

impl<W, F, O> AsyncPeer for AsyncHandle<W, F, O>
where
    W: WireFormat + Send + Sync + 'static,
    F: ConnectionEnvelope + Send + Sync + 'static,
    O: Observer + Send + 'static,
{
    type Format = W;

    fn format(&self) -> &W {
        &self.shared.format
    }

    fn id(&self) -> ConnectionId {
        self.shared.id
    }

    fn call<P: Serialize + ?Sized>(
        &self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
    ) -> impl Future<Output = Result<OwnedOutcome, RuntimeError>> + Send {
        self.call_inner(protocol, call, params, None)
    }

    fn call_with_timeout<P: Serialize + ?Sized>(
        &self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
        timeout: Duration,
    ) -> impl Future<Output = Result<OwnedOutcome, RuntimeError>> + Send {
        self.call_inner(protocol, call, params, Some(timeout))
    }

    fn notify<P: Serialize + ?Sized>(
        &self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
    ) -> Result<(), RuntimeError> {
        self.start(protocol, call, params, false).map(|_| ())
    }

    fn caller_gone(&self) -> impl Future<Output = ()> + Send {
        self.shared.gone.wait()
    }

    fn extensions(&self) -> MutexGuard<'_, Extensions> {
        lock(&self.shared.extensions)
    }
}

/// A sent call's guard, and where its reply arrives.
type Started<W, F, O> = (Waiting<W, F, O>, oneshot::Receiver<OwnedOutcome>);

/// A call waiting on its reply. Dropped before the reply came (a timeout, a
/// dropped future), it gives the call up, so a late reply is stale.
struct Waiting<W, F, O: Observer> {
    shared: Arc<Shared<W, F, O>>,
    request_id: u64,
    counted: bool,
    done: bool,
}

impl<W, F, O: Observer> Waiting<W, F, O> {
    /// Stop waiting for the reply: over `error`, or because the call's future
    /// was dropped.
    fn give_up(&mut self, error: Option<RuntimeError>) {
        self.done = true;
        let id = self.shared.id;
        let request_id = self.request_id;
        let mut calls = lock(&self.shared.calls);
        calls.state.abandon(request_id);
        // It isn't there once its reply came, or once the connection's end
        // failed it: either was observed then.
        if calls.waiting.remove(&request_id).is_none() {
            return;
        }
        match error {
            Some(error) => {
                calls.call_failed(id, Some(request_id), error);
            }
            None => observe::emit(
                &mut calls.observer,
                id,
                Observation::CallAbandoned { request_id },
            ),
        }
    }
}

impl<W, F, O: Observer> Drop for Waiting<W, F, O> {
    fn drop(&mut self) {
        if !self.done {
            self.give_up(None);
        }
        if self.counted {
            self.shared.handlers_waiting.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// A handle that calls the peer without keeping the connection alive: for a
/// side that serves until the peer leaves, and calls it meanwhile.
/// [`AsyncHandle::downgrade`] and
/// [`AsyncConnection::weak_handle`](crate::connection::AsyncConnection::weak_handle) give one.
///
/// Like tokio's `WeakSender`, but it calls directly: an upgraded handle
/// would, once dropped, end a connection no other handle keeps alive.
pub struct WeakHandle<W, F = Call2Envelope, O = DefaultObserver>(pub(super) AsyncHandle<W, F, O>);

impl<W, F, O> Clone for WeakHandle<W, F, O> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<W, F, O> WeakHandle<W, F, O>
where
    W: WireFormat + Send + Sync + 'static,
    F: ConnectionEnvelope + Send + Sync + 'static,
    O: Observer + Send + 'static,
{
    /// As [`AsyncHandle::close`].
    pub fn close(&self) {
        self.0.close();
    }

    /// As [`AsyncHandle::closed`].
    pub fn closed(&self) -> impl Future<Output = Result<(), RuntimeError>> + Send + 'static {
        self.0.closed()
    }

    /// As [`AsyncHandle::with_observer`].
    pub fn with_observer<R>(&self, with: impl FnOnce(&mut O) -> R) -> R {
        self.0.with_observer(with)
    }
}

impl<W, F, O> AsyncPeer for WeakHandle<W, F, O>
where
    W: WireFormat + Send + Sync + 'static,
    F: ConnectionEnvelope + Send + Sync + 'static,
    O: Observer + Send + 'static,
{
    type Format = W;

    fn format(&self) -> &W {
        self.0.format()
    }

    fn id(&self) -> ConnectionId {
        self.0.id()
    }

    fn call<P: Serialize + ?Sized>(
        &self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
    ) -> impl Future<Output = Result<OwnedOutcome, RuntimeError>> + Send {
        self.0.call(protocol, call, params)
    }

    fn call_with_timeout<P: Serialize + ?Sized>(
        &self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
        timeout: Duration,
    ) -> impl Future<Output = Result<OwnedOutcome, RuntimeError>> + Send {
        self.0.call_with_timeout(protocol, call, params, timeout)
    }

    fn notify<P: Serialize + ?Sized>(
        &self,
        protocol: ProtocolNumber,
        call: Call,
        params: &P,
    ) -> Result<(), RuntimeError> {
        self.0.notify(protocol, call, params)
    }

    fn caller_gone(&self) -> impl Future<Output = ()> + Send {
        self.0.caller_gone()
    }

    fn extensions(&self) -> MutexGuard<'_, Extensions> {
        self.0.extensions()
    }
}
