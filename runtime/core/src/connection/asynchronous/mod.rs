mod backlog;
mod builder;
mod driver;
mod gone;
mod handle;
mod options;
mod peer;

pub use backlog::Backlog;
pub use builder::AsyncConnectionBuilder;
pub use handle::{AsyncHandle, WeakHandle};
pub use options::ConnectionOptions;
pub use peer::{Answer, AsyncDispatch, AsyncPeer, BoxFuture, OwnedOutcome, Timer};

use std::collections::VecDeque;
use std::future::poll_fn;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use alloc::collections::BTreeMap;
use futures_channel::mpsc;
use futures_util::stream::FuturesUnordered;

use crate::connection::{Extensions, State};
use crate::contract::stream::DEFAULT_MAX_FRAME;
use crate::contract::{
    Call2Envelope, ConnectionEnvelope, ConnectionId, ProtocolNumber, RuntimeError, TransportCause,
    WireFormat,
};
use crate::handshake::v2::Negotiated;
use crate::handshake::{AsyncHandshake, Handshake1};
use crate::observe::Observer;
use crate::transport::AsyncTransport;

use backlog::{Held, Unsent};
use driver::{Calls, Command, Driver, End, Providers, Shared};
use gone::Gone;

/// One end of a connection, driven by a future: register what this side
/// provides with [`provide`](Self::provide), take [`handle`](Self::handle)s
/// to call the peer, then spawn [`run`](Self::run) on any executor.
///
/// ```ignore
/// let mut conn = AsyncConnection::accept(transport, Json, CONNECTION_IR_HASH).await?;
/// ChatAsyncDispatcher(ChatImpl).provide_on(&mut conn)?;
/// let events = conn.handle();
/// tokio::spawn(conn.run());
/// EventsAsyncSender::new(&events).message("pushed").await?;
/// ```
///
/// Once a handle has been taken, the connection ends when the last one is
/// dropped: nothing on this side can call through it any more. A
/// [`weak_handle`](Self::weak_handle) calls the peer without keeping it
/// alive, for a side that serves until the peer leaves; one that never
/// takes a handle does that too.
///
/// An [`Observer`] watches it when one is set, before its handshake
/// ([`builder`](Self::builder)); the default, `()`, observes nothing and
/// costs nothing.
pub struct AsyncConnection<T, W, F = Call2Envelope, O: Observer = ()> {
    transport: T,
    shared: Arc<Shared<W, F, O>>,
    end: End<W, F, O>,
    commands: mpsc::UnboundedReceiver<Command>,
    /// A [`handle`](Self::handle) was taken, so the last one ends it.
    handed_out: AtomicBool,
    providers: Providers<W, F, O>,
    limit: usize,
    max_unanswered: Backlog,
    /// What the connection's handshake agreed, when it negotiated protocol by
    /// protocol (`comline.handshake@2`): what [`provide`](Self::provide) checks against.
    agreed: Option<Negotiated>,
}

impl<T, W> AsyncConnection<T, W, Call2Envelope>
where
    T: AsyncTransport,
    W: WireFormat + Send + Sync + 'static,
{
    /// Dial: run the `comline.handshake@1` handshake's consumer side over
    /// `transport`, with `comline.call@2`. Refuses (`RuntimeError::Handshake`) on
    /// a schema, format or envelope mismatch.
    pub async fn connect(transport: T, format: W, ir_hash: u64) -> Result<Self, RuntimeError> {
        Self::connect_with(transport, format, Call2Envelope, &mut Handshake1, ir_hash).await
    }

    /// Answer: run the `comline.handshake@1` handshake's provider side. It's
    /// symmetric, so the same exchange as [`connect`](Self::connect).
    pub async fn accept(transport: T, format: W, ir_hash: u64) -> Result<Self, RuntimeError> {
        Self::accept_with(transport, format, Call2Envelope, &mut Handshake1, ir_hash).await
    }

    /// A connection over `transport` **without a handshake**, with
    /// `comline.call@2`.
    pub fn new_unverified(transport: T, format: W) -> Self {
        Self::with_envelope_unverified(transport, format, Call2Envelope)
    }
}

