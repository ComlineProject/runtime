//! A blocking `Tcp` receive that times out part-way through a frame
//! (runtime#133): the next receive picks the frame up where it stopped,
//! so the stream stays in step.
#![cfg(feature = "std")]

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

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
