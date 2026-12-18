//! The handshake deadline (runtime#132): a peer that never answers the
//! handshake, one that reads it and stays silent, or a dialer that connects
//! and says nothing, is `RuntimeError::Timeout` once the transport's
//! `handshake_timeout` runs out, on both ends, for `comline.handshake@1` and
//! `@2`. The whole handshake shares one budget; a handshake that succeeds
//! leaves the socket blocking as before; and an async connection gets the
//! same deadline from its builder's timer.
#![cfg(feature = "std")]

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{channel, Sender};
use std::thread;
use std::time::{Duration, Instant};

use comline_runtime::client::Client;
use comline_runtime::connection::Connection;
use comline_runtime::contract::{
    Call1Envelope, Call2Envelope, Dispatch, Kind, Reply, RuntimeError, WireFormat,
};
use comline_runtime::format::MsgPack;
use comline_runtime::handshake::v2::*;
use comline_runtime::handshake::{Facts, Handshake, DEFAULT_HANDSHAKE_TIMEOUT};
use comline_runtime::serve::Server;
use comline_runtime::transport::{duplex, Tcp, Transport};

const IR_HASH: u64 = 0x1234;
/// The deadline the tests give a handshake.
const SHORT: Duration = Duration::from_millis(200);
/// Far past `SHORT`, far short of hanging: a handshake that took this long
/// didn't keep to its deadline.
const PATIENCE: Duration = Duration::from_secs(5);

/// A provider of nothing, for a server that only has to handshake.
struct Nothing;

impl Dispatch for Nothing {
    fn calls(&self) -> &'static [&'static str] {
        &[]
    }

    fn dispatch<W: WireFormat>(
        &self,
        _: Kind,
        _: &[u8],
        _: &W,
        _: &mut Reply,
    ) -> Result<(), RuntimeError> {
        Err(RuntimeError::UnknownCall)
    }
}

fn hash(b: u8) -> Hash128 {
    Hash128([b; 16])
}

fn hello(exchange: Exchange) -> Hello {
    Hello {
        exchange,
        package_id: hash(0xaa),
        version: PackageVersion::release(0, 1, 0),
        wire: vec![
            WireEntry {
                kind: WireKind::Format,
                param_hash: hash(1),
            },
            WireEntry {
                kind: WireKind::Envelope,
                param_hash: hash(2),
            },
        ],
        protocols: vec![Protocol {
            number: 0,
            line: Release::new(0, 1, 0),
            shape_hash: hash(1),
            functions: vec![0],
        }],
    }
}

fn handshake2(exchange: Exchange) -> Handshake2 {
    Handshake2::new(
        Params {
            exchange,
            ..Params::default()
        },
        hello(exchange),
    )
}

/// A listener whose peer accepts, reads a frame when `read` says so, and
/// then says nothing, holding the socket open until the sender drops.
fn quiet_server(read: bool) -> (SocketAddr, Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (hold, held) = channel::<()>();
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut tcp = Tcp::new(stream).with_handshake_timeout(None);
        if read {
            tcp.recv(&mut Vec::new()).unwrap();
        }
        let _ = held.recv();
    });
    (addr, hold)
}

/// A dialer that connects to a fresh listener and then says nothing: the
/// accepted end, and what keeps the dialer's socket open.
fn quiet_client() -> (TcpStream, Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (hold, held) = channel::<()>();
    thread::spawn(move || {
        let _stream = TcpStream::connect(addr).unwrap();
        let _ = held.recv();
    });
    let (accepted, _) = listener.accept().unwrap();
    (accepted, hold)
}

fn dial(addr: SocketAddr) -> Tcp {
    Tcp::connect(addr)
        .unwrap()
        .with_handshake_timeout(Some(SHORT))
}

/// `run` ends with `Timeout`, no sooner than the deadline and well before
/// `PATIENCE`.
fn times_out<R>(run: impl FnOnce() -> Result<R, RuntimeError>) {
    let started = Instant::now();
    let error = run().err().expect("connected");
    let took = started.elapsed();
    assert_eq!(error, RuntimeError::Timeout);
    assert!(took >= SHORT, "gave up after {took:?}, before the deadline");
    assert!(took < PATIENCE, "took {took:?}");
}

#[test]
fn tcp_gives_a_handshake_the_default_deadline() {
    let (addr, _hold) = quiet_server(false);
    let tcp = Tcp::connect(addr).unwrap();
    assert_eq!(tcp.handshake_timeout(), Some(DEFAULT_HANDSHAKE_TIMEOUT));
    assert_eq!(tcp.with_handshake_timeout(None).handshake_timeout(), None);
}

#[test]
fn a_peer_that_never_answers_times_the_dial_out() {
    let (addr, _hold) = quiet_server(false);
    times_out(|| Client::connect(dial(addr), MsgPack, IR_HASH));

    let (addr, _hold) = quiet_server(false);
    times_out(|| Connection::connect(dial(addr), MsgPack, IR_HASH));
}

