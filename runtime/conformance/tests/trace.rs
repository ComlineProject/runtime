//! `comline-runtime` writes `comline.trace@1` as the specification's cases say:
//! every record and header, and the ring (`spec/trace/readme.md`).
//!
//! The other groups are a reader's.
#![cfg(feature = "std")]

use std::fs;
use std::path::Path;

use comline_runtime::bounds::Measure;
use comline_runtime::contract::{
    ConnectionId, HandshakeCause, OutcomeKind, Reason, RuntimeError, SerializationCause, Side,
    TransportCause, TransportOp, UnavailableCause,
};
use comline_runtime::handshake::per_protocol::{
    Hash128, Negotiated, PackageFacts, PackageVersion, ProtocolOutcome, ProtocolState, Release,
};
use comline_runtime::handshake::Facts;
use comline_runtime::observe::{Direction, Observation, Recovery};
use comline_runtime::trace::{Address, Clock, Header, Link, Opened, Record};
use serde::de::DeserializeOwned;
use serde_json::Value;

/// A group's cases, `spec/trace/cases/<group>.json`.
fn cases(group: &str) -> Vec<Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("spec/trace/cases")
        .join(group)
        .with_extension("json");
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut file: Value = serde_json::from_str(&text).unwrap();
    match file["cases"].take() {
        Value::Array(cases) if !cases.is_empty() => cases,
        _ => panic!("{group} has no cases"),
    }
}

/// Whether writing the case's input has to give its bytes.
fn is_exact(case: &Value) -> bool {
    case.get("expect").is_none_or(|expect| expect == "exact")
}

fn id(case: &Value) -> &str {
    text(&case["id"])
}

fn text(value: &Value) -> &str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("{value} isn't text"))
}

/// A number, whichever way it's written: 64-bit ones are strings.
fn number<N: TryFrom<u64>>(value: &Value) -> N {
    let number = match value {
        Value::String(text) => text.parse().ok(),
        other => other.as_u64(),
    };
    number
        .and_then(|number| N::try_from(number).ok())
        .unwrap_or_else(|| panic!("{value} isn't such a number"))
}

fn maybe<N: TryFrom<u64>>(value: &Value) -> Option<N> {
    (!value.is_null()).then(|| number(value))
}

fn hex(value: &Value) -> Vec<u8> {
    let text = text(value);
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
        .collect()
}

fn hex16(value: &Value) -> [u8; 16] {
    hex(value).try_into().unwrap()
}

/// A name the runtime's own types are read from.
fn named<T: DeserializeOwned>(value: &Value) -> T {
    serde_json::from_value(value.clone()).unwrap()
}

fn error(value: &Value) -> RuntimeError {
    let cause = value.get("cause").map_or("", text);
    match text(&value["code"]) {
        "transport" => RuntimeError::Transport {
            cause: match cause {
                "closed" => TransportCause::Closed,
                "shut" => TransportCause::Shut,
                "refused" => TransportCause::Refused,
                "reset" => TransportCause::Reset,
                "io" => TransportCause::Io,
                other => panic!("{other}"),
            },
            op: match text(&value["op"]) {
                "connect" => TransportOp::Connect,
                "send" => TransportOp::Send,
                "recv" => TransportOp::Recv,
                other => panic!("{other}"),
            },
        },
        "encode" => RuntimeError::Encode {
            cause: value_cause(cause),
        },
        "decode" => RuntimeError::Decode {
            cause: value_cause(cause),
        },
        "envelope" => RuntimeError::Envelope,
        "timeout" => RuntimeError::Timeout,
        "unknown_call" => RuntimeError::UnknownCall,
        "remote" => RuntimeError::Remote {
            id: number(&value["id"]),
        },
        "provider" => RuntimeError::Provider,
        "handshake" => RuntimeError::Handshake {
            cause: match cause {
                "schema" => HandshakeCause::Schema,
                "wire_format" => HandshakeCause::WireFormat,
                "envelope" => HandshakeCause::Envelope,
                "mismatch" => HandshakeCause::Mismatch,
                "malformed" => HandshakeCause::Malformed,
                "parameters" => HandshakeCause::Parameters,
                "other" => HandshakeCause::Other,
                other => panic!("{other}"),
            },
        },
        "frame_too_large" => RuntimeError::FrameTooLarge,
        "busy" => RuntimeError::Busy,
        "buffer_too_small" => RuntimeError::BufferTooSmall,
        "bound_exceeded" => RuntimeError::BoundExceeded {
            measure: match text(&value["measure"]) {
                "chars" => Measure::Chars,
                "items" => Measure::Items,
                "depth" => Measure::Depth,
                other => panic!("{other}"),
            },
        },
        "refused" => RuntimeError::Refused {
            reason: named(&value["reason"]),
            side: named::<Side>(&value["side"]),
        },
        "unavailable" => RuntimeError::Unavailable {
            cause: match cause {
                "peer_lacks" => UnavailableCause::PeerLacks,
                "not_listed" => UnavailableCause::NotListed,
                "refused" => UnavailableCause::Refused(named(&value["reason"])),
                other => panic!("{other}"),
            },
        },
        "peer_refused" => RuntimeError::PeerRefused,
        other => panic!("{other}"),
    }
}

