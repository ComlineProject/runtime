// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `comline-runtime` answering a case's questions: what an input encodes to,
//! and what bytes decode to.

use serde::Serialize;

use comline_runtime::contract::stream::{self, Split, PREFIX_LEN};
use comline_runtime::contract::SliceBuf;
use comline_runtime::contract::{
    name_hash, Call, ConnectionEnvelope, Call2Envelope, Call3Envelope, Call1Envelope,
    Outcome as ReplyOutcome, Frame, Envelope, HandshakeFrame, RequestCall, WireFormat, FORMAT_JSON, FORMAT_MSGPACK,
    FORMAT_PACKED, ENVELOPE_CALL1, ENVELOPE_CALL2, ENVELOPE_CALL3, ENVELOPE_JSONRPC,
};
use comline_runtime::format::Packed;
#[cfg(feature = "std")]
use comline_runtime::format::{Json, MsgPack};
use comline_runtime::envelope::JsonRpcEnvelope;

#[cfg(not(feature = "std"))]
use crate::params::Json;
#[cfg(not(feature = "std"))]
use crate::prelude::*;
#[cfg(feature = "std")]
use crate::runner::{judge, questions};
use crate::profile::{official_output, official_payload};
use crate::{
    handshake2, intern, seed, DecodeIn, Framed, Hex, Input, Op, Outcome, Reply, RequestIn, ResponseIn, StreamPrefixIn, StreamSplit, StreamSplitIn, Type, TypeSeed,
    Value, Wire,
};
#[cfg(feature = "std")]
use crate::{hex, json_equal, Case, Compare, Expect};

/// The formats of this build that are the runtime's own. Without `std` it has
/// neither JSON nor MessagePack, and [`Json`] only writes the params an
/// envelope is asked to carry.
fn ships(format: &str) -> bool {
    match format {
        FORMAT_PACKED => true,
        FORMAT_JSON | FORMAT_MSGPACK => cfg!(feature = "std"),
        _ => false,
    }
}

/// What a question about a `format` that isn't here gets.
fn no_format(format: &str) -> Outcome {
    Outcome::NotImplemented(match format {
        FORMAT_JSON | FORMAT_MSGPACK if !ships(format) => format!("format `{format}`, which needs `std`"),
        _ => format!("format `{format}`"),
    })
}

/// `value` in `format`: `None` for a format this doesn't ship, or a value the
/// format refuses.
pub fn encode_as(format: &str, value: &(impl Serialize + ?Sized)) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    match format {
        FORMAT_JSON => Json.encode(value, &mut out),
        #[cfg(feature = "std")]
        FORMAT_MSGPACK => MsgPack.encode(value, &mut out),
        FORMAT_PACKED => Packed.encode(value, &mut out),
        _ => return None,
    }
    .ok()?;
    Some(out)
}

pub(crate) fn encode_with(format: &str, value: &Value) -> Option<Vec<u8>> {
    encode_as(format, &Wire(value))
}

/// How many bytes `value` encodes to in `format`, by
/// [`WireFormat::encoded_len`]: `None` for a format this doesn't ship, or a
/// value the format refuses.
pub fn encoded_len_as(format: &str, value: &(impl Serialize + ?Sized)) -> Option<usize> {
    match format {
        FORMAT_JSON => Json.encoded_len(value),
        #[cfg(feature = "std")]
        FORMAT_MSGPACK => MsgPack.encoded_len(value),
        FORMAT_PACKED => Packed.encoded_len(value),
        _ => return None,
    }
    .ok()
}

/// Runs `$body` with `$f` as the format `$name` names, among those a
/// request's params are written in here.
macro_rules! with_params_format {
    ($name:expr, |$f:ident| $body:expr) => {
        match $name {
            FORMAT_JSON => {
                let $f = Json;
                $body
            }
            #[cfg(feature = "std")]
            FORMAT_MSGPACK => {
                let $f = MsgPack;
                $body
            }
            FORMAT_PACKED => {
                let $f = Packed;
                $body
            }
            other => return Err(no_format(other)),
        }
    };
}

