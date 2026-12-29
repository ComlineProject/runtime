use core::fmt;

use crate::contract::Reason;


/// Infrastructure failure on a call — everything that is *not* a
/// schema-declared error. Schema errors travel in the [`Outcome`] and are
/// reconstructed by generated code; a mismatch, a dead transport, or an
/// ordinal this side does not know lands here.
///
/// Deliberately lifetime-free and `'static`: it can be stored and logged
/// without borrowing the receive buffer.
///
/// [`Outcome`]: crate::contract::Outcome
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RuntimeError {
    /// The transport failed: `cause` says how, `op` what it was doing.
    /// [`is_closed`](Self::is_closed) tells an ended connection from a
    /// failed one.
    ///
    /// The cause is a code, not the I/O error: an errno and its message
    /// don't fit the 4 bytes this type keeps to (runtime#168).
    Transport {
        cause: TransportCause,
        op: TransportOp,
    },

    /// A value this side sent couldn't be encoded against its type, for
    /// `cause`: nothing was written.
    ///
    /// A code, not the format's message: the message doesn't fit the 4
    /// bytes this type keeps to (runtime#169).
    Encode { cause: SerializationCause },

    /// A payload this side received couldn't be decoded against its type,
    /// for `cause`.
    ///
    /// A code, not the format's message: the message, and where in the
    /// frame it failed, don't fit the 4 bytes this type keeps to
    /// (runtime#169). The cause is one byte, not two with the direction:
    /// a third byte crowded the registers a decoded value comes back in,
    /// and slowed `comline.packed@1` decoding by up to 17%.
    Decode { cause: SerializationCause },
    
    /// The call frame was malformed.
    Envelope,
    
    /// No response arrived within the call's window, or the peer didn't
    /// answer the handshake within its deadline.
    Timeout,
    
    /// The peer addressed a call this side does not have (`Kind` out of range).
    UnknownCall,
    
    /// The peer raised a schema error beyond what this side's generated code
    /// knows — a newer schema. `id` is the schema-global error ordinal; the
    /// still-encoded body is not retained.
    Remote { id: u16 },
    
    /// The peer's provider failed in a way its schema does not describe — it
    /// returned [`Fault::Internal`](crate::contract::Fault::Internal), or its
    /// dispatcher could not complete the call. No detail crosses the wire; it
    /// stays on the provider's side to be logged.
    Provider,
    
    /// The connection handshake refused the peer, for `cause`: under
    /// `comline.handshake@1`, the two disagreed on schema hash, wire format
    /// or envelope, or the peer's frame didn't parse. A custom handshake
    /// refuses with [`HandshakeCause::Other`]. Never raised when there is
    /// none (`none`, `Client::new_unverified` / `Server::serve_unverified`).
    ///
    /// The cause is this side's to know: nothing sends it to the peer,
    /// which holds both frames and can tell for itself (runtime#170).
    Handshake { cause: HandshakeCause },
    
    /// A frame larger than the limit: the transport's, by default
    /// [`DEFAULT_MAX_FRAME`](crate::contract::stream::DEFAULT_MAX_FRAME).
    ///
    /// - **On send** it is recoverable: nothing was written, and the
    ///   connection keeps working.
    /// - **On receive** the stream is out of sync past the oversized frame,
    ///   so the transport closes, and later calls return
    ///   [`Transport`](Self::Transport).
    ///
    /// A blocking `Client::call` sends and then receives, so this error
    /// alone doesn't say which side it came from. The next call returning
    /// [`Transport`](Self::Transport) is how a caller knows the connection
    /// closed.
    FrameTooLarge,
    
    /// The call wasn't made: this side already waits on as many calls as its
    /// [`State`](crate::connection::State) has room for, or an async
    /// connection has as much waiting to be sent as it may. Nothing was
    /// written and no request id was spent.
    ///
    /// As what ended an async connection: the peer sent more requests than may
    /// be unanswered, and couldn't be told.
    Busy,
    
    /// The frame didn't fit the fixed buffer it was written into
    /// ([`BufMut::overflowed`](crate::contract::BufMut::overflowed)). Nothing
    /// was committed; the caller can retry with more room.
    BufferTooSmall,
    
    /// A value over its type's bound (core#98): a string of more
    /// characters, an array of more items, or a type that contains itself
    /// nested deeper than its type allows. `measure` says which.
    ///
    /// The maximum itself is in the type, which the caller knows; the
    /// checks in [`bounds`](crate::bounds) return it too
    /// ([`BoundExceeded`](crate::bounds::BoundExceeded)). Leaving it out
    /// here keeps this error, and `comline.packed@1`'s inside it, a few bytes:
    /// carrying it slowed `comline.packed@1` decoding by up to 15%.
    ///
    /// - **On decode** it's malformed input, refused like any other, before
    ///   the value is allocated.
    /// - **On encode** nothing was written: the value isn't one its type
    ///   allows, and a conforming peer would refuse it.
    BoundExceeded { measure: crate::bounds::Measure },
    
    /// The `comline.handshake@2` handshake refused the connection: `side` refused it,
    /// for `reason`. Raised on both ends, the refusing side's own included.
    Refused {
        reason: crate::contract::Reason,
        side: crate::contract::Side,
    },
    
    /// The call wasn't made: the `comline.handshake@2` handshake found that the peer
    /// can't take it. Either the peer lacks the function (it's older, and
    /// `newer_consumer = degrade` let the connection through) or the
    /// protocol was refused on its own (`scope = protocol`). Nothing was
    /// written. `cause` says which of these it was.
    ///
    /// The caller knows which call it made, so the error doesn't repeat it:
    /// the protocol and function numbers would make this type 8 bytes, and
    /// the decode paths need it at 4.
    ///
    /// It is also what a connection's `provide` returns for a protocol the
    /// handshake didn't accept: one this end's Hello didn't list, or one
    /// that was refused. The same protocols whose calls fail locally.
    Unavailable { cause: UnavailableCause },
    
    /// The peer says it couldn't read a request of this side's, and not which:
    /// a JSON-RPC error with a `null` id, as the specification has for a
    /// request it can't parse. Nothing can say which call that fails, and a
    /// peer that can't read one frame usually can't read any, so it ends the
    /// connection as a malformed frame does.
    PeerRefused,
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RuntimeError::Transport { cause, op } => {
                write!(f, "transport failure on {}: {}", op.name(), cause.describe())
            }
            RuntimeError::Encode { cause } => write!(f, "encode failed: {}", cause.describe()),
            RuntimeError::Decode { cause } => write!(f, "decode failed: {}", cause.describe()),
            RuntimeError::Envelope => f.write_str("malformed call frame"),
            RuntimeError::Timeout => f.write_str("timed out"),
            RuntimeError::UnknownCall => f.write_str("unknown call"),
            RuntimeError::Remote { id } => write!(f, "unrecognised remote error (ordinal {id})"),
            RuntimeError::Provider => f.write_str("provider failure"),
            RuntimeError::Handshake { cause } => {
                write!(f, "connection handshake refused: {}", cause.describe())
            }
            RuntimeError::FrameTooLarge => f.write_str("frame larger than the limit"),
            RuntimeError::Busy => f.write_str("too many calls waiting"),
            RuntimeError::BufferTooSmall => f.write_str("frame larger than its buffer"),
            RuntimeError::Refused { reason, side } => {
                write!(f, "the {} refused the connection: {reason}", side.name())
            }
            RuntimeError::Unavailable { cause } => write!(f, "unavailable on this connection: {cause}"),
            RuntimeError::BoundExceeded { measure } => {
                write!(f, "more {} than its type allows", measure.noun())
            }
            RuntimeError::PeerRefused => f.write_str("the peer could not read a request"),
        }
    }
}

