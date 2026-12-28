//! A handshake is observed, whichever it is and whichever driver opens the
//! connection: that it started, its frames, and how it ended.
#![cfg(feature = "std")]

mod lines;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use comline_runtime::client::Client;
use comline_runtime::connection::Connection;
use comline_runtime::contract::{
    Call1Envelope, Call2Envelope, Dispatch, HandshakeCause, Kind, Peer, Reply, RuntimeError,
    ConnectionId, WireFormat,
};
use comline_runtime::format::Packed;
use comline_runtime::handshake::per_protocol::{Hash128, PackageFacts, PerProtocolHandshake, Release};
use comline_runtime::handshake::v2::Handshake2;
use comline_runtime::handshake::{Handshake1, NoHandshake};
use comline_runtime::observe::{Counter, Observation, Observer};
use comline_runtime::serve::Server;
use comline_runtime::transport::duplex;

use lines::Lines;

const IR_HASH: u64 = 0x1234;
const STARTED: &str = "handshake comline.handshake@1 started for 0x1234";
const REFUSED: RuntimeError = RuntimeError::Handshake {
    cause: HandshakeCause::Schema,
};

const PACKAGE_STARTED: &str = "handshake comline.handshake@2 started for 0x1234, \
     package 07070707070707070707070707070707 1.2.3 \"dev.1\"";

/// A `comline.handshake@2` that states its package, and no protocols.
fn of_a_package() -> Handshake2 {
    let package = PackageFacts {
        package_id: Hash128([7; 16]),
        version: Release::new(1, 2, 3),
        pre: "dev.1",
        wire: &[],
    };
    Handshake2::for_protocols(&[], &package, &[], &[]).unwrap()
}

/// Counts how many of it were dropped.
struct Drops(Arc<AtomicUsize>);

impl Drops {
    /// One to observe with, and the count.
    fn counted() -> (Self, Arc<AtomicUsize>) {
        let count = Arc::new(AtomicUsize::new(0));
        (Self(count.clone()), count)
    }
}

