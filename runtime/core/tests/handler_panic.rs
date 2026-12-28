//! A handler that panics fails its own call, and the connection goes on
//! (runtime#221). `Client` skips a reply that isn't to its call, which the
//! fault for a one-way call is.
#![cfg(all(feature = "std", panic = "unwind"))]

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use comline_runtime::client::Client;
use comline_runtime::connection::Connection;
use comline_runtime::contract::{
    Call, Dispatch, Kind, Outcome, OutcomeKind, Peer, Reply, RuntimeError, WireFormat,
};
use comline_runtime::format::Packed;
use comline_runtime::observe::{Observation, Observer, Recovery};
use comline_runtime::serve::Server;
use comline_runtime::transport::{duplex, Transport};
use serde::{Serialize, Serializer};

const WORK: u16 = 0;
const FINE: Call = Call::new(0, "fine");
const PANICS: Call = Call::new(1, "panics");
/// Calls the peer's `PANICS`, then answers whether it heard a fault.
const NESTS: Call = Call::new(2, "nests");
const LONG: Duration = Duration::from_secs(5);

struct Worker;

impl Dispatch for Worker {
    fn calls(&self) -> &'static [&'static str] {
        &["fine", "panics", "nests"]
    }

    fn dispatch<W: WireFormat>(
        &self,
        call: Kind,
        _: &[u8],
        _: &W,
        reply: &mut Reply,
    ) -> Result<(), RuntimeError> {
        match call.resolve(self.calls()) {
            Some(0) => reply.ok(b"fine"),
            _ => {
                // What it wrote before that isn't sent.
                reply.ok(b"half");
                panic!("a handler's own bug");
            }
        }
        Ok(())
    }

    fn dispatch_with<P: Peer>(
        &self,
        call: Kind,
        params: &[u8],
        reply: &mut Reply,
        peer: &mut P,
    ) -> Result<(), RuntimeError> {
        if call.resolve(self.calls()) == Some(2) {
            match peer.call(WORK, PANICS, &())?.0 {
                Outcome::Fault => reply.ok(b"heard a fault"),
                _ => reply.fault(),
            }
            return Ok(());
        }
        self.dispatch(call, params, peer.format(), reply)
    }
}

/// What the driver recovered from, and what it answered.
#[derive(Default)]
struct Heard {
    recovered: Vec<Recovery>,
    outcomes: Vec<OutcomeKind>,
}

impl Observer for Heard {
    fn observe(&mut self, _: comline_runtime::contract::ConnectionId, seen: &Observation<'_>) {
        match *seen {
            Observation::Recovered { recovery, .. } => self.recovered.push(recovery),
            Observation::Handled { outcome, .. } => self.outcomes.push(outcome),
            _ => {}
        }
    }
}

#[test]
fn a_server_goes_on() {
    let (near, mut far) = duplex();
    let serving = thread::spawn(move || {
        let mut server = Server::new(Worker, Packed).observed(Heard::default());
        let served = server.serve_unverified(&mut far);
        (
            served,
            server.observer().recovered.clone(),
            server.observer().outcomes.clone(),
        )
    });
    let mut client = Client::new_unverified(near, Packed);
    for call in [FINE, PANICS, FINE] {
        let (outcome, _) = client.call_with_timeout(call, &(), LONG).unwrap();
        let expected = if call == PANICS {
            Outcome::Fault
        } else {
            Outcome::Ok(b"fine")
        };
        assert_eq!(outcome, expected);
    }
    drop(client);
    let (served, recovered, outcomes) = serving.join().unwrap();
    assert_eq!(served, Ok(()));
    assert_eq!(recovered, [Recovery::HandlerPanicked]);
    assert_eq!(
        outcomes,
        [OutcomeKind::Ok, OutcomeKind::Fault, OutcomeKind::Ok]
    );
}

