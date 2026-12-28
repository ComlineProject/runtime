use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

/// Whether the peer may still be waiting for something on this connection,
/// and the futures waiting for that to end.
#[derive(Default)]
pub(super) struct Gone(Mutex<Waiters>);

#[derive(Default)]
struct Waiters {
    gone: bool,
    next: u64,
    wakers: BTreeMap<u64, Waker>,
}

impl Gone {
    /// Nobody waits any more: every [`wait`](Self::wait) completes, those
    /// made later too.
    pub(super) fn set(&self) {
        let woken = {
            let mut waiters = self.lock();
            waiters.gone = true;
            core::mem::take(&mut waiters.wakers)
        };
        // Past the lock: a waker may poll or drop a `Wait`, which takes it.
        for waker in woken.into_values() {
            waker.wake();
        }
    }

    pub(super) fn wait(&self) -> Wait<'_> {
        Wait {
            gone: self,
            key: None,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Waiters> {
        self.0.lock().unwrap()
    }
}

/// Completes once its [`Gone`] is set. Dropped before that, it leaves nothing
/// behind: a connection may serve any number of calls that each wait on it.
pub(super) struct Wait<'g> {
    gone: &'g Gone,
    key: Option<u64>,
}

impl Future for Wait<'_> {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut waiters = self.gone.lock();
        if waiters.gone {
            return Poll::Ready(());
        }
        let key = self.key.unwrap_or_else(|| {
            waiters.next += 1;
            waiters.next
        });
        let replaced = waiters.wakers.insert(key, cx.waker().clone());
        drop(waiters);
        drop(replaced);
        self.key = Some(key);
        Poll::Pending
    }
}

impl Drop for Wait<'_> {
    fn drop(&mut self) {
        if let Some(key) = self.key {
            let waker = self.gone.lock().wakers.remove(&key);
            drop(waker);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;

    #[test]
    fn it_completes_once_set_and_from_then_on() {
        let gone = Gone::default();
        let mut early = gone.wait();
        assert_eq!((&mut early).now_or_never(), None);
        gone.set();
        assert_eq!((&mut early).now_or_never(), Some(()));
        assert_eq!(gone.wait().now_or_never(), Some(()));
    }

    #[test]
    fn a_dropped_wait_leaves_nothing_behind() {
        let gone = Gone::default();
        for _ in 0..3 {
            let mut wait = gone.wait();
            // Polled twice, it still waits once.
            assert_eq!((&mut wait).now_or_never(), None);
            assert_eq!((&mut wait).now_or_never(), None);
            assert_eq!(gone.lock().wakers.len(), 1);
        }
        assert!(gone.lock().wakers.is_empty());
    }
}
