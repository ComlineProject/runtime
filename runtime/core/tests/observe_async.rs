//! Observers on the async driver: what each end of an `AsyncConnection`
//! reports, in order, how its calls can end, and what it recovers from.
#![cfg(feature = "tokio")]

mod lines;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use comline_runtime::connection::{
    Answer, AsyncConnection, AsyncDispatch, AsyncPeer, Backlog, OwnedOutcome, State,
};
use comline_runtime::contract::{
    Call, Call2Envelope, ConnectionEnvelope, ConnectionId, Kind, RuntimeError, SerializationCause,
};
use comline_runtime::envelope::JsonRpcEnvelope;
use comline_runtime::format::{Json, MsgPack};
use comline_runtime::observe::{Counter, Direction, Observation, Observer};
use comline_runtime::transport::{async_duplex, tokio as rt_tokio, AsyncInMemory};
use futures_util::{SinkExt, StreamExt};
use tokio::time::timeout;

use lines::Lines;

const WORK: u16 = 0;
const LONG: Duration = Duration::from_secs(5);
const SHORT: Duration = Duration::from_millis(20);

const REFUSED: RuntimeError = RuntimeError::Decode {
    cause: SerializationCause::Truncated,
};

const ECHO: Call = Call::new(0, "echo");
/// Fails before its handler runs, for `REFUSED`.
const REFUSES: Call = Call::new(1, "refuses");
/// One-way, and fails the same.
const DROPS: Call = Call::new(2, "drops");
/// Its dispatcher returns an error.
const FAILS: Call = Call::new(3, "fails");
const PANICS: Call = Call::new(4, "panics");
/// Answers more than a small frame limit takes.
const BIG: Call = Call::new(5, "big");
/// Never answers.
const HANGS: Call = Call::new(6, "hangs");
const UNKNOWN: Call = Call::new(9, "unknown");

struct Worker;

impl AsyncDispatch for Worker {
    fn calls(&self) -> &'static [&'static str] {
        &[
            "echo", "refuses", "drops", "fails", "panics", "big", "hangs",
        ]
    }

    async fn dispatch<'a, P: AsyncPeer>(
        &'a self,
        call: Kind,
        params: &'a [u8],
        _: &'a P,
    ) -> Result<Answer, RuntimeError> {
        match call.resolve(self.calls()) {
            Some(0) => Ok(Answer::ok(params.to_vec())),
            Some(1) => Ok(Answer::failed(REFUSED)),
            Some(2) => Ok(Answer::dropped(REFUSED)),
            Some(3) => Err(REFUSED),
            Some(4) => panic!("a handler that panics"),
            Some(5) => Ok(Answer::ok(vec![7; 256])),
            Some(6) => std::future::pending().await,
            _ => Err(RuntimeError::UnknownCall),
        }
    }
}

type Conn<O> = AsyncConnection<AsyncInMemory, MsgPack, Call2Envelope, O>;

/// An unverified connection over `transport`, watched by `observer`.
fn watched<O: Observer + Send + 'static>(transport: AsyncInMemory, observer: O) -> Conn<O> {
    AsyncConnection::builder(transport, MsgPack, Call2Envelope)
        .observer(observer)
        .unverified()
}