fn value_cause(name: &str) -> SerializationCause {
    match name {
        "truncated" => SerializationCause::Truncated,
        "malformed" => SerializationCause::Malformed,
        "type" => SerializationCause::Type,
        "missing" => SerializationCause::Missing,
        "unknown" => SerializationCause::Unknown,
        "utf8" => SerializationCause::Utf8,
        "trailing_bytes" => SerializationCause::TrailingBytes,
        "unsupported" => SerializationCause::Unsupported,
        "other" => SerializationCause::Other,
        other => panic!("{other}"),
    }
}

fn outcome(value: &Value) -> OutcomeKind {
    match text(&value["kind"]) {
        "none" => OutcomeKind::None,
        "ok" => OutcomeKind::Ok,
        "err" => OutcomeKind::Err(number(&value["id"])),
        "fault" => OutcomeKind::Fault,
        other => panic!("{other}"),
    }
}

fn recovery(value: &Value) -> Recovery {
    match text(&value["recovery"]) {
        "params_refused" => Recovery::ParamsRefused(error(&value["error"])),
        "handler_failed" => Recovery::HandlerFailed(error(&value["error"])),
        "handler_panicked" => Recovery::HandlerPanicked,
        "unknown_call" => Recovery::UnknownCall,
        "reply_too_large" => Recovery::ReplyTooLarge {
            len: number(&value["len"]),
        },
        "nested_too_deep" => Recovery::NestedTooDeep,
        "too_many_unanswered" => Recovery::TooManyUnanswered,
        other => panic!("{other}"),
    }
}

fn release(value: &Value) -> Release {
    let part = |name: &str| number(&value[name]);
    Release::new(part("major"), part("minor"), part("patch"))
}

fn prerelease(value: &Value) -> &str {
    value.get("pre").map_or("", text)
}

fn agreed(value: &Value) -> Negotiated {
    let mut warnings = Vec::new();
    let protocols = value["protocols"].as_array().unwrap().iter();
    let protocols = protocols.map(|protocol| {
        let number = number(&protocol["number"]);
        let reason: Option<Reason> = protocol.get("reason").map(named);
        let state = match text(&protocol["state"]) {
            "refused" => ProtocolState::Refused {
                reason: reason.unwrap(),
            },
            accepted => {
                if let Some(reason) = reason {
                    assert_eq!(reason, Reason::SameVersionDiffers, "all it warns about");
                    warnings.push(number);
                }
                ProtocolState::Accepted {
                    peer_lacks: match accepted {
                        "accepted" => vec![],
                        "lacks_functions" => vec![0],
                        other => panic!("{other}"),
                    },
                }
            }
        };
        ProtocolOutcome { number, state }
    });
    let protocols = protocols.collect();

    let version = &value["peer_version"];
    Negotiated {
        peer_version: PackageVersion {
            release: release(version),
            pre: prerelease(version).into(),
        },
        protocols,
        warnings,
    }
}

fn address(value: &Value) -> Address {
    Address {
        ip: hex16(&value["ip"]),
        port: number(&value["port"]),
    }
}

