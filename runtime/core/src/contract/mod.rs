//! The `core ↔ target` contract — runtime side.
//!
//! `no_std`, allocation-free: the shapes every generated protocol and every
//! `WireFormat` build against. Nothing here spends the call path on a heap
//! allocation or a payload copy.
//!
//! See `ComlineProject/docs` → Design → *The `core` ↔ target contract*, §4.

mod buf;
mod call;
mod dispatch;
mod envelope;
mod error;
mod handshake;
mod method_name;
mod names;
mod outcome;
mod peer;
mod refusal;
pub mod stream;
mod wire;

pub use buf::{BufMut, CountBuf, SliceBuf};
pub use call::{CallError, Fault};
pub use dispatch::{Dispatch, Kind, OutcomeKind, Reply};
pub use envelope::{
    put_varint, take_varint, Call, Call1Envelope, Call2Envelope, Call3Envelope, ConnectionEnvelope,
    Envelope, Frame, ProtocolNumber, Request, RequestCall,
};
pub use error::{
    HandshakeCause, RuntimeError, SerializationCause, TransportCause, TransportOp, UnavailableCause,
};
pub use handshake::{HandshakeFrame, HandshakeMismatch};
#[cfg(feature = "alloc")]
pub(crate) use handshake::MAGIC as HANDSHAKE_MAGIC;
pub use method_name::{Chars as MethodNameChars, MethodName};
pub use names::{
    name_hash, ENVELOPE_CALL1, ENVELOPE_CALL2, ENVELOPE_CALL3, ENVELOPE_JSONRPC, FORMAT_JSON,
    FORMAT_MSGPACK, FORMAT_PACKED, HANDSHAKE_1, HANDSHAKE_2, HANDSHAKE_NONE,
};
pub use outcome::Outcome;
pub use peer::{ConnectionId, Peer};
pub use refusal::{Reason, Side};
pub use wire::WireFormat;
