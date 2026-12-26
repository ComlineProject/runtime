//! What piles up on an async connection is limited both ways: the peer's
//! requests that aren't answered yet, and this side's frames that aren't sent
//! yet (runtime#217).
#![cfg(feature = "tokio")]

use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use comline_runtime::connection::{
    Answer, AsyncConnection, AsyncDispatch, AsyncPeer, Backlog, ConnectionOptions, OwnedOutcome,
    State,
};
use comline_runtime::contract::{
    Call, Call2Envelope, ConnectionEnvelope, Frame, Kind, Outcome, RuntimeError,
};
use comline_runtime::format::MsgPack;
use comline_runtime::transport::{async_duplex, AsyncInMemory};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use tokio::sync::Semaphore;
use tokio::time::timeout;

const WORK: u16 = 0;
/// Waits for a permit, then answers with as many bytes as it was sent.
const GATED: Call = Call::new(0, "gated");
/// Answers at once.
const QUICK: Call = Call::new(1, "quick");
/// Calls the peer's `QUICK`, and answers with whether that worked.
const NESTS: Call = Call::new(2, "nests");
const LONG: Duration = Duration::from_secs(5);

#[derive(Clone)]
struct Worker {
    gate: Arc<Semaphore>,
    ran: Arc<AtomicUsize>,
}

impl Worker {
    fn new() -> Self {
        Self {
            gate: Arc::new(Semaphore::new(0)),
            ran: Arc::default(),
        }
    }

    fn ran(&self) -> usize {
        self.ran.load(Ordering::SeqCst)
    }
}

impl AsyncDispatch for Worker {
    fn calls(&self) -> &'static [&'static str] {
        &["gated", "quick", "nests"]
    }

    async fn dispatch<'a, P: AsyncPeer>(
        &'a self,
        call: Kind,
        params: &'a [u8],
        peer: &'a P,
    ) -> Result<Answer, RuntimeError> {
        self.ran.fetch_add(1, Ordering::SeqCst);
        match call.resolve(self.calls()) {
            Some(0) => {
                self.gate.acquire().await.unwrap().forget();
                Ok(Answer::ok(params.to_vec()))
            }
            Some(1) => Ok(Answer::ok(Vec::new())),
            Some(2) => match peer.call(WORK, QUICK, &()).await? {
                OwnedOutcome::Ok(_) => Ok(Answer::ok(Vec::new())),
                _ => Ok(Answer::fault()),
            },
            _ => Err(RuntimeError::UnknownCall),
        }
    }
}

fn request(state: &mut State, call: Call, params: &impl serde::Serialize) -> Vec<u8> {
    let mut frame = Vec::new();
    state
        .encode_request(
            &Call2Envelope,
            WORK,
            call,
            params,
            &MsgPack,
            true,
            &mut frame,
        )
        .unwrap();
    frame
}

/// The next reply: whether it's a fault.
async fn faulted(far: &mut AsyncInMemory) -> bool {
    let frame = timeout(LONG, far.next()).await.expect("no reply");
    let frame = frame.expect("it closed").unwrap();
    match Call2Envelope.decode(&frame) {
        Some(Frame::Reply { outcome, .. }) => outcome == Outcome::Fault,
        _ => panic!("not a reply"),
    }
}

