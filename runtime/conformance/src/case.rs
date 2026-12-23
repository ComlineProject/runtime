// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The case format: a case's operation and its input, typed by op.
//!
//! The files and the ops protocol hold an input as JSON; [`Input::parse`] is
//! the one place it's read, so nothing past it looks fields up by name.

use core::fmt::Write as _;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value as Json;

use comline_runtime::handshake::v2::Message;

#[cfg(not(feature = "std"))]
use crate::prelude::*;
use crate::handshake2::NegotiateIn;
use crate::{decimal, Type, Value};

/// Bytes as lowercase hex, in vectors.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Hex(pub Vec<u8>);

/// `bytes` as lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

impl Serialize for Hex {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hex(&self.0))
    }
}

impl<'de> Deserialize<'de> for Hex {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        fn digit(b: u8) -> Option<u8> {
            match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                _ => None,
            }
        }
        let s = String::deserialize(d)?;
        let s = s.as_bytes();
        if s.len() % 2 != 0 {
            return Err(D::Error::custom("odd-length hex"));
        }
        s.as_chunks::<2>()
            .0
            .iter()
            .map(|&[high, low]| Some(digit(high)? << 4 | digit(low)?))
            .collect::<Option<_>>()
            .map(Hex)
            .ok_or_else(|| D::Error::custom("not lowercase hex"))
    }
}

/// One vector: an operation's input and the exact bytes it must produce and
/// decode from, or (`expect: "reject"`) bytes the operation must refuse.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "CaseWire", into = "CaseWire")]
pub struct Case {
    pub id: String,
    /// The operation and its input; for a rejection, only what selects the
    /// decoder (an envelope's name).
    pub input: Input,
    pub bytes: Hex,
    pub expect: Expect,
    pub compare: Compare,
}

impl Case {
    pub fn op(&self) -> Op {
        self.input.op()
    }
}

/// A case as a file holds it.
#[derive(Serialize, Deserialize)]
struct CaseWire {
    id: String,
    op: Op,
    #[serde(default, skip_serializing_if = "Json::is_null")]
    input: Json,
    /// Every op but `size`, whose witnesses each have their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bytes: Option<Hex>,
    #[serde(default, skip_serializing_if = "Expect::is_exact")]
    expect: Expect,
    #[serde(default, skip_serializing_if = "Compare::is_bytes")]
    compare: Compare,
}

impl TryFrom<CaseWire> for Case {
    type Error = String;

    fn try_from(case: CaseWire) -> Result<Self, String> {
        let input =
            Input::parse(case.op, &case.input).map_err(|e| format!("case `{}`: {e}", case.id))?;
        let bytes = match (case.op, case.bytes) {
            (Op::Size, None) if case.expect.is_exact() && case.compare.is_bytes() => Hex::default(),
            (Op::Size, _) => {
                return Err(format!(
                    "case `{}`: a `size` case has no `bytes`, `expect` or `compare`",
                    case.id
                ))
            }
            (_, Some(bytes)) => bytes,
            (_, None) => return Err(format!("case `{}`: no `bytes`", case.id)),
        };
        Ok(Case {
            id: case.id,
            input,
            bytes,
            expect: case.expect,
            compare: case.compare,
        })
    }
}

