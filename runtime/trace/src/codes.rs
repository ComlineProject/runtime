//! The format's codes, the other way round from `comline_runtime::trace`'s.

use comline_runtime::bounds::Measure;
use comline_runtime::contract::{
    HandshakeCause, OutcomeKind, Reason, RuntimeError, SerializationCause, Side, TransportCause,
    TransportOp, UnavailableCause,
};
use comline_runtime::observe::Recovery;

/// Why something failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Known(RuntimeError),

    /// One a newer runtime has: its code, then what comes with it.
    Unknown([u8; 4]),
}

pub(crate) fn error(bytes: [u8; 4]) -> Error {
    known(bytes).map_or(Error::Unknown(bytes), Error::Known)
}

fn known([code, a, b, c]: [u8; 4]) -> Option<RuntimeError> {
    let wide = u16::from_le_bytes([b, c]);
    Some(match code {
        1 => RuntimeError::Transport {
            cause: transport_cause(a)?,
            op: match wide {
                1 => TransportOp::Connect,
                2 => TransportOp::Send,
                3 => TransportOp::Recv,
                _ => return None,
            },
        },
        2 => RuntimeError::Encode {
            cause: value_cause(a)?,
        },
        3 => RuntimeError::Decode {
            cause: value_cause(a)?,
        },
        4 => RuntimeError::Envelope,
        5 => RuntimeError::Timeout,
        6 => RuntimeError::UnknownCall,
        7 => RuntimeError::Remote { id: wide },
        8 => RuntimeError::Provider,
        9 => RuntimeError::Handshake {
            cause: handshake_cause(a)?,
        },
        10 => RuntimeError::FrameTooLarge,
        11 => RuntimeError::Busy,
        12 => RuntimeError::BufferTooSmall,
        13 => RuntimeError::BoundExceeded {
            measure: match a {
                1 => Measure::Chars,
                2 => Measure::Items,
                3 => Measure::Depth,
                _ => return None,
            },
        },
        14 => RuntimeError::Refused {
            reason: Reason::from_code(a)?,
            side: Side::from_code(b)?,
        },
        15 => RuntimeError::Unavailable {
            cause: match a {
                1 => UnavailableCause::PeerLacks,
                2 => UnavailableCause::NotListed,
                3 => UnavailableCause::Refused(Reason::from_code(b)?),
                _ => return None,
            },
        },
        16 => RuntimeError::PeerRefused,
        _ => return None,
    })
}

fn transport_cause(code: u8) -> Option<TransportCause> {
    Some(match code {
        1 => TransportCause::Closed,
        2 => TransportCause::Shut,
        3 => TransportCause::Refused,
        4 => TransportCause::Reset,
        5 => TransportCause::Io,
        _ => return None,
    })
}

fn value_cause(code: u8) -> Option<SerializationCause> {
    Some(match code {
        1 => SerializationCause::Truncated,
        2 => SerializationCause::Malformed,
        3 => SerializationCause::Type,
        4 => SerializationCause::Missing,
        5 => SerializationCause::Unknown,
        6 => SerializationCause::Utf8,
        7 => SerializationCause::TrailingBytes,
        8 => SerializationCause::Unsupported,
        9 => SerializationCause::Other,
        _ => return None,
    })
}

fn handshake_cause(code: u8) -> Option<HandshakeCause> {
    Some(match code {
        1 => HandshakeCause::Schema,
        2 => HandshakeCause::WireFormat,
        3 => HandshakeCause::Envelope,
        4 => HandshakeCause::Mismatch,
        5 => HandshakeCause::Malformed,
        6 => HandshakeCause::Parameters,
        7 => HandshakeCause::Other,
        _ => return None,
    })
}

pub(crate) fn outcome(detail: u8, code: u16) -> Option<OutcomeKind> {
    Some(match detail {
        0 => OutcomeKind::None,
        1 => OutcomeKind::Ok,
        2 => OutcomeKind::Err(code),
        3 => OutcomeKind::Fault,
        _ => return None,
    })
}

/// `None` for a recovery a newer runtime has, or one over an error it has.
pub(crate) fn recovery(detail: u8, cause: [u8; 4], len: u32) -> Option<Recovery> {
    Some(match detail {
        1 => Recovery::ParamsRefused(known(cause)?),
        2 => Recovery::HandlerFailed(known(cause)?),
        3 => Recovery::HandlerPanicked,
        4 => Recovery::UnknownCall,
        5 => Recovery::ReplyTooLarge { len: len as usize },
        6 => Recovery::NestedTooDeep,
        7 => Recovery::TooManyUnanswered,
        _ => return None,
    })
}