#[test]
fn a_peer_running_no_handshake_times_the_dial_out() {
    // It reads the handshake frame as a frame of its own, and has nothing to
    // say to it: the hang runtime#132 reports.
    let (addr, _hold) = quiet_server(true);
    times_out(|| Client::connect(dial(addr), MsgPack, IR_HASH));
}

#[test]
fn handshake2_times_out_in_both_exchanges() {
    for exchange in [Exchange::Offer, Exchange::Symmetric] {
        let (addr, _hold) = quiet_server(true);
        let mut handshake = handshake2(exchange);
        times_out(|| {
            Connection::connect_with(dial(addr), MsgPack, Call2Envelope, &mut handshake, IR_HASH)
        });
        assert!(handshake.refusal().is_none());
    }
}

#[test]
fn a_dialer_that_says_nothing_times_the_answer_out() {
    let (accepted, _hold) = quiet_client();
    let tcp = Tcp::new(accepted).with_handshake_timeout(Some(SHORT));
    times_out(|| Connection::accept(tcp, MsgPack, IR_HASH));

    let (accepted, _hold) = quiet_client();
    let mut tcp = Tcp::new(accepted).with_handshake_timeout(Some(SHORT));
    times_out(|| Server::new(Nothing, MsgPack).serve(&mut tcp, IR_HASH));

    for exchange in [Exchange::Offer, Exchange::Symmetric] {
        let (accepted, _hold) = quiet_client();
        let tcp = Tcp::new(accepted).with_handshake_timeout(Some(SHORT));
        let mut handshake = handshake2(exchange);
        times_out(|| Connection::accept_with(tcp, MsgPack, Call2Envelope, &mut handshake, IR_HASH));
    }
}

#[test]
fn the_whole_handshake_shares_one_budget() {
    // Under `symmetric` the dialer waits twice: for the peer's Hello, then
    // its Verdict. The peer sends its Hello late and never a Verdict. One
    // budget runs out at `budget`; a budget per wait would run to
    // `late + budget`.
    let budget = Duration::from_millis(600);
    let late = Duration::from_millis(400);
    let (a, mut b) = duplex();
    let (hold, held) = channel::<()>();
    let peer = thread::spawn(move || {
        b.recv(&mut Vec::new()).unwrap();
        thread::sleep(late);
        let hello = handshake2(Exchange::Symmetric)
            .local
            .hello_message()
            .to_bytes();
        b.send(&hello).unwrap();
        let _ = held.recv();
    });

    let mut handshake = handshake2(Exchange::Symmetric);
    let started = Instant::now();
    let result = Connection::connect_with(
        a.with_handshake_timeout(Some(budget)),
        MsgPack,
        Call2Envelope,
        &mut handshake,
        IR_HASH,
    );
    let took = started.elapsed();
    assert_eq!(result.err(), Some(RuntimeError::Timeout));
    assert!(took >= budget, "gave up after {took:?}");
    assert!(took < late + budget, "a budget per wait: took {took:?}");
    drop(hold);
    peer.join().unwrap();
}

#[test]
fn a_handshake_in_time_leaves_the_socket_blocking() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut tcp = Tcp::new(stream);
        Server::new(Nothing, MsgPack).serve(&mut tcp, IR_HASH)
    });

    let stream = TcpStream::connect(addr).unwrap();
    let probe = stream.try_clone().unwrap();
    let client = Client::connect(Tcp::new(stream), MsgPack, IR_HASH).unwrap();
    assert_eq!(probe.read_timeout().unwrap(), None);

    // The probe holds the socket open too: the server sees it close only
    // once both are gone.
    drop((client, probe));
    server.join().unwrap().unwrap();
}

#[test]
fn no_deadline_waits_as_before() {
    // In memory there's none by default; a handshake in time doesn't need one.
    let (a, b) = duplex();
    assert_eq!(a.handshake_timeout(), None);
    let server = thread::spawn(move || Connection::accept(b, MsgPack, IR_HASH).map(|_| ()));
    Connection::connect(a, MsgPack, IR_HASH).unwrap();
    server.join().unwrap().unwrap();

    // Over TCP, with the deadline turned off.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        Connection::accept(Tcp::new(stream), MsgPack, IR_HASH).map(|_| ())
    });
    let tcp = Tcp::connect(addr).unwrap().with_handshake_timeout(None);
    Connection::connect(tcp, MsgPack, IR_HASH).unwrap();
    server.join().unwrap().unwrap();
}

#[test]
fn a_custom_handshake_runs_under_the_deadline_too() {
    // It only reads: what it's given is under the deadline, so it needn't
    // know about one.
    struct Listens;

    impl Handshake for Listens {
        fn name(&self) -> &str {
            "com.acme.listens@1"
        }

        fn initiate<T: Transport>(&mut self, t: &mut T, _: &Facts<'_>) -> Result<(), RuntimeError> {
            t.recv(&mut Vec::new())
        }

        fn respond<T: Transport>(&mut self, t: &mut T, _: &Facts<'_>) -> Result<(), RuntimeError> {
            t.recv(&mut Vec::new())
        }
    }

    let (a, _b) = duplex();
    times_out(|| {
        Client::connect_with(
            a.with_handshake_timeout(Some(SHORT)),
            MsgPack,
            Call1Envelope,
            &mut Listens,
            IR_HASH,
        )
    });
}

