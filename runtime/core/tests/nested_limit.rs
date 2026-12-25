//! How deep the peer's requests nest on a blocking `Connection`: a request
//! that arrives while a handler waits on the peer is handled inside it, on
//! the same stack, so the peer mustn't decide how many there are.
#![cfg(feature = "std")]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;

use comline_runtime::connection::{Connection, State, DEFAULT_MAX_NESTED};
use comline_runtime::contract::{
    Call, Call2Envelope, ConnectionEnvelope, ConnectionId, Dispatch, Frame, Kind, Outcome, Peer,
    Reply, RuntimeError, WireFormat,
};
use comline_runtime::envelope::JsonRpcEnvelope;
use comline_runtime::format::{Json, Packed};
use comline_runtime::observe::{Observation, Observer, Recovery};
use comline_runtime::transport::{duplex, InMemory, Transport};

// protocol Nesting {
//     function ask() -> ();   // calls the peer's `ask` back before answering
//     function tell();        // one-way
// }
const PROTOCOL: u16 = 0;
const CALLS: &[&str] = &["ask", "tell"];
const ASK: Call = Call::new(0, "ask");
const TELL: Call = Call::new(1, "tell");

/// Counts the handlers that ran.
struct Nesting(Arc<AtomicUsize>);

impl Dispatch for Nesting {
    fn calls(&self) -> &'static [&'static str] {
        CALLS
    }

    fn dispatch<W: WireFormat>(
        &self,
        _: Kind,
        _: &[u8],
        _: &W,
        _: &mut Reply,
    ) -> Result<(), RuntimeError> {
        unreachable!("only served on a connection")
    }

    fn dispatch_with<P: Peer>(
        &self,
        call: Kind,
        _: &[u8],
        reply: &mut Reply,
        peer: &mut P,
    ) -> Result<(), RuntimeError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        if call.resolve(CALLS) == Some(0) {
            match peer.call(PROTOCOL, ASK, &())?.0 {
                Outcome::Ok(_) => {
                    let mut body = Vec::new();
                    peer.format().encode(&(), &mut body)?;
                    reply.ok(&body);
                }
                _ => reply.fault(),
            }
        }
        Ok(())
    }
}

/// Counts the requests refused for nesting too deep.
#[derive(Default)]
struct TooDeep(usize);

impl Observer for TooDeep {
    fn observe(&mut self, _: ConnectionId, observation: &Observation<'_>) {
        if let Observation::Recovered {
            recovery: Recovery::NestedTooDeep,
            ..
        } = observation
        {
            self.0 += 1;
        }
    }
}

/// The peer, frame by frame, so it can misbehave.
struct Raw<W, F> {
    transport: InMemory,
    state: State,
    format: W,
    envelope: F,
}

#[derive(Debug, PartialEq, Eq)]
enum Heard {
    /// The served side called back, under this request id.
    Request(u64),
    Ok(u64),
    Fault(u64),
}

impl<W: WireFormat, F: ConnectionEnvelope> Raw<W, F> {
    fn request(&mut self, call: Call, expects_reply: bool) -> u64 {
        let mut frame = Vec::new();
        let id = self
            .state
            .encode_request(
                &self.envelope,
                PROTOCOL,
                call,
                &(),
                &self.format,
                expects_reply,
                &mut frame,
            )
            .unwrap();
        self.transport.send(&frame).unwrap();
        id
    }

    fn answer(&mut self, request_id: u64) {
        let (mut body, mut frame) = (Vec::new(), Vec::new());
        self.format.encode(&(), &mut body).unwrap();
        self.envelope
            .encode_reply(PROTOCOL, request_id, &Outcome::Ok(&body), &mut frame);
        self.transport.send(&frame).unwrap();
    }

    fn hear(&mut self) -> Heard {
        let mut frame = Vec::new();
        self.transport.recv(&mut frame).unwrap();
        match self.envelope.decode(&frame).unwrap() {
            Frame::Request { request, .. } => Heard::Request(request.request_id),
            Frame::Reply {
                request_id,
                outcome: Outcome::Ok(_),
                ..
            } => Heard::Ok(request_id),
            Frame::Reply {
                request_id,
                outcome: Outcome::Fault,
                ..
            } => Heard::Fault(request_id),
            other => panic!("{other:?}"),
        }
    }
}

