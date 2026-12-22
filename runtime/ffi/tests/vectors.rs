// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The conformance vectors, replayed through the C ABI only: every case in
//! `name-hash`, `handshake-1`, `handshake-2`, `outcome`,
//! `envelope-{call1,call2,call3,jsonrpc}` and `stream`, against the expectations
//! `runtime/conformance` holds the Rust runtime to (exact bytes,
//! `"expect": "reject"`, `"compare": "json"`).
//!
//! The ABI is a connection's, not the envelopes' one by one, so each op is
//! mapped onto it:
//!
//! - `name_hash` → `comline_name_hash`.
//! - `handshake` → `comline_handshake_encode` gives the bytes;
//!   `comline_handshake_check` reads them back (the peer frame it returns
//!   must hold the input's hashes and bits). For a connection envelope, a
//!   connection's `start` must write the same bytes and `feed` must take
//!   them. A rejection must be `COMLINE_ERR_HANDSHAKE` both ways.
//! - `outcome` → there is no bare-outcome call: an outcome is the tail of
//!   a `comline.call@2` reply. Encoding is `encode_reply`, with the
//!   10-byte reply header (kind, protocol 0, request id 0) cut off; decoding
//!   is `feed` of that header plus the vector's bytes, on a connection
//!   waiting on request 0.
//! - `handshake2_message` → `comline_handshake2_message_check` reads it, and a
//!   hello must be what a connection given it writes. Answers and verdicts are
//!   only ever written by a connection, which `handshake2_negotiate` proves.
//! - `handshake2_negotiate` → a `comline.handshake@2` connection fed the case's bytes:
//!   what `start` then writes is its reply (a refusal with no reply has closed
//!   it: `COMLINE_ERR_STATE`), and the functions that read the outcome must give
//!   its result (`common::cases::negotiation_of`).
//! - `request` / `response` on `comline.call@2`, `comline.call@3` and `jsonrpc@1` →
//!   `encode_request` / `encode_reply` and `feed`. A connection hands out
//!   its own request ids, so it is driven to the vector's id by spending ids
//!   on one-way calls; an id too large to drive to (`u64::MAX`) is encoded
//!   at the connection's own id and compared with that id field set to the
//!   vector's, and its decoding is still exact. A rejection must fail
//!   `feed`, or read as the other kind of frame: a connection reads every
//!   frame as a request or a reply, so "not a request" can be a reply (a
//!   JSON-RPC message without `method` is one) and the other way round.
//! - `comline.call@1` is the lockstep envelope, and a connection always speaks
//!   the connection envelopes, so none of its cases map onto the ABI. They
//!   are listed, and the ABI is checked to refuse `comline.call@1`.
//! - `stream_prefix` → a stream-mode connection with the case's limit. Fed the
//!   prefix alone, it says how long the frame behind it is. A connection writes
//!   only frames of its own, so the prefix is written on a request made to be the
//!   case's length, and one shorter than a request's header is only read. A
//!   rejection must be `COMLINE_ERR_FRAME_TOO_LARGE` both ways, and close it.
//! - `stream_split` → `feed`, frame by frame, as a host does on what it has read
//!   so far: what each call consumes is a frame of the case's, and what's left is
//!   an incomplete one, with what the ABI says it still needs. The frames are no
//!   envelope's, so they are only read.
//! - A limit over `COMLINE_MAX_FRAME_CEILING` is one the ABI refuses, so
//!   `stream/prefix-u32-max` doesn't map onto it, and it's checked to be refused.

mod common;

use std::collections::BTreeMap;

use comline_runtime_conformance::{
    json_equal, Case, Compare, Expect, Framed, Input, Op, StreamSplit,
};
use comline_runtime_ffi::*;
use common::cases::*;
use common::*;

