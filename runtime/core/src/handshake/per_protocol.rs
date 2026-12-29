//! What every handshake that compares schemas **per protocol** shares
//! (`schema_comparison = per_protocol` in its profile), whichever it is.
//!
//! Such a handshake doesn't refuse a peer whose schema differs as a whole.
//! Each end lists the protocols it provides and calls ([`ProtocolEntry`]),
//! along with facts about its package ([`PackageFacts`]). The handshake then
//! decides protocol by protocol which ones the connection carries, and the
//! result is a [`Negotiated`].
//!
//! Generated code builds one through [`PerProtocolHandshake::for_protocols`]
//! and reads what it agreed through [`Handshake::agreed`](super::Handshake::agreed),
//! so it names no particular handshake. `comline.handshake@2`
//! ([`Handshake2`](super::v2::Handshake2)) is one.

use alloc::string::String;
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use crate::contract::{Reason, RuntimeError, UnavailableCause};

/// A 128-bit hash: the first 16 bytes of core's blake3 shape and parameter
/// hashes. Hex in JSON.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Hash128(pub [u8; 16]);

impl Hash128 {
    /// From hex, as core's facts write a hash: the first 32 digits, so a
    /// full 64-digit blake3 hash is cut to 128 bits.
    pub fn from_hex(hex: &str) -> Option<Self> {
        first_bytes(hex).map(Hash128)
    }

    pub fn to_hex(&self) -> String {
        hex_of(&self.0)
    }
}

impl Serialize for Hash128 {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Hash128 {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let hex = String::deserialize(d)?;
        if hex.len() != 32 {
            return Err(serde::de::Error::custom("a 128-bit hash is 32 hex digits"));
        }
        Hash128::from_hex(&hex).ok_or_else(|| serde::de::Error::custom("not hex"))
    }
}

/// What a wire number stands for: which protocol of the package, which
/// function of the protocol, or what an [`AdditionEntry`] lists. The first 4
/// bytes of a hash core fixes when the number is released, so a protocol keeps
/// its identity when it's renamed. Hex in JSON.
///
/// A number isn't enough on its own (core#440): until a release fixes it, two
/// builds of a package can give one number to different items. An end reads
/// nothing in an identity. It compares it with the peer's for the same number,
/// and where they differ the two are judged as if their numbers did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Identity(pub [u8; 4]);

impl Identity {
    /// From hex, as core's facts write one: the first 8 digits, so a full
    /// 64-digit blake3 hash is cut to 32 bits.
    pub fn from_hex(hex: &str) -> Option<Self> {
        first_bytes(hex).map(Identity)
    }

    pub fn to_hex(&self) -> String {
        hex_of(&self.0)
    }
}

impl Serialize for Identity {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Identity {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let hex = String::deserialize(d)?;
        if hex.len() != 8 {
            return Err(serde::de::Error::custom("an identity is 8 hex digits"));
        }
        Identity::from_hex(&hex).ok_or_else(|| serde::de::Error::custom("not hex"))
    }
}

/// The bytes the first `2 * N` digits of `hex` spell.
fn first_bytes<const N: usize>(hex: &str) -> Option<[u8; N]> {
    let hex = hex.as_bytes().get(..2 * N)?;
    let mut out = [0u8; N];
    for (byte, pair) in out.iter_mut().zip(hex.chunks(2)) {
        let digit = |b: u8| (b as char).to_digit(16);
        *byte = (digit(pair[0])? * 16 + digit(pair[1])?) as u8;
    }
    Some(out)
}

fn hex_of(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(2 * bytes.len());
    for b in bytes {
        s.push(char::from_digit(u32::from(b >> 4), 16).unwrap());
        s.push(char::from_digit(u32::from(b & 0xf), 16).unwrap());
    }
    s
}

/// A release, `major.minor.patch`: a protocol's line.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Release {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Release {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }
}

/// A package version: a release, and a pre-release (`dev.2`), empty for a
/// release.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageVersion {
    #[serde(flatten)]
    pub release: Release,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pre: String,
}

impl PackageVersion {
    pub fn release(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            release: Release::new(major, minor, patch),
            pre: String::new(),
        }
    }
}

/// What a wire entry is: a format, an envelope, or the handshake itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireKind {
    Format = 0,
    Envelope = 1,
    Handshake = 2,
}

impl WireKind {
    pub(crate) fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(WireKind::Format),
            1 => Some(WireKind::Envelope),
            2 => Some(WireKind::Handshake),
            _ => None,
        }
    }
}

/// A wire entry in play: its kind and core's parameter hash, which covers
/// its name and its wire parameters (`WireFacts.param_hash`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct WireEntry {
    pub kind: WireKind,
    pub param_hash: Hash128,
}

/// One function as an end lists it: its wire number, and what that number
/// stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FunctionEntry {
    pub number: u16,
    pub identity: Identity,
}

