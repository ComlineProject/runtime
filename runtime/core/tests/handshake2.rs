//! `comline.handshake@2` over a transport (runtime#15): both exchanges, accept,
//! degrade, and refusals that reach both ends with their reason and side.
#![cfg(feature = "std")]

use std::thread;

use comline_runtime::handshake::v2::*;
use comline_runtime::contract::{
    Reason, RuntimeError, Side, UnavailableCause, FORMAT_PACKED, ENVELOPE_CALL3,
};
use comline_runtime::handshake::{Facts, Handshake};
use comline_runtime::transport::duplex;

fn hash(b: u8) -> Hash128 {
    Hash128([b; 16])
}

fn hello(version: (u32, u32, u32), functions: &[u16], line: (u32, u32, u32)) -> Hello {
    Hello {
        exchange: Exchange::Offer,
        package_id: hash(0xaa),
        version: PackageVersion::release(version.0, version.1, version.2),
        wire: vec![
            WireEntry { kind: WireKind::Format, param_hash: hash(1) },
            WireEntry { kind: WireKind::Envelope, param_hash: hash(2) },
        ],
        protocols: vec![Protocol {
            number: 0,
            identity: Identity([0; 4]),
            line: Release::new(line.0, line.1, line.2),
            shape_hash: hash(functions.len() as u8),
            functions: functions.iter().map(|&number| function(number, number as u8)).collect(),
            additions: vec![],
        }],
    }
}

/// Function `number`, which is the function `what`.
fn function(number: u16, what: u8) -> FunctionEntry {
    FunctionEntry { number, identity: Identity([what; 4]) }
}

type Ends = (Result<(), RuntimeError>, Handshake2, Result<(), RuntimeError>, Handshake2);

fn run(mut client: Handshake2, mut server: Handshake2) -> Ends {
    let (mut a, mut b) = duplex();
    let facts = Facts::new(0, FORMAT_PACKED, ENVELOPE_CALL3);
    let server = thread::spawn(move || {
        let facts = Facts::new(0, FORMAT_PACKED, ENVELOPE_CALL3);
        let r = server.respond(&mut b, &facts);
        (r, server)
    });
    let c = client.initiate(&mut a, &facts);
    let (s, server) = server.join().unwrap();
    (c, client, s, server)
}

/// A peer refuses a Hello whose lists aren't in the wire's order, so an end puts
/// its own in it, however they were written, and lists nothing twice.
#[test]
fn a_hello_is_put_in_the_wires_order() {
    /// `n` things in the order `turn`, then all of them again.
    fn listed<T>(n: u16, turn: usize, item: impl Fn(u16) -> T) -> Vec<T> {
        let mut order: Vec<u16> = (0..n).collect();
        order.rotate_left(turn % n as usize);
        if turn >= n as usize {
            order.reverse();
        }
        order.iter().chain(&order).map(|&i| item(i)).collect()
    }
    let written = |turn: usize| {
        let four = |i: u16| Identity([i as u8; 4]);
        let mut written = hello((0, 2, 0), &[], (0, 2, 0));
        written.wire = listed(4, turn, |i| WireEntry {
            kind: if i < 2 { WireKind::Format } else { WireKind::Envelope },
            param_hash: hash(i as u8 % 2),
        });
        written.protocols = listed(4, turn, |number| Protocol {
            number,
            identity: four(number),
            line: Release::new(0, 2, 0),
            shape_hash: hash(1),
            functions: listed(4, turn, |i| function(i, i as u8)),
            additions: listed(4, turn, |i| Addition {
                place: four(i),
                functions: listed(4, turn, |i| i),
                added: listed(4, turn, |i| AddedEntry { number: i.into(), identity: four(i) }),
            }),
        });
        // No end lists one protocol twice: `Hello::build` sees to that.
        written.protocols.truncate(4);
        Message::Hello(written.canonical())
    };
    let ascending = written(0);
    assert_eq!(Message::decode(&ascending.to_bytes()), Ok(ascending.clone()));
    for turn in 1..8 {
        assert_eq!(written(turn), ascending, "turn {turn}");
    }
}

#[test]
fn a_newer_consumer_degrades_in_both_exchanges() {
    for exchange in [Exchange::Offer, Exchange::Symmetric] {
        let params = Params { exchange, ..Params::default() };
        let (c, client, s, server) = run(
            Handshake2::new(params, hello((0, 3, 0), &[0, 1, 2], (0, 2, 0))),
            Handshake2::new(params, hello((0, 2, 1), &[0, 1], (0, 2, 0))),
        );
        assert_eq!((c, s), (Ok(()), Ok(())), "{exchange:?}");
        let n = client.negotiated().unwrap();
        assert_eq!(n.peer_version, PackageVersion::release(0, 2, 1));
        assert_eq!(n.check_call(0, 1), Ok(()));
        assert_eq!(
            n.check_call(0, 2),
            Err(RuntimeError::Unavailable { cause: UnavailableCause::PeerLacks }),
            "the function the provider lacks fails locally"
        );
        assert_eq!(
            n.check_call(7, 0),
            Err(RuntimeError::Unavailable { cause: UnavailableCause::NotListed })
        );
        assert!(server.negotiated().unwrap().check_call(0, 1).is_ok());
    }
}

