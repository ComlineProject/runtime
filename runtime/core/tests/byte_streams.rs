//! Frames over byte streams that aren't TCP (runtime#149): a Unix socket, a child
//! process's pipes, and a stream that keeps what it's given until it's flushed,
//! as TLS does. TCP's own tests hold for the same code.
#![cfg(feature = "std")]

use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use comline_runtime::contract::{RuntimeError, TransportCause, TransportOp};
use comline_runtime::transport::{ByteStream, Framed, Transport};

const PATIENCE: Duration = Duration::from_secs(10);

/// What a [`Buffering`] stream did.
#[derive(Default)]
struct Log {
    /// The size of each write.
    writes: Vec<usize>,
    /// What a flush has passed on.
    sent: VecDeque<u8>,
    shut: bool,
}

/// Keeps what's written to it until it's flushed, doesn't gather writes, and
/// reads back what it sent.
#[derive(Default)]
struct Buffering {
    log: Arc<Mutex<Log>>,
    kept: Vec<u8>,
    /// A flush runs out of time.
    stuck: bool,
}

impl Read for Buffering {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.log.lock().unwrap().sent.read(buf)
    }
}

impl Write for Buffering {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.log.lock().unwrap().writes.push(buf.len());
        self.kept.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.stuck {
            return Err(ErrorKind::WouldBlock.into());
        }
        self.log.lock().unwrap().sent.extend(self.kept.drain(..));
        Ok(())
    }
}

impl ByteStream for Buffering {
    fn set_read_timeout(&mut self, _: Option<Duration>) -> io::Result<()> {
        Ok(())
    }

    fn set_write_timeout(&mut self, _: Option<Duration>) -> io::Result<()> {
        Ok(())
    }

    fn shut_down(&mut self) {
        self.log.lock().unwrap().shut = true;
    }
}

fn buffering(stuck: bool) -> (Framed<Buffering>, Arc<Mutex<Log>>) {
    let stream = Buffering {
        stuck,
        ..Buffering::default()
    };
    let log = stream.log.clone();

    (Framed::over(stream), log)
}

/// rustls takes a write and keeps it, so a send that didn't flush would succeed
/// with the peer still waiting.
#[test]
fn a_send_is_flushed_with_and_without_a_timeout() {
    let (mut framed, _) = buffering(false);
    let mut got = Vec::new();

    framed.send(b"plain").unwrap();
    framed.recv(&mut got).unwrap();
    assert_eq!(got, b"plain");

    framed.send_timeout(b"timed", PATIENCE).unwrap();
    framed.recv(&mut got).unwrap();
    assert_eq!(got, b"timed");
}

#[test]
fn a_flush_that_runs_out_of_time_closes_the_stream() {
    let (mut framed, log) = buffering(true);

    assert_eq!(
        framed.send_timeout(b"kept", PATIENCE),
        Err(RuntimeError::Timeout)
    );
    assert!(log.lock().unwrap().shut);
    assert_eq!(
        framed.send(b"next"),
        Err(RuntimeError::Transport {
            cause: TransportCause::Shut,
            op: TransportOp::Send,
        })
    );
}

/// The stream has taken the frame, and nothing says how much of it went on.
#[test]
fn a_plain_send_whose_flush_fails_closes_the_stream() {
    let (mut framed, log) = buffering(true);

    assert!(framed.send(b"kept").is_err());
    assert!(log.lock().unwrap().shut);
}

/// As two writes, the second would wait for the peer to acknowledge the first.
#[test]
fn a_small_frame_is_one_write() {
    let (mut framed, log) = buffering(false);

    framed.send(b"small").unwrap();
    framed.send_timeout(b"", PATIENCE).unwrap();
    assert_eq!(log.lock().unwrap().writes, [9, 4]);
}

/// Around the size where a frame stops going out in one piece.
#[test]
fn a_frame_of_any_size_arrives_whole() {
    let (mut framed, log) = buffering(false);
    let mut got = Vec::new();

    for len in [0, 1, 16_379, 16_380, 16_381, 100_000] {
        let frame: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();

        framed.send(&frame).unwrap();
        framed.recv(&mut got).unwrap();
        assert!(got == frame, "{len} bytes");

        framed.send_timeout(&frame, PATIENCE).unwrap();
        framed.recv(&mut got).unwrap();
        assert!(got == frame, "{len} bytes with a timeout");
    }

    let writes = &log.lock().unwrap().writes;
    assert!(writes.iter().all(|&len| len > 0), "{writes:?}");
}

