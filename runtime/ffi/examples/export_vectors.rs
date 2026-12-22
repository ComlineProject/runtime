// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `export_vectors`: the conformance cases the ABI carries, written out for
//! hosts that can't read the vectors' JSON or run a codec, so the C harness
//! (`tests/c/vectors.c`) and the Node harness (`js/test/vectors.test.mjs`)
//! replay exactly what `tests/vectors.rs` replays, with the same checks.
//!
//! ```text
//! cargo run -p comline-runtime-ffi --example export_vectors -- <dir>
//! ```
//!
//! It writes one file per vector file, `<dir>/<feature>.txt`, for each of
//! `name-hash`, `handshake-1`, `handshake-2`, `outcome`,
//! `envelope-call1`, `envelope-call2`, `envelope-call3`,
//! `envelope-jsonrpc` and `stream`. What a harness then writes of each case,
//! `examples/claims.rs` reads back.
//!
//! # The format
//!
//! Plain ASCII text, one record per line, `\n`-terminated, fields separated
//! by one space, no line over [`MAX_LINE`] bytes, so a C11 program reads it
//! with `fgets` and splits it on spaces. The first line is the header:
//!
//! ```text
//! comline-ffi-vectors 3 <feature> <count>
//! ```
//!
//! `3` is the format's version, and `<count>` is the number of case lines
//! that follow: every case in the vector file, one line each, in the file's
//! order. A harness fails when it replays any other number.
//!
//! A case line is `<op> <id> <how>` and the op's fields. A field is a
//! decimal integer, a name (a wire name, `[A-Za-z0-9@._-]`, as it is),
//! or bytes in lowercase hex, `-` when empty. Text that may hold anything
//! (a name to hash, a method) is UTF-8 in hex.
//!
//! | Line | The harness does |
//! |---|---|
//! | `name_hash ID exact NAME HASH` | `comline_name_hash(NAME)`, 8 bytes little-endian, is `HASH`. |
//! | `handshake ID exact IR_HASH WIRE ENVELOPE CAPS BYTES ENCODED` | `comline_handshake_encode` gives `ENCODED` (and 31 for 30 bytes of room); `comline_handshake_check` of `BYTES` gives the input's hashes and bits. When `comline_supports(ENVELOPE)`, a `comline.handshake@1` connection's `start` writes `ENCODED` and `feed(BYTES)` is `HANDSHAKE_OK` with `CAPS`. |
//! | `handshake ID reject BYTES` | `check` against a valid frame is `ERR_HANDSHAKE` and leaves `*peer_out` alone; a `comline.handshake@1` `comline.call@2` connection's `feed` is `ERR_HANDSHAKE`, then `ERR_STATE`. |
//! | `handshake_check ID exact\|reject OURS PEER` | `comline_handshake_check(OURS, PEER)` is `OK` (exact) or `ERR_HANDSHAKE` (reject). `OURS` is the input's frame, as `comline_handshake_encode` writes it. |
//! | `handshake2_message ID exact TYPE EXCHANGE BYTES` | `comline_handshake2_message_check(BYTES)` is `OK` with `TYPE`. A hello (`TYPE` 1): a `comline.handshake@2` initiator under `EXCHANGE`, given `BYTES` as its hello, has `start` write `BYTES`. |
//! | `handshake2_message ID reject BYTES` | `comline_handshake2_message_check(BYTES)` is `ERR_HANDSHAKE`, with type 0 and a reason. |
//! | `handshake2_negotiate ID exact SIDE SCOPE NEWER SVD EXCHANGE LOCAL FIRST BYTES REPLY OUTCOME` | A `comline.handshake@2` connection with those fields and `LOCAL` as its hello, on `comline.call@3`, runs `start`, then, if `FIRST` isn't `-`, `feed(FIRST)` and `start`. `feed(BYTES)` is `OK`, or `ERR_REFUSED` if `OUTCOME` starts `refused`, and sets `COMLINE_EVENT_SEND` unless `REPLY` is `-`; `start` writes `REPLY`; and what the ABI's readers give, written as `tests/common/cases.rs`' `outcome_of` writes it, is `OUTCOME`. |
//! | `outcome ID exact OUTCOME ERROR_ID BODY FRAME ENCODED` | On `comline.call@2`, `encode_reply(0, 0, …)` gives `ENCODED`; a connection waiting on request 0 is fed `FRAME` and reads that reply. |
//! | `outcome ID reject FRAME` | Fed `FRAME`, a connection waiting on request 0 gives `ERR_ENVELOPE`. |
//! | `request ID exact\|patched ENVELOPE PROTOCOL CALL_ID METHOD ONE_WAY REQUEST_ID DRIVE PARAMS BYTES ENCODED` | A connection spends one-way ids up to `DRIVE`, then `encode_request` gives `ENCODED` (at id `DRIVE` unless one-way) and waits unless one-way; a fresh one fed `BYTES` reads the request, `REQUEST_ID`, `PARAMS` and the call. |
//! | `request ID accept …` | As `exact`, on the reading side only: `BYTES` is a frame a connection needn't write. `ENCODED` is `-`. |
//! | `request ID reject ENVELOPE BYTES` | `feed(BYTES)` is `ERR_ENVELOPE`, or an event that isn't a request. |
//! | `response ID exact ENVELOPE PROTOCOL REQUEST_ID OUTCOME ERROR_ID BODY BYTES ENCODED` | `encode_reply` gives `ENCODED`; a connection that spent ids up to `REQUEST_ID` and called is fed `BYTES`, reads that reply, and waits no more. |
//! | `response ID accept …` | As `exact`, on the reading side only, as a request's. |
//! | `response ID reject ENVELOPE BYTES` | `feed(BYTES)` is `ERR_ENVELOPE`, or an event that is neither a reply nor stale. |
//! | `peer_refusal ID exact ENVELOPE BYTES` | `feed(BYTES)` is `ERR_PEER_REFUSED` and consumes it all. |
//! | `peer_refusal ID reject ENVELOPE BYTES` | `feed(BYTES)` is anything but `ERR_PEER_REFUSED`. |
//! | `stream_prefix ID exact MAX LEN BODY BYTES` | On a stream-mode `comline.call@2` connection with `MAX` as its `max_frame`, `feed(BYTES)` is `NEED_MORE`, consumes nothing and needs `LEN + 4` bytes; for a `LEN` of 0, it is `ERR_ENVELOPE` and consumes the 4. Unless `BODY` is `-`, `encode_request(0, 0, "", …)` around `BODY` zero bytes, with `LEN + 4` bytes of room, fills it, starts with `BYTES`, and a fresh connection reads it whole as a request. |
//! | `stream_prefix ID reject MAX LEN BODY BYTES` | `feed(BYTES)` is `ERR_FRAME_TOO_LARGE`, consumes nothing, and the next is `ERR_STATE`. Unless `BODY` is `-`, a fresh connection's `encode_request` around `BODY` zero bytes is `ERR_FRAME_TOO_LARGE`, with room to spare. |
//! | `stream_split ID exact MAX NEEDED REST BYTES COUNT FRAME…` | On the same kind of connection, fed `BYTES` and then what each call leaves, `COUNT` calls each consume a prefix and `FRAME`, with `ERR_ENVELOPE` or `OK`; `REST` is left, and `feed(REST)` is `NEED_MORE` and needs `NEEDED` bytes. |
//! | `stream_split ID reject MAX COUNT BYTES` | `COUNT` calls each consume a frame; the next is `ERR_FRAME_TOO_LARGE`, as a rejected prefix. |
//! | `unmapped ID refused ENVELOPE` | No ABI operation does it (`comline.call@1`): `comline_supports(ENVELOPE)` is 0 and `comline_connection_new` is `ERR_UNKNOWN_ENVELOPE`. |
//! | `over_ceiling ID refused MAX` | The case's limit is over `COMLINE_MAX_FRAME_CEILING`: `comline_connection_new` with it is `ERR_INVALID_ARGUMENT`. |
//!
//! `OUTCOME` is a `COMLINE_OUTCOME_*` value; `ONE_WAY` is 0 or 1;
//! `PARAMS` and an outcome's `BODY` are the host codec's bytes (params are
//! pre-encoded here with the `json@1` codec, the host's side of the boundary,
//! so neither harness needs one). A stream case's `BODY` is a number of bytes:
//! what makes the request's frame `LEN` bytes or, for a rejection, the shortest
//! a connection writes of at least `LEN`; `-` when it writes none, or it would
//! be gigabytes.
//!
//! # What `ENCODED` is
//!
//! The bytes the ABI must write, compared byte for byte, which is never
//! weaker than `tests/vectors.rs`:
//!
//! - A `"compare": "bytes"` case's own bytes, as they are (`BYTES`, or
//!   `FRAME` for an outcome).
//! - A `"compare": "json"` case's bytes as `comline-runtime`, the reference
//!   the conformance harness holds to these vectors, writes them; checked
//!   here to be JSON-equal to the case's. The ABI wraps the same encoder, so
//!   byte equality with it is what JSON equality with the case would accept,
//!   and stricter. The C and Node harnesses have no JSON parser to do it.
//! - A `patched` case's id (`u64::MAX`, too large to drive a connection to)
//!   can't be the connection's, so `DRIVE` is 0 and `ENCODED` is the
//!   reference's frame at id 0. Here, that frame with its id set back to
//!   `REQUEST_ID` is checked against the case's bytes, as `tests/vectors.rs`
//!   checks the ABI's frame. Decoding is exact either way.
//!
//! The mapping rules themselves (which file, the params, the id rules) are
//! `tests/common/cases.rs`, which `tests/vectors.rs` uses too. Nothing here
//! calls the ABI: the expectations come from the vectors and the reference
//! alone.