/// How a case went through the ABI.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Ran {
    /// Every check the conformance harness makes, through the ABI.
    Full,
    /// Encoded at the connection's own request id and compared with the id
    /// set to the vector's; decoded exactly.
    IdPatched,
    /// A rejection, which the connection read as the other kind of frame.
    RejectedAsOtherKind(&'static str),
    /// Read, with every check there is on that side: the case's bytes aren't
    /// ones a connection writes.
    ReadOnly(&'static str),
    /// No ABI operation does it.
    NotMapped(&'static str),
}

#[test]
fn every_case_replays_through_the_abi() {
    let mut ran: BTreeMap<String, Ran> = BTreeMap::new();
    let mut failures = Vec::new();
    for file in FILES {
        let vectors = vectors(file);
        assert!(!vectors.cases.is_empty(), "{file} has no cases");
        let mut passed = 0;
        for case in &vectors.cases {
            match std::panic::catch_unwind(|| replay(case)) {
                Ok(Ok(how)) => {
                    ran.insert(case.id.clone(), how);
                    passed += 1;
                }
                Ok(Err(why)) => failures.push(format!("{}: {why}", case.id)),
                Err(_) => failures.push(format!("{}: panicked", case.id)),
            }
        }
        // The C and Node harnesses print the same line, from the export.
        eprintln!("{file}: {passed}/{} passed", vectors.cases.len());
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));

    // What didn't go through every check, so a change here is seen.
    let partial: Vec<_> = ran.iter().filter(|(_, how)| **how != Ran::Full).collect();
    for (id, how) in &partial {
        eprintln!("{id}: {how:?}");
    }
    let count = |want: fn(&Ran) -> bool| ran.values().filter(|r| want(r)).count();
    eprintln!(
        "{} cases: {} full, {} id-patched, {} rejected as the other kind, {} read only, {} not mapped",
        ran.len(),
        count(|r| *r == Ran::Full),
        count(|r| *r == Ran::IdPatched),
        count(|r| matches!(r, Ran::RejectedAsOtherKind(_))),
        count(|r| matches!(r, Ran::ReadOnly(_))),
        count(|r| matches!(r, Ran::NotMapped(_))),
    );
    let ids = |want: fn(&Ran) -> bool| -> Vec<&str> {
        ran.iter()
            .filter(|(_, how)| want(how))
            .map(|(id, _)| id.as_str())
            .collect()
    };
    let (call1, others): (Vec<_>, Vec<_>) = ids(|r| matches!(r, Ran::NotMapped(_)))
        .into_iter()
        .partition(|id| id.starts_with("envelope-call1/"));
    assert_eq!(
        call1.len(),
        vectors("envelope-call1").cases.len(),
        "every comline.call@1 case is listed"
    );
    assert_eq!(
        others,
        ["stream/prefix-u32-max"],
        "only comline.call@1 and a limit over the ABI's are outside it"
    );
    assert_eq!(
        ids(|r| *r == Ran::IdPatched),
        [
            "envelope-call2/request-large-ids",
            "envelope-call3/request-large-ids",
            "envelope-jsonrpc/request-large-id"
        ]
    );
    let (splits, prefixes): (Vec<_>, Vec<_>) = ids(|r| matches!(r, Ran::ReadOnly(_)))
        .into_iter()
        .partition(|id| id.starts_with("stream/split-"));
    assert_eq!(
        prefixes,
        [
            "stream/prefix-small",
            "stream/prefix-small-max",
            "stream/prefix-zero",
            "stream/reject-prefix-u32-max-over-default-max",
        ],
        "every other prefix is written too"
    );
    let exact_splits = vectors("stream")
        .cases
        .iter()
        .filter(|c| c.op() == Op::StreamSplit && c.expect == Expect::Exact)
        .count();
    assert_eq!(splits.len(), exact_splits, "{splits:?}");
}

#[test]
fn call1_is_refused_on_a_connection() {
    assert!(!supports("comline.call@1"));
    assert_eq!(
        Conn::new(&Setup::plain("comline.call@1")).err(),
        Some(COMLINE_ERR_UNKNOWN_ENVELOPE)
    );
}

fn replay(case: &Case) -> Result<Ran, String> {
    let envelope = envelope_of(&case.input);
    match (case.op(), envelope) {
        // The free handshake functions take any name, `comline.call@1` too.
        (Op::NameHash, _) => name_hash_case(case),
        (Op::Handshake, _) => handshake_case(case),
        (Op::HandshakeCheck, _) => handshake_check_case(case),
        (_, Some("comline.call@1")) => Ok(Ran::NotMapped(
            "comline.call@1 is lockstep; a connection speaks only the connection envelopes",
        )),
        (Op::Handshake2Message, _) => handshake2_message_case(case),
        (Op::Handshake2Negotiate, _) => handshake2_negotiate_case(case),
        (Op::Outcome, _) => outcome_case(case),
        (Op::Request, Some(f @ ("comline.call@2" | "comline.call@3" | "jsonrpc@1"))) => {
            request_case(case, leak(f))
        }
        (Op::Response, Some(f @ ("comline.call@2" | "comline.call@3" | "jsonrpc@1"))) => {
            response_case(case, leak(f))
        }
        (Op::PeerRefusal, Some(f @ ("comline.call@2" | "comline.call@3" | "jsonrpc@1"))) => {
            peer_refusal_case(case, leak(f))
        }
        (Op::StreamPrefix, _) => stream_prefix_case(case),
        (Op::StreamSplit, _) => stream_split_case(case),
        _ => Err(format!("no mapping for {:?} on {envelope:?}", case.op())),
    }
}

fn leak(s: &str) -> &'static str {
    match s {
        "comline.call@2" => "comline.call@2",
        "comline.call@3" => "comline.call@3",
        "jsonrpc@1" => "jsonrpc@1",
        _ => unreachable!(),
    }
}

