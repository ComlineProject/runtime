use std::io::{self, IoSlice, Read, Write};
use std::net::{Shutdown, TcpStream};

use super::Duration;

/// A blocking byte stream that [`Framed`](super::Framed) can carry frames over:
/// a `TcpStream`, a `UnixStream`, or your own, such as a TLS stream.
///
/// Every method that could lose something quietly has no default, so a stream
/// without timeouts says so, with [`NoTimeouts`].
pub trait ByteStream: Read + Write {
    /// Let each `read` from here on wait at most `timeout`, or with `None` as
    /// long as it takes. `timeout` is never zero. A read that runs out of time
    /// fails with [`WouldBlock`](io::ErrorKind::WouldBlock) or
    /// [`TimedOut`](io::ErrorKind::TimedOut), and has taken nothing.
    ///
    /// It has to cover all that a `read` waits for. One that can also write to
    /// the socket underneath, as TLS can, sets both of the socket's timeouts.
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()>;

    /// Let each `write` and `flush` from here on wait at most `timeout`, or
    /// with `None` as long as it takes. `timeout` is never zero. One that runs
    /// out of time fails with [`WouldBlock`](io::ErrorKind::WouldBlock), or on
    /// Windows [`TimedOut`](io::ErrorKind::TimedOut).
    ///
    /// It has to cover all that they wait for, as for
    /// [`set_read_timeout`](Self::set_read_timeout).
    fn set_write_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()>;

    /// End the stream both ways, so that the peer sees it end even while this
    /// value is kept. Called once the stream is out of step, and nothing is
    /// read or written after it.
    fn shut_down(&mut self);

    /// Whether `write_vectored` hands all its buffers over in one write. When
    /// it doesn't, a small frame is copied behind its length first, so that the
    /// two still go out together.
    ///
    /// The default is `false`, which is always right and costs that copy.
    fn gathers_writes(&self) -> bool {
        false
    }
}

impl ByteStream for TcpStream {
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_read_timeout(self, timeout)
    }

    fn set_write_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_write_timeout(self, timeout)
    }

    fn shut_down(&mut self) {
        let _ = self.shutdown(Shutdown::Both);
    }

    fn gathers_writes(&self) -> bool {
        true
    }
}

/// Frames as bytes only: it doesn't pass file descriptors.
#[cfg(unix)]
impl ByteStream for std::os::unix::net::UnixStream {
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        unless_ended(Self::set_read_timeout(self, timeout))
    }

    fn set_write_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        unless_ended(Self::set_write_timeout(self, timeout))
    }

    fn shut_down(&mut self) {
        let _ = self.shutdown(Shutdown::Both);
    }

    fn gathers_writes(&self) -> bool {
        true
    }
}

/// Apple's systems refuse a timeout (`EINVAL`) on a Unix socket whose peer has
/// closed, even with its last frames still to be read. Nothing waits on such a
/// socket, so it needs no timeout.
#[cfg(unix)]
fn unless_ended(set: io::Result<()>) -> io::Result<()> {
    const EINVAL: i32 = 22;
    match set {
        Err(e) if cfg!(target_vendor = "apple") && e.raw_os_error() == Some(EINVAL) => Ok(()),
        set => set,
    }
}

/// Any `Read + Write` as a [`ByteStream`] that has no timeouts, such as a child
/// process's pipes joined into one type.
///
/// **Nothing can interrupt a read or a write on it.** A receive waits until a
/// frame comes, whatever timeout it's given, and so does a handshake: a peer
/// that never answers one blocks the connect forever. A send only looks at the
/// time between its writes.
///
/// It can't end the stream either. Once the stream is out of step, the peer sees
/// it end when this is dropped.
pub struct NoTimeouts<S>(pub S);

impl<S: Read> Read for NoTimeouts<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl<S: Write> Write for NoTimeouts<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn write_vectored(&mut self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        self.0.write_vectored(bufs)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl<S: Read + Write> ByteStream for NoTimeouts<S> {
    fn set_read_timeout(&mut self, _: Option<Duration>) -> io::Result<()> {
        Ok(())
    }

    fn set_write_timeout(&mut self, _: Option<Duration>) -> io::Result<()> {
        Ok(())
    }

    fn shut_down(&mut self) {}
}