#[cfg(unix)]
mod unix {
    use std::os::unix::net::UnixStream;
    use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    use comline_runtime::client::Client;
    use comline_runtime::connection::Connection;
    use comline_runtime::contract::{Call, Dispatch, Kind, Peer, Reply, WireFormat};
    use comline_runtime::format::Packed;
    use comline_runtime::handshake::DEFAULT_HANDSHAKE_TIMEOUT;
    use comline_runtime::transport::NoTimeouts;

    use super::*;

    const BRIEF: Duration = Duration::from_millis(50);
    const SHORT: Duration = Duration::from_millis(200);
    /// More than a Unix socket's buffers hold.
    const LARGE: usize = 15 << 20;
    const IR_HASH: u64 = 0x1234;
    const WORK: Call = Call::new(0, "work");

    struct Nine;

    impl Dispatch for Nine {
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
            reply.ok(&[9]);
            Ok(())
        }
    }

    fn pair() -> (Framed<UnixStream>, Framed<UnixStream>) {
        let (a, b) = UnixStream::pair().unwrap();
        (Framed::over(a), Framed::over(b))
    }

    /// What `run` returns, or a panic when it's stuck.
    fn within<R: Send + 'static>(run: impl FnOnce() -> R + Send + 'static) -> R {
        let (done, result) = mpsc::channel();
        thread::spawn(move || done.send(run()));
        result.recv_timeout(PATIENCE).expect("it's stuck")
    }

    #[test]
    fn a_connection_shakes_hands_and_calls() {
        let (ours, theirs) = pair();
        let server = thread::spawn(move || {
            let mut conn = Connection::accept(theirs, Packed, IR_HASH).unwrap();
            conn.provide(0, Nine).unwrap();
            conn.serve()
        });

        let mut conn = Connection::connect(ours, Packed, IR_HASH).unwrap();
        let reply = conn.call_with_timeout(0, WORK, &(), PATIENCE);
        assert!(reply.is_ok());

        drop(conn);
        assert_eq!(server.join().unwrap(), Ok(()));
    }

    #[test]
    fn a_handshake_nobody_answers_times_out() {
        let (ours, _theirs) = pair();
        assert_eq!(ours.handshake_timeout(), Some(DEFAULT_HANDSHAKE_TIMEOUT));

        let ours = ours.with_handshake_timeout(Some(SHORT));
        let started = Instant::now();
        let error = within(move || Client::connect(ours, Packed, IR_HASH).err());
        assert_eq!(error, Some(RuntimeError::Timeout));
        assert!(started.elapsed() >= SHORT);
    }

    /// The peer sees the stream end, though this end is still there.
    #[test]
    fn a_frame_over_the_limit_closes_it() {
        let (ours, mut theirs) = pair();
        let mut ours = ours.with_max_frame(8).unwrap();
        let mut got = Vec::new();

        assert_eq!(ours.send(&[0; 9]), Err(RuntimeError::FrameTooLarge));
        ours.send(&[0; 8]).unwrap();
        theirs.recv(&mut got).unwrap();
        assert_eq!(got.len(), 8);

        theirs.send(&[0; 9]).unwrap();
        assert_eq!(ours.recv(&mut got), Err(RuntimeError::FrameTooLarge));
        // The bytes left unread can make it a reset rather than an end.
        let ended = theirs.recv_timeout(&mut got, PATIENCE).unwrap_err();
        assert!(
            matches!(
                ended,
                RuntimeError::Transport {
                    op: TransportOp::Recv,
                    ..
                }
            ),
            "{ended:?}"
        );
    }

    #[test]
    fn a_receive_picks_up_an_interrupted_frame() {
        let (mut raw, theirs) = UnixStream::pair().unwrap();
        let mut theirs = Framed::over(theirs);
        let mut got = Vec::new();

        raw.write_all(&[5, 0, 0, 0, b'h', b'e']).unwrap();
        assert_eq!(theirs.recv_timeout(&mut got, BRIEF), Ok(false));
        raw.write_all(b"llo").unwrap();
        assert_eq!(theirs.recv_timeout(&mut got, PATIENCE), Ok(true));
        assert_eq!(got, b"hello");
        assert_eq!(theirs.stream().read_timeout().unwrap(), None);
    }

    #[test]
    fn a_send_cut_part_way_closes_it() {
        let (mut ours, _theirs) = pair();
        let (sent, next) = within(move || {
            let sent = ours.send_timeout(&vec![0; LARGE], SHORT);
            (sent, ours.send(b"next"))
        });

        assert_eq!(sent, Err(RuntimeError::Timeout));
        assert_eq!(
            next,
            Err(RuntimeError::Transport {
                cause: TransportCause::Shut,
                op: TransportOp::Send,
            })
        );
    }

    /// Apple's systems then refuse to set a timeout.
    #[test]
    fn a_reply_is_read_after_its_peer_has_closed() {
        let (mut ours, mut theirs) = pair();
        theirs.send(b"reply").unwrap();
        drop(theirs);

        if cfg!(target_vendor = "apple") {
            let refused = ours.stream().set_read_timeout(Some(PATIENCE));
            assert_eq!(refused.unwrap_err().kind(), ErrorKind::InvalidInput);
        }

        let mut got = Vec::new();
        assert_eq!(ours.recv_timeout(&mut got, PATIENCE), Ok(true));
        assert_eq!(got, b"reply");
        let ended = ours.recv_timeout(&mut got, PATIENCE);
        assert!(ended.unwrap_err().is_closed());
    }

    /// A child's two pipes as one stream.
    struct Pipes(ChildStdout, ChildStdin);

    impl Read for Pipes {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }

    impl Write for Pipes {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.1.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.1.flush()
        }
    }

    fn cat() -> (Child, Framed<NoTimeouts<Pipes>>) {
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let pipes = Pipes(child.stdout.take().unwrap(), child.stdin.take().unwrap());

        (child, Framed::over(NoTimeouts(pipes)))
    }

    #[test]
    fn a_childs_pipes_work_without_timeouts() {
        let (mut child, mut framed) = cat();
        let mut got = Vec::new();

        framed.send(b"one").unwrap();
        framed.recv(&mut got).unwrap();
        assert_eq!(got, b"one");

        framed.send_timeout(b"two", PATIENCE).unwrap();
        assert_eq!(framed.recv_timeout(&mut got, PATIENCE), Ok(true));
        assert_eq!(got, b"two");

        drop(framed);
        assert!(child.wait().unwrap().success());
    }
}