fn handshake2_message_case(case: &Case) -> Result<Ran, String> {
    use comline_runtime::handshake::v2::Message;
    let bytes = &case.bytes.0;
    let (mut kind, mut reason) = (0xff, 0xff);
    let status = unsafe {
        comline_handshake2_message_check(bytes.as_ptr(), bytes.len(), &mut kind, &mut reason)
    };
    if case.expect == Expect::Reject {
        check(
            status == COMLINE_ERR_HANDSHAKE && kind == 0 && reason != 0,
            || format!("check gave {status}, kind {kind}, reason {reason}"),
        )?;
        return Ok(Ran::Full);
    }
    let Input::Handshake2Message(Some(message)) = &case.input else {
        return Err("an exact message case has no message".into());
    };
    let (want, exchange) = match message {
        Message::Hello(hello) => (COMLINE_HANDSHAKE2_HELLO, Some(hello.exchange as u8)),
        Message::Answer(_) => (COMLINE_HANDSHAKE2_ANSWER, None),
        Message::Verdict(_) => (COMLINE_HANDSHAKE2_VERDICT, None),
    };
    check(status == COMLINE_OK && kind == want && reason == 0, || {
        format!("check gave {status}, kind {kind}, reason {reason}")
    })?;
    // A hello is what a connection given it writes.
    if let Some(exchange) = exchange {
        let config = handshake2_config(bytes, COMLINE_SIDE_INITIATOR, exchange);
        let mut conn =
            Conn::handshake2("comline.call@3", &config).map_err(|s| format!("new: {s}"))?;
        let hello = conn.start(4096);
        check(hello.status == COMLINE_OK && hello.bytes == *bytes, || {
            format!("start gave {}, {}", hello.status, hex(&hello.bytes))
        })?;
    }
    Ok(Ran::Full)
}

fn handshake2_negotiate_case(case: &Case) -> Result<Ran, String> {
    let Input::Handshake2Negotiate(input) = &case.input else {
        return Err("a negotiate case without its input".into());
    };
    let n = negotiation_of(input)?;
    let config = comline_handshake2_config {
        scope: n.scope,
        newer_consumer: n.newer_consumer,
        same_version_differs: n.same_version_differs,
        ..handshake2_config(&n.local, n.side, n.exchange)
    };
    let mut conn = Conn::handshake2("comline.call@3", &config).map_err(|s| format!("new: {s}"))?;
    let hello = conn.start(4096);
    check(hello.status == COMLINE_OK, || {
        format!("start gave {}", hello.status)
    })?;
    if let Some(first) = &n.first {
        let fed = conn.feed(first);
        check(fed.status == COMLINE_OK, || {
            format!("the first feed gave {}", fed.status)
        })?;
        let sent = conn.start(4096);
        check(sent.status == COMLINE_OK, || {
            format!("start gave {}", sent.status)
        })?;
    }
    let fed = conn.feed(&case.bytes.0);
    let refused = n.outcome.starts_with("refused");
    let want = if refused {
        COMLINE_ERR_REFUSED
    } else {
        COMLINE_OK
    };
    check(fed.status == want, || {
        format!("feed gave {}, expected {want}", fed.status)
    })?;
    check(fed.consumed == case.bytes.0.len(), || {
        format!("consumed {}", fed.consumed)
    })?;
    let flagged = fed.ev.flags & COMLINE_EVENT_SEND != 0;
    check(flagged == !n.reply.is_empty(), || {
        format!("flags {:#x}, the reply {}", fed.ev.flags, hex(&n.reply))
    })?;
    let reply = conn.start(4096);
    if refused && n.reply.is_empty() {
        // Nothing left to say: the refusal closed it.
        check(reply.status == COMLINE_ERR_STATE, || {
            format!("start gave {}", reply.status)
        })?;
    } else {
        check(reply.status == COMLINE_OK && reply.bytes == n.reply, || {
            format!("start gave {}, {}", reply.status, hex(&reply.bytes))
        })?;
    }
    let outcome = conn
        .outcome()
        .map_err(|s| format!("reading the outcome: {s}"))?;
    check(outcome == n.outcome, || {
        format!("{outcome}, expected {}", n.outcome)
    })?;
    Ok(Ran::Full)
}