fn envelope_of(name: &str) -> Option<AnyEnvelope> {
    match name {
        ENVELOPE_CALL1 => Some(AnyEnvelope::Call1(Call1Envelope)),
        ENVELOPE_JSONRPC => Some(AnyEnvelope::JsonRpc(JsonRpcEnvelope)),
        _ => None,
    }
}

enum AnyEnvelope {
    Call1(Call1Envelope),
    JsonRpc(JsonRpcEnvelope),
}

macro_rules! with_envelope {
    ($f:expr, |$x:ident| $body:expr) => {
        match $f {
            AnyEnvelope::Call1($x) => $body,
            AnyEnvelope::JsonRpc($x) => $body,
        }
    };
}

#[derive(Clone, Copy)]
enum AnyConnectionEnvelope {
    Call2(Call2Envelope),
    Call3(Call3Envelope),
}

fn connection_envelope_of(name: &str) -> Option<AnyConnectionEnvelope> {
    match name {
        ENVELOPE_CALL2 => Some(AnyConnectionEnvelope::Call2(Call2Envelope)),
        ENVELOPE_CALL3 => Some(AnyConnectionEnvelope::Call3(Call3Envelope)),
        _ => None,
    }
}

macro_rules! with_connection_envelope {
    ($f:expr, |$x:ident| $body:expr) => {
        match $f {
            AnyConnectionEnvelope::Call2($x) => $body,
            AnyConnectionEnvelope::Call3($x) => $body,
        }
    };
}

fn encode_reply(reply: &Reply, out: &mut Vec<u8>) {
    match reply {
        Reply::Ok { payload } => ReplyOutcome::encode_ok(&payload.0, out),
        Reply::Err { id, body } => ReplyOutcome::encode_err(*id, &body.0, out),
        Reply::Fault => ReplyOutcome::encode_fault(out),
    }
}

fn outcome_of(reply: &Reply) -> ReplyOutcome<'_> {
    match reply {
        Reply::Ok { payload } => ReplyOutcome::Ok(&payload.0),
        Reply::Err { id, body } => ReplyOutcome::Err {
            id: *id,
            body: &body.0,
        },
        Reply::Fault => ReplyOutcome::Fault,
    }
}

fn reply_of(outcome: ReplyOutcome) -> Reply {
    match outcome {
        ReplyOutcome::Ok(payload) => Reply::Ok {
            payload: Hex(payload.to_vec()),
        },
        ReplyOutcome::Err { id, body } => Reply::Err {
            id,
            body: Hex(body.to_vec()),
        },
        ReplyOutcome::Fault => Reply::Fault,
    }
}

/// A request's frame as a caller that serialises the params itself makes
/// it: the params with the format alone, then `encode_request_body`, once
/// per trait the envelope frames requests through. Each must equal what
/// [`encode`] writes. The method name is borrowed, not interned, as a
/// binding's is.
#[cfg(feature = "std")]
fn encode_request_bodies(i: &RequestIn) -> Result<Vec<(&'static str, Vec<u8>)>, Outcome> {
    let mut params = Vec::new();
    with_params_format!(i.format.as_str(), |f| f.encode(&Wire(&i.params), &mut params))
    .map_err(|e| Outcome::Fail(format!("encoding the params failed: {e:?}")))?;
    let (call, name, id) = (i.call_id, i.method.as_str(), i.request_id);
    let framed = |encode: &dyn Fn(&mut Vec<u8>)| {
        let mut out = Vec::new();
        encode(&mut out);
        out
    };
    let mut bodies = Vec::new();
    match i.envelope.as_str() {
        ENVELOPE_CALL1 => bodies.push((
            "Envelope::encode_request_body",
            framed(&|out| Call1Envelope.encode_request_body(call, name, id, &params, out)),
        )),
        ENVELOPE_CALL2 | ENVELOPE_CALL3 => {
            let protocol = i
                .protocol
                .ok_or_else(|| Outcome::Fail("no `protocol`".into()))?;
            let ce = connection_envelope_of(&i.envelope).unwrap();
            bodies.push((
                "ConnectionEnvelope::encode_request_body",
                framed(&|out| {
                    with_connection_envelope!(ce, |f| f
                        .encode_request_body(protocol, call, name, id, i.one_way, &params, out))
                }),
            ));
        }
        ENVELOPE_JSONRPC => {
            if !i.one_way {
                bodies.push((
                    "Envelope::encode_request_body",
                    framed(&|out| {
                        Envelope::encode_request_body(&JsonRpcEnvelope, call, name, id, &params, out)
                    }),
                ));
            }
            bodies.push((
                "ConnectionEnvelope::encode_request_body",
                framed(&|out| {
                    ConnectionEnvelope::encode_request_body(
                        &JsonRpcEnvelope,
                        0,
                        call,
                        name,
                        id,
                        i.one_way,
                        &params,
                        out,
                    )
                }),
            ));
        }
        other => return Err(Outcome::NotImplemented(format!("envelope `{other}`"))),
    }
    Ok(bodies)
}

