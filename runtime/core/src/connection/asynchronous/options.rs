use std::time::Duration;

use crate::contract::stream::DEFAULT_MAX_FRAME;
use crate::handshake::DEFAULT_HANDSHAKE_TIMEOUT;

use super::{Backlog, Timer};

/// How an [`AsyncConnection`](super::AsyncConnection) is set up before its
/// handshake runs, as a value: what a package's generated `connect`,
/// `accept` and `serve` take, and what
/// [`AsyncConnectionBuilder::options`](super::AsyncConnectionBuilder::options)
/// applies.
///
/// ```ignore
/// let conn = chat::connect(
///     Tcp::connect(addr).await?,
///     services,
///     ConnectionOptions::new().timer(comline_runtime::transport::tokio::timer()),
/// )
/// .await?;
/// ```
///
/// The default has no [`timer`](Self::timer), so no deadline: the handshake
/// gets [`DEFAULT_HANDSHAKE_TIMEOUT`] only once there's a clock to count it
/// on. Frames are held to [`DEFAULT_MAX_FRAME`], and what piles up on either
/// side to [`Backlog::DEFAULT`].
#[derive(Clone)]
pub struct ConnectionOptions {
    pub(super) timer: Option<Timer>,
    pub(super) handshake_timeout: Option<Duration>,
    pub(super) max_frame: usize,
    pub(super) max_unanswered: Backlog,
    pub(super) max_unsent: Backlog,
}

impl ConnectionOptions {
    /// The defaults: no timer, [`DEFAULT_HANDSHAKE_TIMEOUT`],
    /// [`DEFAULT_MAX_FRAME`], [`Backlog::DEFAULT`] both ways.
    pub fn new() -> Self {
        Self {
            timer: None,
            handshake_timeout: Some(DEFAULT_HANDSHAKE_TIMEOUT),
            max_frame: DEFAULT_MAX_FRAME,
            max_unanswered: Backlog::DEFAULT,
            max_unsent: Backlog::DEFAULT,
        }
    }

    /// The clock the handshake's deadline counts on, and then the
    /// connection's ([`AsyncConnection::set_timer`](super::AsyncConnection::set_timer)).
    pub fn timer(mut self, timer: Timer) -> Self {
        self.timer = Some(timer);
        self
    }

    /// Give the handshake `timeout` in all instead of
    /// [`DEFAULT_HANDSHAKE_TIMEOUT`], or with `None` as long as it takes.
    /// Counted on the [`timer`](Self::timer): without one there is no
    /// deadline.
    pub fn handshake_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.handshake_timeout = timeout;
        self
    }

    /// The connection's frame limit, as
    /// [`AsyncConnection::set_max_frame`](super::AsyncConnection::set_max_frame).
    /// Give the transport the same one when it isn't the default.
    pub fn max_frame(mut self, max_frame: usize) -> Self {
        self.max_frame = max_frame;
        self
    }

    /// How many of the peer's requests may be unanswered, as
    /// [`AsyncConnection::set_max_unanswered`](super::AsyncConnection::set_max_unanswered).
    pub fn max_unanswered(mut self, max: Backlog) -> Self {
        self.max_unanswered = max;
        self
    }

    /// How much of this side's own may wait to be sent, as
    /// [`AsyncConnection::set_max_unsent`](super::AsyncConnection::set_max_unsent).
    pub fn max_unsent(mut self, max: Backlog) -> Self {
        self.max_unsent = max;
        self
    }
}

impl Default for ConnectionOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for ConnectionOptions {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ConnectionOptions")
            .field("timer", &self.timer.is_some())
            .field("handshake_timeout", &self.handshake_timeout)
            .field("max_frame", &self.max_frame)
            .field("max_unanswered", &self.max_unanswered)
            .field("max_unsent", &self.max_unsent)
            .finish()
    }
}
