//! A [`Recorder`] on real connections: what it keeps, counts, cuts and hands
//! over, and what it says about each connection.
#![cfg(all(feature = "std", target_has_atomic = "64"))]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use comline_runtime::contract::{ConnectionId, OutcomeKind, RuntimeError};
use comline_runtime::handshake::Facts;
use comline_runtime::observe::{Counter, Direction, Observation, Observer, Recovery};
use comline_runtime::trace::{
    Clock, Header, Layout, Recorder, Recorders, Recording, Region, Section, Trace,
};

type Memory = Arc<[AtomicU64]>;

const HEADER: Header<'static> = Header {
    region: false,
    payloads: false,
    process: 1,
    clock: Clock::Simulated,
    clock_id: [0; 16],
    ticks_per_second: 0,
    started: 0,
    started_unix: 0,
    runtime: "test",
    runtime_version: "0",
    program: None,
};

const SMALL: Layout = Layout {
    sections: 1,
    slots: 2,
    slot_size: 256,
    ring_size: 4096,
};

const CONNECTION: u8 = 0x02;
const CLOCK: u8 = 0x01;
const FRAME: u8 = 0x12;
const CALL_SENT: u8 = 0x16;
const REPLY: u8 = 0x17;
const CALL_FAILED: u8 = 0x18;
const ENDED: u8 = 0x20;

/// Memory that already held something.
fn region(layout: Layout) -> (Memory, Region<Memory>) {
    let words = layout.words(&HEADER).unwrap();
    let memory: Memory = (0..words).map(|_| AtomicU64::new(!7)).collect();
    let region = Region::new(memory.clone(), &HEADER, layout).unwrap();
    (memory, region)
}

fn section(layout: Layout) -> Section<Memory> {
    region(layout).1.section(0).unwrap()
}

/// A clock that counts its readings.
fn ticks() -> impl Fn() -> u64 {
    let time = Cell::new(0);
    move || {
        time.set(time.get() + 1);
        time.get()
    }
}

fn bytes(trace: &Trace<'_>) -> Vec<u8> {
    let mut out = Vec::new();
    trace.write(&mut out);
    assert_eq!(out.len(), trace.encoded_len());
    out
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

/// A file's records, each with its kind and connection.
fn records(file: &[u8]) -> Vec<(u8, u64, Vec<u8>)> {
    assert_eq!(&file[..8], b"COTRACE\x01");
    let mut at = u32_at(file, 8) as usize;
    let mut records = Vec::new();
    while at < file.len() {
        let len = u32_at(file, at) as usize;
        let record = file[at..at + len].to_vec();
        records.push((record[4], u64_at(&record, 16), record));
        at += len;
    }
    records
}

fn kinds(trace: &Trace<'_>) -> Vec<(u8, u64)> {
    let records = records(&bytes(trace)).into_iter();
    records.map(|(kind, id, _)| (kind, id)).collect()
}

const NONE: u64 = u64::MAX;

fn open(observer: &mut impl Observer, connection: u64) {
    let started = Observation::HandshakeStarted {
        name: "comline.handshake@2",
        local: &Facts::new(7, "comline.packed@1", "comline.call@2"),
        package: None,
    };
    observer.observe(ConnectionId(connection), &started);
}

fn sent(request_id: u64) -> Observation<'static> {
    Observation::CallSent {
        request_id,
        protocol: Some(0),
        call: 1,
        one_way: false,
        len: 9,
    }
}

fn replied(request_id: u64, outcome: OutcomeKind) -> Observation<'static> {
    Observation::ReplyReceived {
        request_id,
        outcome,
    }
}

fn frame(bytes: Option<&[u8]>, len: usize) -> Observation<'_> {
    Observation::Frame {
        direction: Direction::Sent,
        len,
        bytes,
    }
}

/// A call as a caller's driver observes it.
fn call(observer: &mut impl Observer, connection: u64, request_id: u64) {
    let connection = ConnectionId(connection);
    for observation in [
        Observation::Encoding,
        sent(request_id),
        frame(None, 9),
        replied(request_id, OutcomeKind::Ok),
    ] {
        observer.observe(connection, &observation);
    }
}