/// The server answers it, not knowing that nobody waits. The client used to
/// take that for the reply to its next call, and fail every call from then on.
#[test]
fn a_one_way_call_that_panics_does_not_fail_the_calls_after_it() {
    let (near, mut far) = duplex();
    let serving = thread::spawn(move || Server::new(Worker, Packed).serve_unverified(&mut far));
    let mut client = Client::new_unverified(near, Packed);
    client.notify(PANICS, &()).unwrap();
    client.notify(PANICS, &()).unwrap();
    for _ in 0..3 {
        let (outcome, _) = client.call_with_timeout(FINE, &(), LONG).unwrap();
        assert_eq!(outcome, Outcome::Ok(b"fine"));
    }
    drop(client);
    assert_eq!(serving.join().unwrap(), Ok(()));
}

/// The same, for the late reply to a call that timed out.
#[test]
fn a_late_reply_does_not_fail_the_calls_after_it() {
    let (near, mut far) = duplex();
    let mut server = Server::new(Worker, Packed);
    let mut client = Client::new_unverified(near, Packed);
    let late = client.call_with_timeout(FINE, &(), Duration::from_millis(10));
    assert_eq!(late.map(|_| ()), Err(RuntimeError::Timeout));
    assert_eq!(server.serve_one(&mut far), Ok(true));

    let serving = thread::spawn(move || server.serve_unverified(&mut far));
    for _ in 0..3 {
        let (outcome, _) = client.call_with_timeout(FINE, &(), LONG).unwrap();
        assert_eq!(outcome, Outcome::Ok(b"fine"));
    }
    drop(client);
    assert_eq!(serving.join().unwrap(), Ok(()));
}

/// A reply to a call that wasn't made is still a corrupt frame.
#[test]
fn a_reply_from_the_future_is_refused() {
    let (near, mut far) = duplex();
    let mut client = Client::new_unverified(near, Packed);
    client.notify(FINE, &()).unwrap();
    let mut reply = 99u64.to_le_bytes().to_vec();
    reply.push(2);
    far.send(&reply).unwrap();
    let called = client.call_with_timeout(FINE, &(), LONG).map(|_| ());
    assert_eq!(called, Err(RuntimeError::Envelope));
}

#[test]
fn a_blocking_connection_goes_on() {
    let (near, far) = duplex();
    let serving = thread::spawn(move || {
        let mut server = Connection::new_unverified(far, Packed);
        server.provide(WORK, Worker).unwrap();
        server.serve()
    });
    let mut client = Connection::new_unverified(near, Packed);
    client.provide(WORK, Worker).unwrap();
    client.notify(WORK, PANICS, &()).unwrap();
    for (call, expected) in [
        (PANICS, Outcome::Fault),
        (FINE, Outcome::Ok(b"fine")),
        // This side's own handler panics, inside its call.
        (NESTS, Outcome::Ok(b"heard a fault")),
        (FINE, Outcome::Ok(b"fine")),
    ] {
        let (outcome, _) = client.call_with_timeout(WORK, call, &(), LONG).unwrap();
        assert_eq!(outcome, expected);
    }
    drop(client);
    assert_eq!(serving.join().unwrap(), Ok(()));
}

/// Params whose encoding panics.
struct Unencodable;

impl Serialize for Unencodable {
    fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        panic!("it doesn't encode")
    }
}

/// Calls the peer with params whose encoding panics, half-way through a call.
struct Careless(mpsc::Sender<()>);

impl Dispatch for Careless {
    fn calls(&self) -> &'static [&'static str] {
        &["fine", "careless"]
    }

    fn dispatch<W: WireFormat>(
        &self,
        _: Kind,
        _: &[u8],
        _: &W,
        reply: &mut Reply,
    ) -> Result<(), RuntimeError> {
        reply.ok(b"fine");
        Ok(())
    }

    fn dispatch_with<P: Peer>(
        &self,
        call: Kind,
        params: &[u8],
        reply: &mut Reply,
        peer: &mut P,
    ) -> Result<(), RuntimeError> {
        if call == Kind::Id(1) {
            self.0.send(()).unwrap();
            peer.call(WORK, FINE, &Unencodable)?;
        }
        self.dispatch(call, params, peer.format(), reply)
    }
}

