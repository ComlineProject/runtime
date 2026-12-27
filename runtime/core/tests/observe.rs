//! Observers on the blocking drivers: what a `Connection`, `Server` and
//! `Client` report, in order, with payloads only when asked for, and the
//! failures they otherwise recover from silently.
#![cfg(feature = "std")]

use std::thread;
use std::time::Duration;

use comline_runtime::client::Client;
use comline_runtime::connection::Connection;
use comline_runtime::contract::{
    Call, Call1Envelope, Call2Envelope, ConnectionEnvelope, ConnectionId, Dispatch, HandshakeCause,
    Kind, Outcome, OutcomeKind, Peer, Reply, RuntimeError, TransportCause, TransportOp, WireFormat,
};
use comline_runtime::envelope::JsonRpcEnvelope;
use comline_runtime::format::{Json, Packed};
use comline_runtime::handshake::Handshake1;
use comline_runtime::observe::{Counter, Direction, Observation, Observer, Recovery};
use comline_runtime::serve::Server;
use comline_runtime::transport::{duplex, InMemory, Transport};
use serde::{Deserialize, Serialize, Serializer};

// protocol Echo {                     // #0
//     function echo(n: u32) -> u32;
//     function big() -> bytes;        // a reply larger than a small frame limit
//     function ping(n: u32);          // one-way
//     function broken() -> bytes;     // an answer that doesn't encode
// }
// protocol Relay {                    // #1
//     function relay(n: u32) -> u32;  // calls Echo::echo back
// }

const ECHO: u16 = 0;
const RELAY: u16 = 1;
const ECHO_CALLS: &[&str] = &["echo", "big", "ping", "broken"];
const RELAY_CALLS: &[&str] = &["relay"];
const IR_HASH: u64 = 0x1234;

const CALL_ECHO: Call = Call::new(0, "echo");
const CALL_BIG: Call = Call::new(1, "big");
const CALL_PING: Call = Call::new(2, "ping");
const CALL_BROKEN: Call = Call::new(3, "broken");

#[derive(Serialize, Deserialize)]
struct Number {
    n: u32,
}

/// What a peer with another schema sends for a `Number`: it doesn't decode.
#[derive(Serialize)]
struct Text {
    n: &'static str,
}

const NOT_A_NUMBER: Text = Text { n: "no" };

struct Unencodable;

impl Serialize for Unencodable {
    fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom("never encodes"))
    }
}

/// `Echo`, shaped as a generated dispatcher: params that don't decode are
/// `failed`, or `dropped` when the call is one-way, and an answer that
/// doesn't encode is returned as the error.
struct EchoDispatcher;

impl Dispatch for EchoDispatcher {
    fn calls(&self) -> &'static [&'static str] {
        ECHO_CALLS
    }

    fn dispatch<W: WireFormat>(
        &self,
        call: Kind,
        params: &[u8],
        format: &W,
        reply: &mut Reply,
    ) -> Result<(), RuntimeError> {
        let mut body = Vec::new();
        match call.resolve(ECHO_CALLS).ok_or(RuntimeError::UnknownCall)? {
            0 => match format.decode::<Number>(params) {
                Ok(params) => format.encode(&params.n, &mut body)?,
                Err(error) => {
                    reply.failed(error);
                    return Ok(());
                }
            },
            1 => body.resize(256, 7),
            2 => {
                if let Err(error) = format.decode::<Number>(params) {
                    reply.dropped(error);
                }
                return Ok(());
            }
            _ => format.encode(&Unencodable, &mut body)?,
        }
        reply.ok(&body);
        Ok(())
    }
}

/// `Relay`: answers with what the caller's own `Echo` does.
struct RelayDispatcher;

impl Dispatch for RelayDispatcher {
    fn calls(&self) -> &'static [&'static str] {
        RELAY_CALLS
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
        _: Kind,
        params: &[u8],
        reply: &mut Reply,
        peer: &mut P,
    ) -> Result<(), RuntimeError> {
        let params: Number = peer.format().decode(params)?;
        match peer.call(ECHO, CALL_ECHO, &params)? {
            (Outcome::Ok(echoed), _) => reply.ok(echoed),
            _ => reply.fault(),
        }
        Ok(())
    }
}