/// Refuses a request its envelope can't carry, by the facts of the official
/// profiles. A wire name without one is left to what comes next, which says
/// it isn't implemented.
fn fits(i: &RequestIn) -> Result<(), Outcome> {
    let (Some(payload), Some(output)) = (official_payload(&i.envelope), official_output(&i.format))
    else {
        return Ok(());
    };
    if !payload.carries(output) {
        return Err(Outcome::NotImplemented(format!(
            "`{}` on `{}`: it takes `{}`, and that format writes `{}`",
            i.format,
            i.envelope,
            payload.as_str(),
            output.as_str(),
        )));
    }
    if encode_with(&i.format, &i.params).is_some_and(|params| !payload.carries_params(&params)) {
        return Err(Outcome::NotImplemented(format!(
            "these params in `{}` on `{}`: it takes an array, an object or `null`",
            i.format, i.envelope,
        )));
    }
    Ok(())
}

/// Encodes `input` for `op` with `comline-runtime`.
pub(crate) fn encode(input: &Input) -> Result<Vec<u8>, Outcome> {
    if let Input::Request(Framed::Full(i)) = input {
        fits(i)?;
    }
    let mut out = Vec::new();
    match input {
        Input::NameHash(i) => {
            out.extend_from_slice(&name_hash(&i.name).to_le_bytes());
        }
        Input::Handshake(Some(i)) => {
            HandshakeFrame::new(i.ir_hash, &i.wire_format, &i.envelope, i.capabilities)
                .encode(&mut out);
        }
        Input::Outcome(Some(reply)) => encode_reply(reply, &mut out),
        Input::Request(Framed::Full(i)) => {
            if let Some(ce) = connection_envelope_of(&i.envelope) {
                let protocol = i
                    .protocol
                    .ok_or_else(|| Outcome::Fail("no `protocol`".into()))?;
                let call = Call::new(i.call_id, intern::name(&i.method));
                let encoded = with_params_format!(i.format.as_str(), |format| with_connection_envelope!(
                    ce,
                    |f| f.encode_request(
                        protocol,
                        call,
                        i.request_id,
                        i.one_way,
                        &Wire(&i.params),
                        &format,
                        &mut out,
                    )
                ));
                encoded.map_err(|e| Outcome::Fail(format!("encoding failed: {e:?}")))?;
                return Ok(out);
            }
            if i.one_way && i.envelope == ENVELOPE_JSONRPC {
                // Only a connection sends one-way calls as notifications.
                let call = Call::new(i.call_id, intern::name(&i.method));
                let f = JsonRpcEnvelope;
                let encoded = match i.format.as_str() {
                    FORMAT_JSON => ConnectionEnvelope::encode_request(
                        &f,
                        0,
                        call,
                        i.request_id,
                        true,
                        &Wire(&i.params),
                        &Json,
                        &mut out,
                    ),
                    other => return Err(no_format(other)),
                };
                encoded.map_err(|e| Outcome::Fail(format!("encoding failed: {e:?}")))?;
                return Ok(out);
            }
            let envelope = envelope_of(&i.envelope)
                .ok_or_else(|| Outcome::NotImplemented(format!("envelope `{}`", i.envelope)))?;
            let call = Call::new(i.call_id, intern::name(&i.method));
            let encoded = with_params_format!(i.format.as_str(), |format| with_envelope!(
                envelope,
                |f| Envelope::encode_request(
                    &f,
                    call,
                    i.request_id,
                    &Wire(&i.params),
                    &format,
                    &mut out
                )
            ));
            encoded.map_err(|e| Outcome::Fail(format!("encoding failed: {e:?}")))?;
        }
        Input::Response(Framed::Full(i)) => {
            if let Some(ce) = connection_envelope_of(&i.envelope) {
                let protocol = i
                    .protocol
                    .ok_or_else(|| Outcome::Fail("no `protocol`".into()))?;
                with_connection_envelope!(ce, |f| f.encode_reply(
                    protocol,
                    i.request_id,
                    &outcome_of(&i.reply),
                    &mut out,
                ));
                return Ok(out);
            }
            let envelope = envelope_of(&i.envelope)
                .ok_or_else(|| Outcome::NotImplemented(format!("envelope `{}`", i.envelope)))?;
            with_envelope!(envelope, |f| match &i.reply {
                Reply::Ok { payload } => f.encode_response_ok(i.request_id, &payload.0, &mut out),
                Reply::Err { id, body } => {
                    f.encode_response_err(i.request_id, *id, &body.0, &mut out)
                }
                Reply::Fault => f.encode_response_fault(i.request_id, &mut out),
            });
        }
        Input::Encode(i) => {
            if !ships(&i.format) {
                return Err(no_format(&i.format));
            }
            if let Some(ty) = &i.ty {
                seed::check(&i.value, ty).map_err(Outcome::Fail)?;
                // An encoder refuses a value over its bounds before writing
                // any of it.
                seed::within_bounds(&i.value, ty)
                    .map_err(|b| Outcome::Fail(format!("refused to encode: {b}")))?;
            }
            return encode_with(&i.format, &i.value)
                .ok_or_else(|| no_format(&i.format));
        }
        Input::Decode(_) => return Err(Outcome::Fail("`decode` cases are decode only".into())),
        Input::Size(_) => {
            return Err(Outcome::Fail(
                "a `size` case asks for the encodes of its witnesses, not of itself".into(),
            ))
        }
        Input::Handshake2Message(Some(message)) => return Ok(message.to_bytes()),
        Input::Handshake2Negotiate(_) => {
            return Err(Outcome::Fail("`handshake2_negotiate` cases are decode only".into()))
        }
        Input::HandshakeCheck(_) => {
            return Err(Outcome::Fail(
                "`handshake_check` cases are decode only".into(),
            ))
        }
        Input::StreamPrefix(i) => {
            let len = usize::try_from(i.len)
                .map_err(|_| Outcome::Fail(format!("refused: a {}-byte frame", i.len)))?;
            let mut prefix = [0u8; PREFIX_LEN];
            stream::put_prefix(len, stream_max(i.max), &mut SliceBuf::new(&mut prefix))
                .map_err(|e| Outcome::Fail(format!("refused: {e}")))?;
            out.extend_from_slice(&prefix);
        }
        Input::StreamSplit(StreamSplit::Frames(i)) => {
            for frame in &i.frames {
                let mut prefix = [0u8; PREFIX_LEN];
                stream::put_prefix(
                    frame.0.len(),
                    stream_max(i.max),
                    &mut SliceBuf::new(&mut prefix),
                )
                .map_err(|e| Outcome::Fail(format!("refused: {e}")))?;
                out.extend_from_slice(&prefix);
                out.extend_from_slice(&frame.0);
            }
            out.extend_from_slice(&i.rest.0);
        }
        // A rejection's input selects a decoder; there's nothing to encode.
        Input::Handshake(None)
        | Input::Outcome(None)
        | Input::Request(Framed::Selector { .. })
        | Input::Response(Framed::Selector { .. })
        | Input::PeerRefusal(_)
        | Input::StreamSplit(StreamSplit::Limit { .. })
        | Input::Handshake2Message(None) => {
            return Err(Outcome::Fail(format!(
                "bad input: {} is only enough to decode",
                to_json(input)
            )))
        }
    }
    Ok(out)
}

