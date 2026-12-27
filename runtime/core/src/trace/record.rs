use crate::contract::{ConnectionId, Reason};
use crate::handshake::per_protocol::{Negotiated, PackageFacts, ProtocolState, Release};
use crate::handshake::Facts;
use crate::observe::{Direction, Observation};

use super::codes;
use super::words::{padded, Packer, Words};

/// What every record starts with: its length, kind, detail and code, its time,
/// and its connection.
const HEAD: usize = 24;

/// The connection of a record that's about none.
const NO_CONNECTION: u64 = u64::MAX;

/// The most of a frame a record can keep: its length is a `u32`.
const MOST_KEPT: usize = (u32::MAX - 64) as usize;

/// One thing a trace says.
///
/// The records about calls, frames and failures are
/// [`Observed`](Self::Observed). The rest are the host's to add.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Record<'a> {
    /// What time it is: the record's own time, and the same moment in
    /// nanoseconds since 1970 (UTC), if it's known. A record written without a
    /// time has this one's.
    Clock {
        unix: Option<u64>,
    },

    /// What a connection speaks. A
    /// [`HandshakeStarted`](Observation::HandshakeStarted) is written as this
    /// already, so only a connection opened without a handshake needs it.
    Opened(Opened<'a>),

    /// What a connection runs over, once for a connection at most.
    Link(Link<'a>),

    /// `len` bytes of records are missing here.
    Lost {
        len: u64,
    },

    /// What a driver observed.
    Observed(&'a Observation<'a>),

    /// This side is done with the connection.
    Ended,

    SocketRead {
        len: u64,
    },

    SocketWritten {
        len: u64,
    },

    HandlerStarted {
        request_id: u64,
    },

    HandlerDone {
        request_id: u64,
    },
}

/// What a connection speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Opened<'a> {
    /// The handshake's name.
    pub handshake: &'a str,

    pub facts: Facts<'a>,

    /// This side's package, which finds the schema. `None` when it isn't known.
    pub package: Option<PackageFacts<'a>>,
}

/// What a connection runs over, named so that a tool can find the other end's
/// trace: there, the two names are the other way round.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Link<'a> {
    /// A socket's two addresses.
    Address { local: Address, peer: Address },

    /// The two processes, by the ids the system reports.
    Process { local: u32, peer: u32 },

    /// An id both ends know. Nothing gives a connection one yet.
    Shared(&'a [u8]),
}

/// One end of a socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Address {
    /// An IPv6 address, or an IPv4 one mapped into it.
    pub ip: [u8; 16],

    pub port: u16,
}

#[cfg(feature = "std")]
impl From<std::net::SocketAddr> for Address {
    fn from(address: std::net::SocketAddr) -> Self {
        let ip = match address.ip() {
            std::net::IpAddr::V4(ip) => ip.to_ipv6_mapped(),
            std::net::IpAddr::V6(ip) => ip,
        };
        Self {
            ip: ip.octets(),
            port: address.port(),
        }
    }
}

impl Record<'_> {
    /// How many bytes [`write`](Self::write) writes.
    pub fn encoded_len(&self) -> usize {
        self.parts().len()
    }

    /// Write it, at `time`, about `connection`. A zero `time` is the last
    /// [`Clock`](Self::Clock) record's.
    pub fn write<S: Words>(&self, time: u64, connection: Option<ConnectionId>, out: &mut S) {
        self.parts().write(time, connection, out);
    }

    /// Always inlined, with what it calls for the short records: a driver knows
    /// which observation it makes, so all that's left there is that one's words.
    #[inline(always)]
    pub(super) fn parts(&self) -> Parts<'_> {
        match *self {
            Record::Clock { unix } => Parts::new(0x01).word(unix.unwrap_or(0)),
            Record::Opened(Opened {
                handshake,
                ref facts,
                ref package,
            }) => opened(handshake, facts, package.as_ref()),
            Record::Link(link) => link.parts(),
            Record::Lost { len } => Parts::new(0x04).word(len),
            Record::Observed(observation) => observed(observation),
            Record::Ended => Parts::new(0x20),
            Record::SocketRead { len } => Parts::new(0x40).word(len),
            Record::SocketWritten { len } => Parts::new(0x41).word(len),
            Record::HandlerStarted { request_id } => Parts::new(0x42).word(request_id),
            Record::HandlerDone { request_id } => Parts::new(0x43).word(request_id),
        }
    }
}

/// The `connection` record. Out of line: it's written once for a connection.
#[cold]
fn opened<'a>(
    handshake: &'a str,
    facts: &Facts<'a>,
    package: Option<&PackageFacts<'a>>,
) -> Parts<'a> {
    let (id, version, pre) = match package {
        Some(package) => (package.package_id.0, package.version, package.pre),
        None => ([0; 16], Release::new(0, 0, 0), ""),
    };
    let id = u128::from_le_bytes(id);
    let texts = [
        text(handshake),
        text(facts.wire_format),
        text(facts.envelope),
        text(pre),
    ];
    let [handshake, format, envelope, pre] = texts.map(|text| text.len() as u32);

    Parts::new(0x02)
        .detail(u8::from(package.is_some()))
        .word(facts.ir_hash)
        .word(id as u64)
        .word((id >> 64) as u64)
        .halves(version.major, version.minor)
        .halves(version.patch, facts.capabilities)
        .halves(handshake | format << 16, envelope | pre << 16)
        .tail(Tail::Texts(texts))
}