/// The number an `ok` reply carries.
fn number<W: WireFormat>((outcome, format): (Outcome<'_>, &W)) -> u32 {
    match outcome {
        Outcome::Ok(body) => format.decode(body).unwrap(),
        other => panic!("{other:?}"),
    }
}

/// What a `Recording` keeps of an observation: everything, owned.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Record {
    Frame(Direction, usize, Option<Vec<u8>>),
    TransportFailed(RuntimeError, Option<i32>),
    Closed,
    Encoding,
    CallSent {
        request_id: u64,
        protocol: Option<u16>,
        call: u16,
        one_way: bool,
    },
    ReplyReceived(u64, OutcomeKind),
    CallFailed(Option<u64>, RuntimeError),
    RequestReceived {
        request_id: u64,
        protocol: Option<u16>,
        call: Option<u16>,
    },
    Handled(u64, OutcomeKind),
    Recovered(u64, Recovery),
    StaleReply,
    FrameRefused(RuntimeError),
}

/// Keeps every observation; frame bytes too when `PAYLOAD`.
#[derive(Default)]
struct Recording<const PAYLOAD: bool> {
    connection: Option<ConnectionId>,
    records: Vec<Record>,
}

impl<const P: bool> Observer for Recording<P> {
    const PAYLOAD: bool = P;

    fn observe(&mut self, connection: ConnectionId, observation: &Observation<'_>) {
        assert_eq!(*self.connection.get_or_insert(connection), connection);
        self.records.push(match *observation {
            Observation::Frame {
                direction,
                len,
                bytes,
            } => Record::Frame(direction, len, bytes.map(<[u8]>::to_vec)),
            Observation::TransportFailed { error, os_error } => {
                Record::TransportFailed(error, os_error)
            }
            Observation::Closed => Record::Closed,
            Observation::Encoding => Record::Encoding,
            Observation::CallSent {
                request_id,
                protocol,
                call,
                one_way,
                ..
            } => Record::CallSent {
                request_id,
                protocol,
                call,
                one_way,
            },
            Observation::ReplyReceived {
                request_id,
                outcome,
            } => Record::ReplyReceived(request_id, outcome),
            Observation::CallFailed { request_id, error } => Record::CallFailed(request_id, error),
            Observation::RequestReceived {
                request_id,
                protocol,
                call,
            } => Record::RequestReceived {
                request_id,
                protocol,
                call,
            },
            Observation::Handled {
                request_id,
                outcome,
            } => Record::Handled(request_id, outcome),
            Observation::Recovered {
                request_id,
                recovery,
            } => Record::Recovered(request_id, recovery),
            Observation::StaleReply => Record::StaleReply,
            Observation::FrameRefused { error } => Record::FrameRefused(error),
            _ => unreachable!("an observation this test doesn't know"),
        });
    }
}

/// What a side recovered from while serving, in order.
fn recovered(records: &[Record]) -> Vec<(u64, Recovery)> {
    records
        .iter()
        .filter_map(|r| match r {
            Record::Recovered(id, recovery) => Some((*id, *recovery)),
            _ => None,
        })
        .collect()
}

/// An unverified connection over `transport`, watched by `observer`.
fn watched<T: Transport, O: Observer>(
    transport: T,
    observer: O,
) -> Connection<T, Packed, Call2Envelope, O> {
    Connection::builder(transport, Packed, Call2Envelope)
        .observer(observer)
        .unverified()
}

/// An unverified client over `transport`, watched by a `Recording`.
fn recorded_client<T: Transport>(
    transport: T,
) -> Client<T, Packed, Call1Envelope, Recording<false>> {
    Client::builder(transport, Packed, Call1Envelope)
        .observer(Recording::default())
        .unverified()
}

