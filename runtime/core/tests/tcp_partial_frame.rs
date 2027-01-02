//! A blocking `Tcp` receive that times out part-way through a frame
//! (runtime#133): the next receive picks the frame up where it stopped,
//! so the stream stays in step.
#![cfg(feature = "std")]

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use comline_runtime::client::Client;
use comline_runtime::connection::Connection;
use comline_runtime::contract::RuntimeError;
use comline_runtime::format::Packed;
use comline_runtime::transport::{Tcp, Transport};

const BRIEF: Duration = Duration::from_millis(50);
const PATIENCE: Duration = Duration::from_secs(10);

/// A `Tcp` reading what the raw stream writes.
fn pair() -> (Tcp, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let writer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (accepted, _) = listener.accept().unwrap();
    writer.set_nodelay(true).unwrap();
    (Tcp::new(accepted), writer)
}

fn framed(body: &[u8]) -> Vec<u8> {
    let mut frame = (body.len() as u32).to_le_bytes().to_vec();
    frame.extend_from_slice(body);
    frame
}

#[test]
fn a_timeout_mid_body_resumes_the_frame() {
    let (mut tcp, mut writer) = pair();
    let first = framed(b"hello, world");
    writer.write_all(&first[..7]).unwrap();

    let mut buf = Vec::new();
    assert_eq!(tcp.recv_timeout(&mut buf, BRIEF), Ok(false));
    writer.write_all(&first[7..]).unwrap();
    writer.write_all(&framed(b"next")).unwrap();

    assert_eq!(tcp.recv_timeout(&mut buf, PATIENCE), Ok(true));
    assert_eq!(buf, b"hello, world");
    assert_eq!(tcp.recv_timeout(&mut buf, PATIENCE), Ok(true));
    assert_eq!(buf, b"next", "the frame after it is read whole");
}

#[test]
fn a_timeout_mid_prefix_resumes_in_a_blocking_recv() {
    let (mut tcp, mut writer) = pair();
    let frame = framed(b"split prefix");
    writer.write_all(&frame[..2]).unwrap();

    let mut buf = Vec::new();
    assert_eq!(tcp.recv_timeout(&mut buf, BRIEF), Ok(false));
    writer.write_all(&frame[2..]).unwrap();

    tcp.recv(&mut buf).unwrap();
    assert_eq!(buf, b"split prefix");
}

#[test]
fn a_resumed_frame_lands_in_whichever_buffer_is_given() {
    let (mut tcp, mut writer) = pair();
    let frame = framed(b"moved");
    writer.write_all(&frame[..6]).unwrap();

    let mut first = Vec::new();
    assert_eq!(tcp.recv_timeout(&mut first, BRIEF), Ok(false));
    writer.write_all(&frame[6..]).unwrap();

    let mut second = Vec::new();
    assert_eq!(tcp.recv_timeout(&mut second, PATIENCE), Ok(true));
    assert_eq!(second, b"moved");
}

/// Spawns a slow peer that declares a 1000-byte frame and then drips one byte
/// every `interval` until `stop` is set or the socket closes.
fn spawn_slow_peer(
    mut writer: TcpStream,
    interval: Duration,
    stop: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let len = 1000u32.to_le_bytes();
        if writer.write_all(&len).is_err() {
            return;
        }
        for _ in 0..1000 {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            thread::sleep(interval);
            if writer.write_all(&[0u8]).is_err() {
                break;
            }
        }
    })
}

#[test]
fn a_slow_peer_does_not_extend_recv_timeout() {
    let (mut tcp, writer) = pair();
    let stop = Arc::new(AtomicBool::new(false));
    let peer = spawn_slow_peer(writer, Duration::from_millis(40), Arc::clone(&stop));

    let limit = Duration::from_millis(200);
    let started = Instant::now();
    let mut buf = Vec::new();
    assert_eq!(tcp.recv_timeout(&mut buf, limit), Ok(false));
    let elapsed = started.elapsed();

    stop.store(true, Ordering::Relaxed);
    drop(tcp);
    peer.join().unwrap();

    assert!(
        elapsed < Duration::from_secs(1),
        "slow trickle bypassed {limit:?} recv_timeout (took {elapsed:?})"
    );
}

#[test]
fn a_slow_peer_does_not_extend_connect_handshake_timeout() {
    let (tcp, writer) = pair();
    let stop = Arc::new(AtomicBool::new(false));
    let peer = spawn_slow_peer(writer, Duration::from_millis(40), Arc::clone(&stop));

    let limit = Duration::from_millis(200);
    let tcp = tcp.with_handshake_timeout(Some(limit));
    let started = Instant::now();
    let res = Client::connect(tcp, Packed, 1);
    let elapsed = started.elapsed();

    stop.store(true, Ordering::Relaxed);
    peer.join().unwrap();

    assert_eq!(res.err(), Some(RuntimeError::Timeout));
    assert!(
        elapsed < Duration::from_secs(1),
        "slow trickle bypassed {limit:?} connect handshake timeout (took {elapsed:?})"
    );
}

#[test]
fn a_slow_peer_does_not_extend_accept_handshake_timeout() {
    let (tcp, writer) = pair();
    let stop = Arc::new(AtomicBool::new(false));
    let peer = spawn_slow_peer(writer, Duration::from_millis(40), Arc::clone(&stop));

    let limit = Duration::from_millis(200);
    let tcp = tcp.with_handshake_timeout(Some(limit));
    let started = Instant::now();
    let res = Connection::accept(tcp, Packed, 1);
    let elapsed = started.elapsed();

    stop.store(true, Ordering::Relaxed);
    peer.join().unwrap();

    assert_eq!(res.err(), Some(RuntimeError::Timeout));
    assert!(
        elapsed < Duration::from_secs(1),
        "slow trickle bypassed {limit:?} accept handshake timeout (took {elapsed:?})"
    );
}
