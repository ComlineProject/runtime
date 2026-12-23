// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A wire name's profile (`profiles/<name>.json`): facts about how it
//! encodes, which the version comparison turns into bumps. Each fact names
//! the vector cases that prove it.

use comline_catalog::fact;
use serde::{Deserialize, Serialize};

use comline_runtime::contract::{
    HandshakeFrame, ENVELOPE_CALL1, ENVELOPE_CALL2, ENVELOPE_CALL3, ENVELOPE_JSONRPC, FORMAT_JSON,
    FORMAT_MSGPACK, FORMAT_PACKED,
};

use crate::engine::encode_with;
#[cfg(not(feature = "std"))]
use crate::prelude::*;
use crate::handshake2;
use crate::{Case, Expect, Framed, Input, Op, Reply, RequestIn, ResponseIn, Value};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    pub name: String,
    #[serde(flatten)]
    pub facts: Facts,
}

impl Profile {
    pub fn kind(&self) -> ProfileKind {
        match self.facts {
            Facts::Format(_) => ProfileKind::Format,
            Facts::Envelope(_) => ProfileKind::Envelope,
            Facts::Handshake(_) => ProfileKind::Handshake,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileKind {
    Format,
    Envelope,
    /// A handshake: what it establishes between the two ends. A fact that
    /// establishes a guarantee, left out or stated `false`, isn't
    /// established, and the schema has to give it up (`@unverified`). Its
    /// other fact, `schema_comparison`, takes a value and may be left out.
    Handshake,
}

/// What a profile of each kind states. The set is fixed: a new fact is a
/// change to the comparison too.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "facts", rename_all = "snake_case")]
pub enum Facts {
    Format(FormatFacts),
    Envelope(EnvelopeFacts),
    Handshake(HandshakeFacts),
}

impl Facts {
    /// Every fact stated, by name, with the cases that prove it.
    pub fn stated(&self) -> Vec<(Fact, &[String])> {
        fn of<T: Copy>(fact: fn(T) -> Fact, stated: &Stated<T>) -> (Fact, &[String]) {
            (fact(stated.value), &stated.proven_by)
        }
        match self {
            Facts::Format(f) => vec![
                of(Fact::EnumVariants, &f.enum_variants),
                of(Fact::IntegerWidth, &f.integer_width),
                of(Fact::MissingOptional, &f.missing_optional),
                of(Fact::Output, &f.output),
                of(Fact::StructFields, &f.struct_fields),
                of(Fact::UnknownField, &f.unknown_field),
                of(Fact::UnknownVariant, &f.unknown_variant),
            ],
            Facts::Envelope(f) => vec![
                of(Fact::Calls, &f.calls),
                of(Fact::Directions, &f.directions),
                of(Fact::Errors, &f.errors),
                of(Fact::Payload, &f.payload),
                of(Fact::Protocol, &f.protocol),
            ],
            Facts::Handshake(f) => [
                f.wire_agreement
                    .as_ref()
                    .map(|s| of(Fact::WireAgreement, s)),
                f.schema_agreement
                    .as_ref()
                    .map(|s| of(Fact::SchemaAgreement, s)),
                f.schema_comparison
                    .as_ref()
                    .map(|s| of(Fact::SchemaComparison, s)),
            ]
            .into_iter()
            .flatten()
            .collect(),
        }
    }
}

/// The profile of an official wire name, as shipped in `profiles/`.
fn official(name: &str) -> Option<Profile> {
    let text = match name {
        FORMAT_JSON => include_str!("../spec/profiles/json@1.json"),
        FORMAT_MSGPACK => include_str!("../spec/profiles/msgpack@1.json"),
        FORMAT_PACKED => include_str!("../spec/profiles/comline.packed@1.json"),
        ENVELOPE_CALL1 => include_str!("../spec/profiles/comline.call@1.json"),
        ENVELOPE_CALL2 => include_str!("../spec/profiles/comline.call@2.json"),
        ENVELOPE_CALL3 => include_str!("../spec/profiles/comline.call@3.json"),
        ENVELOPE_JSONRPC => include_str!("../spec/profiles/jsonrpc@1.json"),
        _ => return None,
    };
    Some(serde_json::from_str(text).expect("an official profile parses"))
}

/// What the official envelope `name` requires of a payload.
pub(crate) fn official_payload(name: &str) -> Option<Payload> {
    match official(name)?.facts {
        Facts::Envelope(f) => Some(f.payload.value),
        _ => None,
    }
}

/// What the official format `name` writes.
pub(crate) fn official_output(name: &str) -> Option<Output> {
    match official(name)?.facts {
        Facts::Format(f) => Some(f.output.value),
        _ => None,
    }
}

/// A format states every fact.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormatFacts {
    pub struct_fields: Stated<StructFields>,
    pub unknown_field: Stated<UnknownField>,
    pub missing_optional: Stated<MissingOptional>,
    pub enum_variants: Stated<EnumVariants>,
    pub unknown_variant: Stated<UnknownVariant>,
    pub integer_width: Stated<IntegerWidth>,
    pub output: Stated<Output>,
}

/// An envelope states every fact.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvelopeFacts {
    pub calls: Stated<Calls>,
    pub directions: Stated<Directions>,
    pub errors: Stated<Errors>,
    pub payload: Stated<Payload>,
    pub protocol: Stated<Protocol>,
}

/// A handshake may leave a fact out. `schema_agreement` and
/// `wire_agreement` are booleans, which read as `false` (not established)
/// when left out. `schema_comparison` takes a value, and reads as the
/// catalog's default for it ([`SchemaComparison::DEFAULT`]) when left out.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandshakeFacts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_agreement: Option<Stated<bool>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire_agreement: Option<Stated<bool>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_comparison: Option<Stated<SchemaComparison>>,
}