/// A connection that provides `worker`, running, and its far end.
fn serving(
    worker: &Worker,
    max: Backlog,
) -> (
    AsyncInMemory,
    tokio::task::JoinHandle<Result<(), RuntimeError>>,
) {
    let (near, far) = async_duplex();
    let mut server = AsyncConnection::new_unverified(near, MsgPack);
    server.provide(WORK, worker.clone()).unwrap();
    server.set_max_unanswered(max);
    (far, tokio::spawn(server.run()))
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_over_the_limit_are_refused_and_the_others_answered() {
    let worker = Worker::new();
    let (mut far, _server) = serving(&worker, Backlog::new(4, usize::MAX));
    let mut state = State::unordered();
    for _ in 0..10 {
        far.send(request(&mut state, GATED, &())).await.unwrap();
    }
    for _ in 0..6 {
        assert!(faulted(&mut far).await, "over the limit");
    }
    worker.gate.add_permits(4);
    for _ in 0..4 {
        assert!(!faulted(&mut far).await, "within it");
    }
    assert_eq!(worker.ran(), 4);

    // Room again.
    worker.gate.add_permits(1);
    far.send(request(&mut state, GATED, &())).await.unwrap();
    assert!(!faulted(&mut far).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn bytes_are_limited_too() {
    let worker = Worker::new();
    // Full once it holds two of these. One larger than all of it still runs.
    let (mut far, _server) = serving(&worker, Backlog::new(usize::MAX, 1500));
    let mut state = State::unordered();
    for _ in 0..3 {
        far.send(request(&mut state, GATED, &"x".repeat(1000)))
            .await
            .unwrap();
    }
    assert!(faulted(&mut far).await);
    worker.gate.add_permits(3);
    assert!(!faulted(&mut far).await);
    assert!(!faulted(&mut far).await);
    far.send(request(&mut state, GATED, &"x".repeat(5000)))
        .await
        .unwrap();
    assert!(!faulted(&mut far).await);
}

/// It arrives at once, far over the limit, but the handlers keep up.
#[tokio::test(flavor = "multi_thread")]
async fn a_burst_that_is_handled_at_once_is_not_refused() {
    let worker = Worker::new();
    let (near, mut far) = async_duplex();
    let mut server = AsyncConnection::new_unverified(near, MsgPack);
    server.provide(WORK, worker.clone()).unwrap();
    server.set_max_unanswered(Backlog::new(8, usize::MAX));
    let mut state = State::unordered();
    for _ in 0..5000 {
        far.send(request(&mut state, QUICK, &())).await.unwrap();
    }
    tokio::spawn(server.run());
    for n in 0..5000 {
        assert!(!faulted(&mut far).await, "the reply {n} is a fault");
    }
}

/// The handler waits for a reply that comes behind requests over the limit.
#[tokio::test(flavor = "multi_thread")]
async fn a_handler_waiting_on_the_peer_does_not_get_stuck() {
    let worker = Worker::new();
    let (mut far, _server) = serving(&worker, Backlog::new(1, usize::MAX));
    let mut state = State::unordered();
    far.send(request(&mut state, NESTS, &())).await.unwrap();
    let asked = timeout(LONG, far.next()).await.unwrap().unwrap().unwrap();
    let id = match Call2Envelope.decode(&asked) {
        Some(Frame::Request { request, .. }) => request.request_id,
        _ => panic!("not a request"),
    };
    for _ in 0..3 {
        far.send(request(&mut state, QUICK, &())).await.unwrap();
    }
    let mut reply = Vec::new();
    Call2Envelope.encode_reply(WORK, id, &Outcome::Ok(&[]), &mut reply);
    far.send(reply).await.unwrap();

    for _ in 0..3 {
        assert!(faulted(&mut far).await);
    }
    assert!(!faulted(&mut far).await, "the handler's own answer");
}

/// A peer that keeps sending requests, and takes nothing.
struct Flood {
    state: State,
    call: Call,
    size: usize,
    sent: Arc<AtomicUsize>,
}

impl Stream for Flood {
    type Item = Result<Vec<u8>, RuntimeError>;

    fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let (call, params) = (self.call, "x".repeat(self.size));
        // Sent and forgotten, so that this end's state doesn't grow.
        let mut frame = Vec::new();
        self.state
            .encode_request(
                &Call2Envelope,
                WORK,
                call,
                &params,
                &MsgPack,
                false,
                &mut frame,
            )
            .unwrap();
        self.sent.fetch_add(1, Ordering::SeqCst);
        Poll::Ready(Some(Ok(frame)))
    }
}

impl Sink<Vec<u8>> for Flood {
    type Error = RuntimeError;

    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), RuntimeError>> {
        Poll::Pending
    }
    fn start_send(self: Pin<&mut Self>, _: Vec<u8>) -> Result<(), RuntimeError> {
        unreachable!("it's never ready")
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), RuntimeError>> {
        Poll::Pending
    }
    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), RuntimeError>> {
        Poll::Ready(Ok(()))
    }
}

