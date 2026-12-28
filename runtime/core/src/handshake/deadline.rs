use alloc::vec::Vec;
use core::time::Duration;
use std::time::Instant;

use crate::contract::RuntimeError;
use crate::transport::Transport;

/// A transport under a handshake's deadline: every read and send waits only
/// as long as is left of the one budget the whole handshake shares, and past
/// it is [`RuntimeError::Timeout`].
pub(crate) struct Deadline<'t, T> {
    inner: &'t mut T,
    until: Instant,
}

impl<'t, T: Transport> Deadline<'t, T> {
    /// `transport` under its own [`handshake_timeout`](Transport::handshake_timeout),
    /// counted from now; `None` when it has none, or one too long to count to.
    pub(crate) fn start(transport: &'t mut T) -> Option<Self> {
        let until = Instant::now().checked_add(transport.handshake_timeout()?)?;
        Some(Self {
            inner: transport,
            until,
        })
    }

    /// What's left of the budget, or `Timeout` once nothing is: a zero
    /// timeout never reaches the inner transport, which may refuse one (a
    /// socket's read timeout can't be zero).
    fn left(&self) -> Result<Duration, RuntimeError> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            Err(RuntimeError::Timeout)
        } else {
            Ok(left)
        }
    }
}

impl<T: Transport> Transport for Deadline<'_, T> {
    fn send(&mut self, frame: &[u8]) -> Result<(), RuntimeError> {
        let left = self.left()?;
        self.inner.send_timeout(frame, left)
    }

    fn send_timeout(&mut self, frame: &[u8], timeout: Duration) -> Result<(), RuntimeError> {
        let left = self.left()?;
        self.inner.send_timeout(frame, timeout.min(left))
    }

    fn recv(&mut self, buf: &mut Vec<u8>) -> Result<(), RuntimeError> {
        let left = self.left()?;
        if self.inner.recv_timeout(buf, left)? {
            Ok(())
        } else {
            Err(RuntimeError::Timeout)
        }
    }

    /// Waits for `timeout` or what's left of the budget, whichever is
    /// shorter: running out of the budget is `Timeout`, not `Ok(false)`.
    fn recv_timeout(&mut self, buf: &mut Vec<u8>, timeout: Duration) -> Result<bool, RuntimeError> {
        let left = self.left()?;
        if timeout < left {
            self.inner.recv_timeout(buf, timeout)
        } else {
            self.recv(buf).map(|()| true)
        }
    }

    fn max_frame(&self) -> usize {
        self.inner.max_frame()
    }

    fn os_error(&self) -> Option<i32> {
        self.inner.os_error()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers each read with whatever it is told to, counting the reads
    /// and sends and remembering the last timeout it was given.
    struct Scripted {
        timeout: Option<Duration>,
        arrives: bool,
        reads: usize,
        sends: usize,
        last: Option<Duration>,
    }

    impl Scripted {
        fn new(timeout: Option<Duration>, arrives: bool) -> Self {
            Self {
                timeout,
                arrives,
                reads: 0,
                sends: 0,
                last: None,
            }
        }
    }

    impl Transport for Scripted {
        fn send(&mut self, _: &[u8]) -> Result<(), RuntimeError> {
            unreachable!("a deadline sends through send_timeout")
        }

        fn send_timeout(&mut self, _: &[u8], timeout: Duration) -> Result<(), RuntimeError> {
            self.sends += 1;
            self.last = Some(timeout);
            Ok(())
        }

        fn recv(&mut self, _: &mut Vec<u8>) -> Result<(), RuntimeError> {
            unreachable!("a deadline reads through recv_timeout")
        }

        fn recv_timeout(
            &mut self,
            _: &mut Vec<u8>,
            timeout: Duration,
        ) -> Result<bool, RuntimeError> {
            self.reads += 1;
            self.last = Some(timeout);
            Ok(self.arrives)
        }

        fn handshake_timeout(&self) -> Option<Duration> {
            self.timeout
        }

        fn os_error(&self) -> Option<i32> {
            Some(104)
        }
    }

    #[test]
    fn the_transports_os_error_is_passed_on() {
        let mut transport = Scripted::new(Some(Duration::from_secs(60)), true);
        let deadline = Deadline::start(&mut transport).unwrap();
        assert_eq!(deadline.os_error(), Some(104));
    }

    #[test]
    fn no_timeout_is_no_deadline() {
        let mut transport = Scripted::new(None, true);
        assert!(Deadline::start(&mut transport).is_none());
    }

    #[test]
    fn a_timeout_too_long_to_count_to_is_no_deadline() {
        let mut transport = Scripted::new(Some(Duration::MAX), true);
        assert!(Deadline::start(&mut transport).is_none());
    }

    #[test]
    fn a_frame_in_time_is_received() {
        let mut transport = Scripted::new(Some(Duration::from_secs(60)), true);
        let mut deadline = Deadline::start(&mut transport).unwrap();
        assert_eq!(deadline.recv(&mut Vec::new()), Ok(()));
        assert!(transport.last.unwrap() <= Duration::from_secs(60));
    }

    #[test]
    fn nothing_in_time_is_a_timeout() {
        let mut transport = Scripted::new(Some(Duration::from_secs(60)), false);
        let mut deadline = Deadline::start(&mut transport).unwrap();
        assert_eq!(deadline.recv(&mut Vec::new()), Err(RuntimeError::Timeout));
    }

    #[test]
    fn a_spent_budget_never_reaches_the_transport() {
        let mut transport = Scripted::new(Some(Duration::from_nanos(1)), true);
        let mut deadline = Deadline::start(&mut transport).unwrap();
        std::thread::sleep(Duration::from_millis(1));
        assert_eq!(deadline.recv(&mut Vec::new()), Err(RuntimeError::Timeout));
        assert_eq!(
            deadline.recv_timeout(&mut Vec::new(), Duration::from_secs(1)),
            Err(RuntimeError::Timeout)
        );
        assert_eq!(deadline.send(b"late"), Err(RuntimeError::Timeout));
        assert_eq!(transport.reads, 0);
        assert_eq!(transport.sends, 0);
    }

    #[test]
    fn a_send_waits_for_what_is_left() {
        let mut transport = Scripted::new(Some(Duration::from_secs(60)), true);
        let mut deadline = Deadline::start(&mut transport).unwrap();
        assert_eq!(deadline.send(b"in time"), Ok(()));
        assert!(transport.last.unwrap() <= Duration::from_secs(60));
        assert_eq!(transport.sends, 1);
    }

    #[test]
    fn recv_timeout_waits_for_the_shorter() {
        let mut transport = Scripted::new(Some(Duration::from_secs(60)), false);
        let mut deadline = Deadline::start(&mut transport).unwrap();
        // A shorter timeout is the caller's: running out of it is `false`.
        assert_eq!(
            deadline.recv_timeout(&mut Vec::new(), Duration::from_millis(5)),
            Ok(false)
        );
        // A longer one is capped at the budget, and running out is `Timeout`.
        assert_eq!(
            deadline.recv_timeout(&mut Vec::new(), Duration::from_secs(600)),
            Err(RuntimeError::Timeout)
        );
        assert!(transport.last.unwrap() <= Duration::from_secs(60));
        assert_eq!(transport.reads, 2);
    }
}