impl From<Case> for CaseWire {
    fn from(case: Case) -> Self {
        let op = case.input.op();
        CaseWire {
            id: case.id,
            op,
            input: crate::to_json(&case.input),
            bytes: (op != Op::Size).then_some(case.bytes),
            expect: case.expect,
            compare: case.compare,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    /// `{name}` → the hash, 8 bytes little-endian. Encode only.
    NameHash,
    /// `{ir_hash, wire_format, envelope, capabilities}`, names unhashed.
    Handshake,
    /// `{ir_hash, wire_format, envelope, capabilities}`, one end's own
    /// declaration (`comline.handshake@1`'s), and `bytes`, the frame its peer sent.
    /// Decoding checks the peer's frame against the input: it's accepted,
    /// and gives the input back, when the schema fingerprint, format and
    /// envelope agree (capability bits may differ), and refused otherwise.
    /// Decode only. A handshake profile's facts are about this.
    HandshakeCheck,
    /// A [`Reply`].
    Outcome,
    /// `{envelope}`, and `bytes`, a frame that isn't a response to any one
    /// call: the peer saying it couldn't read a request (JSON-RPC's error with
    /// a `null` id). Decoding accepts it and gives the input back. Decode only.
    PeerRefusal,
    /// `{envelope, call_id, method, request_id, format, params}`. Decoding
    /// yields the call (the id for `comline.call` envelope, the method for
    /// JSON-RPC), the request id, and `params` encoded in `format`. An envelope
    /// that carries the protocol (`comline.call@2`) has a `protocol` number too.
    Request,
    /// `{envelope, request_id}` and a [`Reply`], plus `protocol` for a
    /// envelope that carries it.
    Response,
    /// `{format, value}` → the encoded value. Encode only.
    Encode,
    /// `{format, type, value}`: decoding `bytes` as `type` gives `value`.
    /// Decode only: the bytes were written by a different type (a field
    /// more, a variant reordered), which is what a profile fact is about.
    /// A rejection's input is `{format, type}`.
    Decode,
    /// `{len, max}` → the 4-byte length prefix of a `len`-byte frame on a
    /// byte stream, under the limit `max`. Decoding reads the prefix back.
    /// A rejection's bytes are a prefix over `max`; its input is
    /// `{len, max}` too, and encoding it must fail as well.
    StreamPrefix,
    /// `{max, frames, rest, needed}` → a byte stream: each of `frames`
    /// (hex) behind its length prefix, then `rest`, the start of a frame
    /// not yet whole. Decoding splits the stream frame by frame under the
    /// limit `max`; `needed` is how many bytes the incomplete frame in
    /// `rest` takes in all, prefix included, or 0 while its prefix is
    /// incomplete. A rejection's bytes declare a frame over `max`; its
    /// input is `{max}`.
    StreamSplit,
    /// A `comline.handshake@2` message, `{"type": "hello" | "answer" | "verdict",
    /// "message": {...}}`, as `comline_runtime::handshake::v2::Message`
    /// serialises it. Encode and decode.
    Handshake2Message,
    /// One `comline.handshake@2` negotiation step, `{step, side, params, local,
    /// pending, reply, result}`, and `bytes`, the message the peer sent.
    /// Decoding runs the step and gives the input back when its `reply` (the
    /// message this end sends, or `null`) and `result` (`{"accepted":
    /// {...}}` or `{"refused": {reason, side, protocol}}`) are what the
    /// runtime concludes. Decode only. `comline.handshake@2`'s profile facts are
    /// about this.
    Handshake2Negotiate,
    /// `{format, type, min, max, witnesses}`: how many bytes `type` takes in
    /// `format`, at least `min` and at most `max` (`null`: no bound), and
    /// values that write to the ends of that, each with its `bytes`. A case
    /// has no `bytes` of its own: it asks to encode each witness's `value`
    /// as `type`, which must give the witness's `bytes` exactly (see
    /// [`SizeIn`]). An implementation is asked those encodes (`encode`
    /// questions), never a `size`. Encode only.
    Size,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Expect {
    /// Encoding the input gives `bytes`, and decoding `bytes` gives the input.
    #[default]
    Exact,
    /// Decoding `bytes` fails.
    Reject,
    /// Decoding `bytes` gives the input, though encoding the input needn't
    /// give `bytes`: a frame a runtime must read and has no reason to write.
    Accept,
}

impl Op {
    /// Whether a case of this op only asks to decode its bytes, never to
    /// encode its input.
    pub fn decode_only(self) -> bool {
        matches!(
            self,
            Op::Decode | Op::HandshakeCheck | Op::Handshake2Negotiate | Op::PeerRefusal
        )
    }
}

impl Expect {
    pub(crate) fn is_exact(&self) -> bool {
        *self == Expect::Exact
    }
}

/// How a runtime's output must match a case's bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Compare {
    /// Byte for byte.
    #[default]
    Bytes,
    /// As JSON values (RFC 8259), for bytes that are JSON text: whitespace
    /// and object member order don't matter, and numbers compare as exact
    /// decimals, so `1` equals `1.0` but `9007199254740992` doesn't equal
    /// `9007199254740993`. The same holds for JSON carried inside the frame:
    /// JSON-RPC params, results and error data. `comline-runtime`, the
    /// reference, reproduces the bytes exactly, except for a `found-*` case
    /// that spells a string another way.
    Json,
}

impl Compare {
    pub(crate) fn is_bytes(&self) -> bool {
        *self == Compare::Bytes
    }
}

/// A response's outcome, as `outcome` and `response` inputs carry it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reply {
    Ok { payload: Hex },
    Err { id: u16, body: Hex },
    Fault,
}

/// A case's operation and its input. Serializes as the input alone, which
/// is how the files and the ops protocol hold it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
#[allow(clippy::large_enum_variant)] // Cases are few, and held whole.
pub enum Input {
    NameHash(NameHashIn),
    /// `None` for a rejection, which only decodes.
    Handshake(Option<HandshakeIn>),
    HandshakeCheck(HandshakeIn),
    /// `None` for a rejection, which only decodes.
    Outcome(Option<Reply>),
    Request(Framed<RequestIn>),
    Response(Framed<ResponseIn>),
    PeerRefusal(PeerRefusalIn),
    Encode(EncodeIn),
    Decode(DecodeIn),
    StreamPrefix(StreamPrefixIn),
    StreamSplit(StreamSplit),
    /// `None` for a rejection, which only decodes.
    Handshake2Message(Option<Message>),
    Handshake2Negotiate(NegotiateIn),
    Size(SizeIn),
}

impl Input {
    pub fn op(&self) -> Op {
        match self {
            Input::NameHash(_) => Op::NameHash,
            Input::Handshake(_) => Op::Handshake,
            Input::HandshakeCheck(_) => Op::HandshakeCheck,
            Input::Outcome(_) => Op::Outcome,
            Input::Request(_) => Op::Request,
            Input::Response(_) => Op::Response,
            Input::PeerRefusal(_) => Op::PeerRefusal,
            Input::Encode(_) => Op::Encode,
            Input::Decode(_) => Op::Decode,
            Input::StreamPrefix(_) => Op::StreamPrefix,
            Input::StreamSplit(_) => Op::StreamSplit,
            Input::Handshake2Message(_) => Op::Handshake2Message,
            Input::Handshake2Negotiate(_) => Op::Handshake2Negotiate,
            Input::Size(_) => Op::Size,
        }
    }