fn check(ok: bool, why: impl FnOnce() -> String) -> Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err(why())
    }
}

fn same(case: &Case, encoded: &[u8]) -> bool {
    encoded == case.bytes.0.as_slice()
        || (case.compare == Compare::Json && json_equal(encoded, &case.bytes.0))
}

// ── name_hash ──────────────────────────────────────────────────────────────

fn name_hash_case(case: &Case) -> Result<Ran, String> {
    let Input::NameHash(input) = &case.input else {
        return Err("not a name_hash input".into());
    };
    let hash = name_hash(&input.name);
    check(hash.to_le_bytes() == case.bytes.0.as_slice(), || {
        format!("hash {hash:#x}, expected {}", hex(&case.bytes.0))
    })?;
    Ok(Ran::Full)
}

// ── handshake ──────────────────────────────────────────────────────────────

/// A valid frame to check a rejected one against.
fn some_frame() -> Vec<u8> {
    handshake_encode(1, "json@1", "comline.call@2", 0, 64).bytes
}

/// One end's frame, from the input, against the peer's: agreeing or not.
fn handshake_check_case(case: &Case) -> Result<Ran, String> {
    let Input::HandshakeCheck(input) = &case.input else {
        return Err("not a handshake_check input".into());
    };
    let ours = handshake_encode(
        input.ir_hash,
        &input.wire_format,
        &input.envelope,
        input.capabilities,
        64,
    )
    .bytes;
    let (status, _) = handshake_check(&ours, &case.bytes.0);
    let want = if case.expect == Expect::Reject {
        COMLINE_ERR_HANDSHAKE
    } else {
        COMLINE_OK
    };
    check(status == want, || {
        format!("check gave {status}, expected {want}")
    })?;
    Ok(Ran::Full)
}

fn handshake_case(case: &Case) -> Result<Ran, String> {
    let bytes = &case.bytes.0;
    if case.expect == Expect::Reject {
        let (status, peer) = handshake_check(&some_frame(), bytes);
        check(status == COMLINE_ERR_HANDSHAKE, || {
            format!("check gave {status}")
        })?;
        check(peer.is_none(), || {
            "a frame that doesn't parse gave a peer".into()
        })?;
        // And on a connection, as the first frame fed.
        let mut setup = Setup::plain("comline.call@2");
        setup.handshake = COMLINE_HANDSHAKE_V1;
        let mut conn = Conn::new(&setup).map_err(|s| format!("new: {s}"))?;
        let fed = conn.feed(bytes);
        check(fed.status == COMLINE_ERR_HANDSHAKE, || {
            format!("feed gave {}", fed.status)
        })?;
        check(conn.feed(bytes).status == COMLINE_ERR_STATE, || {
            "a refused handshake leaves the connection open".into()
        })?;
        return Ok(Ran::Full);
    }

    let Input::Handshake(Some(input)) = &case.input else {
        return Err("an exact handshake case has no input".into());
    };
    let ir_hash = input.ir_hash;
    let wire_format = input.wire_format.as_str();
    let envelope = input.envelope.as_str();
    let capabilities = input.capabilities;

    // Encode.
    let too_small = handshake_encode(ir_hash, wire_format, envelope, capabilities, 30);
    check(
        too_small.status == COMLINE_BUFFER_TOO_SMALL && too_small.written == 31,
        || format!("30 bytes of room gave {too_small:?}"),
    )?;
    let encoded = handshake_encode(ir_hash, wire_format, envelope, capabilities, 64);
    check(encoded.status == COMLINE_OK, || {
        format!("encode gave {}", encoded.status)
    })?;
    check(same(case, &encoded.bytes), || {
        format!("encodes to {}", hex(&encoded.bytes))
    })?;

    // Decode: the peer's frame read back holds the input.
    let (status, peer) = handshake_check(&encoded.bytes, bytes);
    check(status == COMLINE_OK, || format!("check gave {status}"))?;
    let want = comline_handshake {
        ir_hash,
        wire_format: name_hash(wire_format),
        envelope: name_hash(envelope),
        capabilities,
        _reserved: 0,
    };
    check(peer == Some(want), || format!("decodes to {peer:?}"))?;

    // On a connection, when the envelope is a connection envelope.
    if supports(envelope) {
        let mut setup = Setup::plain(leak(envelope));
        setup.handshake = COMLINE_HANDSHAKE_V1;
        setup.ir_hash = ir_hash;
        setup.wire_format = ["json@1", "msgpack@1", "comline.packed@1"]
            .into_iter()
            .find(|name| *name == wire_format)
            .ok_or_else(|| format!("no static name for {wire_format}"))?;
        setup.capabilities = capabilities;
        let mut conn = Conn::new(&setup).map_err(|s| format!("new: {s}"))?;
        let started = conn.start(64);
        check(
            started.status == COMLINE_OK && started.bytes == *bytes,
            || format!("start wrote {started:?}"),
        )?;
        let fed = conn.feed(bytes);
        check(
            fed.status == COMLINE_OK
                && fed.ev.kind == COMLINE_EVENT_HANDSHAKE_OK
                && fed.ev.capabilities == capabilities
                && fed.consumed == bytes.len(),
            || format!("feed gave {fed:?}"),
        )?;
    }
    Ok(Ran::Full)
}