/// Serve `Echo` over `transport` until it closes, and return what was
/// observed.
fn record_echo(transport: InMemory) -> Vec<Record> {
    let mut transport = transport;
    let mut server = Server::new(EchoDispatcher, Packed).observed(Recording::<false>::default());
    server.serve_unverified(&mut transport).unwrap();
    std::mem::take(&mut server.observer_mut().records)
}

/// [`record_echo`] on a `Connection`, with `format` and `F`.
fn record_echo_on_a_connection<W: WireFormat, F: ConnectionEnvelope>(
    transport: InMemory,
    format: W,
) -> Vec<Record> {
    let mut conn = Connection::builder(transport, format, F::default())
        .observer(Recording::<false>::default())
        .unverified();
    conn.provide(ECHO, EchoDispatcher).unwrap();
    conn.serve().unwrap();
    std::mem::take(&mut conn.observer_mut().records)
}

#[test]
fn a_call_is_observed_in_order_on_both_ends() {
    let (dialler, acceptor) = duplex();
    let server = thread::spawn(move || {
        let mut conn = watched(acceptor, Counter::default());
        conn.provide(ECHO, EchoDispatcher).unwrap();
        conn.serve().unwrap();
        *conn.observer()
    });

    let mut conn = watched(dialler, Recording::<true>::default());
    let echoed = number(conn.call(ECHO, CALL_ECHO, &Number { n: 41 }).unwrap());
    assert_eq!(echoed, 41);

    let records = &conn.observer().records;
    let [encoding, sent, frame_out, frame_in, reply] = records.as_slice() else {
        panic!("{records:#?}");
    };
    assert_eq!(*encoding, Record::Encoding);
    assert_eq!(
        *sent,
        Record::CallSent {
            request_id: 0,
            protocol: Some(ECHO),
            call: 0,
            one_way: false
        }
    );
    assert!(
        matches!(frame_out, Record::Frame(Direction::Sent, len, Some(bytes)) if *len == bytes.len())
    );
    assert!(matches!(
        frame_in,
        Record::Frame(Direction::Received, _, Some(_))
    ));
    assert_eq!(*reply, Record::ReplyReceived(0, OutcomeKind::Ok));
    assert_eq!(conn.observer().connection, Some(conn.id()));

    drop(conn);
    let counted = server.join().unwrap();
    assert_eq!(counted.requests, 1);
    assert_eq!(counted.frames_received, 1);
    assert_eq!(counted.frames_sent, 1);
    assert_eq!(counted.calls, 0);
    assert_eq!(counted.recovered, 0);
}

/// Set before the handshake, an observer is there for whatever the
/// connection provides, and for a handler's calls back.
#[test]
fn an_observer_is_set_before_the_handshake() {
    let (dialler, acceptor) = duplex();
    let acceptor = thread::spawn(move || {
        let mut conn = Connection::builder(acceptor, Packed, Call2Envelope)
            .observer(Counter::default())
            .accept(&mut Handshake1, IR_HASH)
            .unwrap();
        conn.provide(RELAY, RelayDispatcher).unwrap();
        conn.serve().unwrap();
        *conn.observer()
    });

    let mut conn = Connection::builder(dialler, Packed, Call2Envelope)
        .observer(Counter::default())
        .connect(&mut Handshake1, IR_HASH)
        .unwrap();
    conn.provide(ECHO, EchoDispatcher).unwrap();
    let relay = Call::new(0, "relay");
    let relayed = number(conn.call(RELAY, relay, &Number { n: 41 }).unwrap());
    assert_eq!(relayed, 41);

    let dialled = *conn.observer();
    drop(conn);
    for counted in [dialled, acceptor.join().unwrap()] {
        assert_eq!(counted.calls, 1);
        assert_eq!(counted.replies, 1);
        assert_eq!(counted.requests, 1);
        assert_eq!(counted.recovered, 0);
    }
}