impl<T, W, F> AsyncConnection<T, W, F>
where
    T: AsyncTransport,
    W: WireFormat + Send + Sync + 'static,
    F: ConnectionEnvelope + Send + Sync + 'static,
{
    /// [`new_unverified`](AsyncConnection::new_unverified) with another
    /// envelope.
    pub fn with_envelope_unverified(transport: T, format: W, envelope: F) -> Self {
        Self::builder(transport, format, envelope).unverified()
    }

    /// The `comline.handshake@1` exchange over `transport` with another envelope:
    /// each end sends its handshake frame and checks the peer's. The
    /// exchange is symmetric, so this is [`connect_with`](Self::connect_with)
    /// (or [`accept_with`](Self::accept_with)) with [`Handshake1`].
    pub async fn handshake(
        transport: T,
        format: W,
        envelope: F,
        ir_hash: u64,
    ) -> Result<Self, RuntimeError> {
        Self::connect_with(transport, format, envelope, &mut Handshake1, ir_hash).await
    }

    /// Dial with `handshake` ([`AsyncHandshake::initiate`]). It waits as
    /// long as the peer takes: [`builder`](Self::builder) with a
    /// [`timer`](AsyncConnectionBuilder::timer) gives it a deadline.
    pub async fn connect_with<H: AsyncHandshake>(
        transport: T,
        format: W,
        envelope: F,
        handshake: &mut H,
        ir_hash: u64,
    ) -> Result<Self, RuntimeError> {
        Self::builder(transport, format, envelope)
            .connect(handshake, ir_hash)
            .await
    }

    /// Answer with `handshake` ([`AsyncHandshake::respond`]), as
    /// [`connect_with`](Self::connect_with): no deadline without the
    /// [`builder`](Self::builder)'s timer.
    pub async fn accept_with<H: AsyncHandshake>(
        transport: T,
        format: W,
        envelope: F,
        handshake: &mut H,
        ir_hash: u64,
    ) -> Result<Self, RuntimeError> {
        Self::builder(transport, format, envelope)
            .accept(handshake, ir_hash)
            .await
    }
}

