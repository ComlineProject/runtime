use alloc::string::String;
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use super::Exchange;
use crate::handshake::per_protocol::{
    AddedEntry, AdditionEntry, FunctionEntry, Hash128, Identity, PackageFacts, PackageVersion,
    ProtocolEntry, Release, WireEntry,
};

/// One protocol's facts: its wire number and what that stands for, its line
/// and shape hash, its functions, and what was added to their calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Protocol {
    pub number: u16,
    pub identity: Identity,
    pub line: Release,
    pub shape_hash: Hash128,
    /// Ascending by number.
    pub functions: Vec<FunctionEntry>,
    /// Ascending by place.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additions: Vec<Addition>,
}

/// An [`AdditionEntry`], owned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Addition {
    pub place: Identity,
    /// Ascending.
    pub functions: Vec<u16>,
    /// Ascending by number.
    pub added: Vec<AddedEntry>,
}

/// What an end declares: its parameters' wire part, the package id and
/// version, the wire, and the protocols.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub exchange: Exchange,
    /// `id` in `config.idp`: 32 hex digits, 16 bytes on the wire.
    pub package_id: Hash128,
    pub version: PackageVersion,
    /// Ascending by kind, then hash.
    pub wire: Vec<WireEntry>,
    /// Ascending by number.
    pub protocols: Vec<Protocol>,
}

/// What a [`Hello`] holds whichever protocols it lists: the exchange, the
/// package's id and version, and the connection's wire entries. A generator
/// emits it once for the package, beside one [`ProtocolEntry`] per protocol,
/// and [`Hello::build`] puts them together at runtime, so an end lists only
/// the protocols it provides and calls. Every field is a constant a generator
/// can write out, hence the borrows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelloHeader<'a> {
    pub exchange: Exchange,
    /// `id` in `config.idp`.
    pub package_id: Hash128,
    /// The package version's release.
    pub version: Release,
    /// The package version's pre-release (`dev.2`), empty for a release.
    pub pre: &'a str,
    /// The wire entries the connection uses, in any order: [`Hello::build`]
    /// puts them in the wire's.
    pub wire: &'a [WireEntry],
}

impl ProtocolEntry<'_> {
    pub(super) fn to_protocol(self) -> Protocol {
        Protocol {
            number: self.number,
            identity: self.identity,
            line: self.line,
            shape_hash: self.shape_hash,
            functions: self.functions.to_vec(),
            additions: self.additions.iter().map(|a| a.to_addition()).collect(),
        }
    }
}

impl AdditionEntry<'_> {
    fn to_addition(self) -> Addition {
        Addition {
            place: self.place,
            functions: self.functions.to_vec(),
            added: self.added.to_vec(),
        }
    }
}

impl Hello {
    /// What it says about its end's package, whichever protocols it lists.
    pub fn package(&self) -> PackageFacts<'_> {
        PackageFacts {
            package_id: self.package_id,
            version: self.version.release,
            pre: &self.version.pre,
            wire: &self.wire,
        }
    }

    /// The Hello of one end that provides `provided` and calls `called`: the
    /// header's package and wire, and exactly those protocols' entries,
    /// in [`canonical`](Self::canonical) order.
    ///
    /// - **Union.** The two sets are listed together, as the wire has one
    ///   list. A protocol in both, or an entry given twice, is listed once
    ///   (the first entry given for a number).
    /// - **Called.** A generator passes every protocol of the other side
    ///   unless the application narrowed what it calls: the peer refuses the
    ///   ones it doesn't have (`unknown_protocol`), and calls to them fail
    ///   locally.
    /// - **Everything.** With every protocol of the package's connection among
    ///   the two, the result is the Hello a generator used to embed whole,
    ///   byte for byte.
    ///
    /// The `exchange` is the header's, and [`V2::new`](super::V2::new)
    /// sets it from its parameters anyway.
    pub fn build(
        header: &HelloHeader<'_>,
        provided: &[ProtocolEntry<'_>],
        called: &[ProtocolEntry<'_>],
    ) -> Self {
        let mut protocols: Vec<Protocol> = Vec::with_capacity(provided.len() + called.len());
        for entry in provided.iter().chain(called) {
            if !protocols.iter().any(|p| p.number == entry.number) {
                protocols.push(entry.to_protocol());
            }
        }
        Hello {
            exchange: header.exchange,
            package_id: header.package_id,
            version: PackageVersion {
                release: header.version,
                pre: String::from(header.pre),
            },
            wire: header.wire.to_vec(),
            protocols,
        }
        .canonical()
    }

    /// Sorts wire, protocols, functions and additions into the order the
    /// wire requires.
    pub fn canonical(mut self) -> Self {
        sort(&mut self.wire, |w| *w);
        self.wire.dedup();
        sort(&mut self.protocols, |p| p.number);
        for p in &mut self.protocols {
            sort(&mut p.functions, |f| f.number);
            p.functions.dedup_by_key(|f| f.number);
            sort(&mut p.additions, |a| a.place);
            p.additions.dedup_by_key(|a| a.place);
            for a in &mut p.additions {
                sort(&mut a.functions, |f| *f);
                a.functions.dedup();
                sort(&mut a.added, |n| n.number);
                a.added.dedup_by_key(|n| n.number);
            }
        }
        self
    }

    pub(super) fn protocol(&self, number: u16) -> Option<&Protocol> {
        self.protocols
            .binary_search_by_key(&number, |p| p.number)
            .ok()
            .map(|i| &self.protocols[i])
    }
}

/// Sorts by `key`, by insertion: one pass over what already ascends, as
/// generated code writes a Hello. The standard library's sorts, compiled for
/// each type listed here, made up a fifth of the wasm32 core. Only for this
/// end's own lists, since a peer could choose the order that takes longest.
fn sort<T, K: Ord>(items: &mut [T], key: impl Fn(&T) -> K) {
    for i in 1..items.len() {
        for at in (1..=i).rev() {
            if key(&items[at - 1]) <= key(&items[at]) {
                break;
            }
            items.swap(at - 1, at);
        }
    }
}