#[test]
fn refusals_reach_both_ends_with_reason_and_side() {
    for exchange in [Exchange::Offer, Exchange::Symmetric] {
        // The provider refuses a newer consumer.
        let params = Params { exchange, ..Params::default() };
        let strict = Params { newer_consumer: NewerConsumer::Refuse, ..params };
        let (c, client, s, _) = run(
            Handshake2::new(params, hello((0, 3, 0), &[0, 1, 2], (0, 2, 0))),
            Handshake2::new(strict, hello((0, 2, 1), &[0, 1], (0, 2, 0))),
        );
        let refused = Err(RuntimeError::Refused { reason: Reason::NewerConsumer, side: Side::Responder });
        assert_eq!((&c, &s), (&refused, &refused), "{exchange:?}");
        assert_eq!(client.refusal().unwrap().protocol, Some(0));

        // Lines differ: the only protocol is refused, so the connection is.
        let (c, _, s, _) = run(
            Handshake2::new(params, hello((0, 3, 0), &[0], (0, 3, 0))),
            Handshake2::new(params, hello((0, 2, 0), &[0], (0, 2, 0))),
        );
        let side = match exchange {
            Exchange::Offer => Side::Responder,
            Exchange::Symmetric => Side::Initiator,
        };
        assert_eq!(c, Err(RuntimeError::Refused { reason: Reason::LineMismatch, side }), "{exchange:?}");
        assert!(matches!(s, Err(RuntimeError::Refused { reason: Reason::LineMismatch, .. })));
    }
}

/// Two builds that each added a function to one line: the same number, and not
/// the same function (core#440). Neither end calls it, and what they share
/// still works.
#[test]
fn a_number_that_is_another_function_is_one_the_peer_lacks() {
    for exchange in [Exchange::Offer, Exchange::Symmetric] {
        let params = Params { exchange, ..Params::default() };
        let mut ours = hello((0, 2, 1), &[0, 1], (0, 2, 0));
        let mut theirs = hello((0, 2, 2), &[0, 1], (0, 2, 0));
        ours.protocols[0].functions[1] = function(1, 0xaa);
        theirs.protocols[0].functions[1] = function(1, 0xbb);
        let (c, client, s, server) =
            run(Handshake2::new(params, ours.clone()), Handshake2::new(params, theirs.clone()));
        assert_eq!((c, s), (Ok(()), Ok(())), "{exchange:?}");
        for end in [client, server] {
            let n = end.negotiated().unwrap();
            assert_eq!(n.check_call(0, 0), Ok(()), "{exchange:?}");
            assert_eq!(
                n.check_call(0, 1),
                Err(RuntimeError::Unavailable { cause: UnavailableCause::PeerLacks }),
                "{exchange:?}"
            );
        }

        // Who wants every function gets none of the protocol.
        let strict = Params { newer_consumer: NewerConsumer::Refuse, ..params };
        let (c, _, s, _) = run(Handshake2::new(strict, ours), Handshake2::new(strict, theirs));
        for end in [c, s] {
            assert!(
                matches!(end, Err(RuntimeError::Refused { reason: Reason::NewerConsumer, .. })),
                "{exchange:?}: {end:?}"
            );
        }
    }
}