#[test]
fn calls_are_kept_and_the_rest_only_when_asked() {
    let mut calls = Recorder::new(section(SMALL), ticks());
    call(&mut Recording::new(&mut calls), 3, 0);
    assert_eq!(
        kinds(&calls.trace()),
        [(CALL_SENT, 3), (REPLY, 3), (ENDED, 3), (CLOCK, NONE)]
    );

    let mut all = Recorder::new(section(SMALL), ticks()).everything();
    call(&mut Recording::new(&mut all), 3, 0);
    assert_eq!(kinds(&all.trace()).len(), 6);
}

/// The clock costs more than the record, so it isn't read for what isn't kept.
#[test]
fn the_clock_is_read_once_for_each_record_kept() {
    let reads = Cell::new(0);
    let mut recorder = Recorder::new(section(SMALL), || {
        reads.set(reads.get() + 1);
        0
    });
    call(&mut Recording::new(&mut recorder), 0, 0);
    assert_eq!(reads.get(), 3, "call, reply, and the connection's end");
}

/// The totals in the region are [`Counter`]'s, whatever is kept.
#[test]
fn everything_is_counted() {
    let error = RuntimeError::Timeout;
    let recovery = Recovery::HandlerPanicked;
    let observations = [
        Observation::HandshakeFailed { error },
        frame(None, 100),
        Observation::Frame {
            direction: Direction::Received,
            len: 30,
            bytes: None,
        },
        sent(0),
        replied(0, OutcomeKind::Ok),
        Observation::CallFailed {
            request_id: None,
            error,
        },
        Observation::CallAbandoned { request_id: 1 },
        Observation::RequestReceived {
            request_id: 0,
            protocol: None,
            call: None,
        },
        Observation::Handled {
            request_id: 0,
            outcome: OutcomeKind::None,
        },
        Observation::Recovered {
            request_id: 0,
            recovery,
        },
        Observation::StaleReply,
        Observation::FrameRefused { error },
        Observation::CutOff { error },
        Observation::TransportFailed {
            error,
            os_error: None,
        },
        Observation::Closed,
        Observation::Encoding,
    ];

    let mut counter = Counter::default();
    let repeat = |observer: &mut dyn FnMut(&Observation<'_>)| {
        for (times, observation) in (1..).zip(&observations) {
            for _ in 0..times {
                observer(observation);
            }
        }
    };
    repeat(&mut |observation| counter.observe(ConnectionId(0), observation));

    let expected = [
        counter.handshakes_failed,
        counter.frames_sent,
        counter.frames_received,
        counter.bytes_sent,
        counter.bytes_received,
        counter.calls,
        counter.replies,
        counter.calls_failed,
        counter.requests,
        counter.recovered,
        counter.refused,
        counter.transport_failures,
    ];
    assert!(expected.iter().all(|&total| total > 0));

    let (memory, own) = region(SMALL);
    let mut recording = Recording::new(Recorder::new(own.section(0).unwrap(), ticks()));
    repeat(&mut |observation| recording.observe(ConnectionId(0), observation));
    assert_eq!(totals(&memory), expected);

    // A shared one is told of the last frames once the connection ends.
    let (memory, shared) = region(SMALL);
    let recorders = Recorders::new(&shared, |section| Recorder::new(section, ticks())).unwrap();
    let mut recording = recorders.recording();
    repeat(&mut |observation| recording.observe(ConnectionId(0), observation));
    recording.observe(ConnectionId(0), &frame(None, 5));
    drop(recording);
    let mut expected = expected;
    expected[1] += 1;
    expected[3] += 5;
    assert_eq!(totals(&memory), expected);
}

/// The totals of a region's first section.
fn totals(memory: &Memory) -> Vec<u64> {
    let first = (HEADER.encoded_len() / 8 + 4).next_multiple_of(8) + 8;
    let totals = memory[first..first + 12].iter();
    totals
        .map(|total| u64::from_le(total.load(Ordering::Relaxed)))
        .collect()
}

/// Each connection goes to the recorder that the fewest have.
#[test]
fn connections_are_spread_over_the_recorders() {
    let layout = Layout {
        sections: 3,
        ..SMALL
    };
    let region = region(layout).1;
    let recorders = Recorders::new(&region, |section| Recorder::new(section, || 0)).unwrap();
    let spread = || -> Vec<Vec<u64>> {
        let mut spread = Vec::new();
        recorders.traces(|trace| {
            let sent = kinds(trace)
                .into_iter()
                .filter(|(kind, _)| *kind == CALL_SENT);
            spread.push(sent.map(|(_, id)| id).collect());
        });
        spread
    };

    let mut open: Vec<_> = (0..5)
        .map(|connection| {
            let mut recording = recorders.recording();
            call(&mut recording, connection, 0);
            recording
        })
        .collect();
    assert_eq!(spread(), [vec![0, 3], vec![1, 4], vec![2]]);

    drop(open.remove(1));
    drop(open.remove(3));
    call(&mut recorders.recording(), 5, 0);
    assert_eq!(spread(), [vec![0, 3], vec![1, 4, 5], vec![2]]);
}

