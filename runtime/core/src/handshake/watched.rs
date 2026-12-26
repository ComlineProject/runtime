use alloc::vec::Vec;
use core::time::Duration;

use crate::contract::{ConnectionId, RuntimeError};
use crate::observe::{self, Direction, Observer};
use crate::transport::Transport;

/// A transport whose frames `observer` sees, while a handshake runs over it.
/// Once it has, the driver observes its own.
pub(super) struct Watched<'t, T, O> {
    inner: &'t mut T,
    observer: &'t mut O,
    id: ConnectionId,
}

impl<'t, T: Transport, O: Observer> Watched<'t, T, O> {
    pub(super) fn new(inner: &'t mut T, observer: &'t mut O, id: ConnectionId) -> Self {
        Self {
            inner,
            observer,
            id,
        }
    }

    fn crossed(&mut self, direction: Direction, frame: &[u8]) {
        let frame = observe::frame::<O>(direction, frame);
        observe::emit(self.observer, self.id, frame);
    }

    /// Observe the transport failing with `error`, and return it.
    fn failed(&mut self, error: RuntimeError) -> RuntimeError {
        let ended = observe::transport_ended(error, self.inner.os_error());
        observe::emit(self.observer, self.id, ended);
        error
    }
}

impl<T: Transport, O: Observer> Transport for Watched<'_, T, O> {
    fn send(&mut self, frame: &[u8]) -> Result<(), RuntimeError> {
        self.inner.send(frame).map_err(|error| self.failed(error))?;
        self.crossed(Direction::Sent, frame);
        Ok(())
    }

    fn send_timeout(&mut self, frame: &[u8], timeout: Duration) -> Result<(), RuntimeError> {
        self.inner
            .send_timeout(frame, timeout)
            .map_err(|error| self.failed(error))?;
        self.crossed(Direction::Sent, frame);
        Ok(())
    }

    fn recv(&mut self, buf: &mut Vec<u8>) -> Result<(), RuntimeError> {
        self.inner.recv(buf).map_err(|error| self.failed(error))?;
        self.crossed(Direction::Received, buf);
        Ok(())
    }

    fn recv_timeout(&mut self, buf: &mut Vec<u8>, timeout: Duration) -> Result<bool, RuntimeError> {
        let arrived = self
            .inner
            .recv_timeout(buf, timeout)
            .map_err(|error| self.failed(error))?;
        if arrived {
            self.crossed(Direction::Received, buf);
        }
        Ok(arrived)
    }

    fn max_frame(&self) -> usize {
        self.inner.max_frame()
    }

    fn handshake_timeout(&self) -> Option<Duration> {
        self.inner.handshake_timeout()
    }

    fn os_error(&self) -> Option<i32> {
        self.inner.os_error()
    }
}

#[cfg(feature = "async")]
pub(crate) use asynchronous::WatchedAsync;

#[cfg(feature = "async")]
mod asynchronous {
    use core::pin::Pin;
    use core::task::{Context, Poll};

    use futures_util::{Sink, Stream};

    use super::*;
    use crate::transport::AsyncTransport;

    /// [`Watched`](super::Watched), over an [`AsyncTransport`]. It owns the
    /// transport and the observer, as an `AsyncTransport` borrows nothing.
    pub(crate) struct WatchedAsync<T, O> {
        pub(crate) inner: T,
        pub(crate) observer: O,
        pub(crate) id: ConnectionId,
    }

    /// Nothing in it is pinned in place: `inner` is `Unpin` itself, and
    /// `observer` is only borrowed.
    impl<T, O> Unpin for WatchedAsync<T, O> {}

    impl<T, O: Observer> WatchedAsync<T, O> {
        /// Observe the transport failing, if `polled` says it did.
        fn checked<R>(
            &mut self,
            polled: Poll<Result<R, RuntimeError>>,
        ) -> Poll<Result<R, RuntimeError>> {
            if let Poll::Ready(Err(error)) = &polled {
                let ended = observe::transport_ended(*error, None);
                observe::emit(&mut self.observer, self.id, ended);
            }
            polled
        }
    }

    impl<T: AsyncTransport, O: Observer> Stream for WatchedAsync<T, O> {
        type Item = Result<Vec<u8>, RuntimeError>;

        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            let this = &mut *self;
            let polled = Pin::new(&mut this.inner).poll_next(cx);
            let observation = match &polled {
                Poll::Ready(Some(Ok(frame))) => observe::frame::<O>(Direction::Received, frame),
                Poll::Ready(Some(Err(error))) => observe::transport_ended(*error, None),
                Poll::Ready(None) => observe::Observation::Closed,
                Poll::Pending => return polled,
            };
            observe::emit(&mut this.observer, this.id, observation);
            polled
        }
    }

    impl<T: AsyncTransport, O: Observer> Sink<Vec<u8>> for WatchedAsync<T, O> {
        type Error = RuntimeError;

        fn poll_ready(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Result<(), RuntimeError>> {
            let polled = Pin::new(&mut self.inner).poll_ready(cx);
            self.checked(polled)
        }

        fn start_send(mut self: Pin<&mut Self>, frame: Vec<u8>) -> Result<(), RuntimeError> {
            let this = &mut *self;
            observe::emit(
                &mut this.observer,
                this.id,
                observe::frame::<O>(Direction::Sent, &frame),
            );
            Pin::new(&mut this.inner)
                .start_send(frame)
                .inspect_err(|error| {
                    let ended = observe::transport_ended(*error, None);
                    observe::emit(&mut this.observer, this.id, ended);
                })
        }

        fn poll_flush(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Result<(), RuntimeError>> {
            let polled = Pin::new(&mut self.inner).poll_flush(cx);
            self.checked(polled)
        }

        fn poll_close(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Result<(), RuntimeError>> {
            Pin::new(&mut self.inner).poll_close(cx)
        }
    }
}
