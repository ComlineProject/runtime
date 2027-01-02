use std::net::{TcpStream, ToSocketAddrs};

use super::{Duration, Framed};
use crate::contract::{RuntimeError, TransportCause, TransportOp};

/// A [`Transport`](super::Transport) over TCP: [`Framed`] over a `TcpStream`.
///
/// It sets `TCP_NODELAY` on the stream, so a small frame goes out at once
/// instead of waiting on the peer's acknowledgement of the last one;
/// `stream().set_nodelay(false)` turns it back off. Each frame, prefix
/// and all, is one write either way.
pub type Tcp = Framed<TcpStream>;

impl Framed<TcpStream> {
    /// Wrap an established stream (e.g. from `TcpListener::accept`), and
    /// set `TCP_NODELAY` on it.
    pub fn new(stream: TcpStream) -> Self {
        // Best-effort: a socket refusing it still works, only slower.
        let _ = stream.set_nodelay(true);
        Self::over(stream)
    }

    /// Connect to `addr`. How long an unanswered connect waits is the
    /// operating system's to say; [`connect_timeout`](Self::connect_timeout)
    /// says it instead.
    pub fn connect(addr: impl ToSocketAddrs) -> Result<Self, RuntimeError> {
        TcpStream::connect(addr)
            .map(Self::new)
            .map_err(|e| RuntimeError::io(TransportOp::Connect, &e))
    }

    /// Connect to `addr`, giving each address it resolves to at most
    /// `timeout` to answer, and taking the first that does. When none
    /// does, the error is the last address's.
    pub fn connect_timeout(
        addr: impl ToSocketAddrs,
        timeout: Duration,
    ) -> Result<Self, RuntimeError> {
        // An address that doesn't resolve, or resolves to nothing.
        let mut error = RuntimeError::Transport {
            cause: TransportCause::Refused,
            op: TransportOp::Connect,
        };
        let addrs = addr.to_socket_addrs().map_err(|_| error)?;
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, timeout) {
                Ok(stream) => return Ok(Self::new(stream)),
                Err(e) => error = RuntimeError::io(TransportOp::Connect, &e),
            }
        }
        Err(error)
    }
}