impl Observer for Drops {
    fn observe(&mut self, _: ConnectionId, _: &Observation<'_>) {}
}

impl Drop for Drops {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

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

/// A handshake's lines, whichever of its two frames comes first.
#[track_caller]
fn assert_exchanged(lines: &[String], ended: &str) {
    let [started, frames @ .., last] = lines else {
        panic!("{lines:#?}");
    };
    assert_eq!(started, STARTED);
    let mut frames = frames.to_vec();
    frames.sort();
    assert_eq!(frames, ["frame received", "frame sent"]);
    assert_eq!(last, ended);
}

#[test]
fn a_connection_s_handshake_is_observed_on_both_ends() {
    let (dialler, acceptor) = duplex();
    let acceptor = thread::spawn(move || {
        Connection::builder(acceptor, Packed, Call2Envelope)
            .observer(Lines::default())
            .accept(&mut Handshake1, IR_HASH)
            .map(|conn| (conn.observer().clone(), conn.id()))
            .unwrap()
    });
    let conn = Connection::builder(dialler, Packed, Call2Envelope)
        .observer(Lines::default())
        .connect(&mut Handshake1, IR_HASH)
        .unwrap();
    let dialled = (conn.observer().clone(), conn.id());
    for (observer, id) in [dialled, acceptor.join().unwrap()] {
        assert_exchanged(&observer.lines, "handshake done");
        assert_eq!(observer.connection, Some(id), "the id it keeps");
    }
}

#[test]
fn a_lockstep_handshake_is_observed_on_both_ends() {
    let (dialler, mut acceptor) = duplex();
    let server = thread::spawn(move || {
        let mut server = Server::new(Nothing, Packed).observed(Lines::default());
        server.serve(&mut acceptor, IR_HASH).unwrap();
        server.observer().lines.clone()
    });
    let client = Client::builder(dialler, Packed, Call1Envelope)
        .observer(Lines::default())
        .connect(&mut Handshake1, IR_HASH)
        .unwrap();
    assert_exchanged(&client.observer().lines, "handshake done");
    drop(client);

    let mut served = server.join().unwrap();
    assert_eq!(served.pop().unwrap(), "closed");
    assert_exchanged(&served, "handshake done");
}

#[test]
fn a_refused_handshake_is_observed() {
    let (dialler, acceptor) = duplex();
    let peer = thread::spawn(move || Connection::accept(acceptor, Packed, IR_HASH + 1).err());
    let (mut lines, mut counter) = (Lines::default(), Counter::default());
    let conn = Connection::builder(dialler, Packed, Call2Envelope)
        .observer(&mut lines)
        .connect(&mut Handshake1, IR_HASH);
    assert_eq!(conn.err(), Some(REFUSED));
    assert_eq!(peer.join().unwrap(), Some(REFUSED));
    assert_exchanged(&lines.lines, &format!("handshake failed: {REFUSED:?}"));

    let (dialler, acceptor) = duplex();
    let peer = thread::spawn(move || Connection::accept(acceptor, Packed, IR_HASH + 1).err());
    let conn = Connection::builder(dialler, Packed, Call2Envelope)
        .observer(&mut counter)
        .connect(&mut Handshake1, IR_HASH);
    assert_eq!(conn.err(), Some(REFUSED));
    peer.join().unwrap();
    assert_eq!(counter.handshakes_failed, 1);
    assert_eq!((counter.frames_sent, counter.frames_received), (1, 1));
}

/// The deadline isn't the transport failing.
#[test]
fn a_handshake_out_of_time_is_observed() {
    let (dialler, _silent) = duplex();
    let mut lines = Lines::default();
    let conn = Connection::builder(
        dialler.with_handshake_timeout(Some(Duration::from_millis(20))),
        Packed,
        Call2Envelope,
    )
    .observer(&mut lines)
    .connect(&mut Handshake1, IR_HASH);
    assert_eq!(conn.err(), Some(RuntimeError::Timeout));
    assert_eq!(
        lines.lines,
        [STARTED, "frame sent", "handshake failed: Timeout"]
    );
}

#[test]
fn a_peer_gone_before_its_hello_is_observed() {
    let (dialler, acceptor) = duplex();
    drop(acceptor);
    let mut lines = Lines::default();
    let conn = Connection::builder(dialler, Packed, Call2Envelope)
        .observer(&mut lines)
        .connect(&mut Handshake1, IR_HASH);
    let error = conn.err().unwrap();
    assert!(error.is_closed());
    let failed = format!("handshake failed: {error:?}");
    assert_eq!(lines.lines, [STARTED, "closed", &failed]);
}

/// `none` is a handshake that sends nothing; a connection opened without one
/// reports none.
#[test]
fn no_handshake_has_no_frames() {
    let (dialler, _acceptor) = duplex();
    let conn = Connection::builder(dialler, Packed, Call2Envelope)
        .observer(Lines::default())
        .connect(&mut NoHandshake, IR_HASH)
        .unwrap();
    assert_eq!(
        conn.observer().lines,
        ["handshake none started for 0x1234", "handshake done"]
    );

    let (dialler, _acceptor) = duplex();
    let conn = Connection::builder(dialler, Packed, Call2Envelope)
        .observer(Lines::default())
        .unverified();
    assert!(conn.observer().lines.is_empty());
}

/// A handshake that states its package has it observed, before anything is
/// sent.
#[test]
fn the_package_is_observed_when_the_handshake_knows_it() {
    let (dialler, acceptor) = duplex();
    let acceptor = thread::spawn(move || {
        Connection::builder(acceptor, Packed, Call2Envelope)
            .observer(Lines::default())
            .accept(&mut of_a_package(), IR_HASH)
            .map(|conn| conn.observer().lines.clone())
            .unwrap()
    });
    let conn = Connection::builder(dialler, Packed, Call2Envelope)
        .observer(Lines::default())
        .connect(&mut of_a_package(), IR_HASH)
        .unwrap();
    for lines in [conn.observer().lines.clone(), acceptor.join().unwrap()] {
        assert_eq!(lines[0], PACKAGE_STARTED);
    }
}

/// What an observer that has to know its connection ended relies on.
#[test]
fn an_observer_is_dropped_with_its_connection() {
    let (observer, dropped) = Drops::counted();
    let conn = Connection::builder(duplex().0, Packed, Call2Envelope)
        .observer(observer)
        .unverified();
    assert_eq!(dropped.load(Ordering::SeqCst), 0);
    drop(conn);
    assert_eq!(dropped.load(Ordering::SeqCst), 1, "dropped");

    let (observer, dropped) = Drops::counted();
    let conn = Connection::builder(duplex().0, Packed, Call2Envelope)
        .observer(observer)
        .unverified();
    let _transport = conn.into_transport();
    assert_eq!(dropped.load(Ordering::SeqCst), 1, "its transport taken back");

    let (observer, dropped) = Drops::counted();
    let (dialler, acceptor) = duplex();
    drop(acceptor);
    let refused = Connection::builder(dialler, Packed, Call2Envelope)
        .observer(observer)
        .connect(&mut Handshake1, IR_HASH);
    assert!(refused.is_err());
    assert_eq!(dropped.load(Ordering::SeqCst), 1, "its handshake failed");
}

#[cfg(feature = "tokio")]
mod asynchronous {
    use std::sync::{Arc, Mutex};