impl core::error::Error for RuntimeError {}

impl RuntimeError {
    /// The peer closed the connection ([`TransportCause::Closed`]).
    pub const fn closed(op: TransportOp) -> Self {
        RuntimeError::Transport {
            cause: TransportCause::Closed,
            op,
        }
    }

    /// This side had closed the connection ([`TransportCause::Shut`]).
    pub const fn shut(op: TransportOp) -> Self {
        RuntimeError::Transport {
            cause: TransportCause::Shut,
            op,
        }
    }

    /// A [`Transport`](Self::Transport) error from a failed `std::io` call,
    /// for a transport built on one.
    #[cfg(feature = "std")]
    pub fn io(op: TransportOp, error: &std::io::Error) -> Self {
        RuntimeError::Transport {
            cause: TransportCause::of(error),
            op,
        }
    }

    /// Whether the connection ended rather than failed: the peer closed it
    /// ([`TransportCause::Closed`]), or this side had already
    /// ([`TransportCause::Shut`]). A serve loop stops on it without an
    /// error; any other cause is one.
    pub fn is_closed(&self) -> bool {
        matches!(
            self,
            RuntimeError::Transport {
                cause: TransportCause::Closed | TransportCause::Shut,
                ..
            }
        )
    }
}

/// How a transport failed, in [`RuntimeError::Transport`]. The runtime's
/// own vocabulary rather than `std::io::ErrorKind`, so a `no_std`
/// transport can say it too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
#[non_exhaustive]
pub enum TransportCause {
    /// The peer closed the connection: end of stream, or its end of the
    /// channel dropped.
    Closed,
    /// This side closed the connection earlier, after a frame over the
    /// limit or a desync, or by closing it on purpose. The failure, if
    /// there was one, was reported then.
    Shut,
    /// The connection couldn't be made: refused, unreachable, or the
    /// address didn't resolve.
    Refused,
    /// The connection broke: reset, aborted, or a broken pipe.
    Reset,
    /// Any other I/O failure.
    Io,
}