/// Something that calls carry by number and that has new numbers: an enum that
/// gained variants, or an error that functions gained.
///
/// A function's identity says what its calls carry as of the release that fixed
/// it. What was added since isn't in it, and there too two builds can give one
/// number to different things. So a protocol lists it beside its functions, and
/// where the two ends' numbers of one place differ, the functions that use the
/// place are judged as those the peer lacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdditionEntry<'a> {
    /// Which enum or error. Only compared, as an identity is.
    pub place: Identity,
    /// The numbers of the functions whose calls carry it. In any order.
    pub functions: &'a [u16],
    /// The new numbers, in any order.
    pub added: &'a [AddedEntry],
}

/// A new number of an [`AdditionEntry`], a variant's position or an error's
/// ordinal, and what it stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AddedEntry {
    pub number: u32,
    pub identity: Identity,
}

/// One protocol as an end lists it: its wire number and what that stands
/// for, its line and shape hash, its functions, and what was added to their
/// calls, borrowed so a generator can write each entry out as a constant. It
/// carries no direction: an end lists a protocol it provides and one it calls
/// the same way, and which is which is for the generated code, which knows
/// `@provider`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtocolEntry<'a> {
    pub number: u16,
    pub identity: Identity,
    /// The release the protocol last broke at.
    pub line: Release,
    pub shape_hash: Hash128,
    /// In any order.
    pub functions: &'a [FunctionEntry],
    /// In any order.
    pub additions: &'a [AdditionEntry<'a>],
}

/// What one of this end's protocols came to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtocolState {
    /// Usable. `peer_lacks`: this end's functions the peer doesn't have, has
    /// another function in place of, or would read something else in the calls
    /// of ([`AdditionEntry`]); calls to them fail locally
    /// ([`Negotiated::check_call`]).
    Accepted { peer_lacks: Vec<u16> },
    /// Refused on its own, the rest of the connection going ahead: every
    /// call to it fails locally.
    Refused { reason: Reason },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolOutcome {
    pub number: u16,
    pub state: ProtocolState,
}

/// What a connection agreed: per protocol of this end's, whether it's
/// usable and which of its functions the peer lacks; and the protocols that
/// connected although the handshake found something to warn about (under
/// `comline.handshake@2`, a shape differing at the same version).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Negotiated {
    pub peer_version: PackageVersion,
    /// Ascending by number.
    pub protocols: Vec<ProtocolOutcome>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<u16>,
}

impl Negotiated {
    /// Whether this end may call `function` of `protocol`: `Ok` to send it,
    /// or [`RuntimeError::Unavailable`] when the peer lacks the function,
    /// this end didn't list the protocol, or it was refused. Generated code
    /// calls this before it writes a request, so a call the peer can't take
    /// never reaches the wire.
    pub fn check_call(&self, protocol: u16, function: u16) -> Result<(), RuntimeError> {
        match self.state(protocol)? {
            ProtocolState::Accepted { peer_lacks } if peer_lacks.binary_search(&function).is_ok() => {
                Err(RuntimeError::Unavailable { cause: UnavailableCause::PeerLacks })
            }
            _ => Ok(()),
        }
    }

    /// What `protocol` came to, if the handshake accepted or refused it;
    /// [`RuntimeError::Unavailable`] for a refused protocol or one this end
    /// didn't list.
    fn state(&self, protocol: u16) -> Result<&ProtocolState, RuntimeError> {
        let unavailable = |cause| RuntimeError::Unavailable { cause };
        let p = self
            .protocols
            .binary_search_by_key(&protocol, |p| p.number)
            .map_err(|_| unavailable(UnavailableCause::NotListed))?;
        match &self.protocols[p].state {
            ProtocolState::Refused { reason } => Err(unavailable(UnavailableCause::Refused(*reason))),
            accepted => Ok(accepted),
        }
    }

    /// Whether the handshake accepted `protocol` on this connection: this
    /// end listed it and neither end refused it. A protocol this
    /// end's result doesn't hold (this end didn't list it, as an end
    /// listing a subset leaves protocols out) is not accepted, nor is one it holds as
    /// refused. Those are the protocols whose calls fail locally
    /// ([`check_call`](Self::check_call)) and that a connection won't
    /// [`provide`](Self::check_provide).
    pub fn accepts(&self, protocol: u16) -> bool {
        self.protocols
            .binary_search_by_key(&protocol, |p| p.number)
            .is_ok_and(|i| matches!(self.protocols[i].state, ProtocolState::Accepted { .. }))
    }

    /// Whether this end may provide `protocol`: `Ok` when the handshake
    /// [accepted](Self::accepts) it, or [`RuntimeError::Unavailable`] when this
    /// end didn't list it or it was refused. A connection's `provide`
    /// calls this on what its handshake agreed, so a handler can't be attached
    /// to a protocol the connection doesn't carry.
    ///
    /// It doesn't know direction: a [`ProtocolEntry`] says nothing about who
    /// implements the protocol, so that a side provides only what it provides
    /// is for the generated code, which knows `@provider`.
    pub fn check_provide(&self, protocol: u16) -> Result<(), RuntimeError> {
        self.state(protocol).map(|_| ())
    }
}


