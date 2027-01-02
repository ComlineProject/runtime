use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use ::tokio::io::{AsyncRead, AsyncWrite};
use ::tokio::net::{TcpStream, ToSocketAddrs};
use bytes::Bytes;
use futures_util::{Sink, Stream};
use tokio_util::codec::{Framed as Codec, LengthDelimitedCodec, LengthDelimitedCodecError};

use crate::connection::Timer;
use crate::contract::stream::{DEFAULT_MAX_FRAME, PREFIX_CEILING, PREFIX_LEN};
use crate::contract::{RuntimeError, TransportOp};

/// An [`AsyncTransport`](crate::transport::AsyncTransport) over any of tokio's
/// byte streams: [`Tcp`] is this over a `TcpStream`, and [`over`](Self::over) takes
/// any other, such as a `UnixStream`. It's framed as the blocking
/// [`Framed`](crate::transport::Framed) is (`[len: u32
/// LE][frame]`, [`contract::stream`](crate::contract::stream)), so the two
/// talk to each other.
///
/// Frames are held to the same limit, by default [`DEFAULT_MAX_FRAME`]
/// ([`with_max_frame`](Self::with_max_frame) sets another):
/// - a send over it is [`RuntimeError::FrameTooLarge`], and nothing is
///   queued or written;
/// - a received length prefix over it is
///   [`RuntimeError::FrameTooLarge`], before its body is read or
///   allocated. The stream is out of step past it, so every later
///   operation returns [`RuntimeError::Transport`] with
///   [`TransportCause::Shut`](crate::contract::TransportCause::Shut); the stream closes
///   when this is dropped.
pub struct Framed<S> {
    framed: Codec<S, LengthDelimitedCodec>,
    max_frame: usize,
    closed: bool,
}

/// An [`AsyncTransport`](crate::transport::AsyncTransport) over TCP: [`Framed`]
/// over a tokio `TcpStream`.
///
/// It sets `TCP_NODELAY` on the stream, as the blocking
/// [`Tcp`](crate::transport::Tcp) does; `stream().set_nodelay(false)` turns it
/// back off.
pub type Tcp = Framed<TcpStream>;

impl Framed<TcpStream> {
    /// Wrap an established stream (e.g. from `TcpListener::accept`), and
    /// set `TCP_NODELAY` on it.
    pub fn new(stream: TcpStream) -> Self {
        // Best-effort: a socket refusing it still works, only slower.
        let _ = stream.set_nodelay(true);
        Self::over(stream)
    }

    /// Connect to `addr`.
    pub async fn connect(addr: impl ToSocketAddrs) -> Result<Self, RuntimeError> {
        TcpStream::connect(addr)
            .await
            .map(Self::new)
            .map_err(|e| RuntimeError::io(TransportOp::Connect, &e))
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Framed<S> {
    /// Carry frames over `stream`. For TCP, [`Tcp::new`] sets `TCP_NODELAY` too.
    pub fn over(stream: S) -> Self {
        let codec = LengthDelimitedCodec::builder()
            .length_field_length(PREFIX_LEN)
            .little_endian()
            .max_frame_length(DEFAULT_MAX_FRAME)
            .new_codec();
        Self {
            framed: Codec::new(stream, codec),
            max_frame: DEFAULT_MAX_FRAME,
            closed: false,
        }
    }

    /// Hold frames to `max_frame` bytes instead of [`DEFAULT_MAX_FRAME`],
    /// lower or higher. A limit above what the `u32` prefix can declare
    /// ([`PREFIX_CEILING`]) is refused with
    /// [`RuntimeError::FrameTooLarge`].
    ///
    /// An [`AsyncConnection`](crate::connection::AsyncConnection) over it checks its
    /// own sends against
    /// [`set_max_frame`](crate::connection::AsyncConnection::set_max_frame); give it
    /// the same value.
    pub fn with_max_frame(mut self, max_frame: usize) -> Result<Self, RuntimeError> {
        if max_frame > PREFIX_CEILING {
            return Err(RuntimeError::FrameTooLarge);
        }
        self.framed.codec_mut().set_max_frame_length(max_frame);
        self.max_frame = max_frame;
        Ok(self)
    }

    /// The largest frame this transport sends or receives.
    pub fn max_frame(&self) -> usize {
        self.max_frame
    }

    /// The wrapped stream.
    pub fn stream(&self) -> &S {
        self.framed.get_ref()
    }

    fn open(&self, op: TransportOp) -> Result<(), RuntimeError> {
        if self.closed {
            Err(RuntimeError::shut(op))
        } else {
            Ok(())
        }
    }
}

/// The codec's own refusal of a frame over its limit, or another failure.
fn error_of(op: TransportOp, error: &io::Error) -> RuntimeError {
    match error.get_ref() {
        Some(inner) if inner.is::<LengthDelimitedCodecError>() => RuntimeError::FrameTooLarge,
        _ => RuntimeError::io(op, error),
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Stream for Framed<S> {
    type Item = Result<Vec<u8>, RuntimeError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.closed {
            return Poll::Ready(Some(Err(RuntimeError::shut(TransportOp::Recv))));
        }
        Pin::new(&mut self.framed).poll_next(cx).map(|frame| {
            frame.map(|frame| {
                frame.map(|bytes| bytes.to_vec()).map_err(|error| {
                    // Whatever went wrong, the stream can't be read on.
                    self.closed = true;
                    error_of(TransportOp::Recv, &error)
                })
            })
        })
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Sink<Vec<u8>> for Framed<S> {
    type Error = RuntimeError;

    fn poll_ready(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Result<(), RuntimeError>> {
        self.open(TransportOp::Send)?;
        Sink::<Bytes>::poll_ready(Pin::new(&mut self.framed), cx)
            .map_err(|e| error_of(TransportOp::Send, &e))
    }

    fn start_send(mut self: Pin<&mut Self>, frame: Vec<u8>) -> Result<(), RuntimeError> {
        self.open(TransportOp::Send)?;
        // Before the codec, which would refuse it too, but only once the
        // frame is in its write buffer's way.
        if frame.len() > self.max_frame {
            return Err(RuntimeError::FrameTooLarge);
        }
        Pin::new(&mut self.framed)
            .start_send(Bytes::from(frame))
            .map_err(|e| error_of(TransportOp::Send, &e))
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Result<(), RuntimeError>> {
        self.open(TransportOp::Send)?;
        Sink::<Bytes>::poll_flush(Pin::new(&mut self.framed), cx)
            .map_err(|e| error_of(TransportOp::Send, &e))
    }

    fn poll_close(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Result<(), RuntimeError>> {
        Sink::<Bytes>::poll_close(Pin::new(&mut self.framed), cx)
            .map_err(|e| error_of(TransportOp::Send, &e))
    }
}

/// Tokio's clock, for [`AsyncConnection::set_timer`](crate::connection::AsyncConnection::set_timer),
/// or before the handshake, which then has a deadline too, for
/// [`AsyncConnectionBuilder::timer`](crate::connection::AsyncConnectionBuilder::timer).
pub fn timer() -> Timer {
    Arc::new(|duration| Box::pin(::tokio::time::sleep(duration)))
}