impl HandshakeFacts {
    /// What the handshake compares to judge two ends' schemas: the value it
    /// states, or the catalog's default when it doesn't. Only
    /// [`SchemaComparison::PerProtocol`] can carry sets of protocols.
    pub fn schema_comparison(&self) -> SchemaComparison {
        self.schema_comparison
            .as_ref()
            .map_or(SchemaComparison::DEFAULT, |stated| stated.value)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stated<T> {
    pub value: T,
    /// The cases that prove it. A handshake fact stated `false` claims
    /// nothing, so it names none.
    #[serde(default)]
    pub proven_by: Vec<String>,
}

/// Each fact's values, typed. The proving logic matches on them, so they're
/// written out; `FACT` is the fact's catalog id, and a test holds `ALL` to
/// the catalog's values for it, in order.
macro_rules! fact_values {
    ($($name:ident = $fact:path { $($variant:ident = $text:literal),+ $(,)? })+) => {$(
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant),+
        }

        impl $name {
            /// The fact these are values of.
            pub const FACT: &'static str = $fact;
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text),+
                }
            }
        }
    )+};
}

fact_values! {
    StructFields = fact::STRUCT_FIELDS { ByPosition = "by_position", ByName = "by_name" }
    UnknownField = fact::UNKNOWN_FIELD { Rejected = "rejected", Ignored = "ignored" }
    MissingOptional = fact::MISSING_OPTIONAL { Rejected = "rejected", Absent = "absent" }
    EnumVariants = fact::ENUM_VARIANTS { ByName = "by_name", ByIndex = "by_index" }
    UnknownVariant = fact::UNKNOWN_VARIANT { Rejected = "rejected", Tolerated = "tolerated" }
    IntegerWidth = fact::INTEGER_WIDTH { ByValue = "by_value", Exact = "exact" }
    Calls = fact::CALLS { ByIndex = "by_index", ByName = "by_name", ById = "by_id" }
    Directions = fact::DIRECTIONS { Both = "both", One = "one" }
    Errors = fact::ERRORS { ByOrdinal = "by_ordinal", ByName = "by_name" }
    Output = fact::OUTPUT { Bytes = "bytes", Json = "json" }
    Payload = fact::PAYLOAD { Opaque = "opaque", Json = "json" }
    Protocol = fact::PROTOCOL { Named = "named", Unnamed = "unnamed" }
    SchemaComparison = fact::SCHEMA_COMPARISON { PerProtocol = "per_protocol", WholeSchema = "whole_schema" }
}

impl SchemaComparison {
    /// What a handshake profile that doesn't state `schema_comparison` is read
    /// as; a test holds it to the catalog's default.
    pub const DEFAULT: Self = Self::WholeSchema;
}

impl Payload {
    /// Whether this envelope can carry what a format with `output` writes: an
    /// opaque one carries anything, and one that embeds a grammar carries
    /// that grammar. This is the whole rule, so it names no format or envelope.
    pub fn carries(self, output: Output) -> bool {
        match self {
            Payload::Opaque => true,
            Payload::Json => output == Output::Json,
        }
    }

    /// Whether this envelope can carry `params`, a request's encoded params.
    /// JSON-RPC 2.0 has them be an array or an object when given at all;
    /// `null`, like nothing at all, is none, which `jsonrpc@1` leaves out.
    pub fn carries_params(self, params: &[u8]) -> bool {
        match self {
            Payload::Opaque => true,
            Payload::Json => {
                let structured = matches!(params.first(), Some(b'[' | b'{')) || params == b"null";
                params.is_empty() || (structured && is_json(params))
            }
        }
    }
}

fn is_json(bytes: &[u8]) -> bool {
    serde_json::from_slice::<serde::de::IgnoredAny>(bytes).is_ok()
}

/// One stated fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fact {
    StructFields(StructFields),
    UnknownField(UnknownField),
    MissingOptional(MissingOptional),
    EnumVariants(EnumVariants),
    UnknownVariant(UnknownVariant),
    IntegerWidth(IntegerWidth),
    Calls(Calls),
    Directions(Directions),
    Errors(Errors),
    Output(Output),
    Payload(Payload),
    Protocol(Protocol),
    SchemaComparison(SchemaComparison),
    SchemaAgreement(bool),
    WireAgreement(bool),
}