#[test]
fn connect_timeout_connects() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let tcp = Tcp::connect_timeout(addr, PATIENCE).unwrap();
    let (accepted, _) = listener.accept().unwrap();
    assert_eq!(
        accepted.peer_addr().unwrap(),
        tcp.stream().local_addr().unwrap()
    );
}

#[cfg(feature = "tokio")]
mod asynchronous {
    use super::*;

    use comline_runtime::connection::{AsyncConnection, AsyncPeer, ConnectionOptions};
    use comline_runtime::contract::Call;
    use comline_runtime::handshake::Handshake1;
    use comline_runtime::transport::async_duplex;
    use comline_runtime::transport::tokio::{self as rt_tokio, Tcp as TokioTcp};

    async fn times_out_async<R>(run: impl std::future::Future<Output = Result<R, RuntimeError>>) {
        let started = Instant::now();
        let result = tokio::time::timeout(PATIENCE, run)
            .await
            .expect("no deadline");
        let took = started.elapsed();
        assert_eq!(result.err(), Some(RuntimeError::Timeout));
        assert!(took >= SHORT, "gave up after {took:?}, before the deadline");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_silent_peer_times_the_dial_and_the_answer_out() {
        let (a, _b) = async_duplex();
        times_out_async(
            AsyncConnection::builder(a, MsgPack, Call2Envelope)
                .timer(rt_tokio::timer())
                .handshake_timeout(Some(SHORT))
                .connect(&mut Handshake1, IR_HASH),
        )
        .await;

        let (a, _b) = async_duplex();
        times_out_async(
            AsyncConnection::builder(a, MsgPack, Call2Envelope)
                .timer(rt_tokio::timer())
                .handshake_timeout(Some(SHORT))
                .accept(&mut Handshake1, IR_HASH),
        )
        .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_silent_tcp_peer_times_handshake2_out() {
        for exchange in [Exchange::Offer, Exchange::Symmetric] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let quiet = tokio::spawn(async move { listener.accept().await.unwrap() });
            let tcp = TokioTcp::connect(addr).await.unwrap();
            let mut handshake = handshake2(exchange);
            times_out_async(
                AsyncConnection::builder(tcp, MsgPack, Call2Envelope)
                    .timer(rt_tokio::timer())
                    .handshake_timeout(Some(SHORT))
                    .connect(&mut handshake, IR_HASH),
            )
            .await;
            drop(quiet.await.unwrap());
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn options_set_the_deadline_as_the_builder_does() {
        let options = ConnectionOptions::new()
            .timer(rt_tokio::timer())
            .handshake_timeout(Some(SHORT));
        let (a, _b) = async_duplex();
        times_out_async(
            AsyncConnection::builder(a, MsgPack, Call2Envelope)
                .options(options.clone())
                .connect(&mut Handshake1, IR_HASH),
        )
        .await;

        let (a, _b) = async_duplex();
        times_out_async(
            AsyncConnection::builder(a, MsgPack, Call2Envelope)
                .options(options)
                .accept(&mut Handshake1, IR_HASH),
        )
        .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_default_deadline_needs_a_timer() {
        // Without a timer there's no deadline: a peer in time still connects.
        let (a, b) = async_duplex();
        // Joined, not spawned: the accept future isn't provably `Send` to
        // newer compilers (rust-lang/rust#100013).
        let (server, client) = tokio::join!(
            AsyncConnection::accept(b, MsgPack, IR_HASH),
            AsyncConnection::builder(a, MsgPack, Call2Envelope).connect(&mut Handshake1, IR_HASH),
        );
        server.unwrap();
        client.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_timer_carries_over_to_calls() {
        let (a, b) = async_duplex();
        // Joined, not spawned, as above.
        let (server, client) = tokio::join!(
            AsyncConnection::accept(b, MsgPack, IR_HASH),
            AsyncConnection::builder(a, MsgPack, Call2Envelope)
                .timer(rt_tokio::timer())
                .connect(&mut Handshake1, IR_HASH),
        );
        // The peer handshakes and then never runs: nothing answers the call.
        let _server = server.unwrap();
        let client = client.unwrap();
        let handle = client.handle();
        tokio::spawn(client.run());
        let result = tokio::time::timeout(
            PATIENCE,
            handle.call_with_timeout(0, Call::new(0, "bump"), &1u32, Duration::from_millis(50)),
        )
        .await
        .expect("the builder's timer wasn't the connection's");
        assert_eq!(result.err(), Some(RuntimeError::Timeout));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_frame_limit_carries_over() {
        let (a, _b) = async_duplex();
        let client = AsyncConnection::builder(a, MsgPack, Call2Envelope)
            .max_frame(64)
            .unverified();
        let handle = client.handle();
        let result = handle.call(0, Call::new(0, "bump"), &"x".repeat(256)).await;
        assert_eq!(result.err(), Some(RuntimeError::FrameTooLarge));
    }
}
