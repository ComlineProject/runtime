//! The byte-frame transport. Message-oriented — `send` / `recv` move whole
//! request / response frames (see [`wire`](crate::wire)). Sync, to pair with
//! the sync [`Dispatch`](crate::contract::Dispatch) and [`Server`](crate::serve::Server).
//!
//! A datagram medium (`InMemory`, and later UDP) carries one frame per message
//! natively. A byte stream has no message boundaries, so [`Framed`] adds a
//! `u32` length prefix per frame: over TCP ([`Tcp`]), or any other
//! [`ByteStream`], such as a Unix socket.
//!
//! **Each frame at most once.** A connection takes every request it
//! receives as a new call, and doesn't check its request id against those
//! it has seen. A transport over a medium that duplicates frames (UDP), or
//! retransmits them, deduplicates below this trait. Losing a frame is
//! allowed: the call it carried times out.
//!
//! **Frame limits.** A transport owns the limit on a frame's size
//! ([`Transport::max_frame`]): by default
//! [`DEFAULT_MAX_FRAME`] (16 MiB, or 32,767 bytes where `usize` is 16 bits),
//! the same in every Comline runtime, and configurable on each transport here (`with_max_frame`) up to what its
//! envelope can express.
//! - Sending a frame over it is [`RuntimeError::FrameTooLarge`], with nothing
//!   written: the transport keeps working.
//! - Receiving one is [`RuntimeError::FrameTooLarge`] too, refused before
//!   anything is allocated for it. A byte stream is out of step past it, so
//!   the transport closes, and later calls return [`RuntimeError::Transport`]
//!   with [`TransportCause::Shut`](crate::contract::TransportCause::Shut).
//!
//! **Handshake deadline.** A transport also says how long a connection's
//! handshake may take on it ([`Transport::handshake_timeout`]): by default
//! no limit, and on [`Framed`]
//! [`DEFAULT_HANDSHAKE_TIMEOUT`](crate::handshake::DEFAULT_HANDSHAKE_TIMEOUT)
//! (`with_handshake_timeout` sets another, or none). The whole handshake
//! shares it, however many frames it waits for; a peer that answers too
//! late, or never (one running no handshake, or no Comline at all), is
//! [`RuntimeError::Timeout`].

use core::time::Duration;

use alloc::vec::Vec;

use crate::contract::stream::DEFAULT_MAX_FRAME;
use crate::contract::RuntimeError;

/// A duplex frame channel. One end's `send` is the other end's `recv`.
///
/// It delivers each frame at most once: a frame received twice runs its
/// request twice (see the [module docs](crate::transport)).
pub trait Transport {
    /// Send one frame.
    fn send(&mut self, frame: &[u8]) -> Result<(), RuntimeError>;

    /// Send one frame, taking at most `timeout`: past it,
    /// [`RuntimeError::Timeout`]. A peer that doesn't read makes a send wait
    /// once the medium's buffers are full.
    ///
    /// A frame that was sent in part can't be taken back, and a byte stream
    /// is out of step past it. So the transport then closes, also when the
    /// system doesn't say whether any of it was sent, and later calls
    /// return [`RuntimeError::Transport`] with
    /// [`TransportCause::Shut`](crate::contract::TransportCause::Shut). With
    /// nothing sent, it keeps working.
    ///
    /// The default ignores `timeout` and is [`send`](Self::send), as fits a
    /// transport whose sends never wait, or one with no clock.
    fn send_timeout(&mut self, frame: &[u8], timeout: Duration) -> Result<(), RuntimeError> {
        let _ = timeout;
        self.send(frame)
    }

    /// Receive the next frame into `buf` (the caller clears and reuses it).
    /// [`RuntimeError::closed`] once the peer is gone: what a serve loop
    /// stops on ([`RuntimeError::is_closed`]). Another
    /// [`Transport`](RuntimeError::Transport) cause is a failure.
    fn recv(&mut self, buf: &mut Vec<u8>) -> Result<(), RuntimeError>;

    /// Receive the next frame, waiting at most `timeout` in all across
    /// every read the frame takes. `Ok(true)` — a frame was read into `buf`;
    /// `Ok(false)` — the timeout elapsed first. Custom transports must bound
    /// the whole frame read rather than restarting `timeout` on each byte.
    /// A timeout part-way through a frame keeps what was read, so the next
    /// receive resumes it: the stream stays in step, and the connection
    /// survives a timed-out call. A zero `timeout` takes a frame that has
    /// arrived already; it isn't an error.
    ///
    /// The default **blocks**, ignoring `timeout` — a transport with no clock
    /// still works, it just can't honour a per-call deadline. `std` transports
    /// override this. [`Client::call_with_timeout`](crate::client::Client::call_with_timeout)
    /// is the caller.
    fn recv_timeout(&mut self, buf: &mut Vec<u8>, timeout: Duration) -> Result<bool, RuntimeError> {
        let _ = timeout;
        self.recv(buf)?;
        Ok(true)
    }

    /// The largest frame, in bytes, this transport sends or receives. A
    /// connection checks an outgoing frame against it before spending a
    /// request id, so one oversized call fails alone, and answers a reply
    /// over it with a fault.
    ///
    /// The default is [`DEFAULT_MAX_FRAME`]; a transport that enforces
    /// another limit returns it.
    fn max_frame(&self) -> usize {
        DEFAULT_MAX_FRAME
    }

    /// How long a connection's handshake over this transport may take in
    /// all, or `None` to wait as long as it takes. Past it the handshake
    /// is [`RuntimeError::Timeout`].
    ///
    /// The default is `None`: a transport needs a clock to honour one
    /// (its [`recv_timeout`](Self::recv_timeout)), and the deadline needs
    /// `std`'s to count down.
    fn handshake_timeout(&self) -> Option<Duration> {
        None
    }

    /// The operating system's error number behind this transport's last
    /// failure, if that one had any: a peer that closed cleanly leaves
    /// `None`. A driver reads it right after a failure, for
    /// an [`Observer`](crate::observe::Observer): it's the observation's
    /// detail, not a way to ask why a connection ended.
    ///
    /// The default is `None`.
    fn os_error(&self) -> Option<i32> {
        None
    }
}

#[cfg(feature = "async")]
mod asynchronous;
#[cfg(feature = "std")]
mod byte_stream;
#[cfg(feature = "std")]
mod framed;
#[cfg(feature = "std")]
mod in_memory;
#[cfg(feature = "std")]
mod tcp;
mod time_limit;
/// Tokio's byte streams, TCP among them, as an [`AsyncTransport`], and its clock as a [`Timer`](crate::connection::Timer).
#[cfg(feature = "tokio")]
pub mod tokio;

#[cfg(feature = "async")]
pub use asynchronous::{async_duplex, AsyncInMemory, AsyncTransport};
#[cfg(feature = "std")]
pub use byte_stream::{ByteStream, NoTimeouts};
#[cfg(feature = "std")]
pub use framed::Framed;
#[cfg(feature = "std")]
pub use in_memory::{duplex, InMemory};
#[cfg(feature = "std")]
pub use tcp::Tcp;
pub(crate) use time_limit::TimeLimit;
