//! What a transport failure says (runtime#168): the cause and the
//! operation, and which causes end a connection rather than fail it.
#![cfg(feature = "std")]

use std::net::{TcpListener, TcpStream};
use std::time::Duration;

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
