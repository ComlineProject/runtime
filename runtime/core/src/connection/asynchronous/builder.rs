use std::future::Future;
use std::pin::pin;
use std::time::Duration;

use futures_util::future::{select, Either};

use crate::contract::{Call2Envelope, ConnectionEnvelope, RuntimeError, WireFormat};
use crate::handshake::v2::Negotiated;
use crate::handshake::{AsyncHandshake, Facts};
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
pub struct AsyncConnectionBuilder<T, W, F = Call2Envelope> {
    transport: T,
    format: W,
    envelope: F,
    options: ConnectionOptions,
}

impl<T, W, F> AsyncConnection<T, W, F>
where
    T: AsyncTransport,
    W: WireFormat + Send + Sync + 'static,
    F: ConnectionEnvelope + Send + Sync + 'static,
{
    /// Set a connection over `transport` up before its handshake runs: its
    /// clock, the handshake's deadline, its limits.
    pub fn builder(transport: T, format: W, envelope: F) -> AsyncConnectionBuilder<T, W, F> {
        AsyncConnectionBuilder {
            transport,
            format,
            envelope,
            options: ConnectionOptions::new(),
        }
    }
}

impl<T, W, F> AsyncConnectionBuilder<T, W, F>
where
    T: AsyncTransport,
    W: WireFormat + Send + Sync + 'static,
    F: ConnectionEnvelope + Send + Sync + 'static,
{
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
        mut self,
        handshake: &mut H,
        ir_hash: u64,
    ) -> Result<AsyncConnection<T, W, F>, RuntimeError> {
        let deadline = self.deadline();
        let local = Facts::new(ir_hash, self.format.name(), self.envelope.name());
        within(deadline, handshake.initiate(&mut self.transport, &local)).await?;
        Ok(self.build(handshake.agreed().cloned()))
    }

    /// Answer with `handshake` ([`AsyncHandshake::respond`]), within the
    /// deadline.
    pub async fn accept<H: AsyncHandshake>(
        mut self,
        handshake: &mut H,
        ir_hash: u64,
    ) -> Result<AsyncConnection<T, W, F>, RuntimeError> {
        let deadline = self.deadline();
        let local = Facts::new(ir_hash, self.format.name(), self.envelope.name());
        within(deadline, handshake.respond(&mut self.transport, &local)).await?;
        Ok(self.build(handshake.agreed().cloned()))
    }

    /// The connection **without a handshake**, as
    /// [`with_envelope_unverified`](AsyncConnection::with_envelope_unverified).
    pub fn unverified(self) -> AsyncConnection<T, W, F> {
        self.build(None)
    }

    /// The handshake's deadline, when there's a clock to count it on.
    fn deadline(&self) -> Option<BoxFuture<'static, ()>> {
        match (&self.options.timer, self.options.handshake_timeout) {
            (Some(timer), Some(timeout)) => Some(timer(timeout)),
            _ => None,
        }
    }

    fn build(self, agreed: Option<Negotiated>) -> AsyncConnection<T, W, F> {
        let mut conn =
            AsyncConnection::with_envelope_unverified(self.transport, self.format, self.envelope);
        conn.agreed = agreed;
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
