// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `comline.handshake@2` (runtime#15): its messages (`handshake2_message`) and its
//! negotiation steps (`handshake2_negotiate`), and the reference's cases for
//! both.

use serde::{Deserialize, Serialize};

use comline_runtime::contract::{HandshakeFrame, Reason, Side, ENVELOPE_CALL3, FORMAT_PACKED};
use comline_runtime::handshake::v2::*;

#[cfg(not(feature = "std"))]
use crate::prelude::*;
use crate::{Case, Compare, Expect, Hex, Input, Outcome};

/// A negotiation step, as a `handshake2_negotiate` case states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// `offer`, the responder reads the initiator's hello and answers.
    AnswerOffer,
    /// `offer`, the initiator reads the answer and gives its verdict.
    ConcludeAnswer,
    /// `symmetric`, either end (`side`) reads the peer's hello and gives
    /// its verdict.
    JudgeHello,
    /// Either end (`side`) reads the peer's verdict, with what it concluded
    /// so far (`pending`).
    Finish,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NegotiateResult {
    Accepted(Negotiated),
    Refused(Refusal),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NegotiateIn {
    pub step: Step,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<Side>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Params>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<Hello>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<Negotiated>,
    /// The message this end sends, if any (`null`: none). Left out for
    /// `finish`.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub reply: Option<Option<Message>>,
    pub result: NegotiateResult,
}

/// A field that's there, `null` or not: only leaving it out is `None`.
fn present<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(d).map(Some)
}

/// Runs `step` on `bytes`, and fills in the reply and result.
pub fn negotiate(mut i: NegotiateIn, bytes: &[u8]) -> Result<NegotiateIn, Outcome> {
    let need = |what: &str| Outcome::Fail(format!("a `{:?}` step needs `{what}`", i.step));
    let side = || i.side.ok_or_else(|| need("side"));
    let local = || -> Result<V2, Outcome> {
        Ok(V2::new(
            i.params.ok_or_else(|| need("params"))?,
            i.local.clone().ok_or_else(|| need("local"))?,
        ))
    };
    let step = match i.step {
        Step::AnswerOffer => local()?.answer_offer(bytes),
        Step::ConcludeAnswer => local()?.conclude_answer(bytes),
        Step::JudgeHello => local()?.judge_hello(side()?, bytes),
        Step::Finish => {
            let pending = i.pending.clone().ok_or_else(|| need("pending"))?;
            let result = V2::finish(side()?, pending, bytes);
            i.result = result_of(result);
            return Ok(i);
        }
    };
    i.reply = Some(step.reply);
    i.result = result_of(step.result);
    Ok(i)
}

fn result_of(result: Result<Negotiated, Refusal>) -> NegotiateResult {
    match result {
        Ok(n) => NegotiateResult::Accepted(n),
        Err(r) => NegotiateResult::Refused(r),
    }
}

/// Whether `cases` show a `comline.handshake@2` handshake fact: an accepted
/// negotiation, and refusals for what the fact covers: a line that differs,
/// another package and another protocol under one number (`schema`:
/// `schema_agreement`); wire entries that differ (`wire_agreement`).
pub(crate) fn agreement_shown(schema: bool, cases: &[&Case]) -> bool {
    let results: Vec<NegotiateResult> = cases
        .iter()
        .filter_map(|c| match &c.input {
            Input::Handshake2Negotiate(i) => Some(i.result.clone()),
            _ => None,
        })
        .collect();
    // Refused: the connection, or (under `scope = protocol`) a protocol.
    let refused = |reason: Reason| {
        results.iter().any(|r| match r {
            NegotiateResult::Refused(f) => f.reason == reason,
            NegotiateResult::Accepted(n) => n
                .protocols
                .iter()
                .any(|p| p.state == ProtocolState::Refused { reason }),
        })
    };
    // Accepted: the connection and every protocol on it.
    let accepted = results.iter().any(|r| {
        matches!(r, NegotiateResult::Accepted(n)
            if n.protocols.iter().all(|p| matches!(p.state, ProtocolState::Accepted { .. })))
    });
    accepted
        && if schema {
            refused(Reason::LineMismatch)
                && refused(Reason::PackageMismatch)
                && refused(Reason::UnknownProtocol)
        } else {
            refused(Reason::WireMismatch) && refused(Reason::ExchangeMismatch)
        }
}