/// A connection's lines so far, once `count` of them are there.
async fn at_least(count: usize, read: impl Fn() -> Vec<String>) -> Vec<String> {
    let waited = timeout(LONG, async {
        while read().len() < count {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    });
    let waited = waited.await;
    let lines = read();
    assert!(waited.is_ok(), "only {lines:#?}");
    lines
}

#[tokio::test]
async fn a_call_is_observed_in_order_on_both_ends() {
    let (dialler, acceptor) = async_duplex();
    let client = watched(dialler, Lines::default());
    let mut server = watched(acceptor, Lines::default());
    server.provide(WORK, Worker).unwrap();
    let (work, seen) = (client.handle(), server.weak_handle());
    let (client, server) = (tokio::spawn(client.run()), tokio::spawn(server.run()));

    let echoed = work.call(WORK, ECHO, &41u32).await.unwrap();
    assert!(matches!(echoed, OwnedOutcome::Ok(_)));
    work.close();
    client.await.unwrap().unwrap();
    server.await.unwrap().unwrap();

    // Read once both ended.
    assert_eq!(
        work.with_observer(|o| o.lines.clone()),
        [
            "encoding",
            "call 0 sent",
            "frame sent",
            "frame received",
            "call 0 answered: Ok",
        ]
    );
    assert_eq!(work.with_observer(|o| o.connection), Some(work.id()));
    assert_eq!(
        seen.with_observer(|o| o.lines.clone()),
        [
            "frame received",
            "request 0 for Some(0) Some(0)",
            "request 0 handled: Ok",
            "frame sent",
            "closed",
        ]
    );
}

/// What a caller hears as a fault, or not at all, is observed as what it was.
#[tokio::test]
async fn it_reports_what_it_recovers_from() {
    let (dialler, acceptor) = async_duplex();
    let client = AsyncConnection::new_unverified(dialler, MsgPack);
    let mut server = watched(acceptor, Lines::default());
    server.set_max_frame(64);
    server.provide(WORK, Worker).unwrap();
    let (work, seen) = (client.handle(), server.weak_handle());
    tokio::spawn(client.run());
    let server = tokio::spawn(server.run());

    work.notify(WORK, DROPS, &()).unwrap();
    for call in [REFUSES, FAILS, PANICS, BIG, UNKNOWN] {
        let answer = work.call(WORK, call, &()).await;
        assert_eq!(answer, Ok(OwnedOutcome::Fault), "{call:?}");
    }
    let answer = work.call(7, ECHO, &()).await;
    assert_eq!(answer, Ok(OwnedOutcome::Fault));
    work.close();
    server.await.unwrap().unwrap();

    let lines = seen.with_observer(|o| o.lines.clone());
    let recovered: Vec<&str> = lines
        .iter()
        .filter_map(|l| l.split_once(" recovered: ").map(|(_, how)| how))
        .collect();
    let refused = format!("ParamsRefused({REFUSED:?})");
    let failed = format!("HandlerFailed({REFUSED:?})");
    assert_eq!(
        recovered[..4],
        [refused.as_str(), &refused, &failed, "HandlerPanicked"]
    );
    assert!(recovered[4].starts_with("ReplyTooLarge"), "{lines:#?}");
    assert_eq!(recovered[5..], ["UnknownCall", "UnknownCall"]);
    for line in [
        "request 0 handled: None",
        "request 1 handled: Fault",
        "request 4 handled: Ok",
        "request 6 for Some(7) Some(0)",
    ] {
        assert!(lines.iter().any(|l| l == line), "no {line:?} in {lines:#?}");
    }
    // One reply for each call but the one-way one.
    assert_eq!(lines.iter().filter(|l| *l == "frame sent").count(), 6);
}

/// Each way a call ends without a reply is told apart, and told once.
#[tokio::test]
async fn how_a_call_ends_is_observed_once() {
    let (dialler, mut far) = async_duplex();
    let mut client = watched(dialler, Lines::default());
    client.set_timer(rt_tokio::timer());
    let work = client.handle();
    let client = tokio::spawn(client.run());
    let read = || {
        let lines = work.with_observer(|o| o.lines.clone());
        let ended = |l: &String| !l.contains("sent") && !l.contains("encoding");
        lines.into_iter().filter(ended).collect::<Vec<_>>()
    };

    let timed_out = work.call_with_timeout(WORK, HANGS, &(), SHORT).await;
    assert_eq!(timed_out, Err(RuntimeError::Timeout));
    drop(work.call(WORK, HANGS, &()));

    // The first one's reply, too late.
    let mut late = Vec::new();
    let outcome = comline_runtime::contract::Outcome::Ok(&[]);
    Call2Envelope.encode_reply(WORK, 0, &outcome, &mut late);
    far.send(late).await.unwrap();
    at_least(4, read).await;

    // The peer leaves while a call waits, and before the next.
    let waiting = work.call(WORK, HANGS, &());
    drop(far);
    let left = waiting.await.unwrap_err();
    let after = work.call(WORK, HANGS, &()).await.unwrap_err();
    client.await.unwrap().unwrap();

    assert_eq!(
        read(),
        [
            "call 0 failed: Timeout".to_string(),
            "call 1 abandoned".to_string(),
            "frame received".to_string(),
            "stale reply".to_string(),
            "closed".to_string(),
            format!("call 2 failed: {left:?}"),
            format!("call failed: {after:?}"),
        ]
    );
}

/// A call refused before it is queued never got a request id.
#[tokio::test]
async fn a_call_that_never_left_is_observed() {
    let (dialler, _far) = async_duplex();
    let mut client = watched(dialler, Lines::default());
    client.set_max_unsent(Backlog::new(1, usize::MAX));
    client.set_max_frame(64);
    let work = client.handle();

    let error = work.notify(WORK, ECHO, &vec![7u8; 256]).unwrap_err();
    assert_eq!(error, RuntimeError::FrameTooLarge);
    work.notify(WORK, ECHO, &()).unwrap();
    assert_eq!(work.notify(WORK, ECHO, &()), Err(RuntimeError::Busy));

    assert_eq!(
        work.with_observer(|o| o.lines.clone()),
        [
            "encoding",
            "call failed: FrameTooLarge",
            "encoding",
            "one-way 0 sent",
            "call failed: Busy",
        ]
    );
}

/// A connection dropped before it ran fails the calls made on it.
#[tokio::test]
async fn a_connection_that_never_ran_fails_its_calls() {
    let (dialler, _far) = async_duplex();
    let client = watched(dialler, Lines::default());
    let work = client.handle();
    let waiting = work.call(WORK, ECHO, &());
    drop(client);
    let error = waiting.await.unwrap_err();
    let failed = format!("call 0 failed: {error:?}");
    assert_eq!(
        work.with_observer(|o| o.lines.clone()),
        ["encoding", "call 0 sent", &failed]
    );
}

/// Requests over the limit on unanswered ones: refused with a fault, or, one
/// way, the end of the connection.
#[tokio::test]
async fn requests_over_the_limit_are_observed() {
    let (near, mut far) = async_duplex();
    let mut server = watched(near, Lines::default());
    server.provide(WORK, Worker).unwrap();
    server.set_max_unanswered(Backlog::new(1, usize::MAX));
    let seen = server.weak_handle();
    tokio::spawn(server.run());
    let mut state = State::unordered();
    for _ in 0..2 {
        let mut frame = Vec::new();
        state
            .encode_request(&Call2Envelope, WORK, HANGS, &(), &MsgPack, true, &mut frame)
            .unwrap();
        far.send(frame).await.unwrap();
    }
    timeout(LONG, far.next()).await.expect("no refusal");
    assert_eq!(
        seen.with_observer(|o| o.lines.clone()),
        [
            "frame received",
            "request 0 for Some(0) Some(6)",
            "frame received",
            "request 1 for Some(0) Some(6)",
            "request 1 recovered: TooManyUnanswered",
            "request 1 handled: Fault",
            "frame sent",
        ]
    );

    let (near, far) = async_duplex();
    let mut server = AsyncConnection::builder(near, Json, JsonRpcEnvelope)
        .observer(Lines::default())
        .unverified();
    server.provide(WORK, Worker).unwrap();
    server.set_max_unanswered(Backlog::new(1, usize::MAX));
    let seen = server.weak_handle();
    let client = AsyncConnection::with_envelope_unverified(far, Json, JsonRpcEnvelope);
    let work = client.handle();
    for _ in 0..2 {
        work.notify(WORK, HANGS, &()).unwrap();
    }
    tokio::spawn(client.run());
    let ended = timeout(LONG, server.run()).await.expect("still running");
    assert_eq!(ended, Err(RuntimeError::Busy));
    let lines = seen.with_observer(|o| o.lines.clone());
    assert_eq!(lines.last().unwrap(), "cut off: Busy", "{lines:#?}");
}

/// Payloads only for an observer that asks, the same bytes at both ends.
#[tokio::test]
async fn payloads_are_the_frames() {
    #[derive(Default)]
    struct Frames(Vec<(Direction, Vec<u8>)>);

    impl Observer for Frames {
        const PAYLOAD: bool = true;

        fn observe(&mut self, _: ConnectionId, observation: &Observation<'_>) {
            if let Observation::Frame {
                direction,
                len,
                bytes,
            } = *observation
            {
                let bytes = bytes.expect("it asked for them");
                assert_eq!(bytes.len(), len);
                self.0.push((direction, bytes.to_vec()));
            }
        }
    }

    let (dialler, acceptor) = async_duplex();
    let client = watched(dialler, Frames::default());
    let mut server = watched(acceptor, Frames::default());
    server.provide(WORK, Worker).unwrap();
    let (work, seen) = (client.handle(), server.weak_handle());
    tokio::spawn(client.run());
    tokio::spawn(server.run());
    work.call(WORK, ECHO, &"payload").await.unwrap();

    let ours = work.with_observer(|o| std::mem::take(&mut o.0));
    let theirs = seen.with_observer(|o| std::mem::take(&mut o.0));
    let [(Direction::Sent, asked), (Direction::Received, answered)] = &ours[..] else {
        panic!("{ours:?}");
    };
    let [(Direction::Received, heard), (Direction::Sent, said)] = &theirs[..] else {
        panic!("{theirs:?}");
    };
    assert_eq!((asked, answered), (heard, said));
}

/// One observer for several connections, called from any thread.
#[tokio::test(flavor = "multi_thread")]
async fn connections_can_share_an_observer() {
    let counter = Arc::new(Mutex::new(Counter::default()));
    let mut calls = Vec::new();
    for _ in 0..4 {
        let (dialler, acceptor) = async_duplex();
        let client = AsyncConnection::new_unverified(dialler, MsgPack);
        let mut server = watched(acceptor, Arc::clone(&counter));
        server.provide(WORK, Worker).unwrap();
        server.concurrent(8);
        let work = client.handle();
        tokio::spawn(client.run());
        tokio::spawn(server.run());
        for _ in 0..25 {
            let work = work.clone();
            calls.push(tokio::spawn(async move {
                work.call(WORK, ECHO, &()).await.unwrap()
            }));
        }
    }
    for call in calls {
        call.await.unwrap();
    }

    let counted = *counter.lock().unwrap();
    assert_eq!(counted.requests, 100);
    assert_eq!((counted.frames_received, counted.frames_sent), (100, 100));
    assert_eq!(counted.recovered, 0);
}