/// Two builds that each added something to what a released function's calls
/// carry, such as a variant to an enum (core#440). Where they gave one number to
/// different things, neither end calls the functions that use it.
#[test]
fn a_call_that_would_be_misread_is_one_the_peer_lacks() {
    /// The place `place`, used by `functions`, with each `(number, what)` added.
    fn added(place: u8, functions: &[u16], numbers: &[(u32, u8)]) -> Addition {
        Addition {
            place: Identity([place; 4]),
            functions: functions.to_vec(),
            added: numbers
                .iter()
                .map(|&(number, what)| AddedEntry { number, identity: Identity([what; 4]) })
                .collect(),
        }
    }
    const BLUE: u8 = 0xb1;
    const BLACK: u8 = 0xbc;
    let blue = || added(1, &[0, 2], &[(2, BLUE)]);

    // What each end has, and the functions neither may call.
    let cases: [(&str, Vec<Addition>, Vec<Addition>, &[u16]); 8] = [
        ("one number, two variants", vec![blue()], vec![added(1, &[0, 2], &[(2, BLACK)])], &[0, 2]),
        ("the same variant", vec![blue()], vec![blue()], &[]),
        ("only one end has it", vec![blue()], vec![], &[]),
        ("one has more", vec![blue()], vec![added(1, &[0, 2], &[(2, BLUE), (3, BLACK)])], &[]),
        ("two numbers", vec![blue()], vec![added(1, &[0, 2], &[(3, BLACK)])], &[]),
        ("two places", vec![blue()], vec![added(9, &[0, 2], &[(2, BLACK)])], &[]),
        (
            "one of several",
            vec![added(1, &[1], &[(2, BLUE), (3, BLACK)]), added(5, &[0], &[(1, BLUE)])],
            vec![added(1, &[1], &[(2, BLUE), (3, BLUE)]), added(5, &[0], &[(1, BLUE)])],
            &[1],
        ),
        // Each end names the functions of its own that use it.
        ("other functions use it", vec![blue()], vec![added(1, &[1, 2], &[(2, BLACK)])], &[0, 1, 2]),
    ];
    for exchange in [Exchange::Offer, Exchange::Symmetric] {
        for (what, ours, theirs, lacking) in &cases {
            let params = Params { exchange, ..Params::default() };
            let end = |version, additions: &[Addition]| {
                let mut hello = hello(version, &[0, 1, 2], (0, 2, 0));
                hello.protocols[0].additions = additions.to_vec();
                hello
            };
            let (ours, theirs) = (end((0, 2, 1), ours), end((0, 2, 2), theirs));
            let (c, client, s, server) =
                run(Handshake2::new(params, ours.clone()), Handshake2::new(params, theirs.clone()));
            assert_eq!((c, s), (Ok(()), Ok(())), "{exchange:?}: {what}");
            for end in [client, server] {
                let n = end.negotiated().unwrap();
                let lacks: Vec<u16> = (0..3).filter(|f| n.check_call(0, *f).is_err()).collect();
                assert_eq!(lacks, *lacking, "{exchange:?}: {what}");
            }

            // Who wants every function gets none of the protocol.
            let strict = Params { newer_consumer: NewerConsumer::Refuse, ..params };
            let (c, _, s, _) = run(Handshake2::new(strict, ours), Handshake2::new(strict, theirs));
            for end in [c, s] {
                let refused = matches!(end, Err(RuntimeError::Refused { reason: Reason::NewerConsumer, .. }));
                assert_eq!(refused, !lacking.is_empty(), "{exchange:?}: {what}: {end:?}");
            }
        }
    }
}

/// The same between protocols: one number, two protocols. Only that number is
/// refused, whatever its line and shape say.
#[test]
fn a_number_that_is_another_protocol_is_refused_alone() {
    for exchange in [Exchange::Offer, Exchange::Symmetric] {
        for scope in [Scope::Protocol, Scope::Package] {
            let params = Params { exchange, scope, ..Params::default() };
            let two = |version, what| {
                let mut hello = hello(version, &[0], (0, 2, 0));
                hello.protocols.push(Protocol {
                    number: 1,
                    identity: Identity([what; 4]),
                    ..hello.protocols[0].clone()
                });
                hello
            };
            let (c, client, s, server) = run(
                Handshake2::new(params, two((0, 2, 1), 0xaa)),
                Handshake2::new(params, two((0, 2, 2), 0xbb)),
            );
            assert_eq!((c, s), (Ok(()), Ok(())), "{exchange:?} {scope:?}");
            for end in [client, server] {
                let n = end.negotiated().unwrap();
                assert_eq!(n.check_call(0, 0), Ok(()), "{exchange:?} {scope:?}");
                assert_eq!(
                    n.check_call(1, 0),
                    Err(RuntimeError::Unavailable {
                        cause: UnavailableCause::Refused(Reason::UnknownProtocol)
                    }),
                    "{exchange:?} {scope:?}"
                );
            }
        }
    }
}

#[test]
fn exchanges_that_differ_refuse() {
    let offer = Params::default();
    let symmetric = Params { exchange: Exchange::Symmetric, ..offer };
    for (c, s) in [(offer, symmetric), (symmetric, offer)] {
        let (c, _, s, _) = run(
            Handshake2::new(c, hello((0, 1, 0), &[0], (0, 1, 0))),
            Handshake2::new(s, hello((0, 1, 0), &[0], (0, 1, 0))),
        );
        assert!(matches!(c, Err(RuntimeError::Refused { reason: Reason::ExchangeMismatch, .. })), "{c:?}");
        assert!(matches!(s, Err(RuntimeError::Refused { reason: Reason::ExchangeMismatch, .. })), "{s:?}");
    }
}

#[test]
fn a_handshake1_frame_is_another_handshake_version() {
    let mut frame = Vec::new();
    comline_runtime::contract::HandshakeFrame::new(1, FORMAT_PACKED, ENVELOPE_CALL3, 0).encode(&mut frame);
    assert_eq!(Message::decode(&frame), Err(Reason::HandshakeVersion));
    assert_eq!(Message::decode(b"nope"), Err(Reason::Malformed));
}