/// Decodes `bytes` for `op` with `comline-runtime`, as the input that would
/// encode to them; `Ok(None)` when the runtime refuses the bytes.
pub(crate) fn decode(input: &Input, bytes: &[u8]) -> Result<Option<serde_json::Value>, Outcome> {
    let json = |v: serde_json::Value| -> Result<Option<serde_json::Value>, Outcome> { Ok(Some(v)) };
    match input {
        Input::NameHash(_) | Input::Encode(_) | Input::Size(_) => Ok(None),
        Input::Handshake2Message(_) => Ok(comline_runtime::handshake::v2::Message::decode(bytes)
            .ok()
            .map(|m| to_json(&m))),
        Input::Handshake2Negotiate(i) => Ok(Some(to_json(&handshake2::negotiate(i.clone(), bytes)?))),
        Input::StreamPrefix(i) => {
            let Ok(prefix) = <[u8; PREFIX_LEN]>::try_from(bytes) else {
                return Ok(None);
            };
            Ok(stream::frame_len(prefix, stream_max(i.max)).map(|len| {
                to_json(&StreamPrefixIn {
                    len: len as u64,
                    max: i.max,
                })
            }))
        }
        Input::StreamSplit(i) => {
            let max = i.max();
            let mut frames = Vec::new();
            let mut at = 0;
            loop {
                match stream::split_frame(&bytes[at..], stream_max(max)) {
                    Split::Frame { start, len } => {
                        frames.push(Hex(bytes[at + start..at + start + len].to_vec()));
                        at += start + len;
                    }
                    Split::NeedMore { needed } => {
                        return json(to_json(&StreamSplitIn {
                            max,
                            frames,
                            rest: Hex(bytes[at..].to_vec()),
                            needed: needed as u64,
                        }));
                    }
                    Split::TooLarge => return Ok(None),
                }
            }
        }
        Input::Decode(i) => Ok(decode_typed(&i.format, &i.ty, bytes)?.map(|value| {
            to_json(&DecodeIn {
                format: i.format.clone(),
                ty: i.ty.clone(),
                value: Some(value),
            })
        })),
        Input::Handshake(i) => {
            let Some(h) = HandshakeFrame::decode(bytes) else {
                return Ok(None);
            };
            // The frame carries hashes; compare them against the input's names.
            let named = |hash: u64, name: Option<&String>| match name {
                Some(n) if name_hash(n) == hash => n.clone(),
                _ => format!("{hash:#018x}"),
            };
            json(serde_json::json!({
                "ir_hash": h.ir_hash.to_string(),
                "wire_format": named(h.wire_format, i.as_ref().map(|i| &i.wire_format)),
                "envelope": named(h.envelope, i.as_ref().map(|i| &i.envelope)),
                "capabilities": h.capabilities,
            }))
        }
        Input::HandshakeCheck(i) => {
            let ours = HandshakeFrame::new(i.ir_hash, &i.wire_format, &i.envelope, i.capabilities);
            match ours.check_bytes(bytes) {
                Ok(_) => json(to_json(i)),
                Err(_) => Ok(None),
            }
        }
        Input::Outcome(_) => match ReplyOutcome::decode(bytes) {
            Some(e) => json(to_json(&reply_of(e))),
            None => Ok(None),
        },
        Input::Request(Framed::Selector { envelope }) => {
            if let Some(ce) = connection_envelope_of(envelope) {
                let frame = with_connection_envelope!(ce, |f| f.decode(bytes));
                return Ok(matches!(frame, Some(Frame::Request { protocol: Some(_), .. }))
                    .then(|| serde_json::json!({ "accepted": true })));
            }
            let envelope = envelope_of(envelope)
                .ok_or_else(|| Outcome::NotImplemented(format!("envelope `{envelope}`")))?;
            Ok(with_envelope!(envelope, |f| f.decode_request(bytes).is_some())
                .then(|| serde_json::json!({ "accepted": true })))
        }
        Input::Request(Framed::Full(i)) if connection_envelope_of(&i.envelope).is_some() => {
            let ce = connection_envelope_of(&i.envelope).unwrap();
            let Some(Frame::Request {
                protocol: Some(protocol),
                request,
                ..
            }) = with_connection_envelope!(ce, |f| f.decode(bytes))
            else {
                return Ok(None);
            };
            let params = encode_with(&i.format, &i.params)
                .ok_or_else(|| no_format(&i.format))?;
            let params = if request.params == params.as_slice() {
                to_json(&i.params)
            } else {
                serde_json::json!({ "undecoded": to_json(&Hex(request.params.to_vec())) })
            };
            let RequestCall::Id(call_id) = request.call else {
                return Ok(None);
            };
            json(serde_json::json!({
                "envelope": i.envelope,
                "protocol": protocol,
                "call_id": call_id,
                "method": i.method,
                "request_id": request.request_id.to_string(),
                "format": i.format,
                "params": params,
            }))
        }
        Input::Request(Framed::Full(i)) => {
            let envelope = envelope_of(&i.envelope)
                .ok_or_else(|| Outcome::NotImplemented(format!("envelope `{}`", i.envelope)))?;
            // A notification is a connection's frame: read it as one, which
            // says whether the frame wanted a reply.
            let (req, one_way) = if i.one_way && i.envelope == ENVELOPE_JSONRPC {
                match ConnectionEnvelope::decode(&JsonRpcEnvelope, bytes) {
                    Some(Frame::Request {
                        request, one_way, ..
                    }) => (request, one_way),
                    _ => return Ok(None),
                }
            } else {
                match with_envelope!(envelope, |f| f.decode_request(bytes)) {
                    Some(req) => (req, false),
                    None => return Ok(None),
                }
            };
            let (call_id, method) = match req.call {
                RequestCall::Id(id) => (id, i.method.clone()),
                RequestCall::Name(name) => (i.call_id, name.to_string()),
            };
            let params = encode_with(&i.format, &i.params)
                .ok_or_else(|| no_format(&i.format))?;
            // Decoding gives params as bytes; they stand for the input's
            // value only when they're its exact encoding.
            let params = if req.params == params.as_slice() {
                to_json(&i.params)
            } else {
                serde_json::json!({ "undecoded": to_json(&Hex(req.params.to_vec())) })
            };
            let mut decoded = serde_json::json!({
                "envelope": i.envelope,
                "call_id": call_id,
                "method": method,
                "request_id": req.request_id.to_string(),
                "format": i.format,
                "params": params,
            });
            if one_way {
                decoded["one_way"] = true.into();
            }
            json(decoded)
        }
        Input::PeerRefusal(i) => {
            let envelope = envelope_of(&i.envelope)
                .ok_or_else(|| Outcome::NotImplemented(format!("envelope `{}`", i.envelope)))?;
            if with_envelope!(envelope, |f| Envelope::is_peer_refusal(&f, bytes)) {
                json(to_json(i))
            } else {
                Ok(None)
            }
        }
        Input::Response(i) => {
            let envelope_name = match i {
                Framed::Full(i) => &i.envelope,
                Framed::Selector { envelope } => envelope,
            };
            if let Some(ce) = connection_envelope_of(envelope_name) {
                return match with_connection_envelope!(ce, |f| f.decode(bytes)) {
                    Some(Frame::Reply {
                        protocol,
                        request_id,
                        outcome,
                    }) => json(to_json(&ResponseIn {
                        envelope: envelope_name.clone(),
                        protocol,
                        request_id,
                        reply: reply_of(outcome),
                    })),
                    _ => Ok(None),
                };
            }
            let envelope = envelope_of(envelope_name)
                .ok_or_else(|| Outcome::NotImplemented(format!("envelope `{envelope_name}`")))?;
            match with_envelope!(envelope, |x| x.decode_response(bytes)) {
                Some((request_id, outcome)) => json(to_json(&ResponseIn {
                    envelope: envelope_name.clone(),
                    protocol: None,
                    request_id,
                    reply: reply_of(outcome),
                })),
                None => Ok(None),
            }
        }
    }
}

