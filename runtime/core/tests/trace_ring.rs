//! A trace's ring read while another thread writes it: every record that's read
//! is whole, and every byte is either read or known to be lost.
#![cfg(all(feature = "std", target_has_atomic = "64"))]

use std::sync::atomic::{fence, AtomicBool, AtomicU64, Ordering};
use std::thread;

use comline_runtime::contract::ConnectionId;
use comline_runtime::observe::{Direction, Observation};
use comline_runtime::trace::{Positions, Record, Ring};

const WORDS: usize = 512;
const RECORDS: u64 = 200_000;

/// The `n`th record: a frame with a payload of a length and a byte that say
/// which one it is.
fn payload(n: u64) -> Vec<u8> {
    vec![n as u8; (n * 7 % 300) as usize]
}

/// What reading a record gives: its time, its connection and its payload.
fn check(record: &[u64]) {
    let bytes: Vec<u8> = record.iter().flat_map(|word| word.to_le_bytes()).collect();
    let n = record[1];
    assert_eq!(bytes[4], 0x12, "a frame");
    assert_eq!(record[2], n * 3, "record {n}'s connection");

    let expected = payload(n);
    let kept = (record[3] >> 32) as usize;
    assert_eq!(kept, expected.len(), "record {n}'s length");
    assert_eq!(&bytes[32..32 + kept], expected, "record {n}'s payload");
}

/// Follows the ring as the format says, until the writer is done. Returns the
/// bytes read, those lost, and the position it started from.
fn follow(words: &[AtomicU64], positions: &Positions, done: &AtomicBool) -> (u64, u64, u64) {
    let load = |position: &AtomicU64, order| u64::from_le(position.load(order));
    let first = load(&positions.oldest, Ordering::Relaxed);
    let (mut at, mut read, mut lost) = (first, 0, 0);

    loop {
        // Before `written`, so that the last pass sees everything.
        let last = done.load(Ordering::Acquire);
        let written = load(&positions.written, Ordering::Acquire);
        let mut copy: Vec<u64> = (at / 8..written / 8)
            .map(|word| load(&words[word as usize % WORDS], Ordering::Relaxed))
            .collect();
        fence(Ordering::Acquire);
        let oldest = load(&positions.oldest, Ordering::Relaxed);

        if oldest > at {
            let passed = ((oldest - at) / 8) as usize;
            copy.drain(..passed.min(copy.len()));
            lost += oldest - at;
            at = oldest;
        }

        let mut rest = &copy[..];
        while let Some(&head) = rest.first() {
            let len = head as u32 as usize;
            assert!(
                len >= 24 && len % 8 == 0 && len / 8 <= rest.len(),
                "length {len}"
            );
            let (record, after) = rest.split_at(len / 8);
            check(record);
            read += len as u64;
            at += len as u64;
            rest = after;
        }
        if last {
            return (read, lost, first);
        }
    }
}

#[test]
fn a_ring_is_read_whole_while_it_s_written() {
    let words: Vec<AtomicU64> = (0..WORDS).map(|_| AtomicU64::new(0)).collect();
    let positions = Positions::default();
    let done = AtomicBool::new(false);

    let (read, lost, first) = thread::scope(|scope| {
        let reader = scope.spawn(|| follow(&words, &positions, &done));
        let mut ring = Ring::new(&words, &positions).unwrap();
        for n in 0..RECORDS {
            let bytes = payload(n);
            let frame = Observation::Frame {
                direction: Direction::Sent,
                len: bytes.len(),
                bytes: Some(&bytes),
            };
            assert!(ring.append(&Record::Observed(&frame), n, Some(ConnectionId(n * 3))));

            // Slow enough at times that the reader isn't always behind.
            if n % 64 == 0 {
                thread::yield_now();
            }
        }
        done.store(true, Ordering::Release);
        reader.join().unwrap()
    });

    let written = u64::from_le(positions.written.load(Ordering::Relaxed));
    assert_eq!(first + read + lost, written, "every byte is accounted for");
    assert!(read > 0);
}

/// Memory that can't be a ring's is refused.
#[test]
fn a_ring_needs_memory_and_positions_that_fit() {
    let words =
        |count: usize| -> Vec<AtomicU64> { (0..count).map(|_| AtomicU64::new(0)).collect() };
    let at = |oldest: u64, written: u64| Positions {
        written: AtomicU64::new(written.to_le()),
        oldest: AtomicU64::new(oldest.to_le()),
        ..Positions::default()
    };

    assert!(Ring::new(&words(512), &at(0, 0)).is_some());
    assert!(Ring::new(&words(1024), &at(8192, 16384)).is_some());

    assert!(Ring::new(&words(0), &at(0, 0)).is_none(), "no memory");
    assert!(Ring::new(&words(256), &at(0, 0)).is_none(), "too little");
    assert!(
        Ring::new(&words(768), &at(0, 0)).is_none(),
        "not a power of two"
    );
    assert!(Ring::new(&words(512), &at(64, 0)).is_none(), "backwards");
    assert!(
        Ring::new(&words(512), &at(0, 4104)).is_none(),
        "more than it holds"
    );
    assert!(
        Ring::new(&words(512), &at(0, 4)).is_none(),
        "not whole words"
    );
}
