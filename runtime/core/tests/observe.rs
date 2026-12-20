//! Observers on the blocking drivers: what a `Connection`, `Server` and
//! `Client` report, in order, with payloads only when asked for, and the
//! failures they otherwise recover from silently.
#![cfg(feature = "std")]

use std::thread;
use std::time::Duration;

use comline_runtime::client::Client;
use comline_runtime::connection::Connection;
use comline_runtime::contract::{
    Call, ConnectionId, Dispatch, Kind, OutcomeKind, Peer, Reply, RuntimeError, WireFormat,
};
use comline_runtime::format::Packed;
use comline_runtime::observe::{Counter, Direction, Observation, Observer, Recovery};
use comline_runtime::serve::Server;
use comline_runtime::transport::{duplex, Transport};

// protocol Echo {             // #0
//     function echo(n: u32) -> u32;
//     function big() -> bytes;  // a reply larger than a small frame limit
//     function ping();          // one-way
// }

const ECHO: u16 = 0;
const ECHO_CALLS: &[&str] = &["echo", "big", "ping"];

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
            0 => format.encode(&format.decode::<u32>(params)?, &mut body)?,
            1 => body.resize(256, 7),
            _ => return Ok(()),
        }
        reply.ok(&body);
        Ok(())
    }
}

/// What a `Recording` keeps of an observation: everything, owned.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Record {
    Frame(Direction, usize, Option<Vec<u8>>),
    TransportFailed(RuntimeError),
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
            Observation::TransportFailed { error, .. } => Record::TransportFailed(error),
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

#[test]
fn a_call_is_observed_in_order_on_both_ends() {
    let (dialler, acceptor) = duplex();
    let server = thread::spawn(move || {
        let mut conn = Connection::new_unverified(acceptor, Packed).observed(Counter::default());
        conn.provide(ECHO, EchoDispatcher).unwrap();
        conn.serve().unwrap();
        *conn.observer()
    });

    let mut conn =
        Connection::new_unverified(dialler, Packed).observed(Recording::<true>::default());
    let (outcome, format) = conn.call(ECHO, Call::new(0, "echo"), &41u32).unwrap();
    let echoed: u32 = match outcome {
        comline_runtime::contract::Outcome::Ok(body) => format.decode(body).unwrap(),
        other => panic!("{other:?}"),
    };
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

#[test]
fn frames_carry_no_bytes_unless_the_observer_asks() {
    let (dialler, acceptor) = duplex();
    let server = thread::spawn(move || {
        let mut conn = Connection::new_unverified(acceptor, Packed);
        conn.provide(ECHO, EchoDispatcher).unwrap();
        conn.serve().unwrap();
    });
    let mut conn =
        Connection::new_unverified(dialler, Packed).observed(Recording::<false>::default());
    conn.call(ECHO, Call::new(0, "echo"), &1u32).unwrap();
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
        let mut conn = Connection::new_unverified(dialler, Packed).observed(&mut counter);
        conn.call(ECHO, Call::new(0, "echo"), &1u32).unwrap();
        conn.notify(ECHO, Call::new(2, "ping"), &()).unwrap();
    }
    server.join().unwrap();
    assert_eq!(counter.calls, 2);
    assert_eq!(counter.replies, 1);
    assert_eq!(counter.frames_sent, 2);
}

#[test]
fn the_server_reports_what_it_recovers_from() {
    let (client_end, server_end) = duplex();
    let server_end = server_end.with_max_frame(64);
    let server = thread::spawn(move || {
        let mut server_end = server_end;
        let mut server =
            Server::new(EchoDispatcher, Packed).observed(Recording::<false>::default());
        server.serve_unverified(&mut server_end).unwrap();
        let id = server.id();
        let records = std::mem::take(&mut server.observer_mut().records);
        (id, records)
    });

    let mut client = Client::new_unverified(client_end, Packed);
    // An unknown call, a reply too large for the server's limit, and a call
    // whose params don't decode: each answered with a fault.
    for (call, params) in [
        (Call::new(9, "nine"), 0u8),
        (Call::new(1, "big"), 0),
        (Call::new(0, "echo"), 0),
    ] {
        let (outcome, _) = client.call(call, &params).unwrap();
        assert_eq!(outcome, comline_runtime::contract::Outcome::Fault);
    }
    drop(client);

    let (_, records) = server.join().unwrap();
    let recovered: Vec<_> = records
        .iter()
        .filter_map(|r| match r {
            Record::Recovered(id, recovery) => Some((*id, *recovery)),
            _ => None,
        })
        .collect();
    assert_eq!(recovered.len(), 3, "{records:#?}");
    assert_eq!(recovered[0], (0, Recovery::UnknownCall));
    assert_eq!(recovered[1].0, 1);
    assert!(matches!(recovered[1].1, Recovery::ReplyTooLarge { len } if len > 64));
    assert!(matches!(
        recovered[2],
        (2, Recovery::HandlerFailed(RuntimeError::Decode { .. }))
    ));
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
    let mut client =
        Client::new_unverified(client_end, Packed).observed(Recording::<false>::default());
    let error = client
        .call_with_timeout(Call::new(0, "echo"), &1u32, Duration::from_millis(20))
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
    let mut client = Client::new_unverified(client_end.with_max_frame(16), Packed)
        .observed(Recording::<false>::default());
    let error = client
        .call(Call::new(0, "echo"), &[0u8; 64][..])
        .unwrap_err();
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
    let mut conn = Connection::new_unverified(end, Packed).observed(Recording::<false>::default());
    assert!(!conn.serve_one().unwrap());
    assert_eq!(conn.observer().records, [Record::Closed]);
}

#[test]
#[should_panic(expected = "before providing")]
fn an_observer_is_set_before_providing() {
    let (end, _peer) = duplex();
    let mut conn = Connection::new_unverified(end, Packed);
    conn.provide(ECHO, EchoDispatcher).unwrap();
    let _ = conn.observed(Counter::default());
}

#[test]
fn transports_have_no_os_error_by_default() {
    let (end, _peer) = duplex();
    assert_eq!(end.os_error(), None);
}