/// A stream limit as the runtime takes it: a `max` past `usize` holds every
/// frame `usize` can.
fn stream_max(max: u64) -> usize {
    usize::try_from(max).unwrap_or(usize::MAX)
}

pub(crate) fn to_json<T: Serialize>(v: &T) -> serde_json::Value {
    serde_json::to_value(v).expect("vector types serialize")
}

/// The reference's answer to one question: what `comline-runtime` encodes
/// an input to, or what it decodes bytes to.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    /// The input encodes to these bytes.
    Bytes(Vec<u8>),
    /// The bytes decode, to this input (in the case's own form).
    Accept(serde_json::Value),
    /// The runtime refuses the bytes.
    Reject,
    /// The runtime has no implementation of something the question needs.
    NotImplemented(String),
    /// The question itself is malformed.
    Bad(String),
}

/// Asks `comline-runtime` one question, as a case states it: with no
/// `bytes`, what `input` encodes to for `op`; with `bytes`, whether they
/// decode, and to what.
pub fn answer(op: Op, input: &serde_json::Value, bytes: Option<&[u8]>) -> Answer {
    let input = match Input::parse(op, input) {
        Ok(input) => input,
        Err(why) => return Answer::Bad(why),
    };
    let answered = match bytes {
        None => encode(&input).map(Answer::Bytes),
        Some(bytes) => {
            decode(&input, bytes).map(|decoded| decoded.map_or(Answer::Reject, Answer::Accept))
        }
    };
    answered.unwrap_or_else(|outcome| match outcome {
        Outcome::NotImplemented(what) => Answer::NotImplemented(what),
        Outcome::Fail(why) => Answer::Bad(why),
        Outcome::Pass => unreachable!("encode and decode fail with a reason"),
    })
}