impl TransportCause {
    /// The cause of a failed `std::io` call.
    #[cfg(feature = "std")]
    pub fn of(error: &std::io::Error) -> Self {
        use std::io::ErrorKind;
        match error.kind() {
            ErrorKind::UnexpectedEof => TransportCause::Closed,
            ErrorKind::ConnectionRefused
            | ErrorKind::AddrNotAvailable
            | ErrorKind::HostUnreachable
            | ErrorKind::NetworkUnreachable
            | ErrorKind::NetworkDown => TransportCause::Refused,
            ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::BrokenPipe => {
                TransportCause::Reset
            }
            _ => TransportCause::Io,
        }
    }

    fn describe(self) -> &'static str {
        match self {
            TransportCause::Closed => "the peer closed the connection",
            TransportCause::Shut => "this side had closed the connection",
            TransportCause::Refused => "the connection couldn't be made",
            TransportCause::Reset => "the connection was reset",
            TransportCause::Io => "I/O error",
        }
    }
}

/// Why a handshake refused the peer, in [`RuntimeError::Handshake`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
#[non_exhaustive]
pub enum HandshakeCause {
    /// The schema hashes differ: the two ends were generated from
    /// different schemas.
    Schema,
    /// The wire formats differ.
    WireFormat,
    /// The envelopes differ.
    Envelope,
    /// The frames disagree, not saying on what:
    /// [`HandshakeFrame::check_bytes`](crate::contract::HandshakeFrame::check_bytes)
    /// keeps its agreeing path short, and
    /// [`HandshakeFrame::mismatch`](crate::contract::HandshakeFrame::mismatch)
    /// says which field. The `comline.handshake@1` exchange asks it, so a
    /// connection's error names the field.
    Mismatch,
    /// The peer's handshake frame didn't parse.
    Malformed,
    /// A handshake parameter, or its value, this side doesn't know.
    Parameters,
    /// A custom handshake refused the peer.
    Other,
}