impl Fact {
    /// Its catalog id.
    pub fn name(self) -> &'static str {
        match self {
            Fact::StructFields(_) => StructFields::FACT,
            Fact::UnknownField(_) => UnknownField::FACT,
            Fact::MissingOptional(_) => MissingOptional::FACT,
            Fact::EnumVariants(_) => EnumVariants::FACT,
            Fact::UnknownVariant(_) => UnknownVariant::FACT,
            Fact::IntegerWidth(_) => IntegerWidth::FACT,
            Fact::Calls(_) => Calls::FACT,
            Fact::Directions(_) => Directions::FACT,
            Fact::Errors(_) => Errors::FACT,
            Fact::Output(_) => Output::FACT,
            Fact::Payload(_) => Payload::FACT,
            Fact::Protocol(_) => Protocol::FACT,
            Fact::SchemaComparison(_) => SchemaComparison::FACT,
            Fact::SchemaAgreement(_) => fact::SCHEMA_AGREEMENT,
            Fact::WireAgreement(_) => fact::WIRE_AGREEMENT,
        }
    }

    /// The value as the file spells it.
    pub fn value(self) -> &'static str {
        match self {
            Fact::StructFields(v) => v.as_str(),
            Fact::UnknownField(v) => v.as_str(),
            Fact::MissingOptional(v) => v.as_str(),
            Fact::EnumVariants(v) => v.as_str(),
            Fact::UnknownVariant(v) => v.as_str(),
            Fact::IntegerWidth(v) => v.as_str(),
            Fact::Calls(v) => v.as_str(),
            Fact::Directions(v) => v.as_str(),
            Fact::Errors(v) => v.as_str(),
            Fact::Output(v) => v.as_str(),
            Fact::Payload(v) => v.as_str(),
            Fact::Protocol(v) => v.as_str(),
            Fact::SchemaComparison(v) => v.as_str(),
            Fact::SchemaAgreement(true) | Fact::WireAgreement(true) => "true",
            Fact::SchemaAgreement(false) | Fact::WireAgreement(false) => "false",
        }
    }
}

/// Whether `cases` (a fact's `proven_by`, in order) show `fact`, beyond
/// passing: a rejection where the fact says rejected, the decoded value
/// where it says by name or by position.
pub fn fact_shown(fact: Fact, cases: &[&Case]) -> Result<(), String> {
    let shown = match fact {
        Fact::SchemaAgreement(false) | Fact::WireAgreement(false) => true,
        Fact::SchemaAgreement(true) => agreement_shown(true, cases),
        Fact::WireAgreement(true) => agreement_shown(false, cases),
        Fact::SchemaComparison(comparison) => comparison_shown(comparison, cases),
        _ => {
            let first = cases.first().ok_or("no proving case")?;
            decoding_fact_shown(fact, first, cases)
        }
    };
    if shown {
        Ok(())
    } else {
        Err(format!(
            "its cases don't show `{}: {}`",
            fact.name(),
            fact.value()
        ))
    }
}

fn decoding_fact_shown(fact: Fact, first: &Case, cases: &[&Case]) -> bool {
    let decoded = match &first.input {
        Input::Decode(i) => i.value.as_ref(),
        _ => None,
    };
    let rejected = first.expect == Expect::Reject;
    let point = |x: i32, y: i32| Value::Struct {
        name: "Point".into(),
        fields: vec![("x".into(), Value::I32(x)), ("y".into(), Value::I32(y))],
    };
    let variant =
        |name: &str| matches!(decoded, Some(Value::UnitVariant { variant, .. }) if variant == name);
    match fact {
        Fact::StructFields(StructFields::ByName) => decoded == Some(&point(1, -2)),
        Fact::StructFields(StructFields::ByPosition) => decoded == Some(&point(-2, 1)),
        Fact::EnumVariants(EnumVariants::ByName) => variant("Green"),
        Fact::EnumVariants(EnumVariants::ByIndex) => variant("Red"),
        Fact::UnknownField(UnknownField::Rejected)
        | Fact::MissingOptional(MissingOptional::Rejected)
        | Fact::UnknownVariant(UnknownVariant::Rejected) => rejected,
        Fact::UnknownField(UnknownField::Ignored)
        | Fact::MissingOptional(MissingOptional::Absent)
        | Fact::UnknownVariant(UnknownVariant::Tolerated) => !rejected,
        Fact::IntegerWidth(IntegerWidth::ByValue) => {
            cases.len() == 2 && !rejected && cases[1].expect == Expect::Reject
        }
        Fact::IntegerWidth(IntegerWidth::Exact) => {
            cases.len() == 2 && cases.iter().all(|c| c.expect == Expect::Reject)
        }
        Fact::Calls(calls) => calls_shown(calls, cases),
        Fact::Directions(directions) => directions_shown(directions, cases),
        Fact::Errors(_) => cases.iter().any(|c| carries_error(c)),
        Fact::Output(output) => output_shown(output, cases),
        Fact::Payload(Payload::Opaque) => cases.iter().any(|c| carries_non_json(c)),
        Fact::Payload(Payload::Json) => embedding_shown(cases),
        Fact::Protocol(protocol) => protocol_shown(protocol, cases),
        Fact::SchemaAgreement(_) | Fact::WireAgreement(_) | Fact::SchemaComparison(_) => {
            unreachable!("handshake facts aren't shown by decoding")
        }
    }
}