/// A refused handshake leaves no connection to read the observer from, so a
/// caller who wants it back lends it.
#[test]
fn a_borrowed_observer_outlives_a_refused_handshake() {
    const REFUSED: RuntimeError = RuntimeError::Handshake {
        cause: HandshakeCause::Schema,
    };
    let mut counter = Counter::default();

    let (dialler, acceptor) = duplex();
    let peer = thread::spawn(move || Connection::accept(acceptor, Packed, IR_HASH + 1).err());
    let conn = Connection::builder(dialler, Packed, Call2Envelope)
        .observer(&mut counter)
        .connect(&mut Handshake1, IR_HASH);
    assert_eq!(conn.err(), Some(REFUSED));
    assert_eq!(peer.join().unwrap(), Some(REFUSED));

    let (dialler, acceptor) = duplex();
    let peer = thread::spawn(move || {
        let mut acceptor = acceptor;
        Server::new(EchoDispatcher, Packed).serve(&mut acceptor, IR_HASH + 1)
    });
    let client = Client::builder(dialler, Packed, Call1Envelope)
        .observer(&mut counter)
        .connect(&mut Handshake1, IR_HASH);
    assert_eq!(client.err(), Some(REFUSED));
    assert_eq!(peer.join().unwrap(), Err(REFUSED));

    let (end, _peer) = duplex();
    let mut conn = watched(end, &mut counter);
    conn.notify(ECHO, CALL_PING, &Number { n: 1 }).unwrap();
    drop(conn);
    assert_eq!(counter.calls, 1);
}

#[test]
fn frames_carry_no_bytes_unless_the_observer_asks() {
    let (dialler, acceptor) = duplex();
    let server = thread::spawn(move || {
        let mut conn = Connection::new_unverified(acceptor, Packed);
        conn.provide(ECHO, EchoDispatcher).unwrap();
        conn.serve().unwrap();
    });
    let mut conn = watched(dialler, Recording::<false>::default());
    conn.call(ECHO, CALL_ECHO, &Number { n: 1 }).unwrap();
    let frames: Vec<_> = conn
        .observer()
        .records
        .iter()
        .filter(|r| matches!(r, Record::Frame(..)))
        .collect();
    assert_eq!(frames.len(), 2);
    assert!(frames
        .iter()
        .all(|r| matches!(r, Record::Frame(_, len, None) if *len > 0)));
    drop(conn);
    server.join().unwrap();
}

/// Each as if it were the only one: one of these asks for the bytes.
#[test]
fn two_observers_watch_one_connection() {
    let (dialler, acceptor) = duplex();
    let server = thread::spawn(move || {
        let mut conn = Connection::new_unverified(acceptor, Packed);
        conn.provide(ECHO, EchoDispatcher).unwrap();
        conn.serve().unwrap();
    });
    let observers = (Recording::<false>::default(), Recording::<true>::default());
    let mut conn = watched(dialler, (observers, ()));
    conn.call(ECHO, CALL_ECHO, &Number { n: 1 }).unwrap();

    let ((without, with), ()) = conn.observer();
    assert_eq!(without.records.len(), with.records.len());
    for (without, with) in without.records.iter().zip(&with.records) {
        match (without, with) {
            (Record::Frame(direction, len, None), Record::Frame(other, length, Some(bytes))) => {
                assert_eq!((direction, len), (other, length));
                assert_eq!(bytes.len(), *len);
            }
            _ => assert_eq!(without, with),
        }
    }
    drop(conn);
    server.join().unwrap();
}

#[test]
fn two_observers_ask_for_what_either_does() {
    fn asks<O: Observer>(_: &O) -> (bool, bool) {
        (O::EVENTS, O::PAYLOAD)
    }

    let with_bytes = Recording::<true>::default();
    assert_eq!(asks(&((), ())), (false, false));
    assert_eq!(asks(&((), Counter::default())), (true, false));
    assert_eq!(asks(&(with_bytes, ())), (true, true));
}

