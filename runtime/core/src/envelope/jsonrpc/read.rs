use serde::de::IgnoredAny;
use serde::Deserialize;

use crate::contract::{MethodName, Outcome};

/// What a frame holds: the members `W` asked for, each read or checked once.
/// A payload is the frame's own text, so nothing is copied.
#[derive(Default)]
pub(super) struct Message<'f> {
    pub(super) method: Option<&'f str>,
    pub(super) params: Option<&'f str>,
    /// `Some(None)` for `"id": null`, which a request and a result refuse.
    pub(super) id: Option<Option<u64>>,
    pub(super) result: Option<&'f str>,
    pub(super) error: Option<ErrIn<'f>>,
}

pub(super) struct ErrIn<'f> {
    code: i64,
    data: Option<&'f str>,
}

/// The members a reader asks for. Any other is checked to be JSON and ignored,
/// repeated or not, as JSON-RPC 2.0 has unknown members.
#[derive(Clone, Copy)]
pub(super) struct Wants {
    pub(super) call: bool,
    pub(super) outcome: bool,
}

/// A member's name, of a message or of its error.
#[derive(Clone, Copy, PartialEq)]
enum Name {
    Version,
    Method,
    Params,
    Id,
    Result,
    Error,
    Code,
    Message,
    Data,
    Other,
}

/// `"jsonrpc": "2.0"`, which every JSON-RPC 2.0 message carries: a frame
/// without it, or naming another version, is refused (runtime#75).
struct Version;

/// Any JSON string, read without keeping it.
struct Text;

/// Reads a string and hands it to `read`, without allocating: decoding a
/// frame allocates nothing.
struct StrVisitor<T>(fn(&str) -> Option<T>);

impl<T> serde::de::Visitor<'_> for StrVisitor<T> {
    type Value = T;

    fn expecting(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.write_str("a string")
    }

    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<T, E> {
        (self.0)(v).ok_or_else(|| E::custom("unexpected string"))
    }
}

/// Every name, as peers write it. None needs an escape.
const NAMES: [(&str, Name); 9] = [
    ("jsonrpc", Name::Version),
    ("method", Name::Method),
    ("params", Name::Params),
    ("id", Name::Id),
    ("result", Name::Result),
    ("error", Name::Error),
    ("code", Name::Code),
    ("message", Name::Message),
    ("data", Name::Data),
];

impl Name {
    fn of(name: &str) -> Name {
        let known = NAMES.iter().find(|(known, _)| *known == name);
        known.map_or(Name::Other, |(_, name)| *name)
    }
}

impl<'de> Deserialize<'de> for Name {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_str(StrVisitor(|name| Some(Name::of(name))))
    }
}

impl<'de> Deserialize<'de> for Version {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_str(StrVisitor(|v| (v == "2.0").then_some(Version)))
    }
}

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_str(StrVisitor(|_| Some(Text)))
    }
}

/// Reads JSON text from the front, one value at a time. `serde_json` reads
/// and checks every value, and this looks at what stands between them. The few
/// short values nearly every frame has, spelled the plain way, are recognised
/// here instead: starting `serde_json` for each costs more than a small frame.
struct Reader<'f> {
    rest: &'f str,
}

impl<'f> Reader<'f> {
    /// The next byte that isn't whitespace, left in place.
    fn peek(&mut self) -> Option<u8> {
        loop {
            match self.rest.as_bytes().first()? {
                b' ' | b'\n' | b'\t' | b'\r' => self.rest = &self.rest[1..],
                byte => return Some(*byte),
            }
        }
    }

    /// Takes `byte`, an ASCII one, if it's next.
    fn take(&mut self, byte: u8) -> Option<()> {
        (self.peek()? == byte).then(|| self.rest = &self.rest[1..])
    }

    /// The next value, and its text.
    fn value<T: Deserialize<'f>>(&mut self) -> Option<(T, &'f str)> {
        self.peek()?;
        let mut values = serde_json::Deserializer::from_str(self.rest).into_iter::<T>();
        let value = values.next()?.ok()?;
        let (text, rest) = self.rest.split_at(values.byte_offset());
        self.rest = rest;
        Some((value, text))
    }

    /// A member's name. One with an escape, or any this doesn't know, is
    /// `serde_json`'s to read.
    fn name(&mut self) -> Option<Name> {
        self.peek()?;
        let plain = self.rest.strip_prefix('"').and_then(|text| {
            let end = text.bytes().take(8).position(|byte| byte == b'"')?;
            Some((Name::of(text.get(..end)?), &text[end + 1..]))
        });
        match plain {
            Some((name, rest)) if name != Name::Other => {
                self.rest = rest;
                Some(name)
            }
            _ => Some(self.value::<Name>()?.0),
        }
    }

    /// The version, `"2.0"` in any spelling.
    fn version(&mut self) -> Option<Version> {
        self.peek()?;
        if let Some(rest) = self.rest.strip_prefix("\"2.0\"") {
            self.rest = rest;
            return Some(Version);
        }
        Some(self.value::<Version>()?.0)
    }

    /// An `id`: a `u64`, or `null`. Up to 19 digits always fit one.
    fn id(&mut self) -> Option<Option<u64>> {
        self.peek()?;
        let bytes = self.rest.as_bytes();
        let digits = bytes
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        let plain = matches!(bytes.get(digits), Some(b',' | b'}'))
            && (digits == 1 || (2..=19).contains(&digits) && bytes[0] != b'0');
        if !plain {
            return Some(self.value::<Option<u64>>()?.0);
        }
        let id = bytes[..digits]
            .iter()
            .fold(0, |id, digit| id * 10 + u64::from(digit - b'0'));
        self.rest = &self.rest[digits..];
        Some(Some(id))
    }

    /// The text of the next value, which is checked to be one.
    fn raw(&mut self) -> Option<&'f str> {
        Some(self.value::<IgnoredAny>()?.1)
    }

    /// The next value into `slot`, or `None` if it's there already: a member
    /// written twice is refused, since a peer could read the other one.
    fn once<T>(slot: &mut Option<T>, value: Option<T>) -> Option<()> {
        if slot.is_some() {
            return None;
        }
        *slot = Some(value?);
        Some(())
    }

    /// Reads an object, calling `member` with each name to read its value.
    /// Only an object: no list is a JSON-RPC 2.0 message or error.
    fn object(&mut self, mut member: impl FnMut(&mut Self, Name) -> Option<()>) -> Option<()> {
        self.take(b'{')?;
        if self.take(b'}').is_some() {
            return Some(());
        }
        loop {
            let name = self.name()?;
            self.take(b':')?;
            member(self, name)?;
            if self.take(b',').is_none() {
                return self.take(b'}');
            }
        }
    }

    fn error(&mut self) -> Option<ErrIn<'f>> {
        let (mut code, mut message, mut data) = (None, None, None);
        self.object(|r, name| match name {
            Name::Code => Self::once(&mut code, r.value().map(|(code, _)| code)),
            // Required, and a string: an error object without one isn't
            // JSON-RPC 2.0. Its text is the sender's, not the schema's, so it
            // isn't kept.
            Name::Message => Self::once(&mut message, r.value::<Text>()),
            Name::Data => Self::once(&mut data, r.raw()),
            _ => r.raw().map(|_| ()),
        })?;
        message?;
        Some(ErrIn {
            code: code?,
            data: data.filter(|data| *data != "null"),
        })
    }
}

