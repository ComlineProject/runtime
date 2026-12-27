use comline_runtime::contract::{ConnectionId, OutcomeKind, Reason};
use comline_runtime::observe::{Direction, Recovery};

use crate::bytes::Fields;
use crate::codes::{self, Error};

/// What every record starts with.
const HEAD: usize = 24;

/// One thing a trace says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record<'a> {
    /// The clock's, or zero: the same as the last [`Kind::Clock`]'s. [`Records`]
    /// fills those in.
    pub time: u64,

    /// `None` for one that's about no connection.
    pub connection: Option<ConnectionId>,

    pub kind: Kind<'a>,
}

/// What a record says. The ones a driver observed are described at
/// [`Observation`](comline_runtime::observe::Observation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind<'a> {
    /// What time it is, in nanoseconds since 1970 (UTC), if it's known.
    Clock {
        unix: Option<u64>,
    },

    /// What the connection speaks.
    Opened(Opened<'a>),

    /// What the connection runs over.
    Link(Link<'a>),

    /// `len` bytes of records are missing here.
    Lost {
        len: u64,
    },

    /// `None` when nothing was agreed protocol by protocol.
    HandshakeDone {
        agreed: Option<Agreed<'a>>,
    },

    HandshakeFailed {
        error: Error,
    },

    /// `bytes` is what was kept of it: nothing, or its first bytes, or all `len`.
    Frame {
        direction: Direction,
        layer: u16,
        len: u32,
        bytes: &'a [u8],
    },

    TransportFailed {
        layer: u16,
        error: Error,
        os_error: Option<i32>,
    },

    Closed,

    Encoding,

    CallSent {
        request_id: u64,
        protocol: Option<u16>,
        call: u16,
        one_way: bool,
        len: u32,
    },

    ReplyReceived {
        request_id: u64,
        outcome: OutcomeKind,
    },

    CallFailed {
        request_id: Option<u64>,
        error: Error,
    },

    CallAbandoned {
        request_id: u64,
    },

    RequestReceived {
        request_id: u64,
        protocol: Option<u16>,
        call: Option<u16>,
    },

    Handled {
        request_id: u64,
        outcome: OutcomeKind,
    },

    Recovered {
        request_id: u64,
        recovery: Recovery,
    },

    StaleReply,

    FrameRefused {
        error: Error,
    },

    CutOff {
        error: Error,
    },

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

    /// One that a newer runtime writes.
    Unknown {
        number: u8,
        detail: u8,
        code: u16,
        body: &'a [u8],
    },
}

/// A version, without its pre-release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

/// What a connection speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Opened<'a> {
    /// The handshake's name.
    pub handshake: &'a str,

    /// The wire format's name.
    pub format: &'a str,

    /// The envelope's name.
    pub envelope: &'a str,

    /// A digest of the package's schemas. It checks that a schema is the right one,
    /// and can't find one.
    pub ir_hash: u64,

    pub capabilities: u32,

    /// This side's package, which finds the schema. `None` when it isn't known.
    pub package: Option<Package<'a>>,
}

/// A package's id and version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Package<'a> {
    pub id: [u8; 16],
    pub version: Version,

    /// The version's pre-release. Empty for none.
    pub pre: &'a str,
}

/// What a connection runs over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Link<'a> {
    /// A socket's two addresses.
    Address { local: Address, peer: Address },

    /// The two processes' ids.
    Process { local: u32, peer: u32 },

    /// An id both ends know.
    Shared(&'a [u8]),
}

/// One end of a socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Address {
    /// An IPv6 address, or an IPv4 one mapped into it.
    pub ip: [u8; 16],

    pub port: u16,
}

/// What a handshake that goes protocol by protocol agreed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Agreed<'a> {
    pub peer_version: Version,

    /// Its pre-release. Empty for none.
    pub peer_pre: &'a str,

    protocols: &'a [u8],
}

/// What came of one protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgreedProtocol {
    pub number: u16,
    pub state: ProtocolState,

    /// Why it was refused, or what an accepted one was warned about.
    pub reason: Option<Reason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProtocolState {
    Accepted,

    /// Accepted, without some functions that the peer lacks.
    LacksFunctions,

    Refused,

    /// One this reader doesn't know.
    Unknown(u8),
}

