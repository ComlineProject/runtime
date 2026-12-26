//! Sending to a peer that doesn't read: a call's timeout covers it, and so
//! does the transport's own send timeout (runtime#218).
#![cfg(feature = "std")]

use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use comline_runtime::client::Client;
use comline_runtime::connection::{Connection, State};
use comline_runtime::contract::{
    Call, Call2Envelope, Dispatch, Kind, Peer, Reply, RuntimeError, TransportCause, TransportOp,
    WireFormat,
};
use comline_runtime::format::Packed;
use comline_runtime::serve::Server;
use comline_runtime::transport::{duplex, Tcp, Transport};

const PROTOCOL: u16 = 0;
const WORK: Call = Call::new(0, "work");
const SHORT: Duration = Duration::from_millis(200);
/// Well past `SHORT`: what takes this long is stuck.
const STUCK: Duration = Duration::from_secs(20);
/// More than a loopback socket's buffers hold.
const LARGE: usize = 15 << 20;

const SHUT: RuntimeError = RuntimeError::Transport {
    cause: TransportCause::Shut,
    op: TransportOp::Send,
};

fn tcp() -> (Tcp, Tcp) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dialled = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    (Tcp::new(dialled), Tcp::new(listener.accept().unwrap().0))
}

/// What `run` returns, or a panic when it's stuck.
fn within<R: Send + 'static>(run: impl FnOnce() -> R + Send + 'static) -> R {
    let (done, result) = mpsc::channel();
    thread::spawn(move || done.send(run()));
    result.recv_timeout(STUCK).expect("it's stuck")
}

/// Answers every request with `LARGE` bytes.
struct Large;

impl Dispatch for Large {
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
        reply.ok(&vec![0; LARGE]);
        Ok(())
    }
}

fn large_call(conn: &mut impl Peer) -> Result<(), RuntimeError> {
    conn.call_with_timeout(PROTOCOL, WORK, &"x".repeat(LARGE), SHORT)
        .map(|_| ())
}

#[test]
fn a_connections_call_covers_sending() {
    let (ours, _theirs) = tcp();
    let (called, next) = within(move || {
        let mut conn = Connection::new_unverified(ours, Packed);
        let called = large_call(&mut conn);
        (called, conn.notify(PROTOCOL, WORK, &()))
    });
    assert_eq!(called, Err(RuntimeError::Timeout));
    // Part of the frame went out, so the stream is of no more use.
    assert_eq!(next, Err(SHUT));
}

#[test]
fn a_clients_call_covers_sending() {
    let (ours, _theirs) = tcp();
    let (called, next) = within(move || {
        let mut client = Client::new_unverified(ours, Packed);
        let called = client
            .call_with_timeout(WORK, &"x".repeat(LARGE), SHORT)
            .map(|_| ());
        (called, client.call(WORK, &()).map(|_| ()))
    });
    assert_eq!(called, Err(RuntimeError::Timeout));
    assert_eq!(next, Err(SHUT));
}

/// Each end sends, and neither reads.
#[test]
fn two_large_calls_at_once_end() {
    let (ours, theirs) = tcp();
    let ends = [ours, theirs].map(|end| {
        thread::spawn(move || {
            within(move || large_call(&mut Connection::new_unverified(end, Packed)))
        })
    });
    let ended = ends.map(|end| end.join().unwrap());
    // Whichever times out first closes the stream under the other.
    assert!(ended.contains(&Err(RuntimeError::Timeout)), "{ended:?}");
    assert!(ended.iter().all(Result::is_err), "{ended:?}");
}

#[test]
fn a_server_gives_up_on_a_reply_nobody_reads() {
    let (ours, theirs) = tcp();
    let mut ours = ours.with_send_timeout(Some(SHORT));
    let asked = thread::spawn(move || {
        let mut client = Client::new_unverified(theirs, Packed);
        client.notify(WORK, &()).unwrap();
        client
    });
    let _client = asked.join().unwrap();
    let served = within(move || Server::new(Large, Packed).serve_unverified(&mut ours));
    assert_eq!(served, Err(RuntimeError::Timeout));
}

#[test]
fn a_connection_gives_up_on_a_reply_nobody_reads() {
    let (ours, mut theirs) = tcp();
    let mut request = Vec::new();
    State::default()
        .encode_request(
            &Call2Envelope,
            PROTOCOL,
            WORK,
            &(),
            &Packed,
            true,
            &mut request,
        )
        .unwrap();
    theirs.send(&request).unwrap();

    let served = within(move || {
        let ours = ours.with_send_timeout(Some(SHORT));
        let mut conn = Connection::new_unverified(ours, Packed);
        conn.provide(PROTOCOL, Large).unwrap();
        conn.serve()
    });
    assert_eq!(served, Err(RuntimeError::Timeout));
}

/// The transport's own limit holds under a longer one.
#[test]
fn the_shorter_limit_applies() {
    let (ours, _theirs) = tcp();
    let sent = within(move || {
        let mut ours = ours.with_send_timeout(Some(SHORT));
        ours.send_timeout(&vec![0; LARGE], Duration::MAX)
    });
    assert_eq!(sent, Err(RuntimeError::Timeout));
}

#[test]
fn a_send_with_nothing_sent_leaves_the_stream_open() {
    let (mut ours, mut theirs) = tcp();
    assert_eq!(
        ours.send_timeout(b"late", Duration::ZERO),
        Err(RuntimeError::Timeout)
    );
    assert_eq!(ours.send(b"next"), Ok(()));
    let mut frame = Vec::new();
    theirs.recv(&mut frame).unwrap();
    assert_eq!(frame, b"next");
}

/// A peer that reads, only slowly, gets the whole frame, and the limit
/// doesn't stay on the socket.
#[test]
fn a_large_frame_arrives_whole() {
    let (mut ours, mut theirs) = tcp();
    let frame: Vec<u8> = (0..LARGE).map(|i| (i % 251) as u8).collect();
    let expected = frame.clone();
    let peer = thread::spawn(move || {
        thread::sleep(SHORT);
        let mut got = Vec::new();
        theirs.recv(&mut got).unwrap();
        got
    });
    assert_eq!(ours.send_timeout(&frame, STUCK), Ok(()));
    assert_eq!(ours.stream().write_timeout().unwrap(), None);
    assert!(peer.join().unwrap() == expected);
}

/// The default: a transport whose sends don't wait has nothing to limit.
#[test]
fn in_memory_sends_as_before() {
    let (mut ours, mut theirs) = duplex();
    ours.send_timeout(b"here", SHORT).unwrap();
    let mut frame = Vec::new();
    theirs.recv(&mut frame).unwrap();
    assert_eq!(frame, b"here");
}