/// Reads a frame, an object. JSON text is UTF-8 (RFC 8259 §8.1), all of it:
/// serde_json checks only the strings it reads, and skips a member nobody asked
/// for without looking, so the whole frame is checked first. Read from a `str`,
/// serde_json then doesn't check its strings again.
pub(super) fn parse(frame: &[u8], wants: Wants) -> Option<Message<'_>> {
    let mut reader = Reader {
        rest: core::str::from_utf8(frame).ok()?,
    };
    let mut message = Message::default();
    let mut version = None;
    reader.object(|r, name| match name {
        Name::Version => Reader::once(&mut version, r.version()),
        Name::Id => Reader::once(&mut message.id, r.id()),
        Name::Method if wants.call => Reader::once(&mut message.method, r.raw()),
        Name::Params if wants.call => Reader::once(&mut message.params, r.raw()),
        Name::Result if wants.outcome => Reader::once(&mut message.result, r.raw()),
        Name::Error if wants.outcome => Reader::once(&mut message.error, r.error()),
        _ => r.raw().map(|_| ()),
    })?;
    version?;
    // Only whitespace may follow.
    reader.peek().is_none().then_some(message)
}

/// A request's params, which JSON-RPC 2.0 has be an array or an object
/// when given at all. `null` isn't that, and this envelope leaves `params` out
/// for none, but it's read as none: it wrote `null` before spec 0.8, and other
/// peers do. Both are given as the same static bytes, not the frame's, which is
/// how the C ABI tells a body the frame has from one it doesn't.
pub(super) fn params_of(params: Option<&str>) -> Option<&[u8]> {
    match params {
        None | Some("null") => Some(b"null"),
        Some(text) if text.starts_with(['[', '{']) => Some(text.as_bytes()),
        Some(_) => None,
    }
}

/// A JSON-RPC 2.0 error whose `id` is `null`, which is how the specification
/// has a peer answer a request it couldn't read. No other frame has a `null` id:
/// a request's is refused, and so is a `result`'s.
pub(super) fn is_peer_refusal(frame: &[u8]) -> bool {
    parse(frame, super::OUTCOME)
        .is_some_and(|m| m.error.is_some() && m.result.is_none() && m.id == Some(None))
}

/// A response has its `result` or its `error`, never both. With neither it's no
/// response, which is what a request reads as. With both it's refused even when
/// the `result` is `null`: a payload of `null,"error":{...}` would otherwise
/// turn a result into an error.
pub(super) fn one_outcome(result: Option<&str>, error: Option<&ErrIn<'_>>) -> Option<()> {
    (result.is_some() != error.is_some()).then_some(())
}

/// A response's outcome, from its `result` or `error`.
pub(super) fn outcome_of<'f>(result: Option<&'f str>, error: Option<ErrIn<'f>>) -> Outcome<'f> {
    match error {
        Some(e) => match u16::try_from(e.code) {
            Ok(id) => Outcome::Err {
                id,
                body: e.data.map(str::as_bytes).unwrap_or(b"null"),
            },
            // An ordinal is a `u16`, so it is always in `0..=65535`. Anything
            // outside that — JSON-RPC's reserved negatives, `-32603` among
            // them, or a code too wide to be an ordinal — is not a schema
            // error this wire can name, so it is a fault.
            Err(_) => Outcome::Fault,
        },
        // A `null` result is given as the same static bytes as absent data.
        None => Outcome::Ok(match result {
            Some(result) if result != "null" => result.as_bytes(),
            _ => b"null",
        }),
    }
}

/// The method a request names, from its `method` member, which must be a
/// string. It's read as written, so a name in any JSON spelling is borrowed
/// from the frame rather than copied out to unescape it.
pub(super) fn method_of(method: &str) -> Option<MethodName<'_>> {
    let text = method.strip_prefix('"')?.strip_suffix('"')?;
    MethodName::from_json(text)
}
