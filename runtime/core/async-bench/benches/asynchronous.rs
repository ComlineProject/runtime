// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Instruction-count benchmarks of the async driver, `AsyncConnection`, around
//! one call to `record` with `small-scalar` as its params, the connection
//! step's, as `runtime/core/benches/drivers.rs` has the blocking ones:
//!
//! - `handle_call`: a call through an `AsyncHandle`, up to its reply;
//! - `serve_reply`: a request whose handler only answers;
//! - `serve_notify`: one whose handler also sends a one-way call before it
//!   returns.
//!
//! Each has no observer (`none`) and a [`Counter`] (`counter`). What a costlier
//! observer does with an observation is in `runtime/core/benches/observers.rs`.
//!
//! **No executor.** The transport is scripted and never waits, so the driver is
//! polled by hand, on this thread, and runs until it has nothing left to do:
//! the counts are the same every time. What an executor adds, wakes included,
//! isn't counted.
//!
//! **One exchange goes first**, in setup, so what a connection allocates once
//! isn't counted as a call's.

use std::future::Future;
use std::hint::black_box;
use std::pin::{pin, Pin};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use futures_util::{Sink, Stream};
use gungraun::{library_benchmark, library_benchmark_group, main, LibraryBenchmarkConfig};

use comline_runtime::connection::{
    Answer, AsyncConnection, AsyncDispatch, AsyncHandle, AsyncPeer, State,
};
use comline_runtime::contract::{
    Call, Call2Envelope, ConnectionEnvelope, Kind, Outcome, RuntimeError, WireFormat,
};
use comline_runtime::format::Packed;
use comline_runtime::observe::{Counter, Observer};

#[path = "../../benches/definitions/mod.rs"]
mod definitions;

use definitions::{
    small_scalar, Reading, CONNECTION_CALL, CONNECTION_PROTOCOL, COUNT_COPIES_AS_LOOPS,
};

/// How many frames went each way, shared with the transport.
#[derive(Clone, Default)]
struct Frames {
    /// How many of the scripted frames have arrived.
    arrived: Arc<AtomicUsize>,
    sent: Arc<AtomicUsize>,
}

/// Hands over frames made in setup, one for each that has `arrived`, and drops
/// what it's sent.
struct Scripted {
    incoming: std::vec::IntoIter<Vec<u8>>,
    taken: usize,
    frames: Frames,
    /// Each frame sent makes the next one arrive: its reply.
    replies: bool,
}

impl Stream for Scripted {
    type Item = Result<Vec<u8>, RuntimeError>;

    fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.taken == self.frames.arrived.load(Relaxed) {
            return Poll::Pending;
        }
        self.taken += 1;
        Poll::Ready(self.incoming.next().map(Ok))
    }
}

impl Sink<Vec<u8>> for Scripted {
    type Error = RuntimeError;

    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), RuntimeError>> {
        Poll::Ready(Ok(()))
    }

    fn start_send(self: Pin<&mut Self>, frame: Vec<u8>) -> Result<(), RuntimeError> {
        black_box(frame);
        self.frames.sent.fetch_add(1, Relaxed);
        if self.replies {
            self.frames.arrived.fetch_add(1, Relaxed);
        }
        Ok(())
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), RuntimeError>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), RuntimeError>> {
        Poll::Ready(Ok(()))
    }
}

/// Answers `CONNECTION_CALL` with an empty `ok`, after decoding its params, and
/// with `NOTIFIES` sends the peer a one-way call first.
struct Record<const NOTIFIES: bool>;

impl<const NOTIFIES: bool> AsyncDispatch for Record<NOTIFIES> {
    fn calls(&self) -> &'static [&'static str] {
        &["", CONNECTION_CALL.1]
    }

    async fn dispatch<'a, P: AsyncPeer>(
        &'a self,
        call: Kind,
        params: &'a [u8],
        peer: &'a P,
    ) -> Result<Answer, RuntimeError> {
        assert_eq!(
            call.resolve(self.calls()),
            Some(usize::from(CONNECTION_CALL.0))
        );
        let params = black_box(peer.format().decode::<Reading>(params)?);
        if NOTIFIES {
            peer.notify(CONNECTION_PROTOCOL, record_call(), &params)?;
        }
        Ok(Answer::ok(Vec::new()))
    }
}

fn record_call() -> Call {
    Call::new(CONNECTION_CALL.0, CONNECTION_CALL.1)
}

/// A connection's driver, polled by hand.
struct Running {
    driver: Pin<Box<dyn Future<Output = Result<(), RuntimeError>> + Send>>,
    frames: Frames,
}