    /// Reads `op`'s input. What it can't hold (an unknown field, a value
    /// spelled another way) is refused rather than dropped: an input is
    /// sent to implementations and compared with what they give back.
    pub fn parse(op: Op, input: &Json) -> Result<Input, String> {
        fn read<'a, T: Deserialize<'a>>(input: &'a Json) -> Result<T, String> {
            T::deserialize(input).map_err(|e| format!("bad input: {e}"))
        }
        let parsed = match op {
            Op::NameHash => Input::NameHash(read(input)?),
            Op::Handshake => Input::Handshake(read(input)?),
            Op::HandshakeCheck => Input::HandshakeCheck(read(input)?),
            Op::Outcome => Input::Outcome(read(input)?),
            Op::Request if only_key(input, "envelope") => Input::Request(read(input)?),
            Op::Request => Input::Request(Framed::Full(read(input)?)),
            Op::Response if only_key(input, "envelope") => Input::Response(read(input)?),
            Op::Response => Input::Response(Framed::Full(read(input)?)),
            Op::PeerRefusal => Input::PeerRefusal(read(input)?),
            Op::Encode => Input::Encode(read(input)?),
            Op::Decode => Input::Decode(read(input)?),
            Op::StreamPrefix => Input::StreamPrefix(read(input)?),
            Op::StreamSplit if only_key(input, "max") => Input::StreamSplit(read(input)?),
            Op::StreamSplit => Input::StreamSplit(StreamSplit::Frames(read(input)?)),
            Op::Handshake2Message => Input::Handshake2Message(read(input)?),
            Op::Handshake2Negotiate => Input::Handshake2Negotiate(read(input)?),
            Op::Size => Input::Size(read(input)?),
        };
        if same_shape(input, &crate::to_json(&parsed)) {
            Ok(parsed)
        } else {
            Err(format!(
                "bad input: not a `{}` input: {input}",
                crate::to_json(&op).as_str().unwrap_or_default()
            ))
        }
    }

    /// Whether `answer`, a decode's answer in JSON, gives this input back.
    /// Numbers compare as what they hold, so `1` is `{"f64": 1.0}`'s value
    /// from an implementation that doesn't keep them apart.
    pub fn given_back_by(&self, answer: &Json) -> bool {
        Input::parse(self.op(), answer).is_ok_and(|given| given == *self)
    }
}

fn only_key(input: &Json, key: &str) -> bool {
    input
        .as_object()
        .is_some_and(|o| o.len() == 1 && o.contains_key(key))
}

/// Whether `input` holds what `parsed`, the same input read and written
/// back, holds: the same members, and the same text and elements. Numbers
/// were checked by reading them into their types.
fn same_shape(input: &Json, parsed: &Json) -> bool {
    match (input, parsed) {
        (Json::Number(_), Json::Number(_)) => true,
        (Json::Array(a), Json::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_shape(a, b))
        }
        (Json::Object(a), Json::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, v)| b.get(k).is_some_and(|w| same_shape(v, w)))
        }
        _ => input == parsed,
    }
}