impl HandshakeCause {
    fn describe(self) -> &'static str {
        match self {
            HandshakeCause::Schema => "the schema hashes differ",
            HandshakeCause::WireFormat => "the wire formats differ",
            HandshakeCause::Envelope => "the envelopes differ",
            HandshakeCause::Mismatch => "the handshake frames disagree",
            HandshakeCause::Malformed => "the peer's handshake frame didn't parse",
            HandshakeCause::Parameters => "an unknown handshake parameter or value",
            HandshakeCause::Other => "the handshake refused the peer",
        }
    }
}

/// Why a payload didn't encode or decode, in [`RuntimeError::Encode`] and
/// [`RuntimeError::Decode`]. Each format maps its own errors onto these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
#[non_exhaustive]
pub enum SerializationCause {
    /// The input ended inside a value, or declared a length longer than
    /// what was left.
    Truncated,
    /// Bytes that aren't the format: a syntax error, a tag or marker it
    /// doesn't have, a number not in its form.
    Malformed,
    /// Well-formed, but not the type expected: another type, a value or
    /// length out of its range.
    Type,
    /// A struct without one of its fields.
    Missing,
    /// A variant or a field this side's type doesn't have, as from a newer
    /// schema.
    Unknown,
    /// A string that isn't UTF-8.
    Utf8,
    /// Bytes left over after the value.
    TrailingBytes,
    /// A value the format can't express, such as a map with keys JSON
    /// can't write.
    Unsupported,
    /// Anything else, such as a message from the type's own `Serialize` or
    /// `Deserialize`.
    Other,
}

impl SerializationCause {
    fn describe(self) -> &'static str {
        match self {
            SerializationCause::Truncated => "the input ended inside a value",
            SerializationCause::Malformed => "malformed input",
            SerializationCause::Type => "not the type expected",
            SerializationCause::Missing => "a field is missing",
            SerializationCause::Unknown => "an unknown variant or field",
            SerializationCause::Utf8 => "a string that isn't UTF-8",
            SerializationCause::TrailingBytes => "bytes left after the value",
            SerializationCause::Unsupported => "a value the format can't express",
            SerializationCause::Other => "the value refused itself",
        }
    }

    /// The cause a `serde` error message names, from the words `serde`
    /// itself, `serde_json` and `rmp-serde` start it with; `None` for any
    /// other message.
    pub(crate) fn of_message(message: &str) -> Option<Self> {
        const WORDS: [(&str, SerializationCause); 11] = [
            ("invalid type", SerializationCause::Type),
            ("invalid value", SerializationCause::Type),
            ("invalid length", SerializationCause::Type),
            ("missing field", SerializationCause::Missing),
            ("unknown variant", SerializationCause::Unknown),
            ("unknown field", SerializationCause::Unknown),
            ("duplicate field", SerializationCause::Malformed),
            ("trailing characters", SerializationCause::TrailingBytes),
            ("invalid unicode code point", SerializationCause::Utf8),
            ("key must be a string", SerializationCause::Unsupported),
            ("recursion limit exceeded", SerializationCause::Malformed),
        ];
        // A positional format names a variant by index, and `serde`'s
        // derive refuses one past the last as an invalid value.
        if message.starts_with("invalid value") && message.contains("expected variant index") {
            return Some(SerializationCause::Unknown);
        }
        WORDS
            .into_iter()
            .find(|(words, _)| message.starts_with(words))
            .map(|(_, cause)| cause)
    }
}

/// Why a call or a protocol is unavailable, in
/// [`RuntimeError::Unavailable`]: what the handshake agreed about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum UnavailableCause {
    /// The peer lacks the function as this end has it. It's older, and
    /// `newer_consumer = degrade` let the connection through. Or, as two builds
    /// between releases can, it has another function under that number, or
    /// numbers what was added to the function's calls differently.
    PeerLacks,
    /// This end's Hello didn't list the protocol, as an end listing a
    /// subset of its protocols leaves the others out.
    NotListed,
    /// The protocol was refused on its own (`scope = protocol`), for
    /// `reason`: by either end, or as one only this end has
    /// ([`Reason::UnknownProtocol`]).
    Refused(Reason),
}