/// Whether `cases` show a `comline.handshake@2` negotiation that is accepted with a
/// protocol refused for its line and another protocol accepted: each
/// protocol judged on its own (`schema_comparison`: `per_protocol`).
pub(crate) fn protocol_refused_alone(cases: &[&Case]) -> bool {
    cases.iter().any(|c| match &c.input {
        Input::Handshake2Negotiate(NegotiateIn {
            result: NegotiateResult::Accepted(n),
            ..
        }) => {
            n.protocols.iter().any(|p| {
                p.state
                    == ProtocolState::Refused {
                        reason: Reason::LineMismatch,
                    }
            }) && n
                .protocols
                .iter()
                .any(|p| matches!(p.state, ProtocolState::Accepted { .. }))
        }
        _ => false,
    })
}

// ── the reference's cases ──────────────────────────────────────────────────

fn hash(byte: u8) -> Hash128 {
    Hash128([byte; 16])
}

/// What protocol `number` is, in every case but those that say otherwise. No
/// two bytes are the same in the numbers the cases use, so one read
/// backwards is another.
fn protocol_identity(number: u16) -> Identity {
    let [high, low] = number.to_be_bytes();
    Identity([0xa1, 0xb2, high, low])
}

/// Function `number` of a protocol, and what it is.
fn function(number: u16) -> FunctionEntry {
    let [high, low] = number.to_be_bytes();
    FunctionEntry {
        number,
        identity: Identity([0xf1, 0xe2, high, low]),
    }
}

/// Another protocol or function than the one whose number it has, or something
/// else added there.
const ANOTHER: Identity = Identity([0x99, 0x88, 0x77, 0x66]);

/// What was added at the place `place`, which `functions` use: `numbers`, each
/// the same thing wherever it's listed.
fn addition(place: u8, functions: &[u16], numbers: &[u32]) -> Addition {
    let added = |&number: &u32| {
        let [_, byte, high, low] = number.to_be_bytes();
        AddedEntry {
            number,
            identity: Identity([0xb1, byte ^ 0xce, high, low]),
        }
    };
    Addition {
        place: Identity([0xc0, 0x10, 0, place]),
        functions: functions.to_vec(),
        added: numbers.iter().map(added).collect(),
    }
}

fn protocol(number: u16, line: (u32, u32, u32), shape: u8, functions: &[u16]) -> Protocol {
    Protocol {
        number,
        identity: protocol_identity(number),
        line: Release::new(line.0, line.1, line.2),
        shape_hash: hash(shape),
        functions: functions.iter().copied().map(function).collect(),
        additions: vec![],
    }
}

/// The local end of every negotiation case: `pkg` 0.3.0, with protocol 0
/// (line 0.2.0, functions 0–2) and protocol 1 (line 0.1.0, functions 0–1).
fn base(exchange: Exchange) -> Hello {
    Hello {
        exchange,
        package_id: Hash128::from_hex("0123456789abcdef0123456789abcdef").unwrap(),
        version: PackageVersion::release(0, 3, 0),
        wire: vec![
            WireEntry {
                kind: WireKind::Format,
                param_hash: hash(0x11),
            },
            WireEntry {
                kind: WireKind::Envelope,
                param_hash: hash(0x22),
            },
            WireEntry {
                kind: WireKind::Handshake,
                param_hash: hash(0x33),
            },
        ],
        protocols: vec![
            protocol(0, (0, 2, 0), 0xa0, &[0, 1, 2]),
            protocol(1, (0, 1, 0), 0xb0, &[0, 1]),
        ],
    }
}

/// `base` where a release fixed protocol 0's functions, and numbers 2 and 3
/// were added since to something its functions 0 and 2 carry, such as an enum.
fn added(exchange: Exchange) -> Hello {
    let mut h = base(exchange);
    h.protocols[0].additions = vec![addition(1, &[0, 2], &[2, 3])];
    h
}

/// `base` listing only the protocols numbered `keep`: an end that provides
/// and calls some of the package's protocols, not all.
fn subset(exchange: Exchange, keep: &[u16]) -> Hello {
    let mut h = base(exchange);
    h.protocols.retain(|p| keep.contains(&p.number));
    h
}

/// The Hello of one connection set (named connection sets, specification#21):
/// a package of three protocols, Admin 0, Public 1 and Health 2, whose sets
/// are `admin` = {0, 2} and `public` = {1, 2}, and `keep` the members of the
/// set. Each keeps the package's numbers, and Health, in both, is the same
/// entry in both Hellos.
fn set(exchange: Exchange, keep: &[u16]) -> Hello {
    let mut h = base(exchange);
    h.protocols.push(protocol(2, (0, 1, 0), 0xc0, &[0]));
    h.protocols.retain(|p| keep.contains(&p.number));
    h
}