#[test]
fn a_borrowed_observer_stays_with_the_caller() {
    let (dialler, acceptor) = duplex();
    let server = thread::spawn(move || {
        let mut conn = Connection::new_unverified(acceptor, Packed);
        conn.provide(ECHO, EchoDispatcher).unwrap();
        conn.serve().unwrap();
    });
    let mut counter = Counter::default();
    {
        let mut conn = watched(dialler, &mut counter);
        conn.call(ECHO, CALL_ECHO, &Number { n: 1 }).unwrap();
        conn.notify(ECHO, CALL_PING, &Number { n: 1 }).unwrap();
    }
    server.join().unwrap();
    assert_eq!(counter.calls, 2);
    assert_eq!(counter.replies, 1);
    assert_eq!(counter.frames_sent, 2);
}

/// An unknown call, a reply over the limit, params that don't decode and an
/// answer that doesn't encode: each is answered with a fault, and observed
/// as what it was.
#[test]
fn the_server_reports_what_it_recovers_from() {
    let (client_end, server_end) = duplex();
    let server = thread::spawn(move || record_echo(server_end.with_max_frame(64)));

    let mut client = Client::new_unverified(client_end, Packed);
    for call in [Call::new(9, "nine"), CALL_BIG, CALL_ECHO, CALL_BROKEN] {
        let (outcome, _) = client.call(call, &NOT_A_NUMBER).unwrap();
        assert_eq!(outcome, Outcome::Fault);
    }
    drop(client);

    let records = server.join().unwrap();
    let recovered = recovered(&records);
    assert!(
        matches!(
            recovered[..],
            [
                (0, Recovery::UnknownCall),
                (1, Recovery::ReplyTooLarge { len: 65.. }),
                (2, Recovery::ParamsRefused(RuntimeError::Decode { .. })),
                (3, Recovery::HandlerFailed(RuntimeError::Encode { .. })),
            ]
        ),
        "{records:#?}"
    );
    assert!(records.contains(&Record::RequestReceived {
        request_id: 0,
        protocol: None,
        call: Some(9)
    }));
    assert!(records.contains(&Record::Handled(1, OutcomeKind::Ok)));
    assert_eq!(records.last(), Some(&Record::Closed));
}

/// The same on a connection, which names the protocol too: a request for one
/// it doesn't provide is observed with the numbers it came with, or without
/// any when it came by name.
#[test]
fn a_connection_reports_what_it_recovers_from() {
    let (dialler, acceptor) = duplex();
    let server = thread::spawn(move || {
        record_echo_on_a_connection::<_, Call2Envelope>(acceptor.with_max_frame(64), Packed)
    });
    let mut conn = Connection::new_unverified(dialler, Packed);
    for (protocol, call) in [
        (7, Call::new(3, "three")),
        (ECHO, CALL_BIG),
        (ECHO, CALL_ECHO),
        (ECHO, CALL_BROKEN),
    ] {
        let (outcome, _) = conn.call(protocol, call, &NOT_A_NUMBER).unwrap();
        assert_eq!(outcome, Outcome::Fault);
    }
    drop(conn);

    let records = server.join().unwrap();
    let recovered = recovered(&records);
    assert!(
        matches!(
            recovered[..],
            [
                (0, Recovery::UnknownCall),
                (1, Recovery::ReplyTooLarge { len: 65.. }),
                (2, Recovery::ParamsRefused(RuntimeError::Decode { .. })),
                (3, Recovery::HandlerFailed(RuntimeError::Encode { .. })),
            ]
        ),
        "{records:#?}"
    );
    assert!(records.contains(&Record::RequestReceived {
        request_id: 0,
        protocol: Some(7),
        call: Some(3)
    }));

    let (dialler, acceptor) = duplex();
    let server =
        thread::spawn(move || record_echo_on_a_connection::<_, JsonRpcEnvelope>(acceptor, Json));
    let mut conn = Connection::with_envelope_unverified(dialler, Json, JsonRpcEnvelope);
    let (outcome, _) = conn.call(7, Call::new(3, "three"), &()).unwrap();
    assert_eq!(outcome, Outcome::Fault);
    drop(conn);
    let records = server.join().unwrap();
    assert!(records.contains(&Record::RequestReceived {
        request_id: 0,
        protocol: None,
        call: None
    }));
    assert!(records.contains(&Record::Recovered(0, Recovery::UnknownCall)));
}