type Then<'t, R> = Box<dyn FnOnce(&Record<'_>, u64, Option<ConnectionId>) -> R + 't>;

/// Hands `then` the record a case describes, which borrows from what's made
/// here, with its time and connection.
fn with_record<R>(
    value: &Value,
    then: impl FnOnce(&Record<'_>, u64, Option<ConnectionId>) -> R,
) -> R {
    let time = number(&value["time"]);
    let connection = maybe(&value["connection"]).map(ConnectionId);
    let len = || number::<u64>(&value["len"]);
    let request_id = || number::<u64>(&value["request"]);
    let observed = |observation: Observation<'_>, then: Then<'_, R>| {
        then(&Record::Observed(&observation), time, connection)
    };
    let then: Then<'_, R> = Box::new(then);

    let observation = match text(&value["kind"]) {
        "clock" => {
            let unix = maybe(&value["unix"]);
            return then(&Record::Clock { unix }, time, connection);
        }
        "connection" => {
            let facts = Facts::new(
                number(&value["ir_hash"]),
                text(&value["format"]),
                text(&value["envelope"]),
            )
            .with_capabilities(number(&value["capabilities"]));
            let handshake = text(&value["handshake"]);
            let package = &value["package"];
            let package = (!package.is_null()).then(|| PackageFacts {
                package_id: Hash128(hex16(&package["id"])),
                version: release(&package["version"]),
                pre: prerelease(&package["version"]),
                wire: &[],
            });

            // Both of what says it write the same.
            let started = Observation::HandshakeStarted {
                name: handshake,
                local: &facts,
                package: package.as_ref(),
            };
            let opened = Record::Opened(Opened {
                handshake,
                facts,
                package,
            });
            assert_eq!(
                bytes(&opened, time, connection),
                bytes(&Record::Observed(&started), time, connection)
            );
            return then(&opened, time, connection);
        }
        "link" => {
            let shared;
            let link = match text(&value["by"]) {
                "address" => Link::Address {
                    local: address(&value["local"]),
                    peer: address(&value["peer"]),
                },
                "process" => Link::Process {
                    local: number(&value["local"]),
                    peer: number(&value["peer"]),
                },
                "shared" => {
                    shared = hex(&value["id"]);
                    Link::Shared(&shared)
                }
                other => panic!("{other}"),
            };
            return then(&Record::Link(link), time, connection);
        }
        "handshake_done" => {
            let agreed = (!value["agreed"].is_null()).then(|| agreed(&value["agreed"]));
            let done = Observation::HandshakeDone {
                agreed: agreed.as_ref(),
            };
            return observed(done, then);
        }
        "frame" => {
            assert_eq!(number::<u16>(&value["layer"]), 0);
            let bytes = hex(&value["bytes"]);
            let frame = Observation::Frame {
                direction: match text(&value["direction"]) {
                    "sent" => Direction::Sent,
                    "received" => Direction::Received,
                    other => panic!("{other}"),
                },
                len: number(&value["len"]),
                bytes: (!bytes.is_empty()).then_some(&bytes[..]),
            };
            return observed(frame, then);
        }
        "lost" => return then(&Record::Lost { len: len() }, time, connection),
        "ended" => return then(&Record::Ended, time, connection),
        "socket_read" => return then(&Record::SocketRead { len: len() }, time, connection),
        "socket_written" => return then(&Record::SocketWritten { len: len() }, time, connection),
        "handler_started" => {
            let request_id = request_id();
            return then(&Record::HandlerStarted { request_id }, time, connection);
        }
        "handler_done" => {
            let request_id = request_id();
            return then(&Record::HandlerDone { request_id }, time, connection);
        }
        "handshake_failed" => Observation::HandshakeFailed {
            error: error(&value["error"]),
        },
        "transport_failed" => Observation::TransportFailed {
            error: error(&value["error"]),
            os_error: value["os_error"]
                .as_i64()
                .map(|error| i32::try_from(error).unwrap()),
        },
        "closed" => Observation::Closed,
        "encoding" => Observation::Encoding,
        "call_sent" => Observation::CallSent {
            request_id: request_id(),
            protocol: maybe(&value["protocol"]),
            call: number(&value["function"]),
            one_way: value["one_way"].as_bool().unwrap(),
            len: number(&value["len"]),
        },
        "reply_received" => Observation::ReplyReceived {
            request_id: request_id(),
            outcome: outcome(&value["outcome"]),
        },
        "call_failed" => Observation::CallFailed {
            request_id: maybe(&value["request"]),
            error: error(&value["error"]),
        },
        "call_abandoned" => Observation::CallAbandoned {
            request_id: request_id(),
        },
        "request_received" => Observation::RequestReceived {
            request_id: request_id(),
            protocol: maybe(&value["protocol"]),
            call: maybe(&value["function"]),
        },
        "handled" => Observation::Handled {
            request_id: request_id(),
            outcome: outcome(&value["outcome"]),
        },
        "recovered" => Observation::Recovered {
            request_id: request_id(),
            recovery: recovery(value),
        },
        "stale_reply" => Observation::StaleReply,
        "frame_refused" => Observation::FrameRefused {
            error: error(&value["error"]),
        },
        "cut_off" => Observation::CutOff {
            error: error(&value["error"]),
        },
        other => panic!("no such kind of record: {other}"),
    };
    observed(observation, then)
}

/// Hands `then` what a driver would have observed for the record a case
/// describes: only the kinds a region's cases have.
fn with_observation(value: &Value, then: impl FnOnce(ConnectionId, &Observation<'_>)) {
    with_record(value, |record, _, connection| {
        let connection = connection.unwrap();
        match record {
            Record::Observed(observation) => then(connection, observation),
            Record::Opened(opened) => then(
                connection,
                &Observation::HandshakeStarted {
                    name: opened.handshake,
                    local: &opened.facts,
                    package: opened.package.as_ref(),
                },
            ),
            other => panic!("no driver observes {other:?}"),
        }
    });
}

fn header(value: &Value) -> Header<'_> {
    Header {
        region: value["region"].as_bool().unwrap(),
        payloads: value["payloads"].as_bool().unwrap(),
        process: number(&value["process"]),
        clock: match text(&value["clock"]) {
            "none" => Clock::None,
            "monotonic" => Clock::Monotonic,
            "cpu" => Clock::Cpu,
            "simulated" => Clock::Simulated,
            other => panic!("{other}"),
        },
        clock_id: hex16(&value["clock_id"]),
        ticks_per_second: number(&value["ticks_per_second"]),
        started: number(&value["started"]),
        started_unix: number(&value["started_unix"]),
        runtime: text(&value["runtime"]["name"]),
        runtime_version: text(&value["runtime"]["version"]),
        program: value["program"].as_str(),
    }
}

fn bytes(record: &Record<'_>, time: u64, connection: Option<ConnectionId>) -> Vec<u8> {
    let mut out = Vec::new();
    record.write(time, connection, &mut out);
    assert_eq!(out.len(), record.encoded_len(), "{record:?}");
    out
}

/// A record about a frame below a security layer, which nothing writes until
/// there are such layers (runtime#150).
fn is_below_a_layer(case: &Value) -> bool {
    case["record"]
        .get("layer")
        .is_some_and(|layer| layer.as_u64() != Some(0))
}

#[test]
fn records_are_written_as_their_cases_say() {
    let cases = cases("records");
    let (below, exact): (Vec<&Value>, Vec<&Value>) = cases
        .iter()
        .filter(|case| is_exact(case))
        .partition(|case| is_below_a_layer(case));
    assert_eq!(below.len(), 1, "only the one case is left out");

    for case in exact {
        let written = with_record(&case["record"], bytes);
        assert_eq!(written, hex(&case["bytes"]), "{}", id(case));
    }
}

#[test]
fn headers_are_written_as_their_cases_say() {
    for case in cases("headers").iter().filter(|case| is_exact(case)) {
        let header = header(&case["header"]);
        let mut written = Vec::new();
        header.write(&mut written);
        assert_eq!(written, hex(&case["bytes"]), "{}", id(case));
        assert_eq!(written.len(), header.encoded_len(), "{}", id(case));
    }
}

#[cfg(target_has_atomic = "64")]
mod ring {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use comline_runtime::trace::{Frames, Layout, Positions, Recorder, Records, Region, Ring};

    use super::*;

    /// `size` bytes of memory, zero but for `patches`.
    fn memory_of(size: usize, patches: &Value) -> Vec<u8> {
        let mut memory = vec![0; size];
        for patch in patches.as_array().unwrap() {
            let (at, bytes) = (number::<usize>(&patch["offset"]), hex(&patch["bytes"]));
            memory[at..at + bytes.len()].copy_from_slice(&bytes);
        }
        memory
    }

    #[test]
    fn a_ring_ends_up_as_its_cases_say() {
        for case in cases("writes") {
            let size = number(&case["size"]);
            let initial = case.get("initial");
            let start = initial.map_or(vec![0; size], |initial| memory_of(size, &initial["ring"]));
            let words: Vec<_> = start
                .chunks_exact(8)
                .map(|word| AtomicU64::new(u64::from_ne_bytes(word.try_into().unwrap())))
                .collect();
            let at = |name: &str| {
                let position = initial.map_or(0, |initial| number::<u64>(&initial[name]));
                AtomicU64::new(position.to_le())
            };
            let positions = [
                at("written"),
                at("oldest"),
                AtomicU64::new(0),
                AtomicU64::new(0),
            ];
            let positions = Positions::from(&positions);

            let mut ring = Ring::new(&words, positions).unwrap();
            for append in case["append"].as_array().unwrap() {
                for _ in 0..number::<u64>(&append["times"]) {
                    with_record(&append["record"], |record, time, connection| {
                        ring.append(record, time, connection)
                    });
                }
            }

            let result = &case["result"];
            let left: Vec<u8> = words
                .iter()
                .flat_map(|word| word.load(Ordering::Relaxed).to_ne_bytes())
                .collect();
            assert_eq!(left, memory_of(size, &result["ring"]), "{}", id(&case));
            for (name, position) in [
                ("written", positions.written),
                ("oldest", positions.oldest),
                ("skipped", positions.skipped),
            ] {
                let position = u64::from_le(position.load(Ordering::Relaxed));
                assert_eq!(
                    position,
                    number::<u64>(&result[name]),
                    "{}: {name}",
                    id(&case)
                );
            }
        }
    }

    /// The regions a recorder leaves behind, given what their cases say it was
    /// told: the new one, and the one with two sections.
    ///
    /// The others hold what this one doesn't write yet, such as a `link`, or what
    /// only goes wrong.
    #[test]
    fn a_recorder_leaves_the_regions_its_cases_hold() {
        let cases = cases("regions");
        for name in ["regions/new", "regions/two-sections"] {
            let case = cases.iter().find(|case| id(case) == name).unwrap();
            let sections = case["result"]["sections"].as_array().unwrap();
            let header = header(&case["result"]["header"]);
            let size: usize = number(&case["size"]);
            let layout = Layout {
                sections: sections.len() as u32,
                slots: sections[0]["slots"].as_array().unwrap().len() as u32,
                slot_size: 256,
                ring_size: 4096,
            };
            assert_eq!(layout.words(&header), Some(size / 8), "{name}");

            let memory: Rc<[AtomicU64]> = (0..size / 8).map(|_| AtomicU64::new(0)).collect();
            let region = Region::new(memory.clone(), &header, layout).unwrap();
            for (index, section) in (0..).zip(sections) {
                let time = Rc::new(Cell::new(0));
                let now = time.clone();
                let section_of = region.section(index).unwrap();
                let mut recorder = Recorder::new(section_of, move || now.get());

                let connections = section["slots"].as_array().unwrap().iter();
                let connections = connections.map(|slot| &slot["connection"]);
                let records = section["records"].as_array().unwrap().iter();
                for value in connections.filter(|value| !value.is_null()).chain(records) {
                    time.set(number(&value["time"]));
                    with_observation(value, |connection, observation| {
                        recorder.record(connection, observation, &mut Frames::default());
                    });
                }
            }

            let left: Vec<u8> = memory
                .iter()
                .flat_map(|word| word.load(Ordering::Relaxed).to_ne_bytes())
                .collect();
            assert_eq!(left, memory_of(size, &case["at"]), "{name}");
        }
    }
}
