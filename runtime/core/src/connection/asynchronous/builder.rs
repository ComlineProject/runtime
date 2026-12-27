use std::future::Future;
use std::pin::pin;
use std::time::Duration;

use futures_util::future::{select, Either};

use crate::connection::extensions::next_connection_id;
use crate::contract::{Call2Envelope, ConnectionEnvelope, RuntimeError, WireFormat};
use crate::handshake::v2::Negotiated;
use crate::handshake::{self, AsyncHandshake, Facts, WatchedAsync};
use crate::observe::{DefaultObserver, Observer};
use crate::transport::AsyncTransport;

use super::{AsyncConnection, Backlog, BoxFuture, ConnectionOptions, Timer};

/// An [`AsyncConnection`] before its handshake: what it's set up with
/// before a single frame moves, so the handshake can run under it.
/// [`AsyncConnection::builder`] makes one.
///
/// ```ignore
/// let conn = AsyncConnection::builder(transport, Json, Call2Envelope)
///     .timer(comline_runtime::transport::tokio::timer())
///     .connect(&mut Handshake1, CONNECTION_IR_HASH)
///     .await?; // `Err(Timeout)` if the peer doesn't answer within 10 s
/// ```
///
/// With a [`timer`](Self::timer), the handshake has
/// [`DEFAULT_HANDSHAKE_TIMEOUT`](crate::handshake::DEFAULT_HANDSHAKE_TIMEOUT) in all
/// ([`handshake_timeout`](Self::handshake_timeout) sets another, or none),
/// after which it is [`RuntimeError::Timeout`]. Without one it waits as long
/// as it takes, as a call does: a deadline needs the executor's clock. The
/// timer and the limits carry over to the connection.
/// [`options`](Self::options) sets everything at once, from a
/// [`ConnectionOptions`].
pub struct AsyncConnectionBuilder<T, W, F = Call2Envelope, O = DefaultObserver> {
    transport: T,
    format: W,
    envelope: F,
    observer: O,
    options: ConnectionOptions,
}

impl<T, W, F> AsyncConnection<T, W, F>
where
    T: AsyncTransport,
    W: WireFormat + Send + Sync + 'static,
    F: ConnectionEnvelope + Send + Sync + 'static,
{
    /// Set a connection over `transport` up before its handshake runs: its
    /// clock, the handshake's deadline, its limits, what observes it.
    pub fn builder(transport: T, format: W, envelope: F) -> AsyncConnectionBuilder<T, W, F> {
        AsyncConnectionBuilder {
            transport,
            format,
            envelope,
            observer: DefaultObserver::default(),
            options: ConnectionOptions::new(),
        }
    }
}