    use comline_runtime::connection::AsyncConnection;
    use comline_runtime::transport::{async_duplex, tokio as rt_tokio};

    use super::*;

    #[tokio::test]
    async fn an_async_handshake_s_package_is_observed() {
        let (dialler, acceptor) = async_duplex();
        let (mut ours, mut theirs) = (of_a_package(), of_a_package());
        let (client, server) = tokio::join!(
            AsyncConnection::builder(dialler, Packed, Call2Envelope)
                .observer(Lines::default())
                .connect(&mut ours, IR_HASH),
            AsyncConnection::builder(acceptor, Packed, Call2Envelope)
                .observer(Lines::default())
                .accept(&mut theirs, IR_HASH),
        );
        for conn in [client.unwrap(), server.unwrap()] {
            let lines = conn.handle().with_observer(|o| o.lines.clone());
            assert_eq!(lines[0], PACKAGE_STARTED);
        }
    }

    /// Its handles still read the observer once the connection is gone, so it's
    /// dropped with the last of them.
    #[tokio::test]
    async fn an_async_observer_is_dropped_with_the_last_handle() {
        let (observer, dropped) = Drops::counted();
        let conn = AsyncConnection::builder(async_duplex().0, Packed, Call2Envelope)
            .observer(observer)
            .unverified();
        let (strong, weak) = (conn.handle(), conn.weak_handle());

        drop(conn);
        drop(strong);
        assert_eq!(dropped.load(Ordering::SeqCst), 0, "a weak handle is left");
        drop(weak);
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn an_async_handshake_is_observed_on_both_ends() {
        let (dialler, acceptor) = async_duplex();
        let (mut ours, mut theirs) = (Handshake1, Handshake1);
        let (client, server) = tokio::join!(
            AsyncConnection::builder(dialler, Packed, Call2Envelope)
                .observer(Lines::default())
                .connect(&mut ours, IR_HASH),
            AsyncConnection::builder(acceptor, Packed, Call2Envelope)
                .observer(Lines::default())
                .accept(&mut theirs, IR_HASH),
        );
        for conn in [client.unwrap(), server.unwrap()] {
            let observer = conn.weak_handle().with_observer(|o| o.clone());
            assert_exchanged(&observer.lines, "handshake done");
            assert_eq!(observer.connection, Some(conn.id()), "the id it keeps");
        }
    }

    /// Shared, an observer outlives the connection that never was.
    #[tokio::test]
    async fn an_async_handshake_that_fails_is_observed() {
        let refused = Arc::new(Mutex::new(Lines::default()));
        let (dialler, acceptor) = async_duplex();
        let (mut ours, mut theirs) = (Handshake1, Handshake1);
        let (client, _) = tokio::join!(
            AsyncConnection::builder(dialler, Packed, Call2Envelope)
                .observer(Arc::clone(&refused))
                .connect(&mut ours, IR_HASH),
            AsyncConnection::accept_with(acceptor, Packed, Call2Envelope, &mut theirs, IR_HASH + 1),
        );
        assert_eq!(client.err(), Some(REFUSED));
        let lines = &refused.lock().unwrap().lines;
        assert_exchanged(lines, &format!("handshake failed: {REFUSED:?}"));

        let late = Arc::new(Mutex::new(Lines::default()));
        let (dialler, _silent) = async_duplex();
        let conn = AsyncConnection::builder(dialler, Packed, Call2Envelope)
            .timer(rt_tokio::timer())
            .handshake_timeout(Some(Duration::from_millis(20)))
            .observer(Arc::clone(&late))
            .connect(&mut Handshake1, IR_HASH)
            .await;
        assert_eq!(conn.err(), Some(RuntimeError::Timeout));
        assert_eq!(
            late.lock().unwrap().lines,
            [STARTED, "frame sent", "handshake failed: Timeout"]
        );
    }
}
