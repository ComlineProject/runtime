use core::fmt;

use crate::contract::{name_hash, BufMut, HandshakeCause, RuntimeError};


/// Every Comline handshake frame starts with these
pub(crate) const MAGIC: [u8; 2] = *b"CO";

const VERSION: u8 = 1;

/// `[MAGIC:2][VERSION:1][ir_hash:u64 LE][wire_format:u64 LE][envelope:u64 LE][capabilities:u32 LE]`
const LEN: usize = size_of_val(&MAGIC) + size_of_val(&VERSION) + 8 + 8 + 8 + 4;

/// The frame of the `comline.handshake@1` handshake ([`HANDSHAKE_1`](crate::contract::HANDSHAKE_1)): what each
/// end declares when a connection opens — the schema fingerprint the generated
/// code was built from, the serialization + envelope it speaks, and its
/// transport capability bits.
///
/// `handshake::Handshake1` exchanges these and refuses on a mismatch —
/// catching "one end MessagePack, one end JSON" or two ends built from
/// different schema versions. Other handshakes (`none`, a custom one) send
/// something else, or nothing.
///
/// Lifetime-free and `Copy`: the format / envelope are carried as
/// [`name_hash`]es of their names, not the strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandshakeFrame {
    /// Fingerprint of the frozen IR the two ends generated from. A generator
    /// emits this as a constant.
    pub ir_hash: u64,

    /// [`name_hash`] of the [`WireFormat::name`](crate::contract::WireFormat::name).
    pub wire_format: u64,
    
    /// [`name_hash`] of the envelope name ([`ENVELOPE_CALL1`](crate::contract::ENVELOPE_CALL1), …).
    pub envelope: u64,
    
    /// Transport capability bits (reliable / ordered / duplex / …). Advisory:
    /// a difference here is not a mismatch.
    pub capabilities: u32,
}

impl HandshakeFrame {
    /// Build one from the format / envelope **names** (hashed in).
    pub fn new(ir_hash: u64, wire_format: &str, envelope: &str, capabilities: u32) -> Self {
        Self {
            ir_hash,
            wire_format: name_hash(wire_format),
            envelope: name_hash(envelope),
            capabilities,
        }
    }

    /// Write the fixed-size handshake frame.
    pub fn encode(&self, out: &mut dyn BufMut) {
        out.put_slice(&MAGIC);
        out.put_u8(VERSION);
        out.put_u64_le(self.ir_hash);
        out.put_u64_le(self.wire_format);
        out.put_u64_le(self.envelope);
        out.put_u32_le(self.capabilities);
    }

    /// Parse one. `None` if it is truncated, or the magic / version is wrong
    /// (a peer that never sent a handshake, or a different protocol).
    pub fn decode(frame: &[u8]) -> Option<Self> {
        let frame: [u8; LEN] = frame.get(..LEN)?.try_into().ok()?;
        
        if frame[0] != MAGIC[0] || frame[1] != MAGIC[1] || frame[2] != VERSION {
            return None;
        }

        Some(Self {
            ir_hash: u64::from_le_bytes(frame[3..11].try_into().unwrap()),
            wire_format: u64::from_le_bytes(frame[11..19].try_into().unwrap()),
            envelope: u64::from_le_bytes(frame[19..27].try_into().unwrap()),
            capabilities: u32::from_le_bytes(frame[27..31].try_into().unwrap()),
        })
    }

    /// Check a peer's declaration against ours: [`HandshakeMismatch`] if
    /// `ir_hash`, `wire_format`, or `envelope` disagree; capability bits are
    /// allowed to differ. [`mismatch`](Self::mismatch) says which field.
    ///
    /// The error carries nothing so the result stays a byte: any payload
    /// cost the agreeing path a store, and working out the field there cost
    /// it 26–58% (runtime#173).
    pub fn check(&self, peer: &HandshakeFrame) -> Result<(), HandshakeMismatch> {
        let agree = self.ir_hash == peer.ir_hash
            && self.wire_format == peer.wire_format
            && self.envelope == peer.envelope;
        
        if agree { Ok(()) } else { Err(HandshakeMismatch) }
    }

    /// Which field disagrees with a peer's declaration, the first in the
    /// order [`check`](Self::check) compares them, or `None` if they agree.
    pub fn mismatch(&self, peer: &HandshakeFrame) -> Option<HandshakeCause> {
        self.check(peer).err().map(|HandshakeMismatch| self.differing(peer))
    }

    /// The field that differs, once one does.
    fn differing(&self, peer: &HandshakeFrame) -> HandshakeCause {
        if self.ir_hash != peer.ir_hash {
            HandshakeCause::Schema
        } else if self.wire_format != peer.wire_format {
            HandshakeCause::WireFormat
        } else {
            HandshakeCause::Envelope
        }
    }

    /// The sans-IO handshake step: parse the peer's frame from `bytes` and
    /// [`check`](Self::check) it against ours. Returns the peer's frame when
    /// they agree; [`RuntimeError::Handshake`] if it doesn't parse
    /// ([`HandshakeCause::Malformed`]), or disagrees
    /// ([`HandshakeCause::Mismatch`]: [`mismatch`](Self::mismatch) says on
    /// what). Naming the field here cost the agreeing path loads or a spill
    /// of the frame however it was arranged (runtime#173).
    ///
    /// As [`decode`](Self::decode), bytes after the frame are ignored
    /// (runtime#33).
    pub fn check_bytes(&self, bytes: &[u8]) -> Result<HandshakeFrame, RuntimeError> {
        let peer = Self::decode(bytes).ok_or(RuntimeError::Handshake {
            cause: HandshakeCause::Malformed,
        })?;
        match self.check(&peer) {
            Ok(()) => Ok(peer),
            Err(HandshakeMismatch) => Err(RuntimeError::Handshake {
                cause: HandshakeCause::Mismatch,
            }),
        }
    }
}