impl Agreed<'_> {
    pub fn protocols(&self) -> impl Iterator<Item = AgreedProtocol> + '_ {
        self.protocols
            .chunks_exact(4)
            .map(|protocol| AgreedProtocol {
                number: u16::from_le_bytes([protocol[0], protocol[1]]),
                state: match protocol[2] {
                    0 => ProtocolState::Accepted,
                    1 => ProtocolState::LacksFunctions,
                    2 => ProtocolState::Refused,
                    other => ProtocolState::Unknown(other),
                },
                reason: Reason::from_code(protocol[3]),
            })
    }
}

impl<'a> Record<'a> {
    /// The record `bytes` start with, and what follows it. `None` when they don't
    /// start with a whole one, or it can't be: a length or a text that goes past
    /// its end.
    pub fn read(bytes: &'a [u8]) -> Option<(Self, &'a [u8])> {
        let len = Fields(bytes).u32()? as usize;
        if len < HEAD || len % 8 != 0 {
            return None;
        }
        let (record, rest) = bytes.split_at_checked(len)?;

        let mut head = Fields(&record[4..HEAD]);
        let (number, detail, code) = (head.u8()?, head.u8()?, head.u16()?);
        let (time, connection) = (head.u64()?, head.u64()?);
        let body = &record[HEAD..];
        let record = Self {
            time,
            connection: (connection != u64::MAX).then_some(ConnectionId(connection)),
            kind: kind(number, detail, code, body)?,
        };
        Some((record, rest))
    }
}

fn kind(number: u8, detail: u8, code: u16, body: &[u8]) -> Option<Kind<'_>> {
    let bit = |bit: u8| detail & 1 << bit != 0;
    let unknown = Kind::Unknown {
        number,
        detail,
        code,
        body,
    };

    let mut fields = Fields(body);
    Some(match number {
        0x01 => Kind::Clock {
            unix: Some(fields.u64()?).filter(|&unix| unix != 0),
        },
        0x02 => Kind::Opened(opened(fields, bit(0))?),
        0x03 => match link(fields, detail, code)? {
            Some(link) => Kind::Link(link),
            None => unknown,
        },
        0x04 => Kind::Lost { len: fields.u64()? },
        0x10 => Kind::HandshakeDone {
            agreed: agreed(fields)?.filter(|_| bit(0)),
        },
        0x11 => Kind::HandshakeFailed {
            error: codes::error(fields.array()?),
        },
        0x12 => {
            let (len, kept) = (fields.u32()?, fields.u32()?);
            Kind::Frame {
                direction: match detail {
                    0 => Direction::Sent,
                    1 => Direction::Received,
                    _ => return Some(unknown),
                },
                layer: code,
                len,
                bytes: fields.take(kept as usize)?,
            }
        }
        0x13 => {
            let (error, os_error) = (fields.array()?, fields.u32()? as i32);
            Kind::TransportFailed {
                layer: code,
                error: codes::error(error),
                os_error: bit(0).then_some(os_error),
            }
        }
        0x14 => Kind::Closed,
        0x15 => Kind::Encoding,
        0x16 => {
            let (request_id, call) = (fields.u64()?, fields.u16()?);
            fields.take(2)?;
            Kind::CallSent {
                request_id,
                protocol: bit(0).then_some(code),
                call,
                one_way: bit(1),
                len: fields.u32()?,
            }
        }
        0x17 | 0x1b => {
            let request_id = fields.u64()?;
            match (codes::outcome(detail, code), number) {
                (Some(outcome), 0x17) => Kind::ReplyReceived {
                    request_id,
                    outcome,
                },
                (Some(outcome), _) => Kind::Handled {
                    request_id,
                    outcome,
                },
                (None, _) => unknown,
            }
        }
        0x18 => {
            let (request_id, error) = (fields.u64()?, fields.array()?);
            Kind::CallFailed {
                request_id: bit(0).then_some(request_id),
                error: codes::error(error),
            }
        }
        0x19 => Kind::CallAbandoned {
            request_id: fields.u64()?,
        },
        0x1a => {
            let (request_id, call) = (fields.u64()?, fields.u16()?);
            Kind::RequestReceived {
                request_id,
                protocol: bit(0).then_some(code),
                call: bit(1).then_some(call),
            }
        }
        0x1c => {
            let (request_id, error, len) = (fields.u64()?, fields.array()?, fields.u32()?);
            match codes::recovery(detail, error, len) {
                Some(recovery) => Kind::Recovered {
                    request_id,
                    recovery,
                },
                None => unknown,
            }
        }
        0x1d => Kind::StaleReply,
        0x1e => Kind::FrameRefused {
            error: codes::error(fields.array()?),
        },
        0x1f => Kind::CutOff {
            error: codes::error(fields.array()?),
        },
        0x20 => Kind::Ended,
        0x40 => Kind::SocketRead { len: fields.u64()? },
        0x41 => Kind::SocketWritten { len: fields.u64()? },
        0x42 => Kind::HandlerStarted {
            request_id: fields.u64()?,
        },
        0x43 => Kind::HandlerDone {
            request_id: fields.u64()?,
        },
        _ => unknown,
    })
}

