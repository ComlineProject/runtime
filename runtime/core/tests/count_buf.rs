//! [`CountBuf`] counts exactly what an encode writes: every envelope's
//! requests and replies, the outcome and the handshake, encoded once into a
//! `Vec` and once into a `CountBuf`, give the same length.
#![cfg(feature = "alloc")]

use comline_runtime::contract::{
    BufMut, Call, Call1Envelope, Call2Envelope, ConnectionEnvelope, CountBuf, Envelope,
    HandshakeFrame, Outcome, WireFormat, ENVELOPE_CALL1, ENVELOPE_CALL2, FORMAT_PACKED,
};
use comline_runtime::format::Packed;
use serde::Serialize;

/// Run `encode` into a `Vec` and into a `CountBuf`, and compare the lengths.
fn counts_as_written(what: &str, encode: impl Fn(&mut dyn BufMut)) {
    let mut written = Vec::new();
    encode(&mut written);
    let mut count = CountBuf::new();
    encode(&mut count);
    assert_eq!(count.len(), written.len(), "{what}");
}

#[derive(Serialize)]
struct Params<'a> {
    id: u32,
    name: &'a str,
    tags: &'a [u16],
    note: Option<&'a str>,
}

const NAMES: [&str; 4] = ["", "a", "greet", "chat.Chat/send"];
const BODIES: [&[u8]; 4] = [b"", b"\x00", b"null", b"{\"ok\":[1,2,3],\"s\":\"x\\\"y\"}"];
const REQUEST_IDS: [u64; 5] = [0, 1, 255, 1 << 32, u64::MAX];

fn outcomes(body: &[u8]) -> [Outcome<'_>; 4] {
    [
        Outcome::Ok(body),
        Outcome::Err { id: 0, body },
        Outcome::Err { id: u16::MAX, body },
        Outcome::Fault,
    ]
}

fn envelope_cases<F: Envelope, W: WireFormat>(envelope: &F, fmt: &W) {
    let tags = [1u16, 2, 3, 65535];
    for name in NAMES {
        for rid in REQUEST_IDS {
            let params = Params {
                id: rid as u32,
                name,
                tags: &tags,
                note: Some(name).filter(|n| !n.is_empty()),
            };
            counts_as_written(
                &format!("{} request {name} {rid}", envelope.name()),
                |out| {
                    envelope
                        .encode_request(Call::new(7, name), rid, &params, fmt, out)
                        .unwrap()
                },
            );
        }
    }
    for rid in REQUEST_IDS {
        for body in BODIES {
            let what = format!("{} response {rid} {body:?}", envelope.name());
            counts_as_written(&what, |out| envelope.encode_response_ok(rid, body, out));
            counts_as_written(&what, |out| envelope.encode_response_err(rid, 9, body, out));
        }
        counts_as_written(&format!("{} fault {rid}", envelope.name()), |out| {
            envelope.encode_response_fault(rid, out)
        });
    }
}

fn connection_envelope_cases<F: ConnectionEnvelope, W: WireFormat>(envelope: &F, fmt: &W) {
    for name in NAMES {
        for rid in REQUEST_IDS {
            for one_way in [false, true] {
                for protocol in [0u16, 3, u16::MAX] {
                    let what = format!("{} request {name} {rid} {one_way}", envelope.name());
                    counts_as_written(&what, |out| {
                        envelope
                            .encode_request(
                                protocol,
                                Call::new(7, name),
                                rid,
                                one_way,
                                &(rid, name),
                                fmt,
                                out,
                            )
                            .unwrap()
                    });
                }
            }
        }
    }
    for rid in REQUEST_IDS {
        for body in BODIES {
            for reply in outcomes(body) {
                let what = format!("{} reply {rid} {reply:?}", envelope.name());
                counts_as_written(&what, |out| envelope.encode_reply(2, rid, &reply, out));
            }
        }
    }
}

#[test]
fn call1() {
    envelope_cases(&Call1Envelope, &Packed);
}

#[test]
fn call2() {
    connection_envelope_cases(&Call2Envelope, &Packed);
}

#[cfg(feature = "std")]
#[test]
fn jsonrpc() {
    use comline_runtime::envelope::JsonRpcEnvelope;
    use comline_runtime::format::{Json, MsgPack};

    envelope_cases(&JsonRpcEnvelope, &Json);
    connection_envelope_cases(&JsonRpcEnvelope, &Json);
    // The `comline.call` envelopes with the other formats too.
    envelope_cases(&Call1Envelope, &Json);
    envelope_cases(&Call1Envelope, &MsgPack);
    connection_envelope_cases(&Call2Envelope, &MsgPack);
}

#[test]
fn outcome() {
    for body in BODIES {
        for outcome in outcomes(body) {
            counts_as_written(&format!("{outcome:?}"), |out| outcome.encode(out));
        }
    }
}

#[test]
fn handshake() {
    for (ir_hash, format, envelope, caps) in [
        (0, FORMAT_PACKED, ENVELOPE_CALL2, 0),
        (u64::MAX, "json@1", ENVELOPE_CALL1, u32::MAX),
        (0x0102_0304_0506_0708, "com.acme.custom@1", "jsonrpc@1", 5),
    ] {
        let frame = HandshakeFrame::new(ir_hash, format, envelope, caps);
        counts_as_written(&format!("{frame:?}"), |out| frame.encode(out));
    }
}