/// What the called side observed of a one-way call and a call with params
/// that don't decode, then a call that's fine: both refusals, and a frame
/// back for each call but the one-way one.
fn assert_refusals(records: &[Record]) {
    let served: Vec<_> = records
        .iter()
        .filter_map(|r| match r {
            Record::Recovered(_, recovery) => Some(Err(*recovery)),
            Record::Handled(_, outcome) => Some(Ok(*outcome)),
            _ => None,
        })
        .collect();
    assert!(
        matches!(
            served[..],
            [
                Err(Recovery::ParamsRefused(RuntimeError::Decode { .. })),
                Ok(OutcomeKind::None),
                Err(Recovery::ParamsRefused(RuntimeError::Decode { .. })),
                Ok(OutcomeKind::Fault),
                Ok(OutcomeKind::Ok),
            ]
        ),
        "{records:#?}"
    );
    let sent = records
        .iter()
        .filter(|r| matches!(r, Record::Frame(Direction::Sent, ..)));
    assert_eq!(sent.count(), 2);
}

/// A one-way call that can't run is dropped, not answered: a client would
/// take the answer for its next call's.
#[test]
fn a_refused_one_way_call_is_observed_and_not_answered() {
    let (client_end, server_end) = duplex();
    let server = thread::spawn(move || record_echo(server_end));
    let mut client = Client::new_unverified(client_end, Packed);
    client.notify(CALL_PING, &NOT_A_NUMBER).unwrap();
    let (outcome, _) = client.call(CALL_ECHO, &NOT_A_NUMBER).unwrap();
    assert_eq!(outcome, Outcome::Fault);
    let echoed = number(client.call(CALL_ECHO, &Number { n: 41 }).unwrap());
    assert_eq!(echoed, 41);
    drop(client);
    assert_refusals(&server.join().unwrap());

    fn on_a_connection<W, F>(format: W)
    where
        W: WireFormat + Clone + Send + 'static,
        F: ConnectionEnvelope,
    {
        let (dialler, acceptor) = duplex();
        let theirs = format.clone();
        let server = thread::spawn(move || record_echo_on_a_connection::<_, F>(acceptor, theirs));
        let mut conn = Connection::with_envelope_unverified(dialler, format, F::default());
        conn.notify(ECHO, CALL_PING, &NOT_A_NUMBER).unwrap();
        let (outcome, _) = conn.call(ECHO, CALL_ECHO, &NOT_A_NUMBER).unwrap();
        assert_eq!(outcome, Outcome::Fault);
        let echoed = number(conn.call(ECHO, CALL_ECHO, &Number { n: 41 }).unwrap());
        assert_eq!(echoed, 41);
        drop(conn);
        assert_refusals(&server.join().unwrap());
    }
    on_a_connection::<_, Call2Envelope>(Packed);
    on_a_connection::<_, JsonRpcEnvelope>(Json);
}

/// Each transport a server serves is a connection of its own, with one id
/// for all its calls.
#[test]
fn a_server_observes_each_transport_under_its_own_id() {
    /// The connections observed, in order.
    #[derive(Default)]
    struct Ids(Vec<ConnectionId>);

    impl Observer for Ids {
        fn observe(&mut self, connection: ConnectionId, _: &Observation<'_>) {
            if self.0.last() != Some(&connection) {
                self.0.push(connection);
            }
        }
    }

    let mut server = Server::new(EchoDispatcher, Packed).observed(Ids::default());
    let mut ids = Vec::new();
    for handshake in [false, false, true] {
        let (client_end, mut server_end) = duplex();
        let client = thread::spawn(move || {
            let mut client = if handshake {
                Client::connect(client_end, Packed, IR_HASH).unwrap()
            } else {
                Client::new_unverified(client_end, Packed)
            };
            for n in 0..2 {
                client.call(CALL_ECHO, &Number { n }).unwrap();
            }
        });
        if handshake {
            server.serve(&mut server_end, IR_HASH).unwrap();
        } else {
            server.serve_unverified(&mut server_end).unwrap();
        }
        client.join().unwrap();
        ids.push(server.id());
    }
    assert_eq!(server.observer().0, ids);
    ids.dedup();
    assert_eq!(ids.len(), 3);
}