/// The `handshake_done` record of a handshake that agreed protocol by protocol.
#[cold]
fn done(agreed: &Negotiated) -> Parts<'_> {
    let version = agreed.peer_version.release;
    let pre = text(&agreed.peer_version.pre);
    let protocols = agreed.protocols.len().min(usize::from(u16::MAX));

    Parts::new(0x10)
        .detail(1)
        .halves(version.major, version.minor)
        .halves(version.patch, pre.len() as u32 | (protocols as u32) << 16)
        .tail(Tail::Agreed(agreed, protocols, pre))
}

impl<'a> Link<'a> {
    fn parts(self) -> Parts<'a> {
        let parts = Parts::new(0x03);
        match self {
            Link::Address { local, peer } => parts
                .detail(1)
                .code(Address::LEN as u16)
                .tail(Tail::Addresses(local, peer)),
            Link::Process { local, peer } => parts.detail(2).code(4).halves(local, peer),
            Link::Shared(id) => {
                let id = &id[..id.len().min(usize::from(u16::MAX))];
                parts.detail(3).code(id.len() as u16).tail(Tail::Bytes(id))
            }
        }
    }
}

impl Address {
    /// The address, then the port.
    const LEN: usize = 18;
}

#[inline(always)]
fn observed<'a>(observation: &'a Observation<'a>) -> Parts<'a> {
    match *observation {
        Observation::HandshakeStarted {
            name,
            local,
            package,
        } => opened(name, local, package),
        Observation::HandshakeDone { agreed: None } => Parts::new(0x10).word(0).word(0),
        Observation::HandshakeDone {
            agreed: Some(agreed),
        } => done(agreed),
        Observation::HandshakeFailed { error } => Parts::new(0x11).halves(codes::error(error), 0),
        Observation::Frame {
            direction,
            len,
            bytes,
        } => {
            let bytes = bytes.unwrap_or(&[]);
            let bytes = &bytes[..bytes.len().min(MOST_KEPT)];
            let direction = match direction {
                Direction::Sent => 0,
                Direction::Received => 1,
            };
            Parts::new(0x12)
                .detail(direction)
                .halves(short(len), bytes.len() as u32)
                .tail(Tail::Bytes(bytes))
        }
        Observation::TransportFailed { error, os_error } => Parts::new(0x13)
            .detail(u8::from(os_error.is_some()))
            .halves(codes::error(error), os_error.unwrap_or(0) as u32),
        Observation::Closed => Parts::new(0x14),
        Observation::Encoding => Parts::new(0x15),
        Observation::CallSent {
            request_id,
            protocol,
            call,
            one_way,
            len,
        } => Parts::new(0x16)
            .detail(u8::from(protocol.is_some()) | u8::from(one_way) << 1)
            .code(protocol.unwrap_or(0))
            .word(request_id)
            .halves(u32::from(call), short(len)),
        Observation::ReplyReceived {
            request_id,
            outcome,
        } => {
            let (detail, code) = codes::outcome(outcome);
            Parts::new(0x17).detail(detail).code(code).word(request_id)
        }
        Observation::CallFailed { request_id, error } => Parts::new(0x18)
            .detail(u8::from(request_id.is_some()))
            .word(request_id.unwrap_or(0))
            .halves(codes::error(error), 0),
        Observation::CallAbandoned { request_id } => Parts::new(0x19).word(request_id),
        Observation::RequestReceived {
            request_id,
            protocol,
            call,
        } => Parts::new(0x1a)
            .detail(u8::from(protocol.is_some()) | u8::from(call.is_some()) << 1)
            .code(protocol.unwrap_or(0))
            .word(request_id)
            .halves(u32::from(call.unwrap_or(0)), 0),
        Observation::Handled {
            request_id,
            outcome,
        } => {
            let (detail, code) = codes::outcome(outcome);
            Parts::new(0x1b).detail(detail).code(code).word(request_id)
        }
        Observation::Recovered {
            request_id,
            recovery,
        } => {
            let (detail, error, len) = codes::recovery(recovery);
            Parts::new(0x1c)
                .detail(detail)
                .word(request_id)
                .halves(error, short(len))
        }
        Observation::StaleReply => Parts::new(0x1d),
        Observation::FrameRefused { error } => Parts::new(0x1e).halves(codes::error(error), 0),
        Observation::CutOff { error } => Parts::new(0x1f).halves(codes::error(error), 0),
    }
}