/// Threads that share recorders lose nothing of one another's.
#[test]
fn threads_share_recorders() {
    let layout = Layout {
        sections: 2,
        ring_size: 1 << 20,
        ..SMALL
    };
    let (memory, region) = region(layout);
    let recorders = Recorders::new(&region, |section| Recorder::new(section, || 0)).unwrap();
    // All four at once, so that they're spread two and two.
    let recordings: Vec<_> = (0..4).map(|_| recorders.recording()).collect();
    std::thread::scope(|scope| {
        for (connection, mut recording) in (0..).zip(recordings) {
            scope.spawn(move || {
                for request_id in 0..1000 {
                    call(&mut recording, connection, request_id);
                }
            });
        }
    });

    let mut calls = 0;
    recorders.traces(|trace| {
        let trace = kinds(trace);
        calls += trace.iter().filter(|(kind, _)| *kind == CALL_SENT).count();
        assert_eq!(trace.iter().filter(|(kind, _)| *kind == ENDED).count(), 2);
    });
    assert_eq!(calls, 4000);
    assert_eq!(totals(&memory)[1], 2000, "the first section's frames");
}

/// What a connection speaks is still there once the ring has gone round, and so
/// is its slot until the last of its records has left.
#[test]
fn an_open_connection_stays_described() {
    let recorder = Arc::new(Mutex::new(Recorder::new(section(SMALL), || 0)));
    let trace = || kinds(&recorder.lock().unwrap().trace());
    let described = || -> Vec<u64> {
        let trace = trace();
        let trace = trace.iter().filter(|(kind, _)| *kind == CONNECTION);
        trace.map(|(_, id)| *id).collect()
    };

    let mut long = Recording::new(recorder.clone());
    open(&mut long, 1);
    let mut short = Recording::new(recorder.clone());
    open(&mut short, 2);
    call(&mut short, 2, 0);
    drop(short);
    assert!(trace().contains(&(ENDED, 2)));

    // Both slots are taken, 2's by the records it left, so 3 is only in the ring.
    let mut third = Recording::new(recorder.clone());
    open(&mut third, 3);
    assert_eq!(described(), [1, 2, 3]);

    for request_id in 0..1000 {
        call(&mut long, 1, request_id);
    }
    assert_eq!(described(), [1, 2], "3's was overwritten");
    assert!(!trace().contains(&(ENDED, 2)));

    let mut fourth = Recording::new(recorder.clone());
    open(&mut fourth, 4);
    assert_eq!(described(), [1, 4], "in 2's place");
}

/// Connections that share a recorder each say when they end.
#[test]
fn each_connection_ends_once() {
    let recorder = Arc::new(Mutex::new(Recorder::new(section(SMALL), ticks())));
    let ended = || -> Vec<u64> {
        let trace = kinds(&recorder.lock().unwrap().trace());
        let trace = trace.iter().filter(|(kind, _)| *kind == ENDED);
        trace.map(|(_, id)| *id).collect()
    };

    let mut first = Recording::new(recorder.clone());
    let mut second = Recording::new(recorder.clone());
    call(&mut first, 1, 0);
    call(&mut second, 2, 0);
    call(&mut first, 1, 1);
    assert!(ended().is_empty());
    drop(first);
    assert_eq!(ended(), [1]);

    // As a `Server`'s, which goes on to its next connection.
    call(&mut second, 3, 0);
    assert_eq!(ended(), [1, 2]);
    drop(second);
    assert_eq!(ended(), [1, 2, 3]);

    drop(Recording::new(recorder.clone()));
    assert_eq!(ended(), [1, 2, 3], "one that never saw a connection");
}

