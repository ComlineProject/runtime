//! `call_with_timeout` where the time runs out somewhere else than in a read:
//! while this side serves the peer's own requests, or before the first read.
#![cfg(feature = "std")]

use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use comline_runtime::client::Client;
use comline_runtime::connection::{Connection, State};
use comline_runtime::contract::{
    Call, Call2Envelope, ConnectionEnvelope, Dispatch, Frame, Kind, Outcome, Peer, Reply,
    RuntimeError, WireFormat,
};
use comline_runtime::format::Packed;
use comline_runtime::transport::{duplex, Tcp, Transport};

const PROTOCOL: u16 = 0;
const WORK: Call = Call::new(0, "work");

/// Takes a while over each request, and counts them.
struct Slow {
    takes: Duration,
    ran: Arc<AtomicUsize>,
}

impl Slow {
    fn new(takes: Duration) -> Self {
        Self {
            takes,
            ran: Arc::default(),
        }
    }
}

impl Dispatch for Slow {
    fn calls(&self) -> &'static [&'static str] {
        &["work"]
    }

    fn dispatch<W: WireFormat>(
        &self,
        _: Kind,
        _: &[u8],
        _: &W,
        reply: &mut Reply,
    ) -> Result<(), RuntimeError> {
        thread::sleep(self.takes);
        self.ran.fetch_add(1, Ordering::SeqCst);
        reply.ok(&[]);
        Ok(())
    }
}

fn tcp() -> (Tcp, Tcp) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dialled = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    (Tcp::new(dialled), Tcp::new(listener.accept().unwrap().0))
}

fn request(state: &mut State) -> Vec<u8> {
    let mut frame = Vec::new();
    state
        .encode_request(
            &Call2Envelope,
            PROTOCOL,
            WORK,
            &(),
            &Packed,
            true,
            &mut frame,
        )
        .unwrap();
    frame
}

/// The next request's id, past any replies.
fn next_request(transport: &mut impl Transport) -> u64 {
    let mut frame = Vec::new();
    loop {
        transport.recv(&mut frame).unwrap();
        if let Frame::Request { request, .. } = Call2Envelope.decode(&frame).unwrap() {
            return request.request_id;
        }
    }
}

fn answer(transport: &mut impl Transport, request_id: u64) {
    let mut frame = Vec::new();
    Call2Envelope.encode_reply(PROTOCOL, request_id, &Outcome::Ok(&[]), &mut frame);
    transport.send(&frame).unwrap();
}

/// It used to be an I/O error: what was left of the time was zero, which a
/// socket refuses as a read timeout (runtime#219).
#[test]
fn time_that_runs_out_while_serving_is_a_timeout() {
    let (ours, mut theirs) = tcp();

    let peer = thread::spawn(move || {
        next_request(&mut theirs);
        theirs.send(&request(&mut State::default())).unwrap();
        // The first call was given up on; the second is answered.
        let second = next_request(&mut theirs);
        answer(&mut theirs, second);
        theirs
    });

    let mut conn = Connection::new_unverified(ours, Packed);
    conn.provide(PROTOCOL, Slow::new(Duration::from_millis(200)))
        .unwrap();

    let late = conn
        .call_with_timeout(PROTOCOL, WORK, &(), Duration::from_millis(50))
        .map(|_| ());
    assert_eq!(late, Err(RuntimeError::Timeout));

    // Only that call failed.
    let next = conn
        .call_with_timeout(PROTOCOL, WORK, &(), Duration::from_secs(10))
        .map(|_| ());
    assert_eq!(next, Ok(()));
    peer.join().unwrap();
}

/// A read that finds a frame waiting doesn't time out, so the call has to
/// look at the time itself.
#[test]
fn a_peer_that_keeps_asking_does_not_hold_a_call_open() {
    const ASKED: usize = 200;
    let (ours, mut theirs) = duplex();
    let mut state = State::unordered();
    for _ in 0..ASKED {
        theirs.send(&request(&mut state)).unwrap();
    }

    let slow = Slow::new(Duration::from_millis(10));
    let ran = Arc::clone(&slow.ran);
    let mut conn = Connection::new_unverified(ours, Packed);
    conn.provide(PROTOCOL, slow).unwrap();

    let late = conn
        .call_with_timeout(PROTOCOL, WORK, &(), Duration::from_millis(50))
        .map(|_| ());
    assert_eq!(late, Err(RuntimeError::Timeout));
    let ran = ran.load(Ordering::SeqCst);
    assert!(ran < ASKED, "it served all {ran} first");
}

#[test]
fn no_time_at_all_is_a_timeout() {
    let (ours, _theirs) = tcp();
    let mut conn = Connection::new_unverified(ours, Packed);
    let called = conn
        .call_with_timeout(PROTOCOL, WORK, &(), Duration::ZERO)
        .map(|_| ());
    assert_eq!(called, Err(RuntimeError::Timeout));

    let (ours, _theirs) = tcp();
    let mut client = Client::new_unverified(ours, Packed);
    let called = client
        .call_with_timeout(WORK, &(), Duration::ZERO)
        .map(|_| ());
    assert_eq!(called, Err(RuntimeError::Timeout));
}

/// A transport asked to wait no time takes what's there already.
#[test]
fn a_tcp_read_with_no_time_takes_what_has_arrived() {
    let (mut ours, mut theirs) = tcp();
    let mut frame = Vec::new();
    assert_eq!(ours.recv_timeout(&mut frame, Duration::ZERO), Ok(false));

    theirs.send(b"here").unwrap();
    // Loopback delivers it soon, not at once.
    while !ours.recv_timeout(&mut frame, Duration::ZERO).unwrap() {
        thread::yield_now();
    }
    assert_eq!(frame, b"here");
}

/// It's too long to count to, so it's no deadline, not a panic.
#[test]
fn the_longest_timeout_waits_for_the_reply() {
    let (ours, mut theirs) = tcp();
    let peer = thread::spawn(move || {
        let id = next_request(&mut theirs);
        answer(&mut theirs, id);
        theirs
    });

    let mut conn = Connection::new_unverified(ours, Packed);
    let called = conn
        .call_with_timeout(PROTOCOL, WORK, &(), Duration::MAX)
        .map(|_| ());
    assert_eq!(called, Ok(()));
    peer.join().unwrap();
}