// ── outcome ───────────────────────────────────────────────────────────────

/// A `comline.call@2` connection waiting on request 0.
fn waiting_on_zero() -> Result<Conn, String> {
    let mut conn = Conn::new(&Setup::plain("comline.call@2")).map_err(|s| format!("new: {s}"))?;
    let sent = conn.request(0, 0, b"", true, b"", 64);
    check(sent.status == COMLINE_OK && sent.request_id == 0, || {
        format!("request gave {sent:?}")
    })?;
    Ok(conn)
}

/// A reply event holds `(outcome, error_id, body)`.
fn check_reply(input: &[u8], fed: &Fed, want: &(u8, u16, Vec<u8>)) -> Result<(), String> {
    let (outcome, error_id, body) = want;
    check(
        fed.status == COMLINE_OK
            && fed.ev.kind == COMLINE_EVENT_REPLY
            && fed.ev.outcome == *outcome
            && fed.ev.error_id == *error_id
            && at(input, fed.ev.body) == body.as_slice()
            && fed.ev.flags & COMLINE_EVENT_BODY_ABSENT == 0,
        || format!("feed gave {fed:?}"),
    )
}

fn outcome_case(case: &Case) -> Result<Ran, String> {
    let mut frame = REPLY_HEADER.to_vec();
    frame.extend_from_slice(&case.bytes.0);

    if case.expect == Expect::Reject {
        let fed = waiting_on_zero()?.feed(&frame);
        check(fed.status == COMLINE_ERR_ENVELOPE, || {
            format!("feed gave {fed:?}")
        })?;
        return Ok(Ran::Full);
    }

    let Input::Outcome(Some(reply)) = &case.input else {
        return Err("an exact outcome case has no input".into());
    };
    let want = reply_of(reply);
    let mut conn = Conn::new(&Setup::plain("comline.call@2")).map_err(|s| format!("new: {s}"))?;
    let encoded = conn.reply(0, 0, want.0, want.1, &want.2, 256);
    check(
        encoded.status == COMLINE_OK && encoded.bytes.starts_with(&REPLY_HEADER),
        || format!("encode gave {encoded:?}"),
    )?;
    let outcome = &encoded.bytes[REPLY_HEADER.len()..];
    check(same(case, outcome), || {
        format!("encodes to {}", hex(outcome))
    })?;

    let fed = waiting_on_zero()?.feed(&frame);
    check_reply(&frame, &fed, &want)?;
    Ok(Ran::Full)
}

// ── request ────────────────────────────────────────────────────────────────