/// A peer's handshake frame disagrees with ours on schema hash, wire format
/// or envelope: what [`HandshakeFrame::check`] says.
/// [`HandshakeFrame::mismatch`] says on what.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandshakeMismatch;

impl fmt::Display for HandshakeMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the handshake frames disagree")
    }
}

impl core::error::Error for HandshakeMismatch {}


#[cfg(all(test, feature = "alloc"))]
mod tests {
    use super::*;
    use crate::contract::{ENVELOPE_CALL1, ENVELOPE_CALL2, FORMAT_JSON, FORMAT_MSGPACK};
    use alloc::vec::Vec;

    fn sample() -> HandshakeFrame {
        HandshakeFrame::new(
            0xdead_beef_0102_0304, FORMAT_MSGPACK,
            ENVELOPE_CALL1, 0b101
        )
    }

    #[test]
    fn round_trips() {
        let mut frame = Vec::new();
        sample().encode(&mut frame);
        assert_eq!(frame.len(), LEN);
        assert_eq!(HandshakeFrame::decode(&frame), Some(sample()));
    }

    #[test]
    fn rejects_truncated_or_foreign() {
        assert_eq!(HandshakeFrame::decode(&[]), None);
        assert_eq!(HandshakeFrame::decode(&[0u8; LEN]), None); // bad magic
        let mut frame = Vec::new();
        sample().encode(&mut frame);
        frame.truncate(LEN - 1);
        assert_eq!(HandshakeFrame::decode(&frame), None);
    }

    #[test]
    fn check_agrees_and_disagrees() {
        let ours = sample();
        assert!(ours.check(&sample()).is_ok());

        let mut caps_differ = sample();
        caps_differ.capabilities = 0;
        assert!(
            ours.check(&caps_differ).is_ok(),
            "capability bits may differ"
        );

        let fmt_differ =
            HandshakeFrame::new(ours.ir_hash, FORMAT_JSON, ENVELOPE_CALL1, ours.capabilities);
        assert_eq!(ours.check(&fmt_differ), Err(HandshakeMismatch));
        assert_eq!(ours.mismatch(&fmt_differ), Some(HandshakeCause::WireFormat));

        let envelope_differ =
            HandshakeFrame::new(ours.ir_hash, FORMAT_MSGPACK, ENVELOPE_CALL2, ours.capabilities);
        assert_eq!(ours.check(&envelope_differ), Err(HandshakeMismatch));
        assert_eq!(ours.mismatch(&envelope_differ), Some(HandshakeCause::Envelope));

        let mut schema_differ = sample();
        schema_differ.ir_hash = 0;
        assert_eq!(ours.check(&schema_differ), Err(HandshakeMismatch));
        assert_eq!(ours.mismatch(&schema_differ), Some(HandshakeCause::Schema));
        assert_eq!(ours.mismatch(&caps_differ), None, "capability bits aren't a mismatch");
    }

    fn refused(cause: HandshakeCause) -> RuntimeError {
        RuntimeError::Handshake { cause }
    }

    fn bytes(frame: &HandshakeFrame) -> Vec<u8> {
        let mut out = Vec::new();
        frame.encode(&mut out);
        out
    }

    #[test]
    fn check_bytes_decodes_and_checks() {
        let ours = sample();
        assert_eq!(ours.check_bytes(&bytes(&sample())), Ok(sample()));

        let mut caps_differ = sample();
        caps_differ.capabilities = 0;
        assert_eq!(
            ours.check_bytes(&bytes(&caps_differ)),
            Ok(caps_differ),
            "capability bits may differ, and the peer's are returned"
        );

        let mut schema_differ = sample();
        schema_differ.ir_hash = 0;
        assert_eq!(
            ours.check_bytes(&bytes(&schema_differ)),
            Err(refused(HandshakeCause::Mismatch))
        );

        let whole = bytes(&sample());
        let malformed = Err(refused(HandshakeCause::Malformed));
        assert_eq!(ours.check_bytes(&[]), malformed);
        assert_eq!(ours.check_bytes(&whole[..LEN - 1]), malformed);
        let mut bad_magic = whole.clone();
        bad_magic[0] = b'X';
        assert_eq!(ours.check_bytes(&bad_magic), malformed);
    }

    /// Pins current behaviour, pending runtime#33 (undecided): bytes after the
    /// 31-byte frame are ignored, by `decode` and so by `check_bytes`. If
    /// runtime#33 decides to refuse them, this test changes with it.
    #[test]
    fn trailing_bytes_are_ignored_pending_runtime_33() {
        let mut frame = bytes(&sample());
        frame.extend_from_slice(b"trailing");
        assert_eq!(HandshakeFrame::decode(&frame), Some(sample()));
        assert_eq!(sample().check_bytes(&frame), Ok(sample()));
    }
}