#[test]
fn a_long_frame_is_cut() {
    let long = [5; 3000];
    let mut recorder = Recorder::new(section(SMALL), ticks())
        .payloads()
        .payload_limit(100);
    let mut recording = Recording::new(&mut recorder);
    recording.observe(ConnectionId(0), &frame(Some(&long), long.len()));
    recording.observe(ConnectionId(0), &frame(Some(&long[..100]), 100));
    drop(recording);

    let file = bytes(&recorder.trace());
    assert_eq!(u32_at(&file, 12), 0b10, "a file, which may hold payloads");
    let records = records(&file);
    let frames: Vec<_> = records.iter().filter(|record| record.0 == FRAME).collect();
    assert_eq!(frames.len(), 2);
    for ((_, _, frame), len) in frames.into_iter().zip([3000, 100]) {
        assert_eq!((u32_at(frame, 24), u32_at(frame, 28)), (len, 100));
        assert_eq!(frame[32..132], long[..100]);
    }
}

/// By default a frame can't take more than a quarter of the ring.
#[test]
fn a_long_frame_leaves_what_came_before_it() {
    let long = vec![5; 100_000];
    let mut recorder = Recorder::new(section(SMALL), ticks()).payloads();
    let mut recording = Recording::new(&mut recorder);
    call(&mut recording, 0, 0);
    recording.observe(ConnectionId(0), &frame(Some(&long), long.len()));
    drop(recording);
    assert!(kinds(&recorder.trace()).contains(&(CALL_SENT, 0)));
}

#[test]
fn a_sink_is_handed_what_led_to_a_failure() {
    let files = Rc::new(RefCell::new(Vec::new()));
    let sink = files.clone();
    let recorder = Recorder::new(section(SMALL), ticks())
        .sink(move |trace: &Trace<'_>| sink.borrow_mut().push(bytes(trace)));
    let mut recording = Recording::new(recorder);

    open(&mut recording, 0);
    call(&mut recording, 0, 0);
    assert!(files.borrow().is_empty());

    let failed = Observation::CallFailed {
        request_id: Some(1),
        error: RuntimeError::Timeout,
    };
    recording.observe(ConnectionId(0), &sent(1));
    recording.observe(ConnectionId(0), &failed);
    let kinds: Vec<u8> = records(&files.borrow()[0]).iter().map(|r| r.0).collect();
    assert_eq!(
        kinds,
        [CONNECTION, CALL_SENT, REPLY, CALL_SENT, CALL_FAILED, CLOCK]
    );

    recording.observe(ConnectionId(0), &replied(2, OutcomeKind::Err(1)));
    assert_eq!(files.borrow().len(), 1, "an error the schema declares");
    recording.observe(ConnectionId(0), &replied(3, OutcomeKind::Fault));
    assert_eq!(files.borrow().len(), 2);
}

/// `None` observes nothing, and the choice is made while running.
#[test]
fn an_observer_can_be_left_out() {
    for on in [true, false] {
        let mut recorder = Recorder::new(section(SMALL), ticks());
        let mut observer = on.then(|| Recording::new(&mut recorder));
        call(&mut observer, 0, 0);
        drop(observer);
        assert_eq!(kinds(&recorder.trace()).len(), if on { 4 } else { 1 });
    }
}

#[test]
fn a_region_needs_a_layout_and_memory_that_fit() {
    let words = |layout: Layout| layout.words(&HEADER);
    let default = Layout::default();
    assert!(words(default).is_some());
    for (why, layout) in [
        (
            "no section",
            Layout {
                sections: 0,
                ..default
            },
        ),
        (
            "part of a word",
            Layout {
                slot_size: 252,
                ..default
            },
        ),
        (
            "no room in a slot",
            Layout {
                slot_size: 16,
                ..default
            },
        ),
        (
            "a small ring",
            Layout {
                ring_size: 2048,
                ..default
            },
        ),
        (
            "not a power of two",
            Layout {
                ring_size: 5000,
                ..default
            },
        ),
        (
            "over the target's memory",
            Layout {
                ring_size: 1 << 63,
                sections: 64,
                ..default
            },
        ),
    ] {
        assert_eq!(words(layout), None, "{why}");
    }
    assert!(words(Layout {
        slots: 0,
        ..default
    })
    .is_some());

    let short: Memory = (1..words(SMALL).unwrap())
        .map(|_| AtomicU64::new(0))
        .collect();
    assert!(Region::new(short, &HEADER, SMALL).is_none());
    assert!(region(SMALL).1.section(1).is_none());
}