fn message_case(id: &str, message: Message) -> Case {
    Case {
        id: format!("handshake-2/{id}"),
        bytes: Hex(message.to_bytes()),
        input: Input::Handshake2Message(Some(message)),
        expect: Expect::Exact,
        compare: Compare::Bytes,
    }
}

fn reject_case(id: &str, bytes: Vec<u8>) -> Case {
    Case {
        id: format!("handshake-2/{id}"),
        input: Input::Handshake2Message(None),
        bytes: Hex(bytes),
        expect: Expect::Reject,
        compare: Compare::Bytes,
    }
}

/// A negotiation case, its reply and result the reference's own.
fn negotiate_case(id: &str, step: Step, side: Option<Side>, params: Params, peer: Vec<u8>) -> Case {
    negotiate_case_for(id, step, side, params, base(params.exchange), peer)
}

/// A negotiation case for a local end that lists `local`: the hello it was
/// built with, not necessarily every protocol of the package.
fn negotiate_case_for(
    id: &str,
    step: Step,
    side: Option<Side>,
    params: Params,
    local: Hello,
    peer: Vec<u8>,
) -> Case {
    let input = NegotiateIn {
        step,
        side,
        params: Some(params),
        local: Some(V2::new(params, local).hello),
        pending: None,
        reply: None,
        result: NegotiateResult::Refused(Refusal {
            reason: Reason::Malformed,
            side: Side::Initiator,
            protocol: None,
        }),
    };
    let input = negotiate(input, &peer).unwrap_or_else(|o| panic!("reference case `{id}`: {o:?}"));
    Case {
        id: format!("handshake-2/{id}"),
        input: Input::Handshake2Negotiate(input),
        bytes: Hex(peer),
        expect: Expect::Exact,
        compare: Compare::Bytes,
    }
}

fn finish_case(id: &str, side: Side, pending: Negotiated, verdict: Message) -> Case {
    let input = NegotiateIn {
        step: Step::Finish,
        side: Some(side),
        params: None,
        local: None,
        pending: Some(pending),
        reply: None,
        result: NegotiateResult::Refused(Refusal {
            reason: Reason::Malformed,
            side,
            protocol: None,
        }),
    };
    let bytes = verdict.to_bytes();
    let input = negotiate(input, &bytes).unwrap();
    Case {
        id: format!("handshake-2/{id}"),
        input: Input::Handshake2Negotiate(input),
        bytes: Hex(bytes),
        expect: Expect::Exact,
        compare: Compare::Bytes,
    }
}

fn hello_bytes(h: Hello) -> Vec<u8> {
    Message::Hello(h.canonical()).to_bytes()
}