/// `len` in 32 bits, which every frame's fits in.
fn short(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

/// `text`, or as much of it as a 16-bit length can say.
pub(super) fn text(text: &str) -> &str {
    let mut end = text.len().min(usize::from(u16::MAX));
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// A record taken apart: what its first word says, its fields of a fixed
/// length, and what follows them.
pub(super) struct Parts<'a> {
    kind: u8,
    detail: u8,
    code: u16,
    fields: [u64; 6],
    count: usize,
    tail: Tail<'a>,
}

enum Tail<'a> {
    None,
    Bytes(&'a [u8]),
    Texts([&'a str; 4]),
    Addresses(Address, Address),
    /// What was agreed, how many of its protocols, and the peer's pre-release.
    Agreed(&'a Negotiated, usize, &'a str),
}

impl<'a> Parts<'a> {
    #[inline(always)]
    fn new(kind: u8) -> Self {
        Self {
            kind,
            detail: 0,
            code: 0,
            fields: [0; 6],
            count: 0,
            tail: Tail::None,
        }
    }

    #[inline(always)]
    fn detail(self, detail: u8) -> Self {
        Self { detail, ..self }
    }

    #[inline(always)]
    fn code(self, code: u16) -> Self {
        Self { code, ..self }
    }

    #[inline(always)]
    fn word(mut self, word: u64) -> Self {
        self.fields[self.count] = word;
        self.count += 1;
        self
    }

    /// Two 4-byte fields.
    #[inline(always)]
    fn halves(self, first: u32, second: u32) -> Self {
        self.word(u64::from(first) | u64::from(second) << 32)
    }

    #[inline(always)]
    fn tail(self, tail: Tail<'a>) -> Self {
        Self { tail, ..self }
    }

    #[inline]
    pub(super) fn len(&self) -> usize {
        HEAD + 8 * self.count + padded(self.tail.len())
    }

    /// All of it when it's only a few words: its length in words, and those, with
    /// room for its time.
    #[inline(always)]
    pub(super) fn short(&self, connection: Option<ConnectionId>) -> Option<Short> {
        let (Tail::None, 0..=2) = (&self.tail, self.count) else {
            return None;
        };
        let words = [
            self.first(),
            0,
            number(connection),
            self.fields[0],
            self.fields[1],
        ];
        Some(Short {
            words,
            count: HEAD / 8 + self.count,
        })
    }

    #[inline(always)]
    fn first(&self) -> u64 {
        self.len() as u32 as u64
            | u64::from(self.kind) << 32
            | u64::from(self.detail) << 40
            | u64::from(self.code) << 48
    }

    #[inline]
    pub(super) fn write<S: Words>(&self, time: u64, connection: Option<ConnectionId>, out: &mut S) {
        out.word(self.first());
        out.word(time);
        out.word(number(connection));
        for &field in &self.fields[..self.count] {
            out.word(field);
        }
        self.tail.write(out);
    }
}

/// A record of a few words, as most are.
#[derive(Clone, Copy)]
pub(super) struct Short {
    words: [u64; 5],
    count: usize,
}

impl Short {
    #[inline(always)]
    pub(super) fn at(mut self, time: u64) -> Self {
        self.words[1] = time;
        self
    }

    #[inline(always)]
    pub(super) fn words(&self) -> &[u64] {
        &self.words[..self.count]
    }
}

#[inline(always)]
fn number(connection: Option<ConnectionId>) -> u64 {
    match connection {
        Some(ConnectionId(id)) => id,
        None => NO_CONNECTION,
    }
}

impl Tail<'_> {
    #[inline]
    fn len(&self) -> usize {
        match self {
            Tail::None => 0,
            Tail::Bytes(bytes) => bytes.len(),
            Tail::Texts(texts) => texts.iter().map(|text| text.len()).sum(),
            Tail::Addresses(..) => 2 * Address::LEN,
            Tail::Agreed(_, protocols, pre) => 4 * protocols + pre.len(),
        }
    }

    #[inline]
    fn write<S: Words>(&self, out: &mut S) {
        if let Tail::None = self {
            return;
        }

        let mut out = Packer::new(out);
        match self {
            Tail::None => {}
            Tail::Bytes(bytes) => out.bytes(bytes),
            Tail::Texts(texts) => {
                for text in texts {
                    out.bytes(text.as_bytes());
                }
            }
            Tail::Addresses(local, peer) => {
                for end in [local, peer] {
                    out.bytes(&end.ip);
                    out.bytes(&end.port.to_le_bytes());
                }
            }
            Tail::Agreed(agreed, protocols, pre) => {
                for protocol in &agreed.protocols[..*protocols] {
                    let [low, high] = protocol.number.to_le_bytes();
                    let (state, reason) = came_to(agreed, protocol.number, &protocol.state);
                    out.bytes(&[low, high, state, reason]);
                }
                out.bytes(pre.as_bytes());
            }
        }
        out.finish();
    }
}

/// A protocol's state, and why it was refused or warned about.
fn came_to(agreed: &Negotiated, number: u16, state: &ProtocolState) -> (u8, u8) {
    let warned = match agreed.warnings.contains(&number) {
        true => Reason::SameVersionDiffers.code(),
        false => 0,
    };
    match state {
        ProtocolState::Accepted { peer_lacks } if peer_lacks.is_empty() => (0, warned),
        ProtocolState::Accepted { .. } => (1, warned),
        ProtocolState::Refused { reason } => (2, reason.code()),
    }
}