fn version(fields: &mut Fields<'_>) -> Option<Version> {
    Some(Version {
        major: fields.u32()?,
        minor: fields.u32()?,
        patch: fields.u32()?,
    })
}

fn opened(mut fields: Fields<'_>, has_package: bool) -> Option<Opened<'_>> {
    let (ir_hash, id) = (fields.u64()?, fields.array()?);
    let (version, capabilities) = (version(&mut fields)?, fields.u32()?);
    let lens = [fields.u16()?, fields.u16()?, fields.u16()?, fields.u16()?];
    let [handshake, format, envelope, pre] = lens.map(|len| fields.text(len));
    let pre = pre?;
    Some(Opened {
        handshake: handshake?,
        format: format?,
        envelope: envelope?,
        ir_hash,
        capabilities,
        package: has_package.then_some(Package { id, version, pre }),
    })
}

/// `Some(None)` for a way of naming the ends that this reader doesn't know.
fn link(mut fields: Fields<'_>, detail: u8, len: u16) -> Option<Option<Link<'_>>> {
    let len = usize::from(len);
    let mut name = |len: usize| fields.take(len).map(Fields);
    Some(match detail {
        1 => {
            let (local, peer) = (address(name(len)?)?, address(name(len)?)?);
            Some(Link::Address { local, peer })
        }
        2 => {
            let (local, peer) = (name(len)?.u32()?, name(len)?.u32()?);
            Some(Link::Process { local, peer })
        }
        3 => Some(Link::Shared(name(len)?.0)),
        _ => None,
    })
}

fn address(mut name: Fields<'_>) -> Option<Address> {
    Some(Address {
        ip: name.array()?,
        port: name.u16()?,
    })
}

fn agreed(mut fields: Fields<'_>) -> Option<Option<Agreed<'_>>> {
    let peer_version = version(&mut fields)?;
    let (pre, protocols) = (fields.u16()?, fields.u16()?);
    let protocols = fields.take(4 * usize::from(protocols))?;
    Some(Some(Agreed {
        peer_version,
        peer_pre: fields.text(pre)?,
        protocols,
    }))
}

/// Records one after another, each with its time: a zero one is the last clock
/// record's.
///
/// It ends where they do, or at one that can't be. [`rest`](Self::rest) tells: it's
/// empty when there was nothing else.
#[derive(Debug, Clone)]
pub struct Records<'a> {
    rest: &'a [u8],
    clock: u64,
}

impl<'a> Records<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self::after(bytes, 0)
    }

    /// The same, when the last clock record before them said `clock`.
    pub fn after(bytes: &'a [u8], clock: u64) -> Self {
        Self { rest: bytes, clock }
    }

    /// What's left: something that isn't a whole record, once there are no more. A
    /// file ends so when its process died while writing it.
    pub fn rest(&self) -> &'a [u8] {
        self.rest
    }
}

impl<'a> Iterator for Records<'a> {
    type Item = Record<'a>;

    fn next(&mut self) -> Option<Record<'a>> {
        let (mut record, rest) = Record::read(self.rest)?;
        self.rest = rest;
        if let Kind::Clock { .. } = record.kind {
            self.clock = record.time;
        }
        if record.time == 0 {
            record.time = self.clock;
        }
        Some(record)
    }
}
