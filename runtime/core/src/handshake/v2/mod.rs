//! `comline.handshake@2`: the compatibility-checking handshake (runtime#15).
//!
//! Where `comline.handshake@1` refuses any peer whose IR differs, `comline.handshake@2` compares
//! what core's history records about each version (`comline_core::compat`):
//! the package id, each protocol's wire number, **line** (the release it
//! last broke at) and wire-shape hash, each function's wire number, and each
//! wire entry's parameter hash. Lines decide compatibility; the shape hash
//! catches two ends that claim the same version but differ. The namespace
//! is never compared.
//!
//! Each number comes with its [`Identity`], which says what it stands for.
//! Until a release fixes its numbers, two builds of a package can give one
//! number to different items (core#440). Where the identities differ, the two
//! are judged as if their numbers did: a protocol the peer doesn't have, or a
//! function it lacks. So a call never runs something else than it names.
//!
//! A call can carry numbers too: an enum's variant where the format writes its
//! position, and the error it ends with. A function's identity covers those it
//! was released with, and an [`Addition`] lists those that came after. Where the
//! two ends gave one of them to different things, the functions that use it are
//! lacking as well.
//!
//! Four parameters, defaults first. `exchange` is a wire parameter, which
//! both ends must share (it is part of the handshake's parameter hash and
//! of every message); the others are each end's own policy.
//!
//! - `scope = protocol | package`: a protocol-scope refusal refuses that
//!   protocol alone, or the whole connection.
//! - `newer_consumer = degrade | refuse`: when the consumer has functions
//!   the provider lacks, connect anyway (calls to them fail locally with
//!   [`RuntimeError::Unavailable`](crate::contract::RuntimeError::Unavailable), never reaching the wire), or refuse.
//! - `same_version_differs = refuse | warn`: when both claim the same
//!   package version but a protocol's shape hash differs.
//! - `exchange = offer | symmetric`: the initiator offers and the responder
//!   answers, or both declare and both judge.
//!
//! **A Hello for a subset.** A [`Hello`] lists the protocols its end provides
//! and the ones it calls, not necessarily every protocol of the package: a
//! connection carries exactly what its Hello lists. The peer refuses the rest
//! (`unknown_protocol`), calls to them fail locally with
//! [`RuntimeError::Unavailable`](crate::contract::RuntimeError::Unavailable), and a connection that ran this handshake
//! refuses to `provide` a protocol it didn't accept ([`Negotiated::accepts`]).
//! [`Hello::build`] puts a Hello together from a [`HelloHeader`] and the
//! [`ProtocolEntry`]s of what the end provides and calls.
//!
//! The messages and their layout are in [`Message`]; the sans-IO steps are
//! on [`V2`], and [`Handshake2`] runs them over a
//! [`Transport`](crate::transport::Transport) (and, with `async`, an `AsyncTransport`).

use serde::{Deserialize, Serialize};

use crate::contract::RuntimeError;

mod driver;
mod facts;
mod message;
mod negotiate;

pub use driver::Handshake2;
pub use facts::{Addition, Hello, HelloHeader, Protocol};
// What every per-protocol handshake shares, under the names `comline.handshake@2` has
// always given them.
pub use crate::handshake::per_protocol::{
    AddedEntry, AdditionEntry, FunctionEntry, Hash128, Identity, Negotiated, PackageVersion,
    ProtocolEntry, ProtocolOutcome, ProtocolState, Release, WireEntry, WireKind,
};
pub use message::{Answer, Answered, Message, Refusal, RefusedProtocol, Status, Verdict};
pub use negotiate::{V2, Step};

/// `scope`: what a protocol-scope refusal refuses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// That protocol alone; the connection carries the others.
    #[default]
    Protocol,
    /// The whole connection.
    Package,
}

/// `newer_consumer`: what to do when the consumer has functions the
/// provider lacks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewerConsumer {
    /// Connect; calls to the missing functions fail locally.
    #[default]
    Degrade,
    /// Refuse the protocol ([`Reason::NewerConsumer`](crate::contract::Reason::NewerConsumer)).
    Refuse,
}

/// `same_version_differs`: what to do when both ends claim the same package
/// version but a protocol's wire shape differs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SameVersionDiffers {
    /// Refuse the protocol ([`Reason::SameVersionDiffers`](crate::contract::Reason::SameVersionDiffers)).
    #[default]
    Refuse,
    /// Connect, and report it in [`Negotiated::warnings`].
    Warn,
}

/// `exchange`: who sends what. A wire parameter: both ends must share it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Exchange {
    /// The initiator sends a [`Hello`]; the responder judges it and sends an
    /// [`Answer`]; the initiator judges that and sends a [`Verdict`].
    #[default]
    Offer,
    /// Both send a [`Hello`], both judge the other's, both send a
    /// [`Verdict`].
    Symmetric,
}

impl Exchange {
    fn code(self) -> u8 {
        match self {
            Exchange::Offer => 0,
            Exchange::Symmetric => 1,
        }
    }

    pub(super) fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Exchange::Offer),
            1 => Some(Exchange::Symmetric),
            _ => None,
        }
    }
}

/// The four parameters, as `config.idp` declares them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Params {
    pub scope: Scope,
    pub newer_consumer: NewerConsumer,
    pub same_version_differs: SameVersionDiffers,
    pub exchange: Exchange,
}

impl Params {
    /// The parameters as a package writes them, `(name, value)`, each one
    /// left out at its default: how [`PerProtocolHandshake::for_protocols`]
    /// takes them. An unknown name or value is [`RuntimeError::Handshake`],
    /// for [`HandshakeCause::Parameters`](crate::contract::HandshakeCause::Parameters).
    ///
    /// [`PerProtocolHandshake::for_protocols`]: crate::handshake::per_protocol::PerProtocolHandshake::for_protocols
    pub fn from_written(written: &[(&str, &str)]) -> Result<Self, RuntimeError> {
        let mut params = Params::default();
        for &(name, value) in written {
            match (name, value) {
                ("scope", "protocol") => params.scope = Scope::Protocol,
                ("scope", "package") => params.scope = Scope::Package,
                ("newer_consumer", "degrade") => params.newer_consumer = NewerConsumer::Degrade,
                ("newer_consumer", "refuse") => params.newer_consumer = NewerConsumer::Refuse,
                ("same_version_differs", "refuse") => params.same_version_differs = SameVersionDiffers::Refuse,
                ("same_version_differs", "warn") => params.same_version_differs = SameVersionDiffers::Warn,
                ("exchange", "offer") => params.exchange = Exchange::Offer,
                ("exchange", "symmetric") => params.exchange = Exchange::Symmetric,
                _ => {
                    return Err(RuntimeError::Handshake {
                        cause: crate::contract::HandshakeCause::Parameters,
                    })
                }
            }
        }
        Ok(params)
    }
}