#[test]
fn a_panic_inside_a_nested_call_leaves_the_connection_whole() {
    let (near, far) = duplex();
    let (ran, runs) = mpsc::channel();
    let serving = thread::spawn(move || {
        let mut server = Connection::new_unverified(far, Packed);
        server.provide(WORK, Careless(ran)).unwrap();
        server.serve()
    });
    let mut client = Connection::new_unverified(near, Packed);
    for (call, expected) in [
        (Call::new(1, "careless"), Outcome::Fault),
        (FINE, Outcome::Ok(b"fine")),
    ] {
        let (outcome, _) = client.call_with_timeout(WORK, call, &(), LONG).unwrap();
        assert_eq!(outcome, expected);
    }
    assert_eq!(runs.try_iter().count(), 1);
    drop(client);
    assert_eq!(serving.join().unwrap(), Ok(()));
}

#[cfg(feature = "tokio")]
mod asynchronous {
    use super::*;
    use comline_runtime::connection::{
        Answer, AsyncConnection, AsyncDispatch, AsyncPeer, OwnedOutcome,
    };
    use comline_runtime::transport::async_duplex;
    use tokio::sync::Notify;
    use tokio::time::timeout;

    const BEFORE_AWAIT: Call = Call::new(0, "before");
    const AFTER_AWAIT: Call = Call::new(1, "after");
    const HOLDING_EXTENSIONS: Call = Call::new(2, "extensions");
    const ENCODING: Call = Call::new(3, "encoding");
    const WAITS: Call = Call::new(4, "waits");
    /// How many times it ran on this connection.
    const COUNTS: Call = Call::new(5, "counts");

    #[derive(Default)]
    struct Careless {
        go: std::sync::Arc<Notify>,
    }

    impl AsyncDispatch for Careless {
        fn calls(&self) -> &'static [&'static str] {
            &[
                "before",
                "after",
                "extensions",
                "encoding",
                "waits",
                "counts",
            ]
        }

        async fn dispatch<'a, P: AsyncPeer>(
            &'a self,
            call: Kind,
            _: &'a [u8],
            peer: &'a P,
        ) -> Result<Answer, RuntimeError> {
            match call.resolve(self.calls()) {
                Some(0) => panic!("before its first await"),
                Some(1) => {
                    tokio::task::yield_now().await;
                    panic!("after it")
                }
                Some(2) => {
                    let _held = peer.extensions();
                    panic!("holding the extensions")
                }
                Some(3) => {
                    peer.call(WORK, COUNTS, &Unencodable).await?;
                    unreachable!()
                }
                Some(4) => {
                    self.go.notified().await;
                    Ok(Answer::ok(vec![]))
                }
                _ => {
                    let mut extensions = peer.extensions();
                    let count = extensions.get::<u8>().copied().unwrap_or(0) + 1;
                    extensions.insert(count);
                    Ok(Answer::ok(vec![count]))
                }
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_panic_fails_only_its_own_call() {
        let (near, far) = async_duplex();
        let careless = Careless::default();
        let go = careless.go.clone();
        let mut server = AsyncConnection::new_unverified(near, Packed);
        server.provide(WORK, careless).unwrap();
        server.concurrent(4);
        let server = tokio::spawn(server.run());
        let client = AsyncConnection::new_unverified(far, Packed);
        let work = client.handle();
        let client = tokio::spawn(client.run());

        // Running all the while beside the ones that panic.
        let waits = work.call(WORK, WAITS, &());
        work.notify(WORK, AFTER_AWAIT, &()).unwrap();
        let panics = [BEFORE_AWAIT, AFTER_AWAIT, HOLDING_EXTENSIONS, ENCODING];
        for (call, count) in panics.into_iter().zip(1..) {
            let answer = timeout(LONG, work.call(WORK, call, &())).await.unwrap();
            assert_eq!(answer, Ok(OwnedOutcome::Fault), "{call:?}");
            let answer = timeout(LONG, work.call(WORK, COUNTS, &())).await.unwrap();
            assert_eq!(answer, Ok(OwnedOutcome::Ok(vec![count])), "after {call:?}");
        }
        go.notify_one();
        let answer = timeout(LONG, waits).await.unwrap();
        assert_eq!(answer, Ok(OwnedOutcome::Ok(vec![])));

        drop(work);
        assert_eq!(client.await.unwrap(), Ok(()));
        assert_eq!(server.await.unwrap(), Ok(()));
    }
}