impl<T, W, F, O> AsyncConnection<T, W, F, O>
where
    T: AsyncTransport,
    W: WireFormat + Send + Sync + 'static,
    F: ConnectionEnvelope + Send + Sync + 'static,
    O: Observer + Send + 'static,
{
    /// The connection `id` over `transport`, its handshake done, with every
    /// option's default.
    fn open(
        transport: T,
        format: W,
        envelope: F,
        observer: O,
        id: ConnectionId,
        agreed: Option<Negotiated>,
    ) -> Self {
        let (commands_tx, commands) = mpsc::unbounded();
        let shared = Arc::new(Shared {
            format,
            envelope,
            id,
            calls: Mutex::new(Calls {
                state: State::unordered(),
                waiting: BTreeMap::new(),
                ended_by: None,
                outcome: None,
                closers: Vec::new(),
                observer,
            }),
            commands: commands_tx,
            // The connection's own, until it runs.
            handles: AtomicUsize::new(1),
            extensions: Mutex::new(Extensions::default()),
            handlers_waiting: AtomicUsize::new(0),
            timer: OnceLock::new(),
            max_frame: AtomicUsize::new(DEFAULT_MAX_FRAME),
            gone: Gone::default(),
            unsent: Unsent::new(Backlog::DEFAULT),
        });
        Self {
            transport,
            end: End(Arc::clone(&shared)),
            shared,
            commands,
            handed_out: AtomicBool::new(false),
            providers: Vec::new(),
            limit: 1,
            max_unanswered: Backlog::DEFAULT,
            agreed,
        }
    }

    /// Provide `protocol` on this connection: the peer's requests to it go to
    /// `dispatcher`. Replaces one already registered for it.
    ///
    /// On a connection whose handshake ran `comline.handshake@2`, a protocol the
    /// handshake didn't accept is refused with [`RuntimeError::Unavailable`],
    /// and nothing is registered: one this end's Hello didn't list (a Hello
    /// for a subset leaves protocols out), or one the peer refused
    /// ([`Negotiated::check_provide`]). A connection with no such handshake
    /// (`comline.handshake@1`, `none`, or [`new_unverified`](AsyncConnection::new_unverified))
    /// has nothing to check against and takes any protocol.
    ///
    /// Direction isn't checked here: a Hello entry says nothing about who
    /// implements a protocol, so the generated code checks that a side
    /// provides only what it provides.
    pub fn provide<D: AsyncDispatch>(
        &mut self,
        protocol: ProtocolNumber,
        dispatcher: D,
    ) -> Result<(), RuntimeError> {
        if let Some(agreed) = &self.agreed {
            agreed.check_provide(protocol)?;
        }
        let index = usize::from(protocol);
        if self.providers.len() <= index {
            self.providers.resize_with(index + 1, || None);
        }
        self.providers[index] = Some(Arc::new(dispatcher));
        Ok(())
    }

    /// Let up to `limit` of the peer's requests run at once, for protocols
    /// that don't rely on order. The default, 1, handles them in order.
    pub fn concurrent(&mut self, limit: usize) {
        self.limit = limit.max(1);
    }

    /// The clock [`AsyncPeer::call_with_timeout`] uses. Set once; later calls
    /// are ignored. [`AsyncConnectionBuilder::timer`] sets it before the
    /// handshake, which then has a deadline too.
    pub fn set_timer(&mut self, timer: Timer) {
        let _ = self.shared.timer.set(timer);
    }

    /// The largest frame, in bytes, this side sends; by default
    /// [`DEFAULT_MAX_FRAME`]. Set it to the transport's own limit (the tokio
    /// [`Tcp::with_max_frame`](crate::transport::tokio::Tcp::with_max_frame),
    /// [`AsyncInMemory::with_max_frame`](crate::transport::AsyncInMemory::with_max_frame)) when that isn't the default.
    ///
    /// - A call over it fails with [`RuntimeError::FrameTooLarge`] before
    ///   anything is queued or a request id is spent; the connection keeps
    ///   working.
    /// - A handler's reply over it is sent as a fault, so the caller hears
    ///   [`RuntimeError::Provider`], and an observer
    ///   [`Recovery::ReplyTooLarge`](crate::observe::Recovery::ReplyTooLarge).
    ///
    /// A frame the transport refuses to send all the same (its limit is
    /// lower than this) ends [`run`](Self::run) with
    /// [`RuntimeError::FrameTooLarge`].
    pub fn set_max_frame(&mut self, max_frame: usize) {
        self.shared.max_frame.store(max_frame, Ordering::Relaxed);
    }

    /// How many of the peer's requests may be unanswered, and how many bytes
    /// of them; by default [`Backlog::DEFAULT`]. One counts from its arrival
    /// until its reply is written, so this covers a peer that sends faster
    /// than its requests are handled, and one that doesn't read the replies.
    ///
    /// Over it, once the handlers have had a turn:
    ///
    /// - A request is answered with a fault, and its handler doesn't run. The
    ///   caller hears [`RuntimeError::Provider`], as for any fault: the
    ///   envelopes have no way yet to say that this side is busy.
    /// - A one-way request that the envelope marks as one (`jsonrpc@1` does)
    ///   ends the connection, and [`run`](Self::run) returns
    ///   [`RuntimeError::Busy`]: nobody could be told that it was lost.
    ///   `comline.call@2` and `@3` don't mark them, so there it's answered with
    ///   a fault that its caller ignores, and **is lost**.
    /// - A peer that doesn't read the faults either ends the connection the
    ///   same way, once 1 MiB of them wait.
    ///
    /// An observer hears of each
    /// ([`Recovery::TooManyUnanswered`](crate::observe::Recovery::TooManyUnanswered),
    /// [`Observation::CutOff`](crate::observe::Observation::CutOff)).
    ///
    /// Replies are read all the while, so a handler that calls the peer back
    /// doesn't get stuck. More handlers than this don't run at once, whatever
    /// [`concurrent`](Self::concurrent) says.
    pub fn set_max_unanswered(&mut self, max: Backlog) {
        self.max_unanswered = max;
    }

    /// How much of this side's own, calls and notifications, may wait to be
    /// sent; by default [`Backlog::DEFAULT`]. Over it, a call or a
    /// notification is [`RuntimeError::Busy`]: nothing is queued, and the
    /// connection keeps working.
    ///
    /// Before [`run`](Self::run) starts nothing is sent, so all of it waits.
    pub fn set_max_unsent(&mut self, max: Backlog) {
        self.shared.unsent.set_max(max);
    }

    /// A handle to call the peer with, from any task. Calls made before
    /// [`run`](Self::run) starts are sent once it does. It keeps the
    /// connection alive: once every handle taken is gone, `run` sends
    /// what's queued and ends.
    pub fn handle(&self) -> AsyncHandle<W, F, O> {
        self.handed_out.store(true, Ordering::SeqCst);
        self.shared.handles.fetch_add(1, Ordering::SeqCst);
        AsyncHandle {
            shared: Arc::clone(&self.shared),
            from_handler: false,
            owns: true,
        }
    }

    /// A handle that calls the peer without keeping the connection alive,
    /// as [`AsyncHandle::downgrade`]. `handle().downgrade()` before `run`
    /// would take, then drop, a handle that does, ending it.
    pub fn weak_handle(&self) -> WeakHandle<W, F, O> {
        WeakHandle(AsyncHandle {
            shared: Arc::clone(&self.shared),
            from_handler: false,
            owns: false,
        })
    }

    /// This connection's id.
    pub fn id(&self) -> ConnectionId {
        self.shared.id
    }

    /// Drive the connection until the transport closes, a handle
    /// [`close`](AsyncHandle::close)s it, or the last handle taken is
    /// dropped, then `Ok(())`. Every handle's
    /// [`closed`](AsyncHandle::closed) resolves with what it returns.
    ///
    /// It ends with the error instead when the transport fails to send or
    /// receive (a frame over its limit is [`RuntimeError::FrameTooLarge`]),
    /// a received frame is malformed ([`RuntimeError::Envelope`]), or the
    /// peer says it couldn't read a request ([`RuntimeError::PeerRefused`]).
    /// A peer that goes too far past the limit on its requests is
    /// [`RuntimeError::Busy`] ([`set_max_unanswered`](Self::set_max_unanswered)).
    /// A send that finds the peer gone ([`RuntimeError::is_closed`]) ends it
    /// as a closed stream does.
    ///
    /// When the peer closes, what it sent still runs, even a request that
    /// arrived with the close: queued requests start, running handlers
    /// finish, and their replies are sent if the peer still takes them.
    /// Calls to the peer fail from then on, so a handler calling it back
    /// doesn't wait forever.
    ///
    /// **Handlers are told** that nobody waits for them any more
    /// ([`AsyncPeer::caller_gone`]), however the connection ends. When the
    /// peer closed, `run` returns only once they have finished, so one that
    /// waits on something else forever keeps it from returning: await
    /// `caller_gone` beside such a wait. When this side closes, or the
    /// connection fails, they get one more turn, and are dropped at the next
    /// `await` that has to wait.
    ///
    /// Calls still waiting, and any made after, then fail with
    /// [`RuntimeError::Transport`], whose cause says why it ended:
    /// [`Closed`](TransportCause::Closed) when the peer closed it, the
    /// transport's own cause when it failed, and
    /// [`Shut`](TransportCause::Shut) otherwise.
    pub async fn run(self) -> Result<(), RuntimeError> {
        // The connection's own hold on itself goes: if every handle taken
        // is already gone, it ends once what they queued is sent.
        let unheld = self.shared.handles.fetch_sub(1, Ordering::SeqCst) == 1
            && self.handed_out.load(Ordering::SeqCst);
        let end = self.end;
        let mut driver = Driver {
            transport: self.transport,
            shared: self.shared,
            commands: self.commands,
            providers: self.providers,
            limit: self.limit,
            queue: VecDeque::new(),
            running: FuturesUnordered::new(),
            outbox: VecDeque::new(),
            unanswered: Held::default(),
            max_unanswered: self.max_unanswered,
            refusals: 0,
            unflushed: false,
            closing: unheld,
            peer_gone: false,
        };
        let ended = poll_fn(|cx| driver.poll(cx)).await;
        let cause = match ended {
            Ok(()) if driver.closing => TransportCause::Shut,
            Ok(()) => TransportCause::Closed,
            Err(RuntimeError::Transport { cause, .. }) => cause,
            Err(_) => TransportCause::Shut,
        };
        end.finish(cause, ended);
        ended
    }
}