/// Every case of the `handshake-2` feature.
pub fn cases() -> Vec<Case> {
    let mut cases = Vec::new();

    // ── messages ──
    let hello = base(Exchange::Offer);
    cases.push(message_case("hello", Message::Hello(hello.clone())));
    let mut wide = base(Exchange::Symmetric);
    wide.version = PackageVersion {
        release: Release::new(1, 200, 70000),
        pre: "dev.2".into(),
    };
    wide.protocols = vec![
        protocol(0, (1, 0, 0), 0x01, &[]),
        protocol(300, (1, 200, 0), 0x02, &[0, 127, 128, 65535]),
        protocol(65535, (0, 0, 1), 0x03, &[5]),
    ];
    cases.push(message_case("hello-symmetric-wide", Message::Hello(wide)));
    // A Hello for a subset (specification#13): protocol 1 alone. It is the
    // `hello` case's bytes with protocol 0's entry gone, and its protocol count
    // one.
    cases.push(message_case(
        "hello-subset",
        Message::Hello(subset(Exchange::Offer, &[1])),
    ));
    // What was added to calls since their functions' numbers were fixed: at one
    // place, and at two in another protocol, a number past 16 bits among them.
    let mut additions = added(Exchange::Offer);
    additions.protocols[1].additions = vec![
        addition(1, &[1], &[0]),
        addition(2, &[0, 1], &[5, 128, 70_000]),
    ];
    cases.push(message_case("hello-additions", Message::Hello(additions)));
    // The Hellos of two connection sets of one package (specification#21):
    // each lists only its members, with the package's numbers.
    cases.push(message_case(
        "hello-set-admin",
        Message::Hello(set(Exchange::Offer, &[0, 2])),
    ));
    cases.push(message_case(
        "hello-set-public",
        Message::Hello(set(Exchange::Offer, &[1, 2])),
    ));
    let mut empty = base(Exchange::Offer);
    empty.wire.clear();
    empty.protocols.clear();
    cases.push(message_case("hello-empty", Message::Hello(empty)));
    cases.push(message_case(
        "answer-accept",
        Message::Answer(Answer::Accept {
            version: PackageVersion::release(0, 2, 1),
            protocols: vec![
                Answered {
                    number: 0,
                    status: Status::Accepted {
                        shape_differs: true,
                        missing: vec![2, 300],
                    },
                },
                Answered {
                    number: 1,
                    status: Status::Accepted {
                        shape_differs: false,
                        missing: vec![],
                    },
                },
                Answered {
                    number: 5,
                    status: Status::Refused {
                        reason: Reason::UnknownProtocol,
                    },
                },
            ],
        }),
    ));
    cases.push(message_case(
        "answer-refuse",
        Message::Answer(Answer::Refuse(Refusal {
            reason: Reason::PackageMismatch,
            side: Side::Responder,
            protocol: None,
        })),
    ));
    cases.push(message_case(
        "answer-refuse-protocol",
        Message::Answer(Answer::Refuse(Refusal {
            reason: Reason::LineMismatch,
            side: Side::Responder,
            protocol: Some(300),
        })),
    ));
    cases.push(message_case(
        "verdict-accept",
        Message::Verdict(Verdict::Accept { refused: vec![] }),
    ));
    cases.push(message_case(
        "verdict-accept-refusing",
        Message::Verdict(Verdict::Accept {
            refused: vec![
                RefusedProtocol {
                    number: 0,
                    reason: Reason::SameVersionDiffers,
                },
                RefusedProtocol {
                    number: 1,
                    reason: Reason::NewerConsumer,
                },
            ],
        }),
    ));
    for reason in Reason::ALL {
        let refusal = Refusal {
            reason,
            side: Side::Initiator,
            protocol: reason.per_protocol().then_some(1),
        };
        cases.push(message_case(
            &format!("verdict-refuse-{}", reason.name()),
            Message::Verdict(Verdict::Refuse(refusal)),
        ));
    }

    // ── malformed messages ──
    let good = Message::Hello(hello.clone()).to_bytes();
    let mut handshake1 = Vec::new();
    HandshakeFrame::new(1, FORMAT_PACKED, ENVELOPE_CALL3, 0).encode(&mut handshake1);
    let with = |at: usize, byte: u8| {
        let mut b = good.clone();
        b[at] = byte;
        b
    };
    let mut trailing = good.clone();
    trailing.push(0);
    let mut unsorted = base(Exchange::Offer);
    unsorted.protocols.swap(0, 1);
    let mut repeated = base(Exchange::Offer);
    repeated.protocols[0].functions = vec![function(1), function(1)];
    let additions = |additions: &[Addition]| {
        let mut h = base(Exchange::Offer);
        h.protocols[0].additions = additions.to_vec();
        raw_hello(&h)
    };
    cases.extend([
        reject_case("reject-empty", Vec::new()),
        reject_case("reject-handshake1-frame", handshake1.clone()),
        reject_case("reject-bad-magic", with(0, b'X')),
        reject_case("reject-unknown-type", with(3, 9)),
        reject_case("reject-unknown-exchange", with(4, 2)),
        reject_case("reject-truncated", good[..good.len() - 1].to_vec()),
        reject_case("reject-trailing", trailing),
        // Hand-spelled: the encoder sorts, so these are written raw.
        reject_case("reject-unsorted-protocols", raw_hello(&unsorted)),
        reject_case("reject-repeated-function", raw_hello(&repeated)),
        reject_case(
            "reject-unsorted-places",
            additions(&[addition(2, &[0], &[2]), addition(1, &[0], &[2])]),
        ),
        reject_case(
            "reject-repeated-place",
            additions(&[addition(1, &[0], &[2]), addition(1, &[2], &[2])]),
        ),
        reject_case(
            "reject-unsorted-place-functions",
            additions(&[addition(1, &[2, 0], &[2])]),
        ),
        reject_case(
            "reject-repeated-addition",
            additions(&[addition(1, &[0], &[2, 2])]),
        ),
        // The `hello` case as it was before specification 0.29.
        reject_case("reject-without-identities", as_of_0_28(&hello)),
        reject_case("reject-unknown-reason", b"CO\x02\x03\x01\x0a\x00".to_vec()),
        reject_case("reject-unknown-side", b"CO\x02\x03\x01\x04\x02".to_vec()),
        reject_case(
            "reject-overlong-number",
            b"CO\x02\x03\x01\x06\x00\x80\x00".to_vec(),
        ),
    ]);

    // ── negotiation: offer, the responder ──
    let offer = Params::default();
    let peer = |f: &dyn Fn(&mut Hello)| {
        let mut h = base(Exchange::Offer);
        f(&mut h);
        hello_bytes(h)
    };
    let answer = |id: &str, params: Params, bytes: Vec<u8>| {
        negotiate_case(id, Step::AnswerOffer, None, params, bytes)
    };
    // Two builds of a package with additions, both ends listing theirs.
    let offered = |id: &str, params: Params, f: &dyn Fn(&mut Hello)| {
        let mut h = added(Exchange::Offer);
        h.version = PackageVersion::release(0, 3, 1);
        h.protocols[0].shape_hash = hash(0xa4);
        f(&mut h);
        let local = added(Exchange::Offer);
        negotiate_case_for(id, Step::AnswerOffer, None, params, local, hello_bytes(h))
    };
    // A newer consumer: 0.4.0, a function more in protocol 0.
    let newer = |h: &mut Hello| {
        h.version = PackageVersion::release(0, 4, 0);
        h.protocols[0].functions.push(function(3));
        h.protocols[0].shape_hash = hash(0xa1);
    };
    let package = Params {
        scope: Scope::Package,
        ..offer
    };
    let strict = Params {
        newer_consumer: NewerConsumer::Refuse,
        ..offer
    };
    let warn = Params {
        same_version_differs: SameVersionDiffers::Warn,
        ..offer
    };
    let same_version_differs = |h: &mut Hello| h.protocols[0].shape_hash = hash(0xa9);
    let line_moved = |h: &mut Hello| {
        h.version = PackageVersion::release(0, 4, 0);
        h.protocols[0].line = Release::new(0, 4, 0);
    };
    // Two builds between releases can give one number to different items
    // (core#440): function 2 of protocol 0, or protocol 1. Nothing else
    // differs, so only the identities show it.
    let another_function = |h: &mut Hello| h.protocols[0].functions[2].identity = ANOTHER;
    let another_protocol = |h: &mut Hello| h.protocols[1].identity = ANOTHER;
    cases.extend([
        answer("offer-accept", offer, peer(&|_| {})),
        answer("offer-newer-consumer-degrade", offer, peer(&newer)),
        answer("offer-newer-consumer-refuse", strict, peer(&newer)),
        answer(
            "offer-newer-consumer-refuse-package",
            Params {
                scope: Scope::Package,
                ..strict
            },
            peer(&newer),
        ),
        answer(
            "offer-older-consumer",
            offer,
            peer(&|h| {
                h.version = PackageVersion::release(0, 2, 5);
                h.protocols[0].functions = vec![function(0), function(1)];
                h.protocols[0].shape_hash = hash(0xa2);
            }),
        ),
        answer("offer-line-mismatch", offer, peer(&line_moved)),
        answer("offer-line-mismatch-package", package, peer(&line_moved)),
        answer(
            "offer-same-version-differs-refuse",
            offer,
            peer(&same_version_differs),
        ),
        answer(
            "offer-same-version-differs-warn",
            warn,
            peer(&same_version_differs),
        ),
        answer(
            "offer-unknown-protocol",
            package,
            peer(&|h| h.protocols.push(protocol(7, (0, 3, 0), 0xc0, &[0]))),
        ),
        answer(
            "offer-only-unknown-protocols",
            offer,
            peer(&|h| h.protocols = vec![protocol(7, (0, 3, 0), 0xc0, &[0])]),
        ),
        // Function 2 is another function in the offer: each end lacks the
        // other's, as if they had different numbers.
        answer("offer-another-function", offer, peer(&another_function)),
        answer(
            "offer-another-function-refuse",
            strict,
            peer(&another_function),
        ),
        // Protocol 1 is another protocol in the offer: unknown to this end,
        // which refuses it alone, under `scope = package` too.
        answer("offer-another-protocol", package, peer(&another_protocol)),
        // ... and whatever else is said of it isn't compared: its line, which
        // would refuse the connection, is another protocol's.
        answer(
            "offer-another-protocol-line",
            package,
            peer(&|h| {
                another_protocol(h);
                h.protocols[1].line = Release::new(0, 3, 0);
            }),
        ),
        // Both ends added number 3 at one place, each something else: a call to
        // either function that uses the place could be misread, so the
        // responder lacks both.
        offered(
            "offer-another-addition",
            offer,
            &|h| h.protocols[0].additions[0].added[1].identity = ANOTHER,
        ),
        offered(
            "offer-another-addition-refuse",
            strict,
            &|h| h.protocols[0].additions[0].added[1].identity = ANOTHER,
        ),
        // Function 2 isn't in the offer, so the answer doesn't name it.
        offered("offer-another-addition-older-consumer", offer, &|h| {
            h.protocols[0].functions = vec![function(0), function(1)];
            h.protocols[0].additions = vec![addition(1, &[0], &[2, 3])];
            h.protocols[0].additions[0].added[0].identity = ANOTHER;
        }),
        // An older version lists less of what was added, or nothing. What both
        // list is the same, so neither end lacks a function.
        offered("offer-fewer-additions", offer, &|h| {
            h.protocols[0].additions = vec![addition(1, &[0, 2], &[2])];
        }),
        offered("offer-no-additions", offer, &|h| {
            h.protocols[0].additions.clear();
        }),
        // Number 2 of another place isn't number 2 of this one.
        offered("offer-additions-elsewhere", offer, &|h| {
            h.protocols[0].additions = vec![addition(2, &[0, 2], &[2])];
            h.protocols[0].additions[0].added[0].identity = ANOTHER;
        }),
        // A Hello for a subset (specification#13). The offer lists protocol 0
        // alone: protocol 1, which only this end has, is refused on its own
        // (`unknown_protocol`) and every call to it fails locally; the answer
        // names only what the offer listed.
        answer(
            "offer-subset-offered",
            offer,
            hello_bytes(subset(Exchange::Offer, &[0])),
        ),
        // This end lists protocol 1 alone, the offer both: protocol 0, which
        // only the offerer has, is refused in the answer and is not in this
        // end's result.
        negotiate_case_for(
            "offer-subset-local",
            Step::AnswerOffer,
            None,
            offer,
            subset(Exchange::Offer, &[1]),
            hello_bytes(base(Exchange::Offer)),
        ),
        // A client of set `admin` reaching the `public` endpoint: the set's
        // name isn't on the wire, so the connection carries what the two
        // Hellos share, Health. Admin, which only the offer lists, is refused
        // in the answer; Public, which only this end lists, is refused in
        // this end's result.
        negotiate_case_for(
            "offer-set-shared-only",
            Step::AnswerOffer,
            None,
            offer,
            set(Exchange::Offer, &[1, 2]),
            hello_bytes(set(Exchange::Offer, &[0, 2])),
        ),
        answer(
            "offer-package-mismatch",
            offer,
            peer(&|h| h.package_id = hash(0xee)),
        ),
        answer(
            "offer-wire-mismatch",
            offer,
            peer(&|h| h.wire[0].param_hash = hash(0x12)),
        ),
        answer(
            "offer-exchange-mismatch",
            offer,
            peer(&|h| h.exchange = Exchange::Symmetric),
        ),
        answer("offer-malformed", offer, b"hello".to_vec()),
        answer("offer-handshake-version", offer, handshake1),
    ]);

    // ── negotiation: offer, the initiator ──
    let conclude = |id: &str, params: Params, answer: Answer| {
        negotiate_case(
            id,
            Step::ConcludeAnswer,
            None,
            params,
            Message::Answer(answer).to_bytes(),
        )
    };
    let accepted = |version: PackageVersion, p0: Status| Answer::Accept {
        version,
        protocols: vec![
            Answered {
                number: 0,
                status: p0,
            },
            Answered {
                number: 1,
                status: Status::Accepted {
                    shape_differs: false,
                    missing: vec![],
                },
            },
        ],
    };
    let older = PackageVersion::release(0, 2, 1);
    let lacks2 = Status::Accepted {
        shape_differs: true,
        missing: vec![2],
    };
    let differs = Status::Accepted {
        shape_differs: true,
        missing: vec![],
    };
    cases.extend([
        conclude(
            "conclude-accept",
            offer,
            accepted(
                PackageVersion::release(0, 3, 0),
                Status::Accepted {
                    shape_differs: false,
                    missing: vec![],
                },
            ),
        ),
        conclude(
            "conclude-degrade",
            offer,
            accepted(older.clone(), lacks2.clone()),
        ),
        conclude(
            "conclude-newer-consumer-refuse",
            strict,
            accepted(older.clone(), lacks2.clone()),
        ),
        conclude(
            "conclude-newer-consumer-refuse-package",
            Params {
                scope: Scope::Package,
                ..strict
            },
            accepted(older, lacks2),
        ),
        conclude(
            "conclude-same-version-differs-refuse",
            offer,
            accepted(PackageVersion::release(0, 3, 0), differs.clone()),
        ),
        conclude(
            "conclude-same-version-differs-warn",
            warn,
            accepted(PackageVersion::release(0, 3, 0), differs),
        ),
        conclude(
            "conclude-protocol-refused",
            offer,
            accepted(
                PackageVersion::release(0, 4, 0),
                Status::Refused {
                    reason: Reason::LineMismatch,
                },
            ),
        ),
        conclude(
            "conclude-refused",
            offer,
            Answer::Refuse(Refusal {
                reason: Reason::WireMismatch,
                side: Side::Responder,
                protocol: None,
            }),
        ),
        // A Hello for a subset (specification#13): this end offered protocol 0
        // alone, and the answer takes it.
        negotiate_case_for(
            "conclude-subset",
            Step::ConcludeAnswer,
            None,
            offer,
            subset(Exchange::Offer, &[0]),
            Message::Answer(Answer::Accept {
                version: PackageVersion::release(0, 3, 0),
                protocols: vec![Answered {
                    number: 0,
                    status: Status::Accepted {
                        shape_differs: false,
                        missing: vec![],
                    },
                }],
            })
            .to_bytes(),
        ),
        // ... and an answer that also names protocol 1, which this end never
        // listed, is not one to a Hello like this: `malformed`.
        negotiate_case_for(
            "conclude-answer-beyond-offer",
            Step::ConcludeAnswer,
            None,
            offer,
            subset(Exchange::Offer, &[0]),
            Message::Answer(accepted(
                PackageVersion::release(0, 3, 0),
                Status::Accepted {
                    shape_differs: false,
                    missing: vec![],
                },
            ))
            .to_bytes(),
        ),
        negotiate_case(
            "conclude-malformed",
            Step::ConcludeAnswer,
            None,
            offer,
            b"CO\x02".to_vec(),
        ),
        negotiate_case(
            "conclude-exchange-mismatch",
            Step::ConcludeAnswer,
            None,
            offer,
            hello_bytes(base(Exchange::Symmetric)),
        ),
    ]);

    // ── negotiation: symmetric ──
    let symmetric = Params {
        exchange: Exchange::Symmetric,
        ..offer
    };
    let sym_peer = |f: &dyn Fn(&mut Hello)| {
        let mut h = base(Exchange::Symmetric);
        f(&mut h);
        hello_bytes(h)
    };
    let judge = |id: &str, side: Side, params: Params, bytes: Vec<u8>| {
        negotiate_case(id, Step::JudgeHello, Some(side), params, bytes)
    };
    cases.extend([
        judge(
            "symmetric-accept",
            Side::Initiator,
            symmetric,
            sym_peer(&|_| {}),
        ),
        judge(
            "symmetric-initiator-degrade",
            Side::Initiator,
            symmetric,
            sym_peer(&|h| {
                h.version = PackageVersion::release(0, 2, 9);
                h.protocols[0].functions = vec![function(0), function(2)];
                h.protocols[0].shape_hash = hash(0xa3);
            }),
        ),
        judge(
            "symmetric-responder-newer-consumer-refuse",
            Side::Responder,
            Params {
                newer_consumer: NewerConsumer::Refuse,
                ..symmetric
            },
            sym_peer(&newer),
        ),
        judge(
            "symmetric-line-mismatch",
            Side::Responder,
            symmetric,
            sym_peer(&line_moved),
        ),
        judge(
            "symmetric-unknown-protocol",
            Side::Initiator,
            symmetric,
            sym_peer(&|h| {
                h.protocols.pop();
            }),
        ),
        judge(
            "symmetric-another-function",
            Side::Initiator,
            symmetric,
            sym_peer(&another_function),
        ),
        judge(
            "symmetric-another-protocol",
            Side::Responder,
            symmetric,
            sym_peer(&another_protocol),
        ),
        // Each end lists the functions that use the place as it has them, and
        // a function either lists is lacking: here all three.
        negotiate_case_for(
            "symmetric-another-addition",
            Step::JudgeHello,
            Some(Side::Responder),
            symmetric,
            added(Exchange::Symmetric),
            {
                let mut h = added(Exchange::Symmetric);
                h.version = PackageVersion::release(0, 3, 1);
                h.protocols[0].shape_hash = hash(0xa4);
                h.protocols[0].additions = vec![addition(1, &[0, 1], &[2])];
                h.protocols[0].additions[0].added[0].identity = ANOTHER;
                hello_bytes(h)
            },
        ),
        // A Hello for a subset (specification#13): this end lists protocol 0
        // alone and the peer both. The verdict refuses protocol 1, which only
        // the peer has, and this end's result has no protocol 1.
        negotiate_case_for(
            "symmetric-subset-local",
            Step::JudgeHello,
            Some(Side::Initiator),
            symmetric,
            subset(Exchange::Symmetric, &[0]),
            sym_peer(&|_| {}),
        ),
        judge(
            "symmetric-same-version-differs-warn",
            Side::Responder,
            Params {
                same_version_differs: SameVersionDiffers::Warn,
                ..symmetric
            },
            sym_peer(&same_version_differs),
        ),
        judge(
            "symmetric-exchange-mismatch",
            Side::Responder,
            symmetric,
            peer(&|_| {}),
        ),
        judge(
            "symmetric-peer-refused",
            Side::Initiator,
            symmetric,
            Message::Answer(Answer::Refuse(Refusal {
                reason: Reason::ExchangeMismatch,
                side: Side::Responder,
                protocol: None,
            }))
            .to_bytes(),
        ),
    ]);

    // ── finishing: the peer's verdict ──
    let pending = Negotiated {
        peer_version: PackageVersion::release(0, 3, 0),
        protocols: vec![
            ProtocolOutcome {
                number: 0,
                state: ProtocolState::Accepted {
                    peer_lacks: vec![2],
                },
            },
            ProtocolOutcome {
                number: 1,
                state: ProtocolState::Accepted { peer_lacks: vec![] },
            },
        ],
        warnings: vec![],
    };
    cases.extend([
        finish_case(
            "finish-accept",
            Side::Responder,
            pending.clone(),
            Message::Verdict(Verdict::Accept { refused: vec![] }),
        ),
        finish_case(
            "finish-accept-refusing",
            Side::Responder,
            pending.clone(),
            Message::Verdict(Verdict::Accept {
                refused: vec![RefusedProtocol {
                    number: 0,
                    reason: Reason::NewerConsumer,
                }],
            }),
        ),
        // The peer's verdict refuses protocol 1, which this end never listed
        // (specification#13): what this end agreed doesn't change.
        finish_case(
            "finish-refused-unlisted",
            Side::Initiator,
            Negotiated {
                peer_version: PackageVersion::release(0, 3, 0),
                protocols: vec![ProtocolOutcome {
                    number: 0,
                    state: ProtocolState::Accepted { peer_lacks: vec![] },
                }],
                warnings: vec![],
            },
            Message::Verdict(Verdict::Accept {
                refused: vec![RefusedProtocol {
                    number: 1,
                    reason: Reason::UnknownProtocol,
                }],
            }),
        ),
        finish_case(
            "finish-refused",
            Side::Initiator,
            pending,
            Message::Verdict(Verdict::Refuse(Refusal {
                reason: Reason::SameVersionDiffers,
                side: Side::Responder,
                protocol: Some(0),
            })),
        ),
    ]);
    cases
}

/// A hello written as given, without sorting: for the cases whose bytes
/// the encoder can't produce.
fn raw_hello(h: &Hello) -> Vec<u8> {
    Message::Hello(h.clone()).to_bytes()
}

/// `h` as specification 0.28 had it written: numbers without identities, and
/// nothing of what was added. Every number in it is under 128.
fn as_of_0_28(h: &Hello) -> Vec<u8> {
    let mut bytes = raw_hello(&Hello {
        protocols: vec![],
        ..h.clone()
    });
    // Their count comes last.
    *bytes.last_mut().expect("a hello") = h.protocols.len() as u8;
    for p in &h.protocols {
        bytes.push(p.number as u8);
        bytes.extend([p.line.major, p.line.minor, p.line.patch].map(|n| n as u8));
        bytes.extend(p.shape_hash.0);
        bytes.push(p.functions.len() as u8);
        bytes.extend(p.functions.iter().map(|f| f.number as u8));
    }
    bytes
}