fn request_case(case: &Case, envelope: &'static str) -> Result<Ran, String> {
    let bytes = &case.bytes.0;
    let mut conn = Conn::new(&Setup::plain(envelope)).map_err(|s| format!("new: {s}"))?;

    if case.expect == Expect::Reject {
        let fed = conn.feed(bytes);
        if fed.status != COMLINE_OK {
            check(fed.status == COMLINE_ERR_ENVELOPE, || {
                format!("feed gave {}", fed.status)
            })?;
            return Ok(Ran::Full);
        }
        check(fed.ev.kind != COMLINE_EVENT_REQUEST, || {
            format!("read a request it must reject: {fed:?}")
        })?;
        return Ok(Ran::RejectedAsOtherKind("read as a reply"));
    }

    let Input::Request(Framed::Full(input)) = &case.input else {
        return Err("an exact request case has only a selector".into());
    };
    let request_id = input.request_id;
    let protocol = input.protocol.unwrap_or(0);
    let call_id = input.call_id;
    let method = input.method.as_str();
    let one_way = input.one_way;
    let params = params_of(input)?;

    // Encode, at the vector's id when the connection can be driven to it.
    let patched = request_id > DRIVABLE;
    if case.expect == Expect::Exact {
        if !patched && !one_way {
            conn.spend_ids(0, request_id);
        }
        let encoded = conn.request(
            protocol,
            call_id,
            method.as_bytes(),
            !one_way,
            &params,
            4096,
        );
        check(encoded.status == COMLINE_OK, || {
            format!("encode gave {}", encoded.status)
        })?;
        let mut frame = encoded.bytes.clone();
        if patched {
            frame = with_request_id(envelope, &frame, protocol, call_id, request_id)?;
        } else if !one_way {
            check(encoded.request_id == request_id, || {
                format!("encoded as request {}", encoded.request_id)
            })?;
        }
        check(same(case, &frame), || format!("encodes to {}", hex(&frame)))?;
        // A one-way call doesn't wait, and a call that expects a reply does.
        check(conn.is_waiting() == Ok(!one_way), || "waiting".into())?;
    }

    // Decode, on a fresh connection.
    let mut peer = Conn::new(&Setup::plain(envelope)).map_err(|s| format!("new: {s}"))?;
    let fed = peer.feed(bytes);
    check(
        fed.status == COMLINE_OK
            && fed.ev.kind == COMLINE_EVENT_REQUEST
            && fed.consumed == bytes.len()
            && at(bytes, fed.ev.frame) == bytes.as_slice()
            && fed.ev.request_id == request_id
            && (fed.ev.flags & COMLINE_EVENT_ONE_WAY != 0) == one_way
            && if params == b"null" {
                // Params that say nothing are left out of the frame.
                fed.ev.flags & COMLINE_EVENT_BODY_ABSENT != 0 && fed.ev.body.len == 0
            } else {
                at(bytes, fed.ev.body) == params.as_slice()
            },
        || format!("feed gave {fed:?}"),
    )?;
    match envelope {
        "comline.call@2" | "comline.call@3" => check(
            fed.ev.flags & COMLINE_EVENT_HAS_PROTOCOL != 0
                && fed.ev.flags & COMLINE_EVENT_CALL_BY_NAME == 0
                && fed.ev.protocol == protocol
                && fed.ev.call_id == call_id,
            || format!("feed gave {fed:?}"),
        )?,
        _ => {
            check(
                fed.ev.flags & COMLINE_EVENT_HAS_PROTOCOL == 0
                    && fed.ev.flags & COMLINE_EVENT_CALL_BY_NAME != 0,
                || format!("feed gave {fed:?}"),
            )?;
            let name = method_name(bytes, &fed.ev);
            check(name == method, || format!("decoded the method as {name:?}"))?;
        }
    }
    Ok(if patched { Ran::IdPatched } else { Ran::Full })
}

// ── peer refusal ───────────────────────────────────────────────────────────

/// A refusal has its own status. What isn't one is `COMLINE_ERR_ENVELOPE`, or an
/// event of some other kind: it may be a reply, just not a refusal.
fn peer_refusal_case(case: &Case, envelope: &'static str) -> Result<Ran, String> {
    let mut conn = Conn::new(&Setup::plain(envelope)).map_err(|s| format!("new: {s}"))?;
    let fed = conn.feed(&case.bytes.0);
    if case.expect == Expect::Reject {
        check(fed.status != COMLINE_ERR_PEER_REFUSED, || {
            format!("feed gave {fed:?}")
        })?;
    } else {
        check(
            fed.status == COMLINE_ERR_PEER_REFUSED && fed.consumed == case.bytes.0.len(),
            || format!("feed gave {fed:?}"),
        )?;
    }
    Ok(Ran::Full)
}

// ── response ───────────────────────────────────────────────────────────────