#[cfg(feature = "tokio")]
mod tokio_streams {
    use comline_runtime::contract::stream::DEFAULT_MAX_FRAME;
    use comline_runtime::transport::tokio::Framed;
    use futures_util::{SinkExt, StreamExt};

    use super::{RuntimeError, TransportCause, TransportOp};

    #[tokio::test]
    async fn frames_cross_any_stream() {
        let (ours, theirs) = tokio::io::duplex(16);
        let (mut ours, mut theirs) = (Framed::over(ours), Framed::over(theirs));
        assert_eq!(ours.max_frame(), DEFAULT_MAX_FRAME);

        // More than the stream holds, so neither end can go first alone.
        let frame = vec![7; 1000];
        let (sent, got) = tokio::join!(ours.send(frame.clone()), theirs.next());
        sent.unwrap();
        assert_eq!(got.unwrap().unwrap(), frame);
    }

    #[tokio::test]
    async fn a_frame_over_the_limit_closes_it() {
        let (ours, theirs) = tokio::io::duplex(64);
        let mut ours = Framed::over(ours);
        let mut theirs = Framed::over(theirs).with_max_frame(8).unwrap();

        assert_eq!(
            theirs.send(vec![0; 9]).await,
            Err(RuntimeError::FrameTooLarge)
        );
        ours.send(vec![0; 9]).await.unwrap();
        assert_eq!(
            theirs.next().await.unwrap(),
            Err(RuntimeError::FrameTooLarge)
        );
        assert_eq!(
            theirs.next().await.unwrap(),
            Err(RuntimeError::Transport {
                cause: TransportCause::Shut,
                op: TransportOp::Recv,
            })
        );
    }

    /// One end blocking and the other tokio, so the two frame alike.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_unix_socket_shakes_hands_with_the_blocking_end() {
        use comline_runtime::connection::{AsyncConnection, Connection};
        use comline_runtime::format::Packed;

        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        ours.set_nonblocking(true).unwrap();
        let blocking = std::thread::spawn(move || {
            let framed = comline_runtime::transport::Framed::over(theirs);
            Connection::accept(framed, Packed, 7).map(drop)
        });

        let ours = tokio::net::UnixStream::from_std(ours).unwrap();
        let conn = AsyncConnection::connect(Framed::over(ours), Packed, 7).await;
        assert!(conn.is_ok());
        assert_eq!(blocking.join().unwrap(), Ok(()));
    }
}