#[path = "../tests/common/cases.rs"]
mod cases;

use std::fmt::Write as _;
use std::path::Path;

use comline_runtime::handshake::v2::Message;
use comline_runtime::contract::{
    ConnectionEnvelope, Call2Envelope, Call3Envelope, Outcome, HandshakeFrame,
};
use comline_runtime::envelope::JsonRpcEnvelope;
use comline_runtime_conformance::{
    json_equal, Case, Compare, Expect, Framed, Input, Op, StreamSplit,
};
use comline_runtime_ffi::{COMLINE_OUTCOME_ERR, COMLINE_OUTCOME_FAULT, COMLINE_OUTCOME_OK};

use cases::*;

/// The longest line, newline included; the harnesses' line buffers are
/// twice it.
const MAX_LINE: usize = 4096;

/// The format's version, in the header.
const VERSION: u32 = 3;

fn main() {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| fail("usage: export_vectors <dir>"));
    let dir = Path::new(&dir);
    std::fs::create_dir_all(dir).unwrap_or_else(|e| fail(&format!("{}: {e}", dir.display())));
    for feature in FILES {
        let cases = vectors(feature).cases;
        let count = cases.len();
        let mut text = format!("comline-ffi-vectors {VERSION} {feature} {count}\n");
        for case in &cases {
            let line = line(case).unwrap_or_else(|why| fail(&format!("{}: {why}", case.id)));
            assert!(line.len() < MAX_LINE, "{}: a line over {MAX_LINE}", case.id);
            text.push_str(&line);
            text.push('\n');
        }
        let path = dir.join(format!("{feature}.txt"));
        std::fs::write(&path, text).unwrap_or_else(|e| fail(&format!("{}: {e}", path.display())));
        println!("{}: {} cases", path.display(), count);
    }
}