/// `calls` is shown by the frames: each is an exact request, whose bytes hold
/// its method's name for `by_name` and don't otherwise. Whether a number is an
/// index or a wire number (`by_index`, `by_id`) isn't in the bytes, so the
/// profile's word stands for that.
fn calls_shown(calls: Calls, cases: &[&Case]) -> bool {
    let holds_name = |bytes: &[u8], name: &[u8]| {
        !name.is_empty() && bytes.windows(name.len()).any(|window| window == name)
    };
    cases.iter().all(|case| match &case.input {
        Input::Request(Framed::Full(i)) if case.expect == Expect::Exact => {
            holds_name(&case.bytes.0, i.method.as_bytes()) == (calls == Calls::ByName)
        }
        _ => false,
    })
}

/// `directions` is shown by real frames read the other way. For `both`, the
/// bytes of an exact request are refused as a response, and those of an exact
/// response as a request, so calls can go both ways on one transport. For `one`,
/// such bytes are accepted as the other, so a frame doesn't say which it is.
fn directions_shown(directions: Directions, cases: &[&Case]) -> bool {
    let read_as_other = |expect: Expect, op: Op| {
        cases.iter().any(|read| {
            read.expect == expect
                && read.op() == op
                && cases.iter().any(|frame| {
                    frame.expect == Expect::Exact
                        && matches!(frame.op(), Op::Request | Op::Response)
                        && frame.op() != op
                        && frame.bytes == read.bytes
                })
        })
    };
    match directions {
        Directions::Both => {
            read_as_other(Expect::Reject, Op::Request)
                && read_as_other(Expect::Reject, Op::Response)
        }
        Directions::One => {
            read_as_other(Expect::Accept, Op::Request)
                || read_as_other(Expect::Accept, Op::Response)
        }
    }
}

/// `protocol` is shown by exact requests. For `named`, each one's `protocol`
/// is 128 or more, so its varint takes two bytes or more, and isn't its
/// `call_id`, so its bytes can't hold it as the function's number; and its
/// bytes hold that number's varint (LEB128) at a byte boundary. A request that
/// holds the protocol is one that names it. For `unnamed`, each one's input has
/// no `protocol`, and decoding its bytes gives that input back, so the frame
/// carries none. Which envelope a case is for is the profile's to check
/// ([`case_envelope`]).
fn protocol_shown(protocol: Protocol, cases: &[&Case]) -> bool {
    !cases.is_empty()
        && cases.iter().all(|case| match &case.input {
            Input::Request(Framed::Full(i)) if case.expect == Expect::Exact => match protocol {
                Protocol::Named => i.protocol.is_some_and(|number| {
                    let varint = leb128(number);
                    number >= 128
                        && number != i.call_id
                        && case.bytes.0.windows(varint.len()).any(|w| w == varint)
                }),
                Protocol::Unnamed => i.protocol.is_none(),
            },
            _ => false,
        })
}

/// A number's LEB128 bytes.
fn leb128(mut number: u16) -> Vec<u8> {
    let mut bytes = Vec::new();
    while number >= 0x80 {
        bytes.push((number & 0x7f) as u8 | 0x80);
        number >>= 7;
    }
    bytes.push(number as u8);
    bytes
}

/// The envelope a request or response case is for.
pub fn case_envelope(case: &Case) -> Option<&str> {
    match &case.input {
        Input::Request(Framed::Full(i)) => Some(&i.envelope),
        Input::Response(Framed::Full(i)) => Some(&i.envelope),
        _ => None,
    }
}

/// A case that shows how an envelope carries an error: an exact error response.
/// A response's input holds only the error's ordinal, so whether the frame has
/// that or a name (`by_ordinal`, `by_name`) rests on the case passing.
fn carries_error(case: &Case) -> bool {
    case.expect == Expect::Exact
        && matches!(
            &case.input,
            Input::Response(Framed::Full(ResponseIn {
                reply: Reply::Err { .. },
                ..
            })) | Input::Outcome(Some(Reply::Err { .. }))
        )
}

/// `output` is shown by exact `encode` cases: each one's bytes are JSON for
/// `json`, and for `bytes`, at least one's aren't. No list of cases shows that
/// a format only ever writes JSON, which is `tests/payload.rs`'s to check.
fn output_shown(output: Output, cases: &[&Case]) -> bool {
    let encodes = cases
        .iter()
        .all(|c| c.expect == Expect::Exact && c.op() == Op::Encode);
    encodes
        && match output {
            Output::Json => cases.iter().all(|c| is_json(&c.bytes.0)),
            Output::Bytes => cases.iter().any(|c| !is_json(&c.bytes.0)),
        }
}

