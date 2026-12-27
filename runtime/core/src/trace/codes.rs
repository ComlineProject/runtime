//! The format's codes. They're the format's own, not these enums' order: a
//! code never changes, whatever happens to the enum.

use crate::bounds::Measure;
use crate::contract::{
    HandshakeCause, OutcomeKind, RuntimeError, SerializationCause, TransportCause, TransportOp,
    UnavailableCause,
};
use crate::observe::Recovery;

/// `error` as its 4 bytes: a code, `a` and `b`.
pub(super) fn error(error: RuntimeError) -> u32 {
    let (code, a, b) = match error {
        RuntimeError::Transport { cause, op } => (1, transport_cause(cause), transport_op(op)),
        RuntimeError::Encode { cause } => (2, value_cause(cause), 0),
        RuntimeError::Decode { cause } => (3, value_cause(cause), 0),
        RuntimeError::Envelope => (4, 0, 0),
        RuntimeError::Timeout => (5, 0, 0),
        RuntimeError::UnknownCall => (6, 0, 0),
        RuntimeError::Remote { id } => (7, 0, id),
        RuntimeError::Provider => (8, 0, 0),
        RuntimeError::Handshake { cause } => (9, handshake_cause(cause), 0),
        RuntimeError::FrameTooLarge => (10, 0, 0),
        RuntimeError::Busy => (11, 0, 0),
        RuntimeError::BufferTooSmall => (12, 0, 0),
        RuntimeError::BoundExceeded { measure } => (13, self::measure(measure), 0),
        RuntimeError::Refused { reason, side } => (14, reason.code(), u16::from(side.code())),
        RuntimeError::Unavailable { cause } => match cause {
            UnavailableCause::PeerLacks => (15, 1, 0),
            UnavailableCause::NotListed => (15, 2, 0),
            UnavailableCause::Refused(reason) => (15, 3, u16::from(reason.code())),
        },
        RuntimeError::PeerRefused => (16, 0, 0),
    };

    u32::from_le_bytes([code, a, b.to_le_bytes()[0], b.to_le_bytes()[1]])
}

fn transport_cause(cause: TransportCause) -> u8 {
    match cause {
        TransportCause::Closed => 1,
        TransportCause::Shut => 2,
        TransportCause::Refused => 3,
        TransportCause::Reset => 4,
        TransportCause::Io => 5,
    }
}

fn transport_op(op: TransportOp) -> u16 {
    match op {
        TransportOp::Connect => 1,
        TransportOp::Send => 2,
        TransportOp::Recv => 3,
    }
}

fn value_cause(cause: SerializationCause) -> u8 {
    match cause {
        SerializationCause::Truncated => 1,
        SerializationCause::Malformed => 2,
        SerializationCause::Type => 3,
        SerializationCause::Missing => 4,
        SerializationCause::Unknown => 5,
        SerializationCause::Utf8 => 6,
        SerializationCause::TrailingBytes => 7,
        SerializationCause::Unsupported => 8,
        SerializationCause::Other => 9,
    }
}

fn handshake_cause(cause: HandshakeCause) -> u8 {
    match cause {
        HandshakeCause::Schema => 1,
        HandshakeCause::WireFormat => 2,
        HandshakeCause::Envelope => 3,
        HandshakeCause::Mismatch => 4,
        HandshakeCause::Malformed => 5,
        HandshakeCause::Parameters => 6,
        HandshakeCause::Other => 7,
    }
}

fn measure(measure: Measure) -> u8 {
    match measure {
        Measure::Chars => 1,
        Measure::Items => 2,
        Measure::Depth => 3,
    }
}

/// `outcome`'s code, and the ordinal of a schema error.
pub(super) fn outcome(outcome: OutcomeKind) -> (u8, u16) {
    match outcome {
        OutcomeKind::None => (0, 0),
        OutcomeKind::Ok => (1, 0),
        OutcomeKind::Err(id) => (2, id),
        OutcomeKind::Fault => (3, 0),
    }
}

/// `recovery`'s code, with the error and the length it comes with, zero where it
/// has none.
pub(super) fn recovery(recovery: Recovery) -> (u8, u32, usize) {
    match recovery {
        Recovery::ParamsRefused(cause) => (1, error(cause), 0),
        Recovery::HandlerFailed(cause) => (2, error(cause), 0),
        Recovery::HandlerPanicked => (3, 0, 0),
        Recovery::UnknownCall => (4, 0, 0),
        Recovery::ReplyTooLarge { len } => (5, 0, len),
        Recovery::NestedTooDeep => (6, 0, 0),
        Recovery::TooManyUnanswered => (7, 0, 0),
    }
}