/// How many handlers ran, and how many requests were refused, once the peer
/// is done with a connection of that `limit`, or the default's.
fn served<W, F>(
    format: W,
    envelope: F,
    limit: Option<usize>,
    peer: impl FnOnce(&mut Raw<W, F>),
) -> (usize, usize)
where
    W: WireFormat + Clone + Send + 'static,
    F: ConnectionEnvelope + Clone + Send + 'static,
{
    let (ours, theirs) = duplex();
    let ran = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&ran);
    let (its_format, its_envelope) = (format.clone(), envelope.clone());

    let serving = thread::spawn(move || {
        let mut conn = Connection::builder(ours, its_format, its_envelope)
            .observer(TooDeep::default())
            .unverified();
        conn.provide(PROTOCOL, Nesting(counted)).unwrap();
        if let Some(limit) = limit {
            conn.set_max_nested(limit);
        }
        conn.serve().unwrap();
        conn.observer().0
    });

    let mut raw = Raw {
        transport: theirs,
        state: State::unordered(),
        format,
        envelope,
    };
    peer(&mut raw);
    drop(raw);

    let refused = serving.join().expect("the serving thread survives");
    (ran.load(Ordering::SeqCst), refused)
}

/// Nests `limit` requests, has `extra` more refused, then lets every one that
/// ran finish: the connection is as good as before.
fn fill_and_finish(peer: &mut Raw<Packed, Call2Envelope>, limit: usize, extra: usize) {
    let mut open = Vec::new();
    for _ in 0..limit {
        let id = peer.request(ASK, true);
        match peer.hear() {
            Heard::Request(callback) => open.push((id, callback)),
            other => panic!("request {id} didn't run: {other:?}"),
        }
    }
    for _ in 0..extra {
        let id = peer.request(ASK, true);
        assert_eq!(peer.hear(), Heard::Fault(id));
    }
    while let Some((id, callback)) = open.pop() {
        peer.answer(callback);
        assert_eq!(peer.hear(), Heard::Ok(id));
    }
}

/// A peer that only ever sends requests used to overflow the stack, some
/// thousands deep (runtime#216).
#[test]
fn requests_past_the_limit_are_faults() {
    let counts = served(Packed, Call2Envelope, None, |peer| {
        fill_and_finish(peer, DEFAULT_MAX_NESTED, 10_000)
    });
    assert_eq!(counts, (DEFAULT_MAX_NESTED, 10_000));
}

#[test]
fn the_connection_goes_on_after_refusing() {
    let counts = served(Packed, Call2Envelope, None, |peer| {
        fill_and_finish(peer, DEFAULT_MAX_NESTED, 1);
        fill_and_finish(peer, DEFAULT_MAX_NESTED, 1);
    });
    assert_eq!(counts, (2 * DEFAULT_MAX_NESTED, 2));
}

/// One nested request that's one-way, past a limit of 1, and one after it
/// that doesn't nest. `told`: the peer hears a fault for the first.
fn a_one_way_request_past_the_limit<W, F>(format: W, envelope: F, told: bool)
where
    W: WireFormat + Clone + Send + 'static,
    F: ConnectionEnvelope + Clone + Send + 'static,
{
    let counts = served(format, envelope, Some(1), |peer| {
        let id = peer.request(ASK, true);
        let Heard::Request(callback) = peer.hear() else {
            panic!("the first request runs");
        };
        let one_way = peer.request(TELL, false);
        peer.answer(callback);
        if told {
            assert_eq!(peer.hear(), Heard::Fault(one_way));
        }
        assert_eq!(peer.hear(), Heard::Ok(id));
        peer.request(TELL, false);
    });
    assert_eq!(counts, (2, 1));
}

/// JSON-RPC's notifications say they want no answer, so there is none.
#[test]
fn a_one_way_request_is_dropped() {
    a_one_way_request_past_the_limit(Json, JsonRpcEnvelope, false);
}

/// A `comline.call@2` frame doesn't say it's one-way, so it's answered, as an
/// unknown call is. The caller waits on nothing, and drops the fault.
#[test]
fn a_one_way_request_that_does_not_say_so_is_a_fault() {
    a_one_way_request_past_the_limit(Packed, Call2Envelope, true);
}

/// No limit refuses a request that nests in nothing.
#[test]
fn a_limit_of_zero_is_one() {
    let counts = served(Packed, Call2Envelope, Some(0), |peer| {
        fill_and_finish(peer, 1, 3)
    });
    assert_eq!(counts, (1, 3));
}

/// The side that calls, not serves, has the limit too: its own call isn't one
/// of the peer's requests, so it doesn't count.
#[test]
fn requests_served_while_calling_are_limited() {
    let (ours, theirs) = duplex();
    let ran = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&ran);

    let calling = thread::spawn(move || {
        let mut conn = Connection::builder(ours, Packed, Call2Envelope)
            .max_nested(3)
            .unverified();
        conn.provide(PROTOCOL, Nesting(counted)).unwrap();
        conn.call(PROTOCOL, ASK, &()).map(|_| ())
    });

    let mut peer = Raw {
        transport: theirs,
        state: State::unordered(),
        format: Packed,
        envelope: Call2Envelope,
    };
    let Heard::Request(call) = peer.hear() else {
        panic!("the call arrives");
    };
    fill_and_finish(&mut peer, 3, 5);
    peer.answer(call);

    assert_eq!(calling.join().unwrap(), Ok(()));
    assert_eq!(ran.load(Ordering::SeqCst), 3);
}
