//! Small request/reply exchanges over the blocking TCP transport don't
//! stall on Nagle and the peer's delayed acknowledgement (runtime#134).
//!
//! A frame sent as two writes, prefix then body, held the body until the
//! peer acknowledged the prefix, and the peer delays that by up to 40 ms
//! or so: about 80 ms a round trip, against tens of microseconds without
//! it. Each test makes [`ROUND_TRIPS`] of them and fails past [`LIMIT`],
//! which the stalls would pass several times over.
#![cfg(feature = "std")]

use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use comline_runtime::transport::{Tcp, Transport};

const ROUND_TRIPS: u32 = 100;

/// Generous for a loopback socket; the stalls would take about 8 s.
const LIMIT: Duration = Duration::from_secs(2);

/// Time [`ROUND_TRIPS`] small frames to an echo server and back, with
/// `TCP_NODELAY` left as `Tcp::new` sets it, or turned off on both ends.
fn round_trips(nodelay: bool) -> Duration {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut transport = Tcp::new(stream);
        transport.stream().set_nodelay(nodelay).unwrap();
        let mut frame = Vec::new();
        for _ in 0..ROUND_TRIPS {
            transport.recv(&mut frame).unwrap();
            transport.send(&frame).unwrap();
        }
    });

    let mut transport = Tcp::new(TcpStream::connect(addr).unwrap());
    assert!(transport.stream().nodelay().unwrap());
    transport.stream().set_nodelay(nodelay).unwrap();
    let mut reply = Vec::new();
    let start = Instant::now();
    for i in 0..ROUND_TRIPS {
        let request = i.to_le_bytes();
        transport.send(&request).unwrap();
        transport.recv(&mut reply).unwrap();
        assert_eq!(reply, request);
    }
    let elapsed = start.elapsed();
    server.join().unwrap();
    elapsed
}

#[test]
fn round_trips_dont_stall() {
    let elapsed = round_trips(true);
    assert!(
        elapsed < LIMIT,
        "{ROUND_TRIPS} round trips took {elapsed:?}"
    );
}

/// One write per frame is enough by itself: with nothing unacknowledged
/// when it's written, Nagle has nothing to hold it behind.
#[test]
fn round_trips_dont_stall_without_nodelay() {
    let elapsed = round_trips(false);
    assert!(
        elapsed < LIMIT,
        "{ROUND_TRIPS} round trips took {elapsed:?}"
    );
}
