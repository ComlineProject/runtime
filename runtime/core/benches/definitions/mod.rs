// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The shared benchmark definitions (`runtime/conformance/spec/benches/`), in Rust.
//!
//! The format shapes are declared as generated Rust declares types, with
//! `serde` derives and the runtime's adapters where generated code uses them,
//! and each function builds the value its shape in
//! `formats.json` holds: the benches measure what generated code runs, so
//! they encode and decode these types, not the conformance crate's `Value`.
//! The constants are the envelope, handshake and connection definitions.
//!
//! `runtime/conformance/tests/bench_definitions.rs` includes this file and
//! checks it against the JSON: each value must encode to exactly the bytes
//! its definition does, in every format, and each constant must match, so
//! the two can't drift.

#![allow(dead_code)]

use comline_runtime::handshake::v2::{
    Exchange, FunctionEntry, Hash128, Hello, Identity, PackageVersion, Protocol, Release,
    WireEntry, WireKind,
};
use serde::{Deserialize, Serialize};

// ── how the benches run ──────────────────────────────────────────────────────

/// An environment variable each bench target sets for its benchmarks, so a
/// large copy counts the work it does.
///
/// On x86_64, glibc copies 8 KiB or more, and fills 2 KiB or more, with one
/// repeated instruction (`rep movsb`, `rep stosb`). A processor moves many
/// bytes at a time for it, but Callgrind counts one instruction per byte: a
/// copy of 64 KiB counted 65,543, where 4 KiB counted 418. With both
/// thresholds out of reach, glibc uses its vector loop at every size, and
/// 64 KiB counts 6,178.
///
/// Gungraun clears the environment, so this can't be set around `cargo
/// bench`. Other architectures' glibc ignores it.
pub const COUNT_COPIES_AS_LOOPS: (&str, &str) = (
    "GLIBC_TUNABLES",
    "glibc.cpu.x86_rep_movsb_threshold=0x7fffffffffffffff:\
     glibc.cpu.x86_rep_stosb_threshold=0x7fffffffffffffff",
);

// ── envelopes.json ───────────────────────────────────────────────────────────

/// The payload sizes each envelope is measured at, in bytes.
pub const PAYLOAD_SIZES: [usize; 4] = [16, 256, 4096, 65536];

/// The request id of the measured `ok` response.
pub const FRAME_REQUEST_ID: u64 = 42;

/// Its protocol, for an envelope that carries one (`comline.call@2`, `comline.call@3`).
pub const FRAME_PROTOCOL: u16 = 1;

/// The payload of `size` bytes: a JSON string, `"` then `size - 2` copies of
/// `a` then `"`, so it is valid JSON for `jsonrpc@1` too.
pub fn payload(size: usize) -> Vec<u8> {
    let mut bytes = vec![b'a'; size];
    bytes[0] = b'"';
    bytes[size - 1] = b'"';
    bytes
}

// ── handshake.json ──────────────────────────────────────────────────────────

pub const HANDSHAKE_IR_HASH: u64 = 12_302_652_060_662_169_617;
pub const HANDSHAKE_WIRE_FORMAT: &str = "comline.packed@1";
pub const HANDSHAKE_ENVELOPE: &str = "comline.call@2";
pub const HANDSHAKE_CAPABILITIES: u32 = 3;

// ── handshake2.json ───────────────────────────────────────────────────────────

/// The hello each end of the measured `comline.handshake@2` handshake sends: an `offer`
/// with default parameters, each end speaking the same schema.
pub fn handshake2_hello() -> Hello {
    let hash = |byte: u8| Hash128([byte; 16]);
    let identity = |kind: [u8; 2], number: u16| {
        let [high, low] = number.to_be_bytes();
        Identity([kind[0], kind[1], high, low])
    };
    let protocol = |number: u16, line: (u32, u32, u32), shape: u8, functions: &[u16]| Protocol {
        number,
        identity: identity([0xa1, 0xb2], number),
        line: Release::new(line.0, line.1, line.2),
        shape_hash: hash(shape),
        functions: functions
            .iter()
            .map(|&number| FunctionEntry { number, identity: identity([0xf1, 0xe2], number) })
            .collect(),
        additions: Vec::new(),
    };
    Hello {
        exchange: Exchange::Offer,
        package_id: hash(0x01),
        version: PackageVersion::release(0, 3, 0),
        wire: vec![
            WireEntry { kind: WireKind::Format, param_hash: hash(0x11) },
            WireEntry { kind: WireKind::Envelope, param_hash: hash(0x22) },
            WireEntry { kind: WireKind::Handshake, param_hash: hash(0x33) },
        ],
        protocols: vec![
            protocol(0, (0, 2, 0), 0xa0, &[0, 1, 2]),
            protocol(1, (0, 1, 0), 0xb0, &[0, 1]),
        ],
    }
}

// ── connection.json ─────────────────────────────────────────────────────────
//
// One step: a fresh connection state frames a call to `CONNECTION_CALL` with
// `small-scalar` as its params, in `comline.call@2` and `comline.packed@1`, waiting on a
// reply; then it receives the `ok` reply to that call, with an empty payload.