fn fail(why: &str) -> ! {
    eprintln!("export_vectors: {why}");
    std::process::exit(1)
}

/// Bytes as a field: lowercase hex, `-` when empty.
fn bytes(b: &[u8]) -> String {
    if b.is_empty() {
        "-".into()
    } else {
        hex(b)
    }
}

/// A wire name as a field, as it is.
fn name(text: &str) -> Result<&str, String> {
    let plain = !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"@._-".contains(&b));
    if plain {
        Ok(text)
    } else {
        Err(format!("{text:?} isn't a plain name"))
    }
}

/// The ABI's line for one case.
fn line(case: &Case) -> Result<String, String> {
    if case
        .id
        .bytes()
        .any(|b| b.is_ascii_whitespace() || !b.is_ascii_graphic())
    {
        return Err("an id with a space in it".into());
    }
    let input = &case.input;
    let envelope = envelope_of(input);
    let reject = case.expect == Expect::Reject;
    let mut out = String::new();
    let id = &case.id;
    match (input, envelope) {
        (Input::NameHash(i), _) => {
            exact_only(case)?;
            write!(
                out,
                "name_hash {id} exact {} {}",
                bytes(i.name.as_bytes()),
                bytes(&case.bytes.0)
            )
        }
        (Input::Handshake(_), _) if reject => {
            write!(out, "handshake {id} reject {}", bytes(&case.bytes.0))
        }
        (Input::Handshake(Some(i)), _) => {
            exact_only(case)?;
            write!(
                out,
                "handshake {id} exact {} {} {} {} {} {}",
                i.ir_hash,
                name(&i.wire_format)?,
                name(&i.envelope)?,
                i.capabilities,
                bytes(&case.bytes.0),
                bytes(&case.bytes.0),
            )
        }
        (Input::HandshakeCheck(i), _) => {
            let mut ours = Vec::new();
            HandshakeFrame::new(
                i.ir_hash,
                name(&i.wire_format)?,
                name(&i.envelope)?,
                i.capabilities,
            )
            .encode(&mut ours);
            let how = if reject { "reject" } else { "exact" };
            write!(
                out,
                "handshake_check {id} {how} {} {}",
                bytes(&ours),
                bytes(&case.bytes.0)
            )
        }
        (_, Some("comline.call@1")) => write!(out, "unmapped {id} refused comline.call@1"),
        (Input::Outcome(reply), _) => {
            let mut frame = REPLY_HEADER.to_vec();
            frame.extend_from_slice(&case.bytes.0);
            if reject {
                write!(out, "outcome {id} reject {}", bytes(&frame))
            } else {
                exact_only(case)?;
                let reply = reply
                    .as_ref()
                    .ok_or("an exact outcome case has no input")?;
                let (outcome, error_id, body) = reply_of(reply);
                write!(
                    out,
                    "outcome {id} exact {outcome} {error_id} {} {} {}",
                    bytes(&body),
                    bytes(&frame),
                    bytes(&frame),
                )
            }
        }
        (Input::Handshake2Message(_), _) if reject => {
            write!(out, "handshake2_message {id} reject {}", bytes(&case.bytes.0))
        }
        (Input::Handshake2Message(Some(message)), _) => {
            let (kind, exchange) = match message {
                Message::Hello(hello) => (1, hello.exchange as u8),
                Message::Answer(_) => (2, 0),
                Message::Verdict(_) => (3, 0),
            };
            write!(
                out,
                "handshake2_message {id} exact {kind} {exchange} {}",
                bytes(&case.bytes.0)
            )
        }
        (Input::Handshake2Negotiate(i), _) => {
            let n = negotiation_of(i)?;
            write!(
                out,
                "handshake2_negotiate {id} exact {} {} {} {} {} {} {} {} {} {}",
                n.side,
                n.scope,
                n.newer_consumer,
                n.same_version_differs,
                n.exchange,
                bytes(&n.local),
                bytes(n.first.as_deref().unwrap_or_default()),
                bytes(&case.bytes.0),
                bytes(&n.reply),
                n.outcome,
            )
        }
        (Input::PeerRefusal(_), Some(f @ ("comline.call@2" | "comline.call@3" | "jsonrpc@1"))) => {
            let how = if reject { "reject" } else { "exact" };
            write!(out, "peer_refusal {id} {how} {f} {}", bytes(&case.bytes.0))
        }
        (Input::StreamPrefix(i), _) if !limit_fits(i.max) => {
            write!(out, "over_ceiling {id} refused {}", i.max)
        }
        (Input::StreamPrefix(i), _) => {
            let (how, frame) = if reject {
                ("reject", i.len.max(REQUEST_HEADER))
            } else {
                exact_only(case)?;
                ("exact", i.len)
            };
            write!(
                out,
                "stream_prefix {id} {how} {} {} {} {}",
                i.max,
                i.len,
                body_for(frame).map_or("-".into(), |body| body.to_string()),
                bytes(&case.bytes.0),
            )
        }
        (Input::StreamSplit(i), _) if !limit_fits(i.max()) => {
            write!(out, "over_ceiling {id} refused {}", i.max())
        }
        (Input::StreamSplit(StreamSplit::Limit { max }), _) => {
            let count = frames_before_refusal(&case.bytes.0, *max)?;
            write!(
                out,
                "stream_split {id} reject {max} {count} {}",
                bytes(&case.bytes.0)
            )
        }
        (Input::StreamSplit(StreamSplit::Frames(i)), _) => {
            exact_only(case)?;
            write!(
                out,
                "stream_split {id} exact {} {} {} {} {}",
                i.max,
                i.needed,
                bytes(&i.rest.0),
                bytes(&case.bytes.0),
                i.frames.len(),
            )
            .and_then(|()| {
                i.frames
                    .iter()
                    .try_for_each(|f| write!(out, " {}", bytes(&f.0)))
            })
        }
        (
            Input::Request(_) | Input::Response(_),
            Some(f @ ("comline.call@2" | "comline.call@3" | "jsonrpc@1")),
        ) if reject => {
            let op = if case.op() == Op::Request {
                "request"
            } else {
                "response"
            };
            write!(out, "{op} {id} reject {f} {}", bytes(&case.bytes.0))
        }
        (
            Input::Request(Framed::Full(i)),
            Some(f @ ("comline.call@2" | "comline.call@3" | "jsonrpc@1")),
        ) => {
            let request_id = i.request_id;
            let protocol = i.protocol.unwrap_or(0);
            let call_id = i.call_id;
            let method = i.method.as_str();
            let one_way = i.one_way;
            let params = params_of(i)?;
            if case.expect == Expect::Accept {
                write!(
                    out,
                    "request {id} accept {f} {protocol} {call_id} {} {} {request_id} 0 {} {} -",
                    bytes(method.as_bytes()),
                    u8::from(one_way),
                    bytes(&params),
                    bytes(&case.bytes.0),
                )
                .map_err(|e| e.to_string())?;
                return Ok(out);
            }
            let patched = request_id > DRIVABLE;
            let drive = if patched || one_way { 0 } else { request_id };
            let encoded = if case.compare == Compare::Bytes && !patched {
                case.bytes.0.clone()
            } else {
                let mut frame = Vec::new();
                with_envelope(f, |envelope| {
                    envelope.encode_request_body(
                        protocol, call_id, method, drive, one_way, &params, &mut frame,
                    )
                })?;
                frame
            };
            let compared = if patched {
                with_request_id(f, &encoded, protocol, call_id, request_id)?
            } else {
                encoded.clone()
            };
            check_same(case, &compared)?;
            write!(
                out,
                "request {id} {} {f} {protocol} {call_id} {} {} {request_id} {drive} {} {} {}",
                if patched { "patched" } else { "exact" },
                bytes(method.as_bytes()),
                u8::from(one_way),
                bytes(&params),
                bytes(&case.bytes.0),
                bytes(&encoded),
            )
        }
        (
            Input::Response(Framed::Full(i)),
            Some(f @ ("comline.call@2" | "comline.call@3" | "jsonrpc@1")),
        ) => {
            let request_id = i.request_id;
            let protocol = i.protocol.unwrap_or(0);
            let (outcome, error_id, body) = reply_of(&i.reply);
            if request_id > DRIVABLE {
                return Err("a reply id too large to wait on".into());
            }
            if case.expect == Expect::Accept {
                write!(
                    out,
                    "response {id} accept {f} {protocol} {request_id} {outcome} {error_id} {} {} -",
                    bytes(&body),
                    bytes(&case.bytes.0),
                )
                .map_err(|e| e.to_string())?;
                return Ok(out);
            }
            let encoded = if case.compare == Compare::Bytes {
                case.bytes.0.clone()
            } else {
                let reply = match outcome {
                    COMLINE_OUTCOME_OK => Outcome::Ok(&body),
                    COMLINE_OUTCOME_ERR => Outcome::Err {
                        id: error_id,
                        body: &body,
                    },
                    COMLINE_OUTCOME_FAULT => Outcome::Fault,
                    _ => unreachable!(),
                };
                let mut frame = Vec::new();
                with_envelope(f, |envelope| {
                    envelope.encode_reply(protocol, request_id, &reply, &mut frame)
                })?;
                frame
            };
            check_same(case, &encoded)?;
            write!(
                out,
                "response {id} exact {f} {protocol} {request_id} {outcome} {error_id} {} {} {}",
                bytes(&body),
                bytes(&case.bytes.0),
                bytes(&encoded),
            )
        }
        _ => return Err(format!("no mapping for {:?} on {envelope:?}", case.op())),
    }
    .map_err(|e| e.to_string())?;
    Ok(out)
}