impl<T, W, F, O> AsyncConnectionBuilder<T, W, F, O>
where
    T: AsyncTransport,
    W: WireFormat + Send + Sync + 'static,
    F: ConnectionEnvelope + Send + Sync + 'static,
    O: Observer + Send + 'static,
{
    /// Watch the connection with `observer`, its handshake included, in place
    /// of one set before. It's called under the connection's lock: see
    /// [`observe`](crate::observe).
    ///
    /// The connection owns it, and its handles reach it
    /// ([`AsyncHandle::with_observer`](super::AsyncHandle::with_observer)). A
    /// handshake that fails leaves neither: pass an `Arc<Mutex<_>>` of one to
    /// keep it either way.
    pub fn observer<P: Observer + Send + 'static>(
        self,
        observer: P,
    ) -> AsyncConnectionBuilder<T, W, F, P> {
        AsyncConnectionBuilder {
            transport: self.transport,
            format: self.format,
            envelope: self.envelope,
            observer,
            options: self.options,
        }
    }

    /// Everything [`options`](ConnectionOptions) sets, in place of what
    /// was set before.
    pub fn options(mut self, options: ConnectionOptions) -> Self {
        self.options = options;
        self
    }

    /// The clock the handshake's deadline counts on, and then the
    /// connection's ([`AsyncConnection::set_timer`]).
    pub fn timer(mut self, timer: Timer) -> Self {
        self.options = self.options.timer(timer);
        self
    }

    /// Give the handshake `timeout` in all instead of
    /// [`DEFAULT_HANDSHAKE_TIMEOUT`](crate::handshake::DEFAULT_HANDSHAKE_TIMEOUT), or with `None` as long as it takes.
    /// Counted on the [`timer`](Self::timer): without one there is no
    /// deadline.
    pub fn handshake_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.options = self.options.handshake_timeout(timeout);
        self
    }

    /// The connection's frame limit, as
    /// [`AsyncConnection::set_max_frame`].
    pub fn max_frame(mut self, max_frame: usize) -> Self {
        self.options = self.options.max_frame(max_frame);
        self
    }

    /// How many of the peer's requests may be unanswered, as
    /// [`AsyncConnection::set_max_unanswered`].
    pub fn max_unanswered(mut self, max: Backlog) -> Self {
        self.options = self.options.max_unanswered(max);
        self
    }

    /// How much of this side's own may wait to be sent, as
    /// [`AsyncConnection::set_max_unsent`].
    pub fn max_unsent(mut self, max: Backlog) -> Self {
        self.options = self.options.max_unsent(max);
        self
    }

    /// Dial with `handshake` ([`AsyncHandshake::initiate`]), within the
    /// deadline.
    pub async fn connect<H: AsyncHandshake>(
        self,
        handshake: &mut H,
        ir_hash: u64,
    ) -> Result<AsyncConnection<T, W, F, O>, RuntimeError> {
        let deadline = self.deadline();
        let mut opening = self.open();
        let local = Facts::new(ir_hash, opening.format.name(), opening.envelope.name());
        handshake::started(
            &mut opening.watched.observer,
            opening.watched.id,
            handshake.name(),
            &local,
            handshake.package(),
        );
        let ran = within(deadline, handshake.initiate(&mut opening.watched, &local)).await;
        opening.finish(ran, handshake.agreed())
    }

    /// Answer with `handshake` ([`AsyncHandshake::respond`]), within the
    /// deadline.
    pub async fn accept<H: AsyncHandshake>(
        self,
        handshake: &mut H,
        ir_hash: u64,
    ) -> Result<AsyncConnection<T, W, F, O>, RuntimeError> {
        let deadline = self.deadline();
        let mut opening = self.open();
        let local = Facts::new(ir_hash, opening.format.name(), opening.envelope.name());
        handshake::started(
            &mut opening.watched.observer,
            opening.watched.id,
            handshake.name(),
            &local,
            handshake.package(),
        );
        let ran = within(deadline, handshake.respond(&mut opening.watched, &local)).await;
        opening.finish(ran, handshake.agreed())
    }

    /// The connection **without a handshake**, as
    /// [`with_envelope_unverified`](AsyncConnection::with_envelope_unverified).
    pub fn unverified(self) -> AsyncConnection<T, W, F, O> {
        self.open().build(None)
    }

    /// The handshake's deadline, when there's a clock to count it on.
    fn deadline(&self) -> Option<BoxFuture<'static, ()>> {
        match (&self.options.timer, self.options.handshake_timeout) {
            (Some(timer), Some(timeout)) => Some(timer(timeout)),
            _ => None,
        }
    }

    /// Give the connection its id, which its handshake is observed under.
    fn open(self) -> Opening<T, W, F, O> {
        Opening {
            watched: WatchedAsync {
                inner: self.transport,
                observer: self.observer,
                id: next_connection_id(),
            },
            format: self.format,
            envelope: self.envelope,
            options: self.options,
        }
    }
}

/// A connection while its handshake runs, over a transport its observer sees
/// the frames of.
struct Opening<T, W, F, O> {
    watched: WatchedAsync<T, O>,
    format: W,
    envelope: F,
    options: ConnectionOptions,
}

impl<T, W, F, O> Opening<T, W, F, O>
where
    T: AsyncTransport,
    W: WireFormat + Send + Sync + 'static,
    F: ConnectionEnvelope + Send + Sync + 'static,
    O: Observer + Send + 'static,
{
    /// The connection, unless its handshake, which `ran`, failed.
    fn finish(
        mut self,
        ran: Result<(), RuntimeError>,
        agreed: Option<&Negotiated>,
    ) -> Result<AsyncConnection<T, W, F, O>, RuntimeError> {
        handshake::ended(&mut self.watched.observer, self.watched.id, ran, agreed)?;
        Ok(self.build(agreed.cloned()))
    }

    fn build(self, agreed: Option<Negotiated>) -> AsyncConnection<T, W, F, O> {
        let WatchedAsync {
            inner,
            observer,
            id,
        } = self.watched;
        let mut conn =
            AsyncConnection::open(inner, self.format, self.envelope, observer, id, agreed);
        if let Some(timer) = self.options.timer {
            conn.set_timer(timer);
        }
        conn.set_max_frame(self.options.max_frame);
        conn.set_max_unanswered(self.options.max_unanswered);
        conn.set_max_unsent(self.options.max_unsent);
        conn
    }
}

/// Run `handshake` until it ends or `deadline` passes, whichever is first:
/// the deadline is [`RuntimeError::Timeout`], and drops the handshake where
/// it stands.
async fn within(
    deadline: Option<BoxFuture<'static, ()>>,
    handshake: impl Future<Output = Result<(), RuntimeError>>,
) -> Result<(), RuntimeError> {
    let Some(deadline) = deadline else {
        return handshake.await;
    };
    match select(pin!(handshake), deadline).await {
        Either::Left((done, _)) => done,
        Either::Right(_) => Err(RuntimeError::Timeout),
    }
}
