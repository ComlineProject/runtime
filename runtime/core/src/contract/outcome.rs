use crate::contract::{BufMut, OutcomeKind};

/// A response frame body: the success payload, a raised schema error keyed by
/// its **schema-global ordinal**, or a [`Fault`] — the provider failed in a way
/// the schema does not describe. `Ok` and `Err` borrow the receive buffer — the
/// client decodes `Ok` as `R` or looks `id` up in its generated table.
///
/// Wire layout: `[tag] payload` for `Ok`, `[tag] id_le:u16 body` for `Err`,
/// a bare `[tag]` for `Fault`.
///
/// This is the envelope-neutral shape. A [`Envelope`] is free to render the three
/// cases however its wire does — `Call1Envelope` writes the tag byte,
/// `JsonRpcEnvelope` writes a JSON-RPC `error` object — but every envelope has to
/// carry all three.
///
/// [`Fault`]: crate::contract::Fault
/// [`Envelope`]: crate::contract::Envelope
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome<'a> {
    Ok(&'a [u8]),
    Err {
        id: u16,
        body: &'a [u8],
    },
    /// The provider failed outside the schema — see [`Fault::Internal`]. No
    /// body: the detail stays on the provider's side, where it can be logged.
    ///
    /// [`Fault::Internal`]: crate::contract::Fault::Internal
    Fault,
}

const TAG_OK: u8 = 0;
const TAG_ERR: u8 = 1;
const TAG_FAULT: u8 = 2;

impl<'a> Outcome<'a> {
    /// Which outcome this is, without its body.
    pub fn kind(&self) -> OutcomeKind {
        match *self {
            Outcome::Ok(_) => OutcomeKind::Ok,
            Outcome::Err { id, .. } => OutcomeKind::Err(id),
            Outcome::Fault => OutcomeKind::Fault,
        }
    }

    /// Parse a response frame. `None` if the tag is unknown or the frame is
    /// truncated.
    pub fn decode(frame: &'a [u8]) -> Option<Self> {
        match frame.split_first()? {
            (&TAG_OK, payload) => Some(Outcome::Ok(payload)),
            (&TAG_ERR, rest) => {
                let (id, body) = rest.split_at_checked(2)?;
                Some(Outcome::Err {
                    id: u16::from_le_bytes([id[0], id[1]]),
                    body,
                })
            }
            (&TAG_FAULT, _) => Some(Outcome::Fault),
            _ => None,
        }
    }

    /// Write an `Ok(payload)` frame.
    pub fn encode_ok(payload: &[u8], out: &mut dyn BufMut) {
        out.put_u8(TAG_OK);
        out.put_slice(payload);
    }

    /// Write an `Err { id, body }` frame.
    pub fn encode_err(id: u16, body: &[u8], out: &mut dyn BufMut) {
        out.put_u8(TAG_ERR);
        out.put_u16_le(id);
        out.put_slice(body);
    }

    /// Write a `Fault` frame — the tag alone.
    pub fn encode_fault(out: &mut dyn BufMut) {
        out.put_u8(TAG_FAULT);
    }

    /// Write this outcome, whichever case it is.
    pub fn encode(&self, out: &mut dyn BufMut) {
        match self {
            Outcome::Ok(payload) => Self::encode_ok(payload, out),
            Outcome::Err { id, body } => Self::encode_err(*id, body, out),
            Outcome::Fault => Self::encode_fault(out),
        }
    }
}

#[cfg(all(test, feature = "alloc"))]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn ok_round_trips() {
        let mut frame = Vec::new();
        Outcome::encode_ok(b"payload", &mut frame);
        assert_eq!(Outcome::decode(&frame), Some(Outcome::Ok(b"payload")));
    }

    #[test]
    fn err_round_trips() {
        let mut frame = Vec::new();
        Outcome::encode_err(0x0102, b"fields", &mut frame);
        assert_eq!(
            Outcome::decode(&frame),
            Some(Outcome::Err {
                id: 0x0102,
                body: b"fields",
            }),
        );
    }

    #[test]
    fn fault_round_trips() {
        let mut frame = Vec::new();
        Outcome::encode_fault(&mut frame);
        assert_eq!(frame, [TAG_FAULT]);
        assert_eq!(Outcome::decode(&frame), Some(Outcome::Fault));
    }

    #[test]
    fn rejects_empty_unknown_tag_and_truncated_err() {
        assert_eq!(Outcome::decode(&[]), None);
        assert_eq!(Outcome::decode(&[9]), None); // unknown tag
        assert_eq!(Outcome::decode(&[TAG_ERR, 0]), None); // id truncated
    }
}
