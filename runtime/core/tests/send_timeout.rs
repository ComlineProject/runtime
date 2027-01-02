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
/// More than a loopback socket's buffers hold, except on Windows, which
/// takes a frame this size whole and makes the next one wait.
const LARGE: usize = 15 << 20;
/// So this many can't all be sent to a peer that doesn't read.
const SENDS: usize = 5;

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

/// macOS can run out of network buffers (`ENOBUFS`) before a large frame
/// times out.
fn no_buffers(os_error: Option<i32>) -> bool {
    cfg!(target_os = "macos") && os_error == Some(55)
}

fn large_call(conn: &mut impl Peer) -> Result<(), RuntimeError> {
    conn.call_with_timeout(PROTOCOL, WORK, &"x".repeat(LARGE), SHORT)
        .map(|_| ())
}

/// Large calls to a peer that doesn't read: each times out, until one is cut
/// part-way through its frame, after which the stream is of no more use.
fn calls_end_in_shut(mut call: impl FnMut() -> Result<(), RuntimeError>) {
    assert_eq!(call(), Err(RuntimeError::Timeout));
    for _ in 1..SENDS {
        match call() {
            Err(RuntimeError::Timeout) => {}
            ended => return assert_eq!(ended, Err(SHUT)),
        }
    }
    panic!("it's still open");
}

#[test]
fn a_connections_call_covers_sending() {
    let (ours, _theirs) = tcp();
    within(move || {
        let mut conn = Connection::new_unverified(ours, Packed);
        calls_end_in_shut(|| large_call(&mut conn));
    });
}

#[test]
fn a_clients_call_covers_sending() {
    let (ours, _theirs) = tcp();
    within(move || {
        let mut client = Client::new_unverified(ours, Packed);
        calls_end_in_shut(|| {
            client
                .call_with_timeout(WORK, &"x".repeat(LARGE), SHORT)
                .map(|_| ())
        });
    });
}

/// Each end sends, and neither reads.
#[test]
fn two_large_calls_at_once_end() {
    let (ours, theirs) = tcp();
    let ends = [ours, theirs].map(|end| {
        thread::spawn(move || {
            within(move || {
                let mut conn = Connection::new_unverified(end, Packed);
                let ended = large_call(&mut conn);
                let tcp = conn.transport_mut();
                // `Io` and `Reset` don't say which error it was.
                let os_error = tcp.os_error();
                (ended, os_error, tcp.send_timeout(b"next", SHORT))
            })
        })
    });
    let ended = ends.map(|end| end.join().unwrap());
    // Windows may take both frames whole. Then neither end waits to send, and
    // the calls can succeed: that they ended is all there is to check.
    if !cfg!(windows) {
        // Whichever gives up first closes the stream under the other.
        let gave_up = ended
            .iter()
            .any(|(end, os_error, _)| *end == Err(RuntimeError::Timeout) || no_buffers(*os_error));
        assert!(gave_up, "{ended:?}");
        assert!(ended.iter().all(|(end, ..)| end.is_err()), "{ended:?}");
    }
    // By then megabytes of the frame went out, which the system doesn't say:
    // another one would land in the middle of it (runtime#268).
    for (_, os_error, next) in &ended {
        if no_buffers(*os_error) {
            assert_eq!(*next, Err(SHUT), "{ended:?}");
        }
    }
}

#[test]
fn a_server_gives_up_on_a_reply_nobody_reads() {
    let (ours, theirs) = tcp();
    let mut ours = ours.with_send_timeout(Some(SHORT));
    let mut client = Client::new_unverified(theirs, Packed);
    for _ in 0..SENDS {
        client.notify(WORK, &()).unwrap();
    }
    let served = within(move || Server::new(Large, Packed).serve_unverified(&mut ours));
    assert_eq!(served, Err(RuntimeError::Timeout));
}

#[test]
fn a_connection_gives_up_on_a_reply_nobody_reads() {
    let (ours, mut theirs) = tcp();
    let mut state = State::unordered();
    for _ in 0..SENDS {
        let mut request = Vec::new();
        state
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
    }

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
        let frame = vec![0; LARGE];
        (0..SENDS).try_for_each(|_| ours.send_timeout(&frame, Duration::MAX))
    });
    assert_eq!(sent, Err(RuntimeError::Timeout));
}

/// A plain send has no limit of its own, but the stream can have one.
#[test]
fn a_plain_send_cut_part_way_closes_the_stream() {
    let (mut ours, _theirs) = tcp();
    ours.stream().set_write_timeout(Some(SHORT)).unwrap();
    let (cut, next) = within(move || {
        let frame = vec![0; LARGE];
        let cut = (0..SENDS).find_map(|_| ours.send(&frame).err());
        (cut, ours.send(b"next"))
    });
    assert!(cut.is_some(), "it's all sent");
    assert_eq!(next, Err(SHUT), "after {cut:?}");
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
