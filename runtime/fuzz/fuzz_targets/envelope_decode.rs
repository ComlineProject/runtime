// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Bytes through every frame decoder: `comline.call@1` requests and responses,
//! `comline.call@2` frames, JSON-RPC requests, responses and connection frames,
//! outcomes and the handshake. None may panic.
//!
//! The binary frames are canonical: whatever decodes encodes back to exactly
//! the bytes. Two decoders read a prefix and ignore what follows, in this
//! runtime and in comline-typescript alike, so for them the re-encoding is
//! that prefix: a `Fault` outcome (its tag alone; an `Ok` payload or `Err`
//! body runs to the end, so those are exact) and the fixed-size handshake.
//! JSON-RPC isn't (whitespace, member order, escapes), so a
//! JSON-RPC response or reply is re-encoded and decoded again instead, and
//! must give the same thing. A JSON-RPC request's method name is
//! `&'static str` on the encoding side, so requests are only decoded.
//!
//! The bytes also go in as a JSON-RPC payload, which is embedded in the frame's
//! text, so they must not change what the frame calls or answers.

#![no_main]

use comline_runtime::contract::{
    ConnectionEnvelope, Call2Envelope, Call1Envelope, Outcome, Frame, Envelope, HandshakeFrame,
    Request, RequestCall,
};
use comline_runtime::envelope::JsonRpcEnvelope;
use libfuzzer_sys::fuzz_target;

/// `comline.call@1`'s and `comline.call@2`'s request head, written out: the
/// envelopes encode params through a `WireFormat`, and these are already
/// bytes.
fn request_head(call: RequestCall, request: &Request, out: &mut Vec<u8>) {
    let RequestCall::Id(id) = call else {
        panic!("a comline.call request carries a call id")
    };
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&request.request_id.to_le_bytes());
    out.extend_from_slice(request.params);
}

/// LEB128, as `comline.call@2` writes a protocol number.
fn varint(mut value: u16, out: &mut Vec<u8>) {
    while value >= 0x80 {
        out.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn response(f: &impl Envelope, request_id: u64, outcome: &Outcome) -> Vec<u8> {
    let mut out = Vec::new();
    match *outcome {
        Outcome::Ok(payload) => f.encode_response_ok(request_id, payload, &mut out),
        Outcome::Err { id, body } => f.encode_response_err(request_id, id, body, &mut out),
        Outcome::Fault => f.encode_response_fault(request_id, &mut out),
    }
    out
}

/// `out` is all of `bytes`, or for a decoder that reads a prefix (a fault
/// outcome, the handshake), the start of it.
fn reencodes(out: &[u8], bytes: &[u8], prefix_only: bool, what: &dyn std::fmt::Debug) {
    if prefix_only {
        assert!(bytes.starts_with(out), "{what:?} re-encodes as {out:02x?}");
    } else {
        assert_eq!(out, bytes, "{what:?}");
    }
}

/// `bytes` as a JSON-RPC payload: whatever they are, a frame that's read at
/// all still calls what it called and answers what it answered.
fn payload_stays_inside(bytes: &[u8]) {
    let f = JsonRpcEnvelope;
    let mut frame = Vec::new();
    Envelope::encode_request_body(&f, 7, "m", 42, bytes, &mut frame);
    if let Some(request) = Envelope::decode_request(&f, &frame) {
        assert_eq!(request.request_id, 42, "{frame:?}");
        assert!(matches!(request.call, RequestCall::Name(name) if name == "m"), "{frame:?}");
    }
    frame.clear();
    Envelope::encode_response_ok(&f, 42, bytes, &mut frame);
    if let Some((id, outcome)) = Envelope::decode_response(&f, &frame) {
        assert_eq!(id, 42, "{frame:?}");
        assert!(matches!(outcome, Outcome::Ok(_)), "{frame:?}");
    }
    frame.clear();
    Envelope::encode_response_err(&f, 42, 2, bytes, &mut frame);
    if let Some((id, outcome)) = Envelope::decode_response(&f, &frame) {
        assert_eq!(id, 42, "{frame:?}");
        assert!(matches!(outcome, Outcome::Err { id: 2, .. }), "{frame:?}");
    }
}

fuzz_target!(|bytes: &[u8]| {
    payload_stays_inside(bytes);

    if let Some(outcome) = Outcome::decode(bytes) {
        let mut out = Vec::new();
        outcome.encode(&mut out);
        reencodes(&out, bytes, outcome == Outcome::Fault, &outcome);
    }

    if let Some(frame) = HandshakeFrame::decode(bytes) {
        let mut out = Vec::new();
        frame.encode(&mut out);
        reencodes(&out, bytes, true, &frame);
    }

    if let Some(request) = Call1Envelope.decode_request(bytes) {
        let mut out = Vec::new();
        request_head(request.call, &request, &mut out);
        assert_eq!(out, bytes, "comline.call@1 request {request:?}");
    }
    if let Some((request_id, outcome)) = Call1Envelope.decode_response(bytes) {
        let out = response(&Call1Envelope, request_id, &outcome);
        reencodes(&out, bytes, outcome == Outcome::Fault, &outcome);
    }

    match Call2Envelope.decode(bytes) {
        Some(Frame::Request {
            protocol,
            request,
            one_way,
        }) => {
            assert!(!one_way, "comline.call@2 can't say one-way");
            let mut out = vec![0];
            varint(protocol.expect("comline.call@2 carries the protocol"), &mut out);
            request_head(request.call, &request, &mut out);
            assert_eq!(out, bytes, "comline.call@2 request {request:?}");
        }
        Some(Frame::Reply {
            protocol,
            request_id,
            outcome,
        }) => {
            let protocol = protocol.expect("comline.call@2 carries the protocol");
            let mut out = Vec::new();
            Call2Envelope.encode_reply(protocol, request_id, &outcome, &mut out);
            reencodes(&out, bytes, outcome == Outcome::Fault, &outcome);
        }
        None => {}
    }

    let jsonrpc = JsonRpcEnvelope;
    let _ = jsonrpc.decode_request(bytes);
    if let Some((request_id, outcome)) = jsonrpc.decode_response(bytes) {
        let out = response(&jsonrpc, request_id, &outcome);
        assert_eq!(
            jsonrpc.decode_response(&out),
            Some((request_id, outcome)),
            "jsonrpc response {outcome:?} re-encoded as {:?}",
            String::from_utf8_lossy(&out)
        );
    }
    if let Some(Frame::Reply {
        protocol,
        request_id,
        outcome,
    }) = ConnectionEnvelope::decode(&jsonrpc, bytes)
    {
        let mut out = Vec::new();
        jsonrpc.encode_reply(protocol.unwrap_or(0), request_id, &outcome, &mut out);
        assert_eq!(
            ConnectionEnvelope::decode(&jsonrpc, &out),
            Some(Frame::Reply {
                protocol,
                request_id,
                outcome
            }),
            "jsonrpc reply re-encoded as {:?}",
            String::from_utf8_lossy(&out)
        );
    }
});