/// Only `"compare": "bytes"` makes sense for this op; a JSON comparison
/// would need a reference encoding nobody has written for it.
fn exact_only(case: &Case) -> Result<(), String> {
    if case.compare == Compare::Bytes {
        Ok(())
    } else {
        Err(format!(
            "{:?} with \"compare\": \"json\" isn't exported",
            case.op()
        ))
    }
}

/// `encoded` is what the case's bytes hold, as `tests/vectors.rs` compares.
fn check_same(case: &Case, encoded: &[u8]) -> Result<(), String> {
    let same = encoded == case.bytes.0.as_slice()
        || (case.compare == Compare::Json && json_equal(encoded, &case.bytes.0));
    if same {
        Ok(())
    } else {
        Err(format!("the reference writes {}", hex(encoded)))
    }
}

/// Run `f` with the reference's envelope by name.
fn with_envelope(name: &str, f: impl FnOnce(&dyn Reference)) -> Result<(), String> {
    match name {
        "comline.call@2" => f(&Call2Envelope),
        "comline.call@3" => f(&Call3Envelope),
        "jsonrpc@1" => f(&JsonRpcEnvelope),
        other => return Err(format!("no reference for {other}")),
    }
    Ok(())
}

/// The two `ConnectionEnvelope` calls the export needs, object-safe.
trait Reference {
    #[allow(clippy::too_many_arguments)]
    fn encode_request_body(
        &self,
        protocol: u16,
        call_id: u16,
        name: &str,
        request_id: u64,
        one_way: bool,
        params: &[u8],
        out: &mut Vec<u8>,
    );
    fn encode_reply(&self, protocol: u16, request_id: u64, reply: &Outcome<'_>, out: &mut Vec<u8>);
}

impl<F: ConnectionEnvelope> Reference for F {
    fn encode_request_body(
        &self,
        protocol: u16,
        call_id: u16,
        name: &str,
        request_id: u64,
        one_way: bool,
        params: &[u8],
        out: &mut Vec<u8>,
    ) {
        ConnectionEnvelope::encode_request_body(
            self, protocol, call_id, name, request_id, one_way, params, out,
        )
    }

    fn encode_reply(
        &self,
        protocol: u16,
        request_id: u64,
        reply: &Outcome<'_>,
        out: &mut Vec<u8>,
    ) {
        ConnectionEnvelope::encode_reply(self, protocol, request_id, reply, out)
    }
}
