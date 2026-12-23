//! Observers on the blocking drivers: what a `Connection`, `Server` and
//! `Client` report, in order, with payloads only when asked for, and the
//! failures they otherwise recover from silently.
#![cfg(feature = "std")]

use std::thread;
use std::time::Duration;

use comline_runtime::client::Client;
use comline_runtime::connection::Connection;
use comline_runtime::contract::{
    Call, Call1Envelope, Call2Envelope, ConnectionId, Dispatch, HandshakeCause, Kind, Outcome,
    OutcomeKind, Peer, Reply, RuntimeError, WireFormat,
};
use comline_runtime::format::Packed;
use comline_runtime::handshake::Handshake1;
use comline_runtime::observe::{Counter, Direction, Observation, Observer, Recovery};
use comline_runtime::serve::Server;
use comline_runtime::transport::{duplex, InMemory, Transport};
use serde::{Deserialize, Serialize};

// protocol Echo {                     // #0
//     function echo(n: u32) -> u32;
//     function big() -> bytes;        // a reply larger than a small frame limit
//     function ping(n: u32);          // one-way
// }
// protocol Relay {                    // #1
//     function relay(n: u32) -> u32;  // calls Echo::echo back
// }

const ECHO: u16 = 0;
const RELAY: u16 = 1;
const ECHO_CALLS: &[&str] = &["echo", "big", "ping"];
const RELAY_CALLS: &[&str] = &["relay"];
const IR_HASH: u64 = 0x1234;

const CALL_ECHO: Call = Call::new(0, "echo");
const CALL_BIG: Call = Call::new(1, "big");
const CALL_PING: Call = Call::new(2, "ping");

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
            0 => format.encode(&format.decode::<Number>(params)?.n, &mut body)?,
            1 => body.resize(256, 7),
            _ => return Ok(()),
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

/// An unknown call, a reply over the limit and params that don't decode: each
/// is answered with a fault, and observed as what it was.
#[test]
fn the_server_reports_what_it_recovers_from() {
    let (client_end, server_end) = duplex();
    let server = thread::spawn(move || record_echo(server_end.with_max_frame(64)));

    let mut client = Client::new_unverified(client_end, Packed);
    for call in [Call::new(9, "nine"), CALL_BIG, CALL_ECHO] {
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
                (2, Recovery::HandlerFailed(RuntimeError::Decode { .. })),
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
fn transports_have_no_os_error_by_default() {
    let (end, _peer) = duplex();
    assert_eq!(end.os_error(), None);
}