impl Running {
    /// Run until there's nothing left to do, which leaves the connection open.
    fn turn(&mut self) {
        let mut cx = Context::from_waker(Waker::noop());
        assert!(self.driver.as_mut().poll(&mut cx).is_pending());
    }

    /// One more request arrives, and is served.
    fn serve(&mut self) {
        self.frames.arrived.fetch_add(1, Relaxed);
        self.turn();
    }

    fn sent(&self) -> usize {
        self.frames.sent.load(Relaxed)
    }
}

type Connection<O> = AsyncConnection<Scripted, Packed, Call2Envelope, O>;
type Handle<O> = AsyncHandle<Packed, Call2Envelope, O>;

fn connection<O: Observer + Default + Send + 'static>(
    incoming: Vec<Vec<u8>>,
    replies: bool,
) -> (Connection<O>, Frames) {
    let frames = Frames::default();
    let transport = Scripted {
        incoming: incoming.into_iter(),
        taken: 0,
        frames: frames.clone(),
        replies,
    };
    let conn = AsyncConnection::builder(transport, Packed, Call2Envelope)
        .observer(O::default())
        .unverified();
    (conn, frames)
}

/// One call, up to its reply.
fn call<O: Observer + Send + 'static>(running: &mut Running, handle: &Handle<O>, params: &Reading) {
    let mut reply = pin!(handle.call(CONNECTION_PROTOCOL, record_call(), params));
    running.turn();
    let mut cx = Context::from_waker(Waker::noop());
    let Poll::Ready(reply) = reply.as_mut().poll(&mut cx) else {
        panic!("the reply is there")
    };
    let reply = reply.expect("the call is answered");
    assert!(matches!(reply.outcome(), Outcome::Ok(_)));
    black_box(reply);
}

/// A connection about to make its second call, and the call's params.
fn calling<O: Observer + Default + Send + 'static>() -> (Running, Handle<O>, Reading) {
    let replies = (0..2)
        .map(|id| {
            let mut reply = Vec::new();
            Call2Envelope.encode_reply(CONNECTION_PROTOCOL, id, &Outcome::Ok(&[]), &mut reply);
            reply
        })
        .collect();
    let (conn, frames) = connection(replies, true);
    let handle = conn.handle();
    let mut running = Running {
        driver: Box::pin(conn.run()),
        frames,
    };
    let params = small_scalar();
    call(&mut running, &handle, &params);
    (running, handle, params)
}

/// A connection about to serve its second request.
fn serving<const NOTIFIES: bool, O: Observer + Default + Send + 'static>() -> Running {
    let mut peer = State::default();
    let requests = (0..2)
        .map(|_| {
            let mut request = Vec::new();
            peer.encode_request(
                &Call2Envelope,
                CONNECTION_PROTOCOL,
                record_call(),
                &small_scalar(),
                &Packed,
                true,
                &mut request,
            )
            .expect("the request encodes");
            request
        })
        .collect();
    let (mut conn, frames) = connection::<O>(requests, false);
    conn.provide(CONNECTION_PROTOCOL, Record::<NOTIFIES>)
        .expect("an unverified connection takes any protocol");
    let mut running = Running {
        driver: Box::pin(conn.run()),
        frames,
    };
    running.serve();
    running
}

#[library_benchmark]
#[bench::none(setup = calling::<()>)]
#[bench::counter(setup = calling::<Counter>)]
fn handle_call<O: Observer + Send + 'static>(
    input: (Running, Handle<O>, Reading),
) -> (Running, Handle<O>, Reading) {
    let (mut running, handle, params) = input;
    call(&mut running, &handle, &params);
    assert_eq!(running.sent(), 2);
    (running, handle, params)
}

#[library_benchmark]
#[bench::none(setup = serving::<false, ()>)]
#[bench::counter(setup = serving::<false, Counter>)]
fn serve_reply(mut running: Running) -> Running {
    running.serve();
    assert_eq!(running.sent(), 2);
    running
}

#[library_benchmark]
#[bench::none(setup = serving::<true, ()>)]
#[bench::counter(setup = serving::<true, Counter>)]
fn serve_notify(mut running: Running) -> Running {
    running.serve();
    assert_eq!(running.sent(), 4);
    running
}

library_benchmark_group!(
    name = asynchronous,
    benchmarks = [handle_call, serve_reply, serve_notify]
);

main!(
    config =
        LibraryBenchmarkConfig::default().env(COUNT_COPIES_AS_LOOPS.0, COUNT_COPIES_AS_LOOPS.1),
    library_benchmark_groups = [asynchronous]
);
