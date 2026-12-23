//! What a transport failure says (runtime#168): the cause and the
//! operation, and which causes end a connection rather than fail it.
#![cfg(feature = "std")]

use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use comline_runtime::contract::{RuntimeError, TransportCause, TransportOp};
use comline_runtime::transport::{duplex, Tcp, Transport};

const PATIENCE: Duration = Duration::from_secs(10);

fn sockets() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dialled = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (accepted, _) = listener.accept().unwrap();
    for s in [&dialled, &accepted] {
        s.set_read_timeout(Some(PATIENCE)).unwrap();
        s.set_write_timeout(Some(PATIENCE)).unwrap();
    }
    (dialled, accepted)
}

#[test]
fn a_tcp_peer_that_closes_is_closed() {
    let (dialled, accepted) = sockets();
    let mut tcp = Tcp::new(dialled);
    drop(accepted);
    let mut buf = Vec::new();
    let error = tcp.recv(&mut buf).unwrap_err();
    assert_eq!(error, RuntimeError::closed(TransportOp::Recv));
    assert!(error.is_closed());
}

/// The operating system's error is the last operation's: one that failed
/// without any doesn't report an earlier one's.
#[test]
fn a_tcp_os_error_is_the_last_operations() {
    let (dialled, accepted) = sockets();
    let mut tcp = Tcp::new(dialled).with_max_frame(16).unwrap();
    assert_eq!(tcp.os_error(), None);

    // Sending to a peer that closed works until its system refuses it.
    drop(accepted);
    let started = Instant::now();
    let error = loop {
        match tcp.send(&[1; 16]) {
            Err(error) => break error,
            Ok(()) if started.elapsed() > PATIENCE => panic!("the peer took every frame"),
            Ok(()) => thread::sleep(Duration::from_millis(1)),
        }
    };
    let op = TransportOp::Send;
    assert!(matches!(error, RuntimeError::Transport { op: o, .. } if o == op));
    assert!(tcp.os_error().is_some());

    // Refused here, before it reaches the system.
    assert_eq!(tcp.send(&[1; 17]), Err(RuntimeError::FrameTooLarge));
    assert_eq!(tcp.os_error(), None);
}

#[test]
fn a_refused_connect_is_refused() {
    // A port that was just free: nothing listens on it now.
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let error = Tcp::connect(addr).err().unwrap();
    assert_eq!(
        error,
        RuntimeError::Transport {
            cause: TransportCause::Refused,
            op: TransportOp::Connect,
        }
    );
    assert!(!error.is_closed(), "a connection never made didn't end");
    let error = Tcp::connect_timeout(addr, PATIENCE).err().unwrap();
    assert_eq!(
        error,
        RuntimeError::Transport {
            cause: TransportCause::Refused,
            op: TransportOp::Connect,
        }
    );
}

#[test]
fn an_in_memory_peer_that_drops_is_closed() {
    let (mut a, b) = duplex();
    drop(b);
    let mut buf = Vec::new();
    assert_eq!(
        a.recv(&mut buf),
        Err(RuntimeError::closed(TransportOp::Recv))
    );
    assert_eq!(a.send(&[1]), Err(RuntimeError::closed(TransportOp::Send)));
}
