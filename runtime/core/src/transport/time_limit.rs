use core::time::Duration;

/// How long a call may take in all, counted from when it starts: what
/// [`Transport::send_timeout`](super::Transport::send_timeout) and
/// [`Transport::recv_timeout`](super::Transport::recv_timeout) are given is
/// what's left of it.
///
/// Counting needs a clock. Without `std`, each step gets the whole time.
#[derive(Clone, Copy)]
pub(crate) struct TimeLimit {
    timeout: Option<Duration>,
    /// `None` for no timeout, or one too long to count to.
    #[cfg(feature = "std")]
    until: Option<std::time::Instant>,
}

impl TimeLimit {
    #[inline(always)]
    pub(crate) fn start(timeout: Option<Duration>) -> Self {
        Self {
            timeout,
            #[cfg(feature = "std")]
            until: timeout.and_then(|t| std::time::Instant::now().checked_add(t)),
        }
    }

    /// What's left: `None` for no limit, zero once it has passed.
    #[inline(always)]
    pub(crate) fn left(&self) -> Option<Duration> {
        #[cfg(feature = "std")]
        if let Some(until) = self.until {
            return Some(until.saturating_duration_since(std::time::Instant::now()));
        }
        self.timeout
    }
}