/// The replies nobody reads count, and then so do the refusals.
#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_never_reads_is_cut_off() {
    let worker = Worker::new();
    let sent = Arc::<AtomicUsize>::default();
    let flood = Flood {
        state: State::unordered(),
        call: QUICK,
        size: 16,
        sent: Arc::clone(&sent),
    };
    let mut server = AsyncConnection::new_unverified(flood, MsgPack);
    server.provide(WORK, worker.clone()).unwrap();
    let ended = timeout(LONG * 4, server.run())
        .await
        .expect("still reading");
    assert_eq!(ended, Err(RuntimeError::Busy));
    assert_eq!(worker.ran(), 1024);
    let sent = sent.load(Ordering::SeqCst);
    assert!(sent < 1 << 20, "it read {sent} requests first");
}

/// JSON-RPC marks a one-way call, so its loss is seen.
#[cfg(feature = "jsonrpc")]
#[tokio::test(flavor = "multi_thread")]
async fn a_one_way_request_over_the_limit_ends_the_connection() {
    use comline_runtime::envelope::JsonRpcEnvelope;
    use comline_runtime::format::Json;

    let worker = Worker::new();
    let (near, far) = async_duplex();
    let mut server = AsyncConnection::with_envelope_unverified(near, Json, JsonRpcEnvelope);
    server.provide(WORK, worker.clone()).unwrap();
    server.set_max_unanswered(Backlog::new(2, usize::MAX));
    let client = AsyncConnection::with_envelope_unverified(far, Json, JsonRpcEnvelope);
    let work = client.handle();
    for _ in 0..3 {
        work.notify(WORK, GATED, &()).unwrap();
    }
    let client = tokio::spawn(client.run());
    let ended = timeout(LONG, server.run()).await.expect("still running");
    assert_eq!(ended, Err(RuntimeError::Busy));
    assert_eq!(timeout(LONG, client).await.unwrap().unwrap(), Ok(()));
}

/// One at a time never adds up, whichever way each one ends.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_answered_no_longer_counts() {
    let (near, far) = async_duplex();
    let one = ConnectionOptions::new()
        .max_unanswered(Backlog::new(1, 1))
        .max_unsent(Backlog::new(1, 1));
    let mut server = AsyncConnection::builder(near, MsgPack, Call2Envelope)
        .options(one.clone())
        .unverified();
    server.provide(WORK, Worker::new()).unwrap();
    let mut client = AsyncConnection::builder(far, MsgPack, Call2Envelope)
        .options(one)
        .unverified();
    client.provide(WORK, Worker::new()).unwrap();
    let work = client.handle();
    tokio::spawn(server.run());
    tokio::spawn(client.run());
    for _ in 0..50 {
        for call in [QUICK, NESTS] {
            let answer = work.call(WORK, call, &"params").await.unwrap();
            assert_eq!(answer, OwnedOutcome::Ok(vec![]));
        }
        // No such call: a fault.
        let answer = work.call(WORK, Call::new(9, "none"), &()).await.unwrap();
        assert_eq!(answer, OwnedOutcome::Fault);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn this_sides_own_queue_is_limited() {
    let (near, mut far) = async_duplex();
    let mut conn = AsyncConnection::new_unverified(near, MsgPack);
    conn.set_max_unsent(Backlog::new(2, usize::MAX));
    let peer = conn.handle();
    assert_eq!(peer.notify(WORK, QUICK, &()), Ok(()));
    assert_eq!(peer.notify(WORK, QUICK, &()), Ok(()));
    assert_eq!(peer.notify(WORK, QUICK, &()), Err(RuntimeError::Busy));
    assert_eq!(peer.call(WORK, QUICK, &()).await, Err(RuntimeError::Busy));

    // Sending makes room, and only what was accepted is sent.
    let run = tokio::spawn(conn.run());
    for _ in 0..2 {
        timeout(LONG, far.next()).await.unwrap().unwrap().unwrap();
    }
    assert_eq!(peer.notify(WORK, QUICK, &()), Ok(()));
    peer.close();
    run.await.unwrap().unwrap();
    assert!(far.next().await.is_some());
    assert!(far.next().await.is_none());
}