/// A request's params as its format writes them, for a format this ships.
fn params_of(i: &RequestIn) -> Option<Vec<u8>> {
    encode_with(&i.format, &i.params)
}

/// An exact request whose params aren't JSON: passing it shows the envelope
/// carries them.
fn carries_non_json(case: &Case) -> bool {
    match &case.input {
        Input::Request(Framed::Full(i)) if case.expect == Expect::Exact => {
            params_of(i).is_some_and(|params| !is_json(&params))
        }
        _ => false,
    }
}

/// `payload: json` is shown by a pair: an exact request with JSON params, and
/// a refusal of that same frame with something that isn't JSON in their place.
/// An envelope that carries its payload opaquely would read that frame, so the
/// refusal can only come from what the payload is.
fn embedding_shown(cases: &[&Case]) -> bool {
    let frames: Vec<(&[u8], Vec<u8>)> = cases
        .iter()
        .filter_map(|c| match &c.input {
            Input::Request(Framed::Full(i)) if c.expect == Expect::Exact => {
                Some((&c.bytes.0[..], params_of(i)?))
            }
            _ => None,
        })
        .collect();
    cases.iter().any(|c| {
        c.expect == Expect::Reject
            && c.op() == Op::Request
            && frames.iter().any(|(frame, params)| {
                let Some(at) = frame.windows(params.len()).position(|w| w == params) else {
                    return false;
                };
                let (head, tail) = (&frame[..at], &frame[at + params.len()..]);
                let bytes = &c.bytes.0[..];
                bytes.len() >= head.len() + tail.len()
                    && bytes.starts_with(head)
                    && bytes.ends_with(tail)
                    && !is_json(&bytes[head.len()..bytes.len() - tail.len()])
            })
    })
}

/// A handshake fact stated `true` (`schema`: `schema_agreement`) is shown by
/// `handshake_check` cases: one where the peer agrees, accepted, and, for
/// each thing the fact covers, one where the peer's frame differs from the
/// input in only that (the schema fingerprint; the format; the envelope),
/// refused.
fn agreement_shown(schema: bool, cases: &[&Case]) -> bool {
    if cases.iter().any(|c| c.op() == Op::Handshake2Negotiate) {
        return handshake2::agreement_shown(schema, cases);
    }
    let agrees = check_shows((false, false, false), Expect::Exact, cases);
    let refused = if schema {
        check_shows((true, false, false), Expect::Reject, cases)
    } else {
        check_shows((false, true, false), Expect::Reject, cases)
            && check_shows((false, false, true), Expect::Reject, cases)
    };
    agrees && refused
}

/// Whether one of `cases` is a `handshake_check` with this `expect` whose
/// peer frame differs from the input in `want` and nothing else: (`ir_hash`,
/// format, envelope).
fn check_shows(want: (bool, bool, bool), expect: Expect, cases: &[&Case]) -> bool {
    let differs = |case: &Case| -> Option<(bool, bool, bool)> {
        let Input::HandshakeCheck(i) = &case.input else {
            return None;
        };
        let ours = HandshakeFrame::new(i.ir_hash, &i.wire_format, &i.envelope, i.capabilities);
        let peer = HandshakeFrame::decode(&case.bytes.0)?;
        Some((
            ours.ir_hash != peer.ir_hash,
            ours.wire_format != peer.wire_format,
            ours.envelope != peer.envelope,
        ))
    };
    cases
        .iter()
        .any(|c| c.expect == expect && differs(c) == Some(want))
}