/// Runs one case against `comline-runtime`: its questions, judged as any
/// implementation's answers are, and then what only this crate can ask.
#[cfg(feature = "std")]
pub fn run(case: &Case) -> Outcome {
    let answers: Vec<Answer> = questions(case)
        .iter()
        .map(|q| answer(q.op, &q.input, q.bytes.as_deref()))
        .collect();
    match judge(case, &answers) {
        Outcome::Pass => request_bodies_match(case)
            .and_then(|()| encoded_len_matches(case))
            .err()
            .unwrap_or(Outcome::Pass),
        failed => failed,
    }
}

/// A `size` case's witnesses are as long as `encoded_len` says, which is what
/// a caller that sizes a buffer before encoding relies on.
#[cfg(feature = "std")]
fn encoded_len_matches(case: &Case) -> Result<(), Outcome> {
    let Input::Size(i) = &case.input else {
        return Ok(());
    };
    for witness in i.witnesses() {
        let want = witness.bytes.0.len();
        match encoded_len_as(&i.format, &Wire(&witness.value)) {
            Some(len) if len == want => {}
            Some(len) => {
                return Err(Outcome::Fail(format!(
                    "encoded_len of {:?} is {len}, and it encodes to {want} bytes",
                    witness.value
                )))
            }
            None => {
                return Err(Outcome::Fail(format!(
                    "encoded_len of {:?} failed",
                    witness.value
                )))
            }
        }
    }
    Ok(())
}