impl fmt::Display for UnavailableCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UnavailableCause::PeerLacks => {
                f.write_str("the peer lacks the function as this end has it")
            }
            UnavailableCause::NotListed => f.write_str("this end's Hello didn't list the protocol"),
            UnavailableCause::Refused(reason) => write!(f, "the protocol was refused ({reason})"),
        }
    }
}

/// What a transport was doing when it failed, in
/// [`RuntimeError::Transport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum TransportOp {
    Connect,
    Send,
    Recv,
}

impl TransportOp {
    pub fn name(self) -> &'static str {
        match self {
            TransportOp::Connect => "connect",
            TransportOp::Send => "send",
            TransportOp::Recv => "receive",
        }
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind};
    use std::string::ToString;

    #[test]
    fn io_errors_map_to_causes() {
        let cause = |kind| TransportCause::of(&Error::from(kind));
        assert_eq!(cause(ErrorKind::UnexpectedEof), TransportCause::Closed);
        assert_eq!(cause(ErrorKind::ConnectionRefused), TransportCause::Refused);
        assert_eq!(cause(ErrorKind::ConnectionReset), TransportCause::Reset);
        assert_eq!(cause(ErrorKind::BrokenPipe), TransportCause::Reset);
        assert_eq!(cause(ErrorKind::PermissionDenied), TransportCause::Io);
    }

    #[test]
    fn only_an_ended_connection_is_closed() {
        assert!(RuntimeError::closed(TransportOp::Recv).is_closed());
        assert!(RuntimeError::shut(TransportOp::Send).is_closed());
        let reset = RuntimeError::io(TransportOp::Recv, &Error::from(ErrorKind::ConnectionReset));
        assert!(!reset.is_closed());
        assert!(!RuntimeError::Timeout.is_closed());
    }

    #[test]
    fn serde_messages_map_to_causes() {
        let cause = SerializationCause::of_message;
        assert_eq!(
            cause("missing field `name`"),
            Some(SerializationCause::Missing)
        );
        assert_eq!(
            cause("invalid type: string \"a\", expected u32 at line 1 column 3"),
            Some(SerializationCause::Type)
        );
        assert_eq!(
            cause("unknown variant `C`, expected `A` or `B`"),
            Some(SerializationCause::Unknown)
        );
        assert_eq!(
            cause("invalid value: integer `5`, expected variant index 0 <= i < 2"),
            Some(SerializationCause::Unknown)
        );
        assert_eq!(
            cause("trailing characters at line 1 column 5"),
            Some(SerializationCause::TrailingBytes)
        );
        assert_eq!(cause("the type's own words"), None);
    }

    /// `Refused`'s reason leaves room for the other causes, so this stays
    /// one byte and `RuntimeError` four.
    #[test]
    fn an_unavailable_cause_is_one_byte() {
        assert_eq!(core::mem::size_of::<UnavailableCause>(), 1);
        assert_eq!(core::mem::size_of::<RuntimeError>(), 4);
        assert_eq!(
            RuntimeError::Unavailable {
                cause: UnavailableCause::Refused(Reason::LineMismatch)
            }
            .to_string(),
            "unavailable on this connection: the protocol was refused (line_mismatch)",
        );
    }

    #[test]
    fn displays_which_way_and_why_a_payload_failed() {
        assert_eq!(
            RuntimeError::Decode {
                cause: SerializationCause::Missing
            }
            .to_string(),
            "decode failed: a field is missing",
        );
    }

    #[test]
    fn displays_the_op_and_the_cause() {
        assert_eq!(
            RuntimeError::closed(TransportOp::Recv).to_string(),
            "transport failure on receive: the peer closed the connection",
        );
    }
}