pub const CONNECTION_ENVELOPE: &str = "comline.call@2";
pub const CONNECTION_FORMAT: &str = "comline.packed@1";
pub const CONNECTION_PROTOCOL: u16 = 1;
pub const CONNECTION_CALL: (u16, &str) = (1, "record");
pub const CONNECTION_PARAMS: &str = "small-scalar";

// ── formats.json ────────────────────────────────────────────────────────────

/// `small-scalar`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    pub id: u32,
    pub channel: u16,
    pub active: bool,
    pub value: f64,
    pub offset: i64,
}

pub fn small_scalar() -> Reading {
    Reading {
        id: 48_213,
        channel: 7,
        active: true,
        value: 21.5,
        offset: -1_250_000,
    }
}

/// `string-heavy`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub username: String,
    pub display_name: String,
    pub email: String,
    pub bio: String,
    pub locale: String,
    pub tags: Vec<String>,
}

pub fn string_heavy() -> Profile {
    Profile {
        username: "ada.lovelace".into(),
        display_name: "Ada Lovelace — \"The Enchantress of Numbers\"".into(),
        email: "ada.lovelace@analytical-engine.example".into(),
        bio: "Mathematician and writer, chiefly known for her work on Charles Babbage's \
              proposed mechanical general-purpose computer, the Analytical Engine. She was \
              the first to recognise that the machine had applications beyond pure \
              calculation.\nNotes: A–G, 1843."
            .into(),
        locale: "en-GB".into(),
        tags: vec![
            "mathematics".into(),
            "computing".into(),
            "poetical science".into(),
            "analytical engine".into(),
            "bernoulli numbers".into(),
            "née Byron".into(),
        ],
    }
}

/// `nested`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Order {
    pub id: u64,
    pub customer: Customer,
    pub shipping: Option<Address>,
    pub billing: Option<Address>,
    pub line: Line,
    pub note: Option<String>,
    pub gift: Option<Gift>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Customer {
    pub id: u32,
    pub name: String,
    pub address: Option<Address>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Address {
    pub street: String,
    pub city: String,
    pub postcode: Option<String>,
    pub country: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub sku: u32,
    pub quantity: u16,
    pub price: Option<Price>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Price {
    pub cents: i64,
    pub discount: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Gift {
    pub from: Option<String>,
    pub wrapped: bool,
}

pub fn nested() -> Order {
    let home = Address {
        street: "12 Marylebone Road".into(),
        city: "London".into(),
        postcode: Some("NW1 5LR".into()),
        country: 826,
    };
    Order {
        id: 9_007_199_254_740_993,
        customer: Customer {
            id: 1_815,
            name: "Ada Lovelace".into(),
            address: Some(home.clone()),
        },
        shipping: Some(Address {
            street: "1 Rue de Rivoli".into(),
            city: "Paris".into(),
            postcode: None,
            country: 250,
        }),
        billing: None,
        line: Line {
            sku: 31_337,
            quantity: 3,
            price: Some(Price {
                cents: 129_900,
                discount: Some(15),
            }),
        },
        note: None,
        gift: Some(Gift {
            from: None,
            wrapped: true,
        }),
    }
}

/// An element of `large-array`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub weight: u16,
}

/// The number of elements in `large-array`.
pub const LARGE_ARRAY_LEN: usize = 1000;

/// `large-array`: element `i` is `{x: 7i - 3500, y: 13i mod 1000, z: -i,
/// weight: 31i mod 65536}`.
pub fn large_array() -> Vec<Sample> {
    (0..LARGE_ARRAY_LEN as i64)
        .map(|i| Sample {
            x: (7 * i - 3500) as i32,
            y: (13 * i % 1000) as i32,
            z: -i as i32,
            weight: (31 * i % 65536) as u16,
        })
        .collect()
}

/// `byte-array`: a `u8[]` through the adapters generated code gives it, as the
/// wrapper around a function's returned `u8[]` has them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ByteArray(
    #[serde(
        deserialize_with = "comline_runtime::bounds::decode::bytes",
        serialize_with = "comline_runtime::bounds::encode::bytes"
    )]
    pub Vec<u8>,
);

/// The number of bytes in `byte-array`.
pub const BYTE_ARRAY_LEN: usize = 65536;

/// `byte-array`: byte `i` is `31i mod 256`.
pub fn byte_array() -> ByteArray {
    ByteArray((0..BYTE_ARRAY_LEN).map(|i| (31 * i % 256) as u8).collect())
}

/// `enum-heavy`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub status: Status,
    pub priority: Priority,
    pub kind: Kind,
    pub previous: Option<Status>,
    pub history: Vec<Status>,
    pub kinds: Vec<Kind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Status {
    Queued,
    Running,
    Paused,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Priority {
    Low,
    Normal,
    High,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    Build,
    Test,
    Lint,
    Bench,
    Deploy,
    Release,
    Docs,
    Fuzz,
}

pub fn enum_heavy() -> Job {
    use Kind::*;
    use Status::*;
    Job {
        status: Running,
        priority: Priority::High,
        kind: Bench,
        previous: Some(Paused),
        history: vec![
            Queued, Running, Paused, Running, Failed, Queued, Running, Paused, Running, Succeeded,
            Queued, Running, Cancelled, Queued, Running, Running,
        ],
        kinds: vec![
            Build, Test, Lint, Bench, Deploy, Release, Docs, Fuzz, Test, Bench,
        ],
    }
}