fn response_case(case: &Case, envelope: &'static str) -> Result<Ran, String> {
    let bytes = &case.bytes.0;

    if case.expect == Expect::Reject {
        let mut conn = Conn::new(&Setup::plain(envelope)).map_err(|s| format!("new: {s}"))?;
        let fed = conn.feed(bytes);
        if fed.status != COMLINE_OK {
            // A refusal is no response, and has a status of its own.
            check(
                fed.status == COMLINE_ERR_ENVELOPE || fed.status == COMLINE_ERR_PEER_REFUSED,
                || format!("feed gave {}", fed.status),
            )?;
            return Ok(Ran::Full);
        }
        check(
            fed.ev.kind != COMLINE_EVENT_REPLY && fed.ev.kind != COMLINE_EVENT_STALE,
            || format!("read a reply it must reject: {fed:?}"),
        )?;
        return Ok(Ran::RejectedAsOtherKind("read as a request"));
    }

    let Input::Response(Framed::Full(input)) = &case.input else {
        return Err("an exact response case has only a selector".into());
    };
    let request_id = input.request_id;
    let protocol = input.protocol.unwrap_or(0);
    let want = reply_of(&input.reply);

    // Encode: a reply carries the peer's request id, so nothing to drive.
    if case.expect == Expect::Exact {
        let mut conn = Conn::new(&Setup::plain(envelope)).map_err(|s| format!("new: {s}"))?;
        let encoded = conn.reply(protocol, request_id, want.0, want.1, &want.2, 4096);
        check(encoded.status == COMLINE_OK, || {
            format!("encode gave {}", encoded.status)
        })?;
        check(same(case, &encoded.bytes), || {
            format!("encodes to {}", hex(&encoded.bytes))
        })?;
    }

    // Decode, on a connection waiting on the vector's request id.
    check(request_id <= DRIVABLE, || {
        "a reply id too large to wait on".into()
    })?;
    let mut caller = Conn::new(&Setup::plain(envelope)).map_err(|s| format!("new: {s}"))?;
    caller.spend_ids(0, request_id);
    let sent = caller.request(protocol, 0, b"call", true, b"null", 256);
    check(
        sent.status == COMLINE_OK && sent.request_id == request_id,
        || format!("request gave {sent:?}"),
    )?;
    let fed = caller.feed(bytes);
    check_reply(bytes, &fed, &want)?;
    check(fed.ev.request_id == request_id, || {
        format!("feed gave {fed:?}")
    })?;
    check(caller.is_waiting() == Ok(false), || "still waiting".into())?;
    Ok(Ran::Full)
}

// ── stream ─────────────────────────────────────────────────────────────────

const PREFIX: usize = COMLINE_PREFIX_LEN as usize;

/// A stream-mode connection with `max` as its frame limit.
fn stream_conn(max: u64) -> Result<Conn, comline_status> {
    let mut setup = Setup::plain("comline.call@2");
    setup.stream = true;
    setup.max_frame = max;
    Conn::new(&setup)
}

/// A limit the ABI doesn't take: the config is refused.
fn limit_refused(max: u64) -> Result<Ran, String> {
    let refused = stream_conn(max).err();
    check(refused == Some(COMLINE_ERR_INVALID_ARGUMENT), || {
        format!("a limit of {max} gave {refused:?}")
    })?;
    Ok(Ran::NotMapped(
        "a connection's limit stops a prefix short of a u32's",
    ))
}

/// A prefix over the limit: refused, nothing consumed, and the stream, which
/// can't be read past it, closed.
fn check_too_large(conn: &mut Conn, input: &[u8]) -> Result<(), String> {
    let fed = conn.feed(input);
    check(
        fed.status == COMLINE_ERR_FRAME_TOO_LARGE && fed.consumed == 0,
        || format!("feed gave {fed:?}"),
    )?;
    check(conn.feed(input).status == COMLINE_ERR_STATE, || {
        "a prefix over the limit leaves the connection open".into()
    })
}

/// Bytes with no whole frame at their start: `needed` in all, prefix included, or
/// 0 while the prefix isn't complete.
fn check_needs(conn: &mut Conn, input: &[u8], needed: u64) -> Result<(), String> {
    let fed = conn.feed(input);
    check(
        fed.status == COMLINE_NEED_MORE
            && fed.consumed == 0
            && u64::from(fed.ev.frame.len) == needed,
        || format!("feed gave {fed:?}, expected {needed} bytes needed"),
    )
}