/// `schema_comparison` is shown by cases in which the two ends' schemas
/// differ. For `whole_schema`, every case is a `handshake_check`: the peer
/// that agrees is accepted, and the one whose fingerprint alone differs is
/// refused, as the whole, since the fingerprint covers the whole package. For
/// `per_protocol`, every case is a `handshake2_negotiate`, and a negotiation
/// that is accepted refuses the protocol whose line differs while it accepts
/// another. Cases of the other kind show the other value, so they don't
/// count here.
fn comparison_shown(comparison: SchemaComparison, cases: &[&Case]) -> bool {
    match comparison {
        SchemaComparison::WholeSchema => {
            cases.iter().all(|c| c.op() == Op::HandshakeCheck)
                && check_shows((false, false, false), Expect::Exact, cases)
                && check_shows((true, false, false), Expect::Reject, cases)
        }
        SchemaComparison::PerProtocol => {
            cases.iter().all(|c| c.op() == Op::Handshake2Negotiate)
                && handshake2::protocol_refused_alone(cases)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn profile(kind: &str, facts: serde_json::Value) -> Result<Profile, serde_json::Error> {
        serde_json::from_value(json!({ "name": "x@1", "kind": kind, "facts": facts }))
    }

    /// Every typed fact is one of the catalog's, with exactly the catalog's
    /// values in its order, and each kind's facts are the catalog's for that
    /// kind: the profiles' facts are the specification's.
    #[test]
    fn facts_are_the_catalogs() {
        fn values<T: Copy>(all: &[T], as_str: fn(T) -> &'static str) -> Vec<&'static str> {
            all.iter().map(|v| as_str(*v)).collect()
        }
        let typed = [
            (
                StructFields::FACT,
                values(StructFields::ALL, StructFields::as_str),
            ),
            (
                UnknownField::FACT,
                values(UnknownField::ALL, UnknownField::as_str),
            ),
            (
                MissingOptional::FACT,
                values(MissingOptional::ALL, MissingOptional::as_str),
            ),
            (
                EnumVariants::FACT,
                values(EnumVariants::ALL, EnumVariants::as_str),
            ),
            (
                UnknownVariant::FACT,
                values(UnknownVariant::ALL, UnknownVariant::as_str),
            ),
            (
                IntegerWidth::FACT,
                values(IntegerWidth::ALL, IntegerWidth::as_str),
            ),
            (Calls::FACT, values(Calls::ALL, Calls::as_str)),
            (
                Directions::FACT,
                values(Directions::ALL, Directions::as_str),
            ),
            (Errors::FACT, values(Errors::ALL, Errors::as_str)),
            (Output::FACT, values(Output::ALL, Output::as_str)),
            (Payload::FACT, values(Payload::ALL, Payload::as_str)),
            (Protocol::FACT, values(Protocol::ALL, Protocol::as_str)),
            (
                SchemaComparison::FACT,
                values(SchemaComparison::ALL, SchemaComparison::as_str),
            ),
            (fact::SCHEMA_AGREEMENT, vec!["true", "false"]),
            (fact::WIRE_AGREEMENT, vec!["true", "false"]),
        ];
        for (id, ours) in &typed {
            let catalog =
                comline_catalog::fact(id).unwrap_or_else(|| panic!("`{id}` isn't in the catalog"));
            let theirs: Vec<&str> = catalog.values.iter().map(|v| v.id).collect();
            assert_eq!(ours, &theirs, "`{id}`'s values");
        }
        let mut ours: Vec<&str> = typed.iter().map(|(id, _)| *id).collect();
        let mut theirs: Vec<&str> = comline_catalog::FACTS.iter().map(|f| f.id).collect();
        ours.sort_unstable();
        theirs.sort_unstable();
        assert_eq!(ours, theirs, "the typed facts are the catalog's");

        // Each official profile states its kind's facts, by these names.
        for name in comline_catalog::sets::PROFILED {
            let path = format!("{}/spec/profiles/{name}.json", env!("CARGO_MANIFEST_DIR"));
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
            let profile: Profile =
                serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path}: {e}"));
            let kind = match profile.kind() {
                ProfileKind::Format => comline_catalog::Kind::Format,
                ProfileKind::Envelope => comline_catalog::Kind::Envelope,
                ProfileKind::Handshake => comline_catalog::Kind::Handshake,
            };
            let mut stated: Vec<&str> = profile
                .facts
                .stated()
                .iter()
                .map(|(f, _)| f.name())
                .collect();
            let mut expected: Vec<&str> = comline_catalog::facts_of(kind).map(|f| f.id).collect();
            stated.sort_unstable();
            expected.sort_unstable();
            assert_eq!(stated, expected, "{name}");
        }
    }

    #[test]
    fn a_kind_states_its_facts_with_their_values() {
        let by_id = json!({ "value": "by_id", "proven_by": ["a/b"] });
        let by_name = json!({ "value": "by_name", "proven_by": ["a/c"] });
        let opaque = json!({ "value": "opaque", "proven_by": ["a/d"] });
        let both = json!({ "value": "both", "proven_by": ["a/e"] });
        let named = json!({ "value": "named", "proven_by": ["a/f"] });
        let read = profile(
            "envelope",
            json!({
                "calls": by_id, "directions": both, "errors": by_name, "payload": opaque,
                "protocol": named,
            }),
        )
        .unwrap();
        assert_eq!(read.kind(), ProfileKind::Envelope);
        let stated = read.facts.stated();
        assert_eq!(stated[0].0, Fact::Calls(Calls::ById));
        assert_eq!(stated[1].0, Fact::Directions(Directions::Both));
        assert_eq!(
            (stated[2].0.name(), stated[2].0.value()),
            ("errors", "by_name")
        );
        assert_eq!(stated[3].0, Fact::Payload(Payload::Opaque));
        assert_eq!(stated[4].0, Fact::Protocol(Protocol::Named));

        // A fact missing, an unknown fact, an unknown value.
        let without_directions = json!({
            "calls": by_id, "errors": by_name, "payload": opaque, "protocol": named,
        });
        assert!(profile("envelope", without_directions).is_err());
        let without_protocol = json!({
            "calls": by_id, "directions": both, "errors": by_name, "payload": opaque,
        });
        assert!(profile("envelope", without_protocol).is_err());
        let more = json!({
            "calls": by_id, "directions": both, "errors": by_name, "payload": opaque,
            "protocol": named, "more": by_name,
        });
        assert!(profile("envelope", more).is_err());
        let wrong = json!({
            "calls": { "value": "by_ordinal" }, "directions": both, "errors": by_name,
            "payload": opaque, "protocol": named,
        });
        assert!(profile("envelope", wrong).is_err());
    }

    #[test]
    fn a_handshake_fact_that_establishes_is_a_boolean_it_may_leave_out() {
        let read = profile("handshake", json!({})).unwrap();
        assert!(read.facts.stated().is_empty());
        assert!(profile(
            "handshake",
            json!({ "schema_agreement": { "value": "true" } })
        )
        .is_err());
        // And a boolean isn't a value of the valued fact.
        assert!(profile(
            "handshake",
            json!({ "schema_comparison": { "value": true } })
        )
        .is_err());
    }

    /// `schema_comparison` is a fact with values, which a handshake profile
    /// may leave out: it then reads as the catalog's default.
    #[test]
    fn a_handshake_states_its_schema_comparison_or_reads_as_the_default() {
        let comparison = comline_catalog::fact(fact::SCHEMA_COMPARISON).unwrap();
        assert_eq!(comparison.default, Some(SchemaComparison::DEFAULT.as_str()));
        assert!(comparison.establishes.is_none());

        let comparison_of = |facts| match profile("handshake", facts).unwrap().facts {
            Facts::Handshake(f) => f.schema_comparison(),
            _ => unreachable!(),
        };
        assert_eq!(comparison_of(json!({})), SchemaComparison::WholeSchema);
        let stated =
            |value: &str| json!({ "schema_comparison": { "value": value, "proven_by": ["a/b"] } });
        assert_eq!(
            comparison_of(stated("whole_schema")),
            SchemaComparison::WholeSchema
        );
        assert_eq!(
            comparison_of(stated("per_protocol")),
            SchemaComparison::PerProtocol
        );

        let read = profile("handshake", stated("per_protocol")).unwrap();
        let facts = read.facts.stated();
        assert_eq!(facts.len(), 1);
        assert_eq!(
            facts[0].0,
            Fact::SchemaComparison(SchemaComparison::PerProtocol)
        );
        assert_eq!(
            (facts[0].0.name(), facts[0].0.value()),
            ("schema_comparison", "per_protocol")
        );
        assert_eq!(facts[0].1.to_vec(), vec!["a/b".to_string()]);
        // A value the catalog doesn't list.
        assert!(profile("handshake", stated("per_package")).is_err());
    }

    #[test]
    fn calls_and_errors_are_shown_by_the_frames() {
        let case = |input, bytes: &[u8], expect| Case {
            id: "a/b".into(),
            input,
            bytes: crate::Hex(bytes.to_vec()),
            expect,
            compare: crate::Compare::Bytes,
        };
        let request = |method: &str| {
            Input::parse(
                Op::Request,
                &json!({
                    "envelope": "f", "call_id": 1, "method": method, "request_id": "1",
                    "format": "json@1", "params": { "unit": null },
                }),
            )
            .unwrap()
        };
        let named = case(request("greet"), b"REQ greet", Expect::Exact);
        let numbered = case(request("greet"), &[1, 0, 1], Expect::Exact);
        let shown = |calls, case: &Case| fact_shown(Fact::Calls(calls), &[case]).is_ok();
        assert!(shown(Calls::ByName, &named));
        assert!(!shown(Calls::ById, &named));
        assert!(!shown(Calls::ByIndex, &named));
        assert!(shown(Calls::ById, &numbered));
        assert!(shown(Calls::ByIndex, &numbered));
        assert!(!shown(Calls::ByName, &numbered));
        // A rejection, or a selector, says nothing about calls.
        let refused = case(request("greet"), b"REQ greet", Expect::Reject);
        assert!(!shown(Calls::ByName, &refused));
        let selector = Input::parse(Op::Request, &json!({ "envelope": "f" })).unwrap();
        assert!(!shown(Calls::ById, &case(selector, &[1], Expect::Reject)));
        assert!(fact_shown(Fact::Calls(Calls::ById), &[]).is_err());

        let reply = |kind: serde_json::Value| Input::parse(Op::Outcome, &kind).unwrap();
        let err = reply(json!({ "kind": "err", "id": 1, "body": "" }));
        let errors = Fact::Errors(Errors::ByOrdinal);
        assert!(fact_shown(errors, &[&case(err, &[1], Expect::Exact)]).is_ok());
        let fault = reply(json!({ "kind": "fault" }));
        assert!(fact_shown(errors, &[&case(fault, &[2], Expect::Exact)]).is_err());
    }

    #[test]
    fn directions_are_shown_by_frames_read_the_other_way() {
        let case = |op, input, bytes: &[u8], expect| Case {
            id: "a/b".into(),
            input: Input::parse(op, &input).unwrap(),
            bytes: crate::Hex(bytes.to_vec()),
            expect,
            compare: crate::Compare::Bytes,
        };
        let params = json!({ "unit": null });
        let request = json!({
            "envelope": "f", "call_id": 1, "method": "m", "request_id": "1",
            "format": "json@1", "params": params,
        });
        let response = json!({ "envelope": "f", "request_id": "1", "kind": "fault" });
        let selector = json!({ "envelope": "f" });
        let sent = case(Op::Request, request, b"q", Expect::Exact);
        let answered = case(Op::Response, response, b"r", Expect::Exact);
        let read = |op, bytes: &[u8], expect| case(op, selector.clone(), bytes, expect);
        let shown = |fact, cases: &[&Case]| fact_shown(Fact::Directions(fact), cases).is_ok();

        let not_a_request = read(Op::Request, b"r", Expect::Reject);
        let not_a_response = read(Op::Response, b"q", Expect::Reject);
        let both = [&sent, &answered, &not_a_request, &not_a_response];
        assert!(shown(Directions::Both, &both));
        assert!(!shown(Directions::One, &both));
        // One way refused leaves the other unshown, and so do bytes no real
        // frame has, which any envelope would refuse.
        assert!(!shown(
            Directions::Both,
            &[&sent, &answered, &not_a_request]
        ));
        let nonsense = read(Op::Response, b"x", Expect::Reject);
        assert!(!shown(
            Directions::Both,
            &[&sent, &answered, &not_a_request, &nonsense]
        ));

        let reads_as_response = read(Op::Response, b"q", Expect::Accept);
        assert!(shown(Directions::One, &[&sent, &reads_as_response]));
        assert!(!shown(Directions::Both, &[&sent, &reads_as_response]));
    }

    #[test]
    fn protocol_is_shown_by_requests_that_hold_it_or_give_none() {
        let case = |protocol: Option<u16>, call_id: u16, bytes: &[u8], expect| {
            let mut input = json!({
                "envelope": "f", "call_id": call_id, "method": "m", "request_id": "1",
                "format": "json@1", "params": { "unit": null },
            });
            if let Some(protocol) = protocol {
                input["protocol"] = json!(protocol);
            }
            Case {
                id: "a/b".into(),
                input: Input::parse(Op::Request, &input).unwrap(),
                bytes: crate::Hex(bytes.to_vec()),
                expect,
                compare: crate::Compare::Bytes,
            }
        };
        let shown = |fact, case: &Case| fact_shown(Fact::Protocol(fact), &[case]).is_ok();

        // 300 is the varint `ac 02`.
        let named = case(Some(300), 1, &[0, 0xac, 0x02, 1], Expect::Exact);
        assert!(shown(Protocol::Named, &named));
        assert!(!shown(Protocol::Unnamed, &named));
        // Not in the frame, or not at a byte boundary of it.
        let elsewhere = case(Some(300), 1, &[0, 0xac, 1, 2], Expect::Exact);
        assert!(!shown(Protocol::Named, &elsewhere));
        let cut_short = case(Some(300), 1, &[0, 0xac], Expect::Exact);
        assert!(!shown(Protocol::Named, &cut_short));
        // A byte can hold a number under 128 by chance, and a protocol that
        // is the call's number can be mistaken for it.
        let by_chance = case(Some(5), 1, &[0, 5, 1], Expect::Exact);
        assert!(!shown(Protocol::Named, &by_chance));
        let as_the_call = case(Some(300), 300, &[0, 0xac, 0x02], Expect::Exact);
        assert!(!shown(Protocol::Named, &as_the_call));
        // A request that gives none names none; a rejection shows nothing.
        let unnamed = case(None, 1, &[0, 1], Expect::Exact);
        assert!(shown(Protocol::Unnamed, &unnamed));
        assert!(!shown(Protocol::Named, &unnamed));
        let refused = case(Some(300), 1, &[0, 0xac, 0x02], Expect::Reject);
        assert!(!shown(Protocol::Named, &refused));
        let none_refused = case(None, 1, &[0, 1], Expect::Reject);
        assert!(!shown(Protocol::Unnamed, &none_refused));
        assert!(fact_shown(Fact::Protocol(Protocol::Named), &[]).is_err());
        assert_eq!(leb128(0), [0]);
        assert_eq!(leb128(127), [0x7f]);
        assert_eq!(leb128(128), [0x80, 0x01]);
        assert_eq!(leb128(u16::MAX), [0xff, 0xff, 0x03]);
    }

    #[test]
    fn a_profile_writes_back_as_it_was_read() {
        let file = json!({
            "$schema": "s", "name": "x@1", "kind": "handshake",
            "facts": { "schema_agreement": { "value": false, "proven_by": [] } }
        });
        let read: Profile = serde_json::from_value(file.clone()).unwrap();
        assert_eq!(serde_json::to_value(&read).unwrap(), file);
    }
}
