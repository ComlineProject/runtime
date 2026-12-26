//! A handler that waits on something else than its peer hears that nobody
//! waits for it any more, however that comes about (runtime#220).
#![cfg(feature = "tokio")]

use std::future::pending;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use comline_runtime::connection::{Answer, AsyncConnection, AsyncDispatch, AsyncPeer};
use comline_runtime::contract::{Call, Kind, RuntimeError};
use comline_runtime::format::MsgPack;
use comline_runtime::transport::{async_duplex, tokio as rt_tokio, AsyncTransport};
use futures_util::SinkExt;
use tokio::sync::mpsc;
use tokio::time::timeout;

const DEVICE: u16 = 0;
/// Waits on a device that never answers.
const STUCK: Call = Call::new(0, "stuck");
/// Waits on one that answers soon.
const SOON: Call = Call::new(1, "soon");
const LONG: Duration = Duration::from_secs(5);

struct Device {
    started: mpsc::UnboundedSender<()>,
    /// How many handlers were told, and cleaned up.
    stopped: Arc<AtomicUsize>,
}

impl AsyncDispatch for Device {
    fn calls(&self) -> &'static [&'static str] {
        &["stuck", "soon"]
    }

    async fn dispatch<'a, P: AsyncPeer>(
        &'a self,
        call: Kind,
        _: &'a [u8],
        peer: &'a P,
    ) -> Result<Answer, RuntimeError> {
        self.started.send(()).unwrap();
        let answers = async {
            match call {
                Kind::Id(1) => tokio::time::sleep(Duration::from_millis(20)).await,
                _ => pending().await,
            }
        };
        tokio::select! {
            () = answers => Ok(Answer::ok(Vec::new())),
            () = peer.caller_gone() => {
                self.stopped.fetch_add(1, Ordering::SeqCst);
                Ok(Answer::fault())
            }
        }
    }
}

/// A connection over `transport` that provides a `Device`, what says that a
/// handler started, and how many were told.
fn serving<T: AsyncTransport>(
    transport: T,
) -> (
    AsyncConnection<T, MsgPack>,
    mpsc::UnboundedReceiver<()>,
    Arc<AtomicUsize>,
) {
    let (started, starts) = mpsc::unbounded_channel();
    let stopped = Arc::<AtomicUsize>::default();
    let mut server = AsyncConnection::new_unverified(transport, MsgPack);
    server
        .provide(
            DEVICE,
            Device {
                started,
                stopped: Arc::clone(&stopped),
            },
        )
        .unwrap();
    (server, starts, stopped)
}

/// The issue's case: `run` never returned.
#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_disconnects() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (dialled, accepted) = tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
    let (server, mut started, stopped) = serving(rt_tokio::Tcp::new(accepted.unwrap().0));
    let server = tokio::spawn(server.run());

    let client = AsyncConnection::new_unverified(rt_tokio::Tcp::new(dialled.unwrap()), MsgPack);
    let device = client.handle();
    let client = tokio::spawn(client.run());
    let _call = device.call(DEVICE, STUCK, &());
    started.recv().await.unwrap();
    client.abort();

    let ended = timeout(LONG, server).await.expect("still running");
    assert_eq!(ended.unwrap(), Ok(()));
    assert_eq!(stopped.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_running_handler_is_told() {
    let (near, far) = async_duplex();
    let (mut server, mut started, stopped) = serving(near);
    server.concurrent(3);
    let server = tokio::spawn(server.run());

    let client = AsyncConnection::new_unverified(far, MsgPack);
    let device = client.handle();
    let client = tokio::spawn(client.run());
    let _calls = [(); 3].map(|()| device.call(DEVICE, STUCK, &()));
    for _ in 0..3 {
        started.recv().await.unwrap();
    }
    client.abort();

    let ended = timeout(LONG, server).await.expect("still running");
    assert_eq!(ended.unwrap(), Ok(()));
    assert_eq!(stopped.load(Ordering::SeqCst), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn this_side_closing() {
    let (near, far) = async_duplex();
    let (server, mut started, stopped) = serving(near);
    let own = server.handle();
    let server = tokio::spawn(server.run());

    let client = AsyncConnection::new_unverified(far, MsgPack);
    let device = client.handle();
    tokio::spawn(client.run());
    let _call = device.call(DEVICE, STUCK, &());
    started.recv().await.unwrap();
    own.close();

    let ended = timeout(LONG, server).await.expect("still running");
    assert_eq!(ended.unwrap(), Ok(()));
    assert_eq!(stopped.load(Ordering::SeqCst), 1);
}

/// A failed connection drops its handlers, but not before they are told.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_fails() {
    let (near, mut far) = async_duplex();
    let (server, mut started, stopped) = serving(near);
    let server = tokio::spawn(server.run());

    let mut request = Vec::new();
    comline_runtime::connection::State::default()
        .encode_request(
            &comline_runtime::contract::Call2Envelope,
            DEVICE,
            STUCK,
            &(),
            &MsgPack,
            true,
            &mut request,
        )
        .unwrap();
    far.send(request).await.unwrap();
    started.recv().await.unwrap();
    far.send(b"not a frame".to_vec()).await.unwrap();

    let ended = timeout(LONG, server).await.expect("still running");
    assert_eq!(ended.unwrap(), Err(RuntimeError::Envelope));
    assert_eq!(stopped.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_said_while_the_peer_is_there() {
    let (near, far) = async_duplex();
    let (server, _started, stopped) = serving(near);
    let gone = server.weak_handle();
    let server = tokio::spawn(server.run());

    let client = AsyncConnection::new_unverified(far, MsgPack);
    let device = client.handle();
    let client = tokio::spawn(client.run());
    for _ in 0..3 {
        let answer = device.call(DEVICE, SOON, &()).await.unwrap();
        assert_eq!(
            answer,
            comline_runtime::connection::OwnedOutcome::Ok(vec![])
        );
    }
    assert_eq!(stopped.load(Ordering::SeqCst), 0);
    let early = timeout(Duration::from_millis(20), gone.caller_gone()).await;
    assert!(early.is_err(), "the peer is still there");

    // Outside a handler it says that the peer has gone.
    drop(device);
    timeout(LONG, gone.caller_gone()).await.expect("not told");
    client.await.unwrap().unwrap();
    server.await.unwrap().unwrap();
}
