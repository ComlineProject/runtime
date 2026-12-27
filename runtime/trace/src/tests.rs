//! The reader against the specification's cases: `records`, `headers`, `files`,
//! `reads` and `regions`, all the groups a reader answers for.

use std::fmt::Debug;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use comline_runtime::bounds::Measure;
use comline_runtime::contract::{OutcomeKind, Reason, RuntimeError, UnavailableCause};
use comline_runtime::observe::{Direction, Recovery};
use serde_json::{json, Map, Value};

use crate::*;

fn cases(group: &str) -> Vec<Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../conformance/spec/trace/cases")
        .join(group)
        .with_extension("json");
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut file: Value = serde_json::from_str(&text).unwrap();
    match file["cases"].take() {
        Value::Array(cases) if !cases.is_empty() => cases,
        _ => panic!("{group} has no cases"),
    }
}

fn text(value: &Value) -> &str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("{value} isn't text"))
}

fn number(value: &Value) -> u64 {
    let number = match value {
        Value::String(text) => text.parse().ok(),
        other => other.as_u64(),
    };
    number.unwrap_or_else(|| panic!("{value} isn't a number"))
}

fn bytes(value: &Value) -> Vec<u8> {
    let text = text(value);
    let digits = (0..text.len()).step_by(2);
    digits
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A variant's name as the cases write it: `TrailingBytes` is `trailing_bytes`.
fn name(variant: impl Debug) -> String {
    let mut name = String::new();
    for letter in format!("{variant:?}").chars() {
        if letter.is_uppercase() && !name.is_empty() {
            name.push('_');
        }
        name.extend(letter.to_lowercase());
    }
    name
}

fn version(version: Version, pre: &str) -> Value {
    let mut value = json!({
        "major": version.major,
        "minor": version.minor,
        "patch": version.patch,
    });
    if !pre.is_empty() {
        value["pre"] = pre.into();
    }
    value
}

fn error(error: Error) -> Value {
    let error = match error {
        Error::Known(error) => error,
        Error::Unknown(bytes) => return json!({ "code": "unknown", "bytes": hex(&bytes) }),
    };
    match error {
        RuntimeError::Transport { cause, op } => {
            json!({ "code": "transport", "cause": name(cause), "op": name(op) })
        }
        RuntimeError::Encode { cause } => json!({ "code": "encode", "cause": name(cause) }),
        RuntimeError::Decode { cause } => json!({ "code": "decode", "cause": name(cause) }),
        RuntimeError::Handshake { cause } => json!({ "code": "handshake", "cause": name(cause) }),
        RuntimeError::Remote { id } => json!({ "code": "remote", "id": id }),
        RuntimeError::BoundExceeded { measure } => {
            let measure: Measure = measure;
            json!({ "code": "bound_exceeded", "measure": name(measure) })
        }
        RuntimeError::Refused { reason, side } => {
            json!({ "code": "refused", "reason": name(reason), "side": name(side) })
        }
        RuntimeError::Unavailable { cause } => match cause {
            UnavailableCause::Refused(reason) => {
                json!({ "code": "unavailable", "cause": "refused", "reason": name(reason) })
            }
            cause => json!({ "code": "unavailable", "cause": name(cause) }),
        },
        plain => json!({ "code": name(plain) }),
    }
}

fn outcome(outcome: OutcomeKind) -> Value {
    match outcome {
        OutcomeKind::Err(id) => json!({ "kind": "err", "id": id }),
        other => json!({ "kind": name(other) }),
    }
}

fn recovery(recovery: Recovery) -> Value {
    match recovery {
        Recovery::ParamsRefused(cause) => {
            json!({ "recovery": "params_refused", "error": error(Error::Known(cause)) })
        }
        Recovery::HandlerFailed(cause) => {
            json!({ "recovery": "handler_failed", "error": error(Error::Known(cause)) })
        }
        Recovery::ReplyTooLarge { len } => json!({ "recovery": "reply_too_large", "len": len }),
        other => json!({ "recovery": name(other) }),
    }
}

fn agreed(agreed: Agreed<'_>) -> Value {
    let protocols = agreed.protocols().map(|protocol| {
        let mut value = json!({
            "number": protocol.number,
            "state": name(protocol.state),
        });
        if let Some(reason) = protocol.reason {
            let reason: Reason = reason;
            value["reason"] = name(reason).into();
        }
        value
    });
    json!({
        "peer_version": version(agreed.peer_version, agreed.peer_pre),
        "protocols": protocols.collect::<Vec<_>>(),
    })
}

fn link(link: Link<'_>) -> Value {
    let address = |address: Address| json!({ "ip": hex(&address.ip), "port": address.port });
    match link {
        Link::Address { local, peer } => {
            json!({ "by": "address", "local": address(local), "peer": address(peer) })
        }
        Link::Process { local, peer } => json!({ "by": "process", "local": local, "peer": peer }),
        Link::Shared(id) => json!({ "by": "shared", "id": hex(id) }),
    }
}

/// `record` as the cases write it, with the time it has in its bytes.
fn as_case(record: &Record<'_>) -> Value {
    let (kind, fields) = match record.kind {
        Kind::Clock { unix } => (
            "clock",
            json!({ "unix": unix.map(|unix| unix.to_string()) }),
        ),
        Kind::Opened(opened) => {
            let package = opened.package.map(|package| {
                json!({ "id": hex(&package.id), "version": version(package.version, package.pre) })
            });
            let fields = json!({
                "ir_hash": opened.ir_hash.to_string(),
                "package": package,
                "capabilities": opened.capabilities,
                "handshake": opened.handshake,
                "format": opened.format,
                "envelope": opened.envelope,
            });
            ("connection", fields)
        }
        Kind::Link(named) => ("link", link(named)),
        Kind::Lost { len } => ("lost", json!({ "len": len.to_string() })),
        Kind::HandshakeDone { agreed: came_to } => {
            ("handshake_done", json!({ "agreed": came_to.map(agreed) }))
        }
        Kind::HandshakeFailed { error: cause } => {
            ("handshake_failed", json!({ "error": error(cause) }))
        }
        Kind::Frame {
            direction,
            layer,
            len,
            bytes,
        } => {
            let direction = match direction {
                Direction::Sent => "sent",
                Direction::Received => "received",
            };
            let fields = json!({
                "direction": direction,
                "layer": layer,
                "len": len,
                "bytes": hex(bytes),
            });
            ("frame", fields)
        }
        Kind::TransportFailed {
            layer,
            error: cause,
            os_error,
        } => {
            let fields = json!({ "layer": layer, "error": error(cause), "os_error": os_error });
            ("transport_failed", fields)
        }
        Kind::Closed => ("closed", json!({})),
        Kind::Encoding => ("encoding", json!({})),
        Kind::CallSent {
            request_id,
            protocol,
            call,
            one_way,
            len,
        } => {
            let fields = json!({
                "request": request_id.to_string(),
                "protocol": protocol,
                "function": call,
                "one_way": one_way,
                "len": len,
            });
            ("call_sent", fields)
        }
        Kind::ReplyReceived {
            request_id,
            outcome: came_to,
        } => {
            let fields = json!({ "request": request_id.to_string(), "outcome": outcome(came_to) });
            ("reply_received", fields)
        }
        Kind::CallFailed {
            request_id,
            error: cause,
        } => {
            let request = request_id.map(|request_id| request_id.to_string());
            (
                "call_failed",
                json!({ "request": request, "error": error(cause) }),
            )
        }
        Kind::CallAbandoned { request_id } => (
            "call_abandoned",
            json!({ "request": request_id.to_string() }),
        ),
        Kind::RequestReceived {
            request_id,
            protocol,
            call,
        } => {
            let fields = json!({
                "request": request_id.to_string(),
                "protocol": protocol,
                "function": call,
            });
            ("request_received", fields)
        }
        Kind::Handled {
            request_id,
            outcome: came_to,
        } => {
            let fields = json!({ "request": request_id.to_string(), "outcome": outcome(came_to) });
            ("handled", fields)
        }
        Kind::Recovered {
            request_id,
            recovery: how,
        } => {
            let mut fields = recovery(how);
            fields["request"] = request_id.to_string().into();
            ("recovered", fields)
        }
        Kind::StaleReply => ("stale_reply", json!({})),
        Kind::FrameRefused { error: cause } => ("frame_refused", json!({ "error": error(cause) })),
        Kind::CutOff { error: cause } => ("cut_off", json!({ "error": error(cause) })),
        Kind::Ended => ("ended", json!({})),
        Kind::SocketRead { len } => ("socket_read", json!({ "len": len.to_string() })),
        Kind::SocketWritten { len } => ("socket_written", json!({ "len": len.to_string() })),
        Kind::HandlerStarted { request_id } => (
            "handler_started",
            json!({ "request": request_id.to_string() }),
        ),
        Kind::HandlerDone { request_id } => {
            ("handler_done", json!({ "request": request_id.to_string() }))
        }
        Kind::Unknown {
            number,
            detail,
            code,
            body,
        } => {
            let fields =
                json!({ "number": number, "detail": detail, "code": code, "body": hex(body) });
            ("unknown", fields)
        }
    };

    let mut value = json!({
        "kind": kind,
        "time": record.time.to_string(),
        "connection": record.connection.map(|connection| connection.0.to_string()),
    });
    if let (Value::Object(value), Value::Object(fields)) = (&mut value, fields) {
        value.extend(fields);
    }
    value
}

fn header(header: &Header<'_>) -> Value {
    json!({
        "region": header.region,
        "payloads": header.payloads,
        "process": header.process,
        "clock": name(header.clock),
        "clock_id": hex(&header.clock_id),
        "ticks_per_second": header.ticks_per_second.to_string(),
        "started": header.started.to_string(),
        "started_unix": header.started_unix.to_string(),
        "runtime": { "name": header.runtime, "version": header.runtime_version },
        "program": header.program,
    })
}

/// Records that follow one another, each with the time in its bytes.
fn all(mut bytes: &[u8]) -> Vec<Value> {
    let mut all = Vec::new();
    while let Some((record, rest)) = Record::read(bytes) {
        all.push(as_case(&record));
        bytes = rest;
    }
    all
}

#[test]
fn records_are_read_as_their_cases_say() {
    for case in cases("records") {
        let (id, bytes) = (text(&case["id"]), bytes(&case["bytes"]));
        let read = Record::read(&bytes);
        if case.get("expect").is_some_and(|expect| expect == "reject") {
            assert_eq!(read, None, "{id}");
            continue;
        }
        let (record, rest) = read.unwrap_or_else(|| panic!("{id} isn't read"));
        assert_eq!(as_case(&record), case["record"], "{id}");
        assert!(rest.is_empty(), "{id}");
    }
}

/// Cut anywhere, a record isn't one.
#[test]
fn part_of_a_record_is_none() {
    for case in cases("records") {
        let bytes = bytes(&case["bytes"]);
        for len in 0..bytes.len() {
            assert_eq!(Record::read(&bytes[..len]), None, "{}", case["id"]);
        }
    }
}

#[test]
fn headers_are_read_as_their_cases_say() {
    for case in cases("headers") {
        let (id, bytes) = (text(&case["id"]), bytes(&case["bytes"]));
        let read = Header::read(&bytes);
        if case.get("expect").is_some_and(|expect| expect == "reject") {
            assert_eq!(read, None, "{id}");
            continue;
        }
        let (read, rest) = read.unwrap_or_else(|| panic!("{id} isn't read"));
        assert_eq!(header(&read), case["header"], "{id}");
        assert!(rest.is_empty(), "{id}");
    }
}

#[test]
fn files_are_read_as_their_cases_say() {
    for case in cases("files") {
        let (id, bytes, result) = (text(&case["id"]), bytes(&case["bytes"]), &case["result"]);
        let (read, rest) = Header::read(&bytes).unwrap();
        assert_eq!(header(&read), result["header"], "{id}");
        assert_eq!(Value::Array(all(rest)), result["records"], "{id}");

        let mut records = Records::new(rest);
        let times = records.by_ref().map(|record| record.time.to_string());
        assert_eq!(json!(times.collect::<Vec<_>>()), result["times"], "{id}");
        assert_eq!(json!(!records.rest().is_empty()), result["cut"], "{id}");
    }
}

/// `size` bytes of memory, zero but for `patches`.
fn memory(size: usize, patches: &Value) -> Vec<u8> {
    let mut memory = vec![0; size];
    for patch in patches.as_array().unwrap() {
        let (at, bytes) = (number(&patch["offset"]) as usize, bytes(&patch["bytes"]));
        memory[at..at + bytes.len()].copy_from_slice(&bytes);
    }
    memory
}

fn words(bytes: &[u8]) -> Vec<AtomicU64> {
    let words = bytes.chunks_exact(8);
    words
        .map(|word| AtomicU64::new(u64::from_ne_bytes(word.try_into().unwrap())))
        .collect()
}

/// A region of one section around a case's ring, whose positions are what the case
/// says a reader loads. Once the ring's copied, `oldest` is another.
struct Overtaken {
    words: Vec<AtomicU64>,
    ring: usize,
    oldest: u64,
}

impl Source for Overtaken {
    fn words(&self) -> usize {
        self.words.len()
    }

    fn load(&self, at: usize, order: Ordering) -> u64 {
        if at >= self.ring {
            self.words[self.ring - 23].store(self.oldest.to_le(), Ordering::Relaxed);
        }
        self.words[at].load(order)
    }
}

#[test]
fn rings_are_read_as_their_cases_say() {
    for case in cases("reads") {
        let (id, result) = (text(&case["id"]), &case["result"]);
        let ring = memory(number(&case["size"]) as usize, &case["ring"]);
        let (from, written, oldest) = (
            number(&case["from"]),
            number(&case["written"]),
            number(&case["oldest"]),
        );

        // The header of any region, without slots.
        let mut region = bytes(&cases("regions")[0]["at"][0]["bytes"]);
        region.truncate(96);
        region.extend([1u32, 0, 256, 12].map(u32::to_le_bytes).concat());
        region.extend(
            [192 + ring.len() as u64, ring.len() as u64]
                .map(u64::to_le_bytes)
                .concat(),
        );
        assert_eq!(region.len(), 128);
        region.extend([written, from].map(u64::to_le_bytes).concat());
        region.resize(128 + 192, 0);
        region.extend(&ring);

        for overtaken_early in [false, true] {
            let words = words(&region);
            if overtaken_early {
                words[17].store(oldest.to_le(), Ordering::Relaxed);
            }
            let source = Overtaken {
                words,
                ring: 40,
                oldest,
            };
            let region = Region::new(source).unwrap();
            let section = region.sections().next().unwrap();
            let mut follower = section.follow_from(from);
            let batch = follower.read(&region);

            let gave_up = result.get("gave_up").is_some_and(|gave_up| gave_up == true);
            assert_eq!(batch.gave_up, gave_up, "{id}");
            assert_eq!(batch.lost, number(&result["lost"]), "{id}");
            let records: Vec<_> = batch.records().map(|record| as_case(&record)).collect();
            assert_eq!(Value::Array(records), result["records"], "{id}");
            if let Some(next) = result.get("next") {
                assert_eq!(follower.position(), number(next), "{id}");
            }
        }
    }
}

fn totals(totals: Totals) -> Value {
    json!({
        "handshakes_failed": totals.handshakes_failed.to_string(),
        "frames_sent": totals.frames_sent.to_string(),
        "frames_received": totals.frames_received.to_string(),
        "bytes_sent": totals.bytes_sent.to_string(),
        "bytes_received": totals.bytes_received.to_string(),
        "calls": totals.calls.to_string(),
        "replies": totals.replies.to_string(),
        "calls_failed": totals.calls_failed.to_string(),
        "requests": totals.requests.to_string(),
        "recovered": totals.recovered.to_string(),
        "refused": totals.refused.to_string(),
        "transport_failures": totals.transport_failures.to_string(),
    })
}

fn slot(slot: &Slot) -> Value {
    let mut value = Map::new();
    let state = match slot {
        Slot::Unused => "unused",
        Slot::BeingWritten => "being_written",
        Slot::Used { closed_at, .. } => {
            for record in slot.records() {
                let record = as_case(&record);
                value.insert(text(&record["kind"]).into(), record);
            }
            match closed_at {
                Some(at) => {
                    value.insert("closed_at".into(), at.to_string().into());
                    "closed"
                }
                None => "open",
            }
        }
    };
    value.insert("state".into(), state.into());
    value.into()
}

#[test]
fn regions_are_read_as_their_cases_say() {
    for case in cases("regions") {
        let (id, result) = (text(&case["id"]), &case["result"]);
        let words = words(&memory(number(&case["size"]) as usize, &case["at"]));
        let region = Region::new(&words[..]);
        if result["ready"] == false {
            assert_eq!(region.unwrap_err(), NotReadable::NotReady, "{id}");
            continue;
        }

        let region = region.unwrap();
        assert_eq!(header(&region.header()), result["header"], "{id}");
        let sections = region.sections().map(|section| {
            let counted = section.totals();
            let slots: Vec<_> = section.slots().map(|used| slot(&used)).collect();
            let mut follower = section.follow();
            let batch = follower.read(&region);
            assert_eq!((batch.lost, batch.gave_up), (0, false), "{id}");
            let records: Vec<_> = batch.records().map(|record| as_case(&record)).collect();
            json!({
                "written": section.written().to_string(),
                "oldest": section.oldest().to_string(),
                "undescribed": counted.undescribed.to_string(),
                "skipped": counted.skipped.to_string(),
                "counters": totals(counted),
                "slots": slots,
                "records": records,
            })
        });
        assert_eq!(
            json!(sections.collect::<Vec<_>>()),
            result["sections"],
            "{id}"
        );
    }
}

/// Whatever a region's memory holds, reading it ends, and stays inside.
#[test]
fn a_region_that_lies_is_survived() {
    // A small generator of its own: the same numbers each time.
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut random = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };

    let mut read = 0;
    for case in cases("regions") {
        let whole = memory(number(&case["size"]) as usize, &case["at"]);
        for _ in 0..3000 {
            let words = words(&whole);
            for _ in 0..1 + random() % 4 {
                // Mostly where the numbers are, before the ring.
                let within = if random() % 4 == 0 { words.len() } else { 80 };
                let at = 1 + random() as usize % (within - 1);
                let value = match random() % 4 {
                    0 => random(),
                    1 => u64::MAX - random() % 64,
                    2 => random() % 9000,
                    _ => words[at].load(Ordering::Relaxed) ^ 1 << (random() % 64),
                };
                words[at].store(value, Ordering::Relaxed);
            }

            let Ok(region) = Region::new(&words[..]) else {
                continue;
            };
            read += 1;
            region.totals();
            for section in region.sections().take(8) {
                section.slots().take(64).for_each(|slot| {
                    slot.records().count();
                });
                let mut follower = section.follow();
                for _ in 0..3 {
                    follower.read(&region).records().count();
                }
            }
        }
    }
    assert!(read > 1000, "{read} could be opened");
}

#[test]
fn a_time_is_counted_from_the_start() {
    let cases = cases("headers");
    let bytes = bytes(&cases[0]["bytes"]);
    let mut header = Header::read(&bytes).unwrap().0;
    header.started = 5000;
    header.ticks_per_second = 4_000_000_000;
    assert_eq!(header.since_start(9000), Some(1000));
    assert_eq!(header.since_start(1000), Some(-1000));
    header.ticks_per_second = 0;
    assert_eq!(header.since_start(9000), None);
}