/// A request's frame comes out the same however it's written: a case's input
/// through each path a caller that serialises the params itself takes.
#[cfg(feature = "std")]
fn request_bodies_match(case: &Case) -> Result<(), Outcome> {
    let Input::Request(Framed::Full(i)) = &case.input else {
        return Ok(());
    };
    if case.expect != Expect::Exact {
        return Ok(());
    }
    let want = &case.bytes.0;
    for (path, encoded) in encode_request_bodies(i)? {
        if encoded != *want && !(case.compare == Compare::Json && json_equal(&encoded, want)) {
            return Err(Outcome::Fail(format!(
                "{path} encodes to {}, expected {}",
                hex(&encoded),
                hex(want),
            )));
        }
    }
    Ok(())
}

/// Decodes `bytes` as `ty` the way a generated type with that shape would,
/// through [`TypeSeed`]; `Ok(None)` when the format refuses them.
pub fn decode_typed(format: &str, ty: &Type, bytes: &[u8]) -> Result<Option<Value>, Outcome> {
    let seed = TypeSeed(ty);
    Ok(match format {
        #[cfg(feature = "std")]
        FORMAT_JSON => Json.decode_seed(seed, bytes).ok(),
        #[cfg(feature = "std")]
        FORMAT_MSGPACK => MsgPack.decode_seed(seed, bytes).ok(),
        FORMAT_PACKED => Packed.decode_seed(seed, bytes).ok(),
        other => return Err(no_format(other)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn case(op: Op, input: serde_json::Value, bytes: &[u8], expect: Expect) -> Case {
        Case {
            id: "x/y".into(),
            input: Input::parse(op, &input).unwrap(),
            bytes: Hex(bytes.to_vec()),
            expect,
            compare: Compare::Bytes,
        }
    }

    #[test]
    fn run_judges_the_reference_as_any_implementation() {
        let name = json!({ "name": "" });
        let hash = comline_runtime::contract::name_hash("").to_le_bytes();
        assert_eq!(run(&case(Op::NameHash, name.clone(), &hash, Expect::Exact)), Outcome::Pass);
        assert!(matches!(
            run(&case(Op::NameHash, name, &[0], Expect::Exact)),
            Outcome::Fail(why) if why.contains("encodes wrong")
        ));
        // Bytes that decode, under a case that says they mustn't.
        let reply = json!({ "kind": "fault" });
        assert!(matches!(
            run(&case(Op::Outcome, reply, &[2], Expect::Reject)),
            Outcome::Fail(why) if why.contains("accepted bytes")
        ));
        // JSON-RPC's params are JSON, whatever the format says.
        let binary = json!({
            "envelope": "jsonrpc@1", "call_id": 1, "method": "m", "request_id": "1",
            "format": "msgpack@1", "params": { "u8": 1 },
        });
        assert!(matches!(
            run(&case(Op::Request, binary, &[], Expect::Exact)),
            Outcome::NotImplemented(_)
        ));
        // A format it doesn't ship isn't a pass, even for a rejection.
        let value = json!({ "format": "nope@1", "value": { "u8": 1 } });
        assert!(matches!(
            run(&case(Op::Encode, value, &[], Expect::Reject)),
            Outcome::NotImplemented(_)
        ));
    }

    /// A format that can't fit its envelope, and params that can't in a format
    /// that can, are refused for different reasons, and each says its own.
    #[test]
    fn fits_says_why_it_refuses() {
        let request = |format: &str| {
            json!({
                "envelope": "jsonrpc@1", "call_id": 1, "method": "m", "request_id": "1",
                "format": format, "params": { "u8": 1 },
            })
        };
        let refusal = |input: &serde_json::Value| match answer(Op::Request, input, None) {
            Answer::NotImplemented(why) => why,
            _ => panic!("{input} wasn't refused"),
        };
        assert_eq!(
            refusal(&request("msgpack@1")),
            "`msgpack@1` on `jsonrpc@1`: it takes `json`, and that format writes `bytes`"
        );
        assert_eq!(
            refusal(&request("json@1")),
            "these params in `json@1` on `jsonrpc@1`: it takes an array, an object or `null`"
        );
    }
}