#[test]
fn a_timed_out_call_is_a_failed_call() {
    let (client_end, _silent) = duplex();
    let mut client = recorded_client(client_end);
    let error = client
        .call_with_timeout(CALL_ECHO, &Number { n: 1 }, Duration::from_millis(20))
        .unwrap_err();
    assert_eq!(error, RuntimeError::Timeout);
    assert_eq!(
        client.observer().records.last(),
        Some(&Record::CallFailed(Some(0), RuntimeError::Timeout))
    );
}

#[test]
fn a_call_too_large_to_send_fails_without_a_request_id() {
    let (client_end, _peer) = duplex();
    let mut client = recorded_client(client_end.with_max_frame(16));
    let error = client.call(CALL_ECHO, &[0u8; 64][..]).unwrap_err();
    assert_eq!(error, RuntimeError::FrameTooLarge);
    assert_eq!(
        client.observer().records,
        [
            Record::Encoding,
            Record::CallFailed(None, RuntimeError::FrameTooLarge)
        ]
    );
}

#[test]
fn a_closed_peer_is_observed_as_closed() {
    let (end, peer) = duplex();
    drop(peer);
    let mut conn = watched(end, Recording::<false>::default());
    assert!(!conn.serve_one().unwrap());
    assert_eq!(conn.observer().records, [Record::Closed]);
}

#[test]
fn a_failed_transport_is_observed_with_its_os_error() {
    /// A transport the peer reset, as Linux numbers it.
    struct Reset;

    const OS_ERROR: i32 = 104;

    fn reset(op: TransportOp) -> RuntimeError {
        RuntimeError::Transport {
            cause: TransportCause::Reset,
            op,
        }
    }

    impl Transport for Reset {
        fn send(&mut self, _: &[u8]) -> Result<(), RuntimeError> {
            Err(reset(TransportOp::Send))
        }

        fn recv(&mut self, _: &mut Vec<u8>) -> Result<(), RuntimeError> {
            Err(reset(TransportOp::Recv))
        }

        fn os_error(&self) -> Option<i32> {
            Some(OS_ERROR)
        }
    }

    let sending = reset(TransportOp::Send);
    let failed_call = [
        Record::TransportFailed(sending, Some(OS_ERROR)),
        Record::CallFailed(Some(0), sending),
    ];
    let mut conn = watched(Reset, Recording::<false>::default());
    let error = conn.call(ECHO, CALL_ECHO, &Number { n: 1 }).unwrap_err();
    assert_eq!(error, sending);
    assert!(conn.observer().records.ends_with(&failed_call));
    let mut client = recorded_client(Reset);
    let error = client.call(CALL_ECHO, &Number { n: 1 }).unwrap_err();
    assert_eq!(error, sending);
    assert!(client.observer().records.ends_with(&failed_call));

    let receiving = reset(TransportOp::Recv);
    let failed = Record::TransportFailed(receiving, Some(OS_ERROR));
    assert_eq!(conn.serve_one(), Err(receiving));
    assert_eq!(conn.observer().records.last(), Some(&failed));
    let mut server = Server::new(EchoDispatcher, Packed).observed(Recording::<false>::default());
    assert_eq!(server.serve_one(&mut Reset), Err(receiving));
    assert_eq!(server.observer().records, [failed]);
}

#[test]
fn transports_have_no_os_error_by_default() {
    let (end, _peer) = duplex();
    assert_eq!(end.os_error(), None);
}