fn stream_prefix_case(case: &Case) -> Result<Ran, String> {
    let Input::StreamPrefix(input) = &case.input else {
        return Err("not a stream_prefix input".into());
    };
    let (len, max) = (input.len, input.max);
    if !limit_fits(max) {
        return limit_refused(max);
    }
    let prefix = &case.bytes.0;
    let mut conn = stream_conn(max).map_err(|s| format!("new: {s}"))?;

    if case.expect == Expect::Reject {
        check_too_large(&mut conn, prefix)?;
        // Writing one: the shortest frame there is, when this one is shorter.
        let Some(body) = body_for(len.max(REQUEST_HEADER)) else {
            return Ok(Ran::ReadOnly("no harness writes gigabytes"));
        };
        let mut conn = stream_conn(max).map_err(|s| format!("new: {s}"))?;
        let body = vec![0; body as usize];
        let encoded = conn.request(0, 0, b"", true, &body, body.len() + 64);
        check(encoded.status == COMLINE_ERR_FRAME_TOO_LARGE, || {
            format!("encode gave {}", encoded.status)
        })?;
        return Ok(Ran::Full);
    }

    if len == 0 {
        // The whole of an empty frame, which is no envelope's.
        let fed = conn.feed(prefix);
        check(
            fed.status == COMLINE_ERR_ENVELOPE && fed.consumed == PREFIX,
            || format!("feed gave {fed:?}"),
        )?;
    } else {
        check_needs(&mut conn, prefix, len + PREFIX as u64)?;
    }

    let Some(body) = body_for(len) else {
        return Ok(Ran::ReadOnly("no frame a connection writes is this short"));
    };
    let body = vec![0; body as usize];
    let whole = PREFIX + len as usize;
    let encoded = conn.request(0, 0, b"", true, &body, whole);
    check(
        encoded.status == COMLINE_OK && encoded.written == whole,
        || format!("encode gave {}, {} bytes", encoded.status, encoded.written),
    )?;
    let written = &encoded.bytes[..PREFIX];
    check(written == prefix.as_slice(), || {
        format!("writes the prefix {}", hex(written))
    })?;
    // Its peer reads it whole.
    let mut peer = stream_conn(max).map_err(|s| format!("new: {s}"))?;
    let fed = peer.feed(&encoded.bytes);
    let frame = comline_span {
        offset: PREFIX as u32,
        len: len as u32,
    };
    check(
        fed.status == COMLINE_OK
            && fed.ev.kind == COMLINE_EVENT_REQUEST
            && fed.consumed == whole
            && fed.ev.frame == frame,
        || format!("its peer's feed gave {fed:?}"),
    )?;
    Ok(Ran::Full)
}

fn stream_split_case(case: &Case) -> Result<Ran, String> {
    let Input::StreamSplit(input) = &case.input else {
        return Err("not a stream_split input".into());
    };
    if !limit_fits(input.max()) {
        return limit_refused(input.max());
    }
    let mut conn = stream_conn(input.max()).map_err(|s| format!("new: {s}"))?;
    let mut rest = case.bytes.0.as_slice();
    // The next frame, split off `rest`. It's no envelope's, so it's refused, and
    // the stream goes on after it.
    let mut next = |rest: &mut &[u8]| -> Result<Vec<u8>, String> {
        let fed = conn.feed(rest);
        check(
            matches!(fed.status, COMLINE_OK | COMLINE_ERR_ENVELOPE)
                && (PREFIX..=rest.len()).contains(&fed.consumed),
            || format!("feed gave {fed:?}"),
        )?;
        let (frame, after) = rest.split_at(fed.consumed);
        *rest = after;
        Ok(frame[PREFIX..].to_vec())
    };

    let StreamSplit::Frames(want) = input else {
        // Whole frames, then one over the limit.
        for _ in 0..frames_before_refusal(rest, input.max())? {
            next(&mut rest)?;
        }
        check_too_large(&mut conn, rest)?;
        return Ok(Ran::Full);
    };
    for frame in &want.frames {
        let got = next(&mut rest)?;
        check(got == frame.0, || {
            format!("split off {}, expected {}", hex(&got), hex(&frame.0))
        })?;
    }
    check(rest == want.rest.0.as_slice(), || {
        format!("left {}, expected {}", hex(rest), hex(&want.rest.0))
    })?;
    check_needs(&mut conn, rest, want.needed)?;
    Ok(Ran::ReadOnly("the frames are no envelope's"))
}