/// A `request` or `response` input, or, for a rejection, only the envelope
/// that selects the decoder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Framed<T> {
    Full(T),
    Selector { envelope: String },
}

/// A `peer_refusal` input: the envelope that selects the decoder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerRefusalIn {
    pub envelope: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NameHashIn {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HandshakeIn {
    #[serde(with = "decimal")]
    pub ir_hash: u64,
    pub wire_format: String,
    pub envelope: String,
    pub capabilities: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestIn {
    pub envelope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<u16>,
    pub call_id: u16,
    pub method: String,
    #[serde(with = "decimal")]
    pub request_id: u64,
    /// A one-way call, on a connection: JSON-RPC sends it as a notification,
    /// with no `id` (and decoding one gives `request_id` 0).
    #[serde(default, skip_serializing_if = "is_false")]
    pub one_way: bool,
    pub format: String,
    pub params: Value,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResponseIn {
    pub envelope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<u16>,
    #[serde(with = "decimal")]
    pub request_id: u64,
    #[serde(flatten)]
    pub reply: Reply,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamPrefixIn {
    pub len: u64,
    pub max: u64,
}

/// A `stream_split` input, or, for a rejection, only the limit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StreamSplit {
    Frames(StreamSplitIn),
    Limit { max: u64 },
}

impl StreamSplit {
    pub fn max(&self) -> u64 {
        match self {
            StreamSplit::Frames(input) => input.max,
            StreamSplit::Limit { max } => *max,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamSplitIn {
    pub max: u64,
    pub frames: Vec<Hex>,
    pub rest: Hex,
    pub needed: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EncodeIn {
    pub format: String,
    /// The type the value is encoded as, when its bounds matter: encoding
    /// a value over them must fail (a rejection), and one within them gives
    /// the bytes. Without it, the value's own shape is its type.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub ty: Option<Type>,
    pub value: Value,
}

/// A `size` case's input: the range of bytes a type takes in a format, and
/// the values that show it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SizeIn {
    pub format: String,
    /// The type, in `decode`'s notation, and `{"fixed_string": {"len": N}}`
    /// for `char[N]`.
    #[serde(rename = "type")]
    pub ty: Type,
    pub min: u64,
    /// `None` (`null`) where no bound holds.
    pub max: Option<u64>,
    /// `max` is only a bound, which no value is known to reach.
    #[serde(default, skip_serializing_if = "is_false")]
    pub upper_bound: bool,
    pub witnesses: Witnesses,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Witnesses {
    /// Takes exactly `min` bytes.
    pub min: Witness,
    /// Takes exactly `max` bytes; there is none where `max` is `null` or
    /// only an upper bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<Witness>,
    /// Take from `min` to `max` bytes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub between: Vec<Witness>,
}

/// A value of a `size` case's type, and exactly what it encodes to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Witness {
    pub value: Value,
    pub bytes: Hex,
}

impl SizeIn {
    /// Every witness, in the order a case asks for them: `min`, `max`, then
    /// those `between`.
    pub fn witnesses(&self) -> impl Iterator<Item = &Witness> {
        core::iter::once(&self.witnesses.min)
            .chain(&self.witnesses.max)
            .chain(&self.witnesses.between)
    }

    /// What the case says of itself, whatever the format writes: `min`'s
    /// witness takes exactly `min` bytes and `max`'s exactly `max`, one is
    /// there only where `max` is a number no bound stands for, every other
    /// witness is in range, and the range isn't empty.
    pub fn consistent(&self) -> Result<(), String> {
        let len = |w: &Witness| w.bytes.0.len() as u64;
        if self.max.is_some_and(|max| max < self.min) {
            return Err(format!("`max` {:?} is under `min` {}", self.max, self.min));
        }
        if len(&self.witnesses.min) != self.min {
            return Err(format!(
                "the `min` witness is {} bytes, `min` says {}",
                len(&self.witnesses.min),
                self.min
            ));
        }
        match (&self.witnesses.max, self.max, self.upper_bound) {
            (Some(w), Some(max), false) if len(w) != max => {
                return Err(format!("the `max` witness is {} bytes, `max` says {max}", len(w)))
            }
            (Some(_), Some(_), false) => {}
            (None, Some(_), false) => return Err("`max` has no witness".into()),
            (None, _, _) => {}
            (Some(_), _, _) => return Err("a `max` witness, where no value reaches `max`".into()),
        }
        for w in &self.witnesses.between {
            if len(w) < self.min || self.max.is_some_and(|max| len(w) > max) {
                return Err(format!(
                    "a `between` witness of {} bytes is outside {}..{}",
                    len(w),
                    self.min,
                    self.max.map_or("".into(), |m| m.to_string())
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecodeIn {
    pub format: String,
    #[serde(rename = "type")]
    pub ty: Type,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(text: &str) -> Result<Hex, serde_json::Error> {
        serde_json::from_value(json!(text))
    }

    #[test]
    fn hex_is_lowercase_pairs() {
        assert_eq!(read("00ff").unwrap(), Hex(vec![0, 255]));
        assert_eq!(read("").unwrap(), Hex(vec![]));
        // A slice of `aéb` by bytes lands inside `é`.
        for bad in ["aéb", "+a", "FF", "0", "zz"] {
            assert!(read(bad).is_err(), "{bad}");
        }
        assert_eq!(hex(&[0, 171, 255]), "00abff");
    }

    #[test]
    fn an_input_outside_its_shape_is_refused() {
        let name = json!({ "name": "x" });
        assert!(Input::parse(Op::NameHash, &name).is_ok());
        assert!(Input::parse(Op::NameHash, &json!({ "name": "x", "more": 1 })).is_err());
        assert!(Input::parse(Op::Decode, &json!({})).is_err());
        // A nested field, on a type with no `deny_unknown_fields`.
        let reply = json!({ "envelope": "f", "request_id": "1", "kind": "fault", "more": 1 });
        assert!(Input::parse(Op::Response, &reply).is_err());
        // A spelling the input wouldn't write back.
        let reply = json!({ "envelope": "f", "protocol": null, "request_id": "1", "kind": "fault" });
        assert!(Input::parse(Op::Response, &reply).is_err());
        let id = json!({ "envelope": "f", "request_id": "01", "kind": "fault" });
        assert!(Input::parse(Op::Response, &id).is_err());
    }

    #[test]
    fn a_rejection_input_is_only_what_selects_the_decoder() {
        let selector = json!({ "envelope": "f" });
        assert_eq!(
            Input::parse(Op::Request, &selector).unwrap(),
            Input::Request(Framed::Selector {
                envelope: "f".into()
            })
        );
        assert_eq!(
            Input::parse(Op::StreamSplit, &json!({ "max": 2 })).unwrap(),
            Input::StreamSplit(StreamSplit::Limit { max: 2 })
        );
        assert_eq!(
            Input::parse(Op::Outcome, &Json::Null).unwrap(),
            Input::Outcome(None)
        );
        // A malformed full input isn't taken for a selector.
        assert!(Input::parse(Op::Request, &json!({ "envelope": "f", "method": "m" })).is_err());
    }

    #[test]
    fn a_case_keeps_its_op_and_input_together() {
        let case =
            json!({ "id": "a/b", "op": "name_hash", "input": { "name": "x" }, "bytes": "00" });
        let parsed: Case = serde_json::from_value(case.clone()).unwrap();
        assert_eq!(parsed.op(), Op::NameHash);
        assert_eq!(serde_json::to_value(&parsed).unwrap(), case);

        let wrong = json!({ "id": "a/b", "op": "decode", "input": { "name": "x" }, "bytes": "00" });
        let error = serde_json::from_value::<Case>(wrong)
            .unwrap_err()
            .to_string();
        assert!(error.contains("case `a/b`"), "{error}");
    }

    #[test]
    fn an_answer_gives_back_the_input_by_value() {
        let input = |f64: Json| json!({ "format": "json@1", "value": { "f64": f64 } });
        let held = Input::parse(Op::Encode, &input(json!(1.0))).unwrap();
        assert!(held.given_back_by(&input(json!(1))));
        assert!(!held.given_back_by(&input(json!(2))));
        let mut more = input(json!(1.0));
        more["more"] = json!(1);
        assert!(!held.given_back_by(&more));
    }
}