/// What an end says about its package, whichever protocols it lists: the
/// package's id and version, as its build history records them, and the
/// wire entries the connection uses. A generator writes it out once per
/// package. Every field is a constant, hence the borrows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackageFacts<'a> {
    /// `id` in `config.idp`.
    pub package_id: Hash128,
    /// The package version's release.
    pub version: Release,
    /// The package version's pre-release (`dev.2`), empty for a release.
    pub pre: &'a str,
    /// The wire entries the connection uses, in any order.
    pub wire: &'a [WireEntry],
}


/// A handshake that compares schemas per protocol, built for one end of a
/// connection from what that end provides and calls.
///
/// This is how generated code makes one without naming it: the type comes
/// from the handshake's mapping, and its parameters are passed as the package
/// writes them. What it agreed is read through
/// [`Handshake::agreed`](super::Handshake::agreed) (or `AsyncHandshake::agreed`).
pub trait PerProtocolHandshake: Sized {
    /// This end's handshake. `params` are the handshake's parameters as the
    /// package writes them, `(name, value)`, those left out at their
    /// defaults; `package` is what this end says about its package; and
    /// `provided` and `called` are the protocols this end lists. An unknown
    /// parameter or value is [`RuntimeError::Handshake`], for
    /// [`HandshakeCause::Parameters`](crate::contract::HandshakeCause::Parameters).
    fn for_protocols(
        params: &[(&str, &str)],
        package: &PackageFacts<'_>,
        provided: &[ProtocolEntry<'_>],
        called: &[ProtocolEntry<'_>],
    ) -> Result<Self, RuntimeError>;
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::handshake::v2::{
        Handshake2, Exchange, Hello, HelloHeader, NewerConsumer, Params, Scope,
    };

    const PACKAGE: PackageFacts<'static> = PackageFacts {
        package_id: Hash128([7; 16]),
        version: Release::new(1, 2, 0),
        pre: "dev.1",
        wire: &[WireEntry { kind: WireKind::Envelope, param_hash: Hash128([3; 16]) }],
    };
    const CHAT: ProtocolEntry<'static> = ProtocolEntry {
        number: 1,
        identity: Identity([1; 4]),
        line: Release::new(1, 0, 0),
        shape_hash: Hash128([1; 16]),
        functions: &[
            FunctionEntry { number: 2, identity: Identity([12; 4]) },
            FunctionEntry { number: 1, identity: Identity([11; 4]) },
        ],
        additions: &[
            AdditionEntry {
                place: Identity([32; 4]),
                functions: &[2, 1],
                added: &[
                    AddedEntry { number: 4, identity: Identity([44; 4]) },
                    AddedEntry { number: 3, identity: Identity([43; 4]) },
                ],
            },
            AdditionEntry { place: Identity([31; 4]), functions: &[1], added: &[] },
        ],
    };
    const ADMIN: ProtocolEntry<'static> = ProtocolEntry {
        number: 0,
        identity: Identity([2; 4]),
        line: Release::new(1, 1, 0),
        shape_hash: Hash128([2; 16]),
        functions: &[FunctionEntry { number: 0, identity: Identity([20; 4]) }],
        additions: &[],
    };

    #[test]
    fn an_identity_is_the_first_four_bytes_of_the_hash() {
        let hash = "5e1f0c3a9d00112233445566778899aabbccddeeff00112233445566778899aa";
        let identity = Identity::from_hex(hash).unwrap();
        assert_eq!(identity, Identity([0x5e, 0x1f, 0x0c, 0x3a]));
        assert_eq!(identity.to_hex(), "5e1f0c3a");
        assert_eq!(Identity::from_hex("5e1f0c"), None, "too short");
        assert_eq!(Identity::from_hex("5e1f0c3g"), None, "not hex");
    }

    #[test]
    fn handshake2_is_built_as_its_own_constructor_builds_it() {
        let written = [("scope", "package"), ("exchange", "symmetric")];
        let built = Handshake2::for_protocols(&written, &PACKAGE, &[CHAT], &[ADMIN]).unwrap();

        let params = Params { scope: Scope::Package, exchange: Exchange::Symmetric, ..Params::default() };
        let header = HelloHeader {
            exchange: Exchange::Symmetric,
            package_id: PACKAGE.package_id,
            version: PACKAGE.version,
            pre: PACKAGE.pre,
            wire: PACKAGE.wire,
        };
        let expected = Handshake2::new(params, Hello::build(&header, &[CHAT], &[ADMIN]));

        assert_eq!(built, expected);
        assert_eq!(built.local.hello_message().to_bytes(), expected.local.hello_message().to_bytes());
    }

    #[test]
    fn parameters_left_out_are_at_their_defaults() {
        let built = Handshake2::for_protocols(&[("newer_consumer", "refuse")], &PACKAGE, &[CHAT], &[]).unwrap();
        assert_eq!(
            built.local.params,
            Params { newer_consumer: NewerConsumer::Refuse, ..Params::default() }
        );
    }

    #[test]
    fn an_unknown_parameter_or_value_is_refused() {
        for written in [[("scope", "everything")], [("colour", "blue")]] {
            assert_eq!(
                Handshake2::for_protocols(&written, &PACKAGE, &[CHAT], &[]),
                Err(RuntimeError::Handshake {
                    cause: crate::contract::HandshakeCause::Parameters,
                })
            );
        }
    }
}
