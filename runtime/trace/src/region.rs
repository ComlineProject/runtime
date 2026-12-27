use std::fmt;
use std::sync::atomic::{fence, AtomicU64, Ordering};

use crate::header::{encoded_len, Header, MAGIC};
use crate::record::{Record, Records};

/// Parts of a region start at a multiple of this many bytes.
const ALIGNED: u64 = 64;

/// The layout's length, after the header.
const LAYOUT: usize = 32;

/// A section's positions, which it starts with, and where its counters are.
const WRITTEN: u64 = 0;
const OLDEST: u64 = 8;
const UNDESCRIBED: u64 = 16;
const SKIPPED: u64 = 24;
const COUNTERS: u64 = 64;

/// What a slot starts with: its version, and when its connection closed.
const SLOT_HEAD: u64 = 16;

/// A slot's "closed at" while its connection is open.
const OPEN: u64 = u64::MAX;

/// How often a slot that's being written is read again.
const TRIES: usize = 100;

/// Memory that someone else may be writing to: words that are only ever read, each
/// in one step.
pub trait Source {
    /// How many there are.
    fn words(&self) -> usize;

    /// The word at `at`, which is less than [`words`](Self::words), as it lies in
    /// memory.
    fn load(&self, at: usize, order: Ordering) -> u64;
}

impl Source for [AtomicU64] {
    fn words(&self) -> usize {
        self.len()
    }

    fn load(&self, at: usize, order: Ordering) -> u64 {
        self[at].load(order)
    }
}

impl<S: Source + ?Sized> Source for &S {
    fn words(&self) -> usize {
        (**self).words()
    }

    fn load(&self, at: usize, order: Ordering) -> u64 {
        (**self).load(at, order)
    }
}

/// Why memory can't be read as a region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotReadable {
    /// Its first bytes aren't a trace's of this version. If it's still being made,
    /// they will be.
    NotReady,

    /// The rest can't be a region's.
    Malformed,
}

impl fmt::Display for NotReadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotReady => "it isn't a trace of this version, or not yet",
            Self::Malformed => "its layout can't be a trace's",
        })
    }
}

impl std::error::Error for NotReadable {}

/// The memory a process records to, read while it does. The process never waits for
/// that.
#[derive(Debug)]
pub struct Region<S> {
    source: S,
    header: Vec<u8>,

    // In bytes, checked to fit in the memory.
    first: u64,
    section_size: u64,
    sections: usize,
    counters: u64,
    slots: u64,
    slot_size: u64,
    slots_at: u64,
    ring_at: u64,
    ring_size: u64,
}

impl<S: Source> Region<S> {
    pub fn new(source: S) -> Result<Self, NotReadable> {
        // The magic is written last, so everything else is there once it is.
        if source.words() < 2 || word(&source, 0, Ordering::Acquire).to_le_bytes() != MAGIC {
            return Err(NotReadable::NotReady);
        }
        Self::laid_out(source).ok_or(NotReadable::Malformed)
    }

    fn laid_out(source: S) -> Option<Self> {
        let size = source.words() as u64 * 8;
        let mut start = Vec::new();
        copy(&source, 0, 16, &mut start);
        let header_len = encoded_len(&start)?;
        if (header_len + LAYOUT) as u64 > size {
            return None;
        }
        start.clear();
        copy(&source, 0, header_len as u64, &mut start);
        if !Header::read(&start)?.0.region {
            return None;
        }

        let at = |offset: u64| word(&source, header_len as u64 + offset, Ordering::Relaxed);
        let halves = |word: u64| (u64::from(word as u32), word >> 32);
        let (sections, slots) = halves(at(0));
        let (slot_size, counters) = halves(at(8));
        let (section_size, ring_size) = (at(16), at(24));

        let aligned = |at: u64| at.checked_next_multiple_of(ALIGNED);
        let first = aligned((header_len + LAYOUT) as u64)?;
        let slots_at = aligned(COUNTERS + counters * 8)?;
        let ring_at = aligned(slots.checked_mul(slot_size)?.checked_add(slots_at)?)?;
        let end = section_size.checked_mul(sections)?.checked_add(first)?;
        let fits = ring_at.checked_add(ring_size)? <= section_size && end <= size;
        let whole = slot_size % 8 == 0 && section_size % ALIGNED == 0;
        let ring = ring_size.is_power_of_two() && ring_size >= 4096;
        if !fits || !whole || !ring || (slots > 0 && slot_size < SLOT_HEAD) {
            return None;
        }

        Some(Self {
            header: start,
            first,
            section_size,
            sections: usize::try_from(sections).ok()?,
            counters,
            slots,
            slot_size,
            slots_at,
            ring_at,
            ring_size,
            source,
        })
    }

    /// What it says about itself. A recorder that begins to keep payloads later says
    /// so only in the memory.
    pub fn header(&self) -> Header<'_> {
        let header = Header::read(&self.header);
        header.expect("it was read when the region was opened").0
    }

    pub fn source(&self) -> &S {
        &self.source
    }

    pub fn sections(&self) -> impl Iterator<Item = Section<'_, S>> {
        (0..self.sections).map(|index| self.section(index))
    }

    /// Everything counted in it since it was made.
    pub fn totals(&self) -> Totals {
        let sections = self.sections().map(|section| section.totals());
        sections.fold(Totals::default(), Totals::plus)
    }

    /// Followers for every section, from the oldest records still there. Each
    /// section has its own, so their records are in order only within one.
    pub fn follow(&self) -> Vec<Follower> {
        self.sections().map(|section| section.follow()).collect()
    }

    fn section(&self, index: usize) -> Section<'_, S> {
        Section {
            region: self,
            index,
            at: self.first + self.section_size * index as u64,
        }
    }
}

/// The word `at` bytes from the start.
fn word<S: Source>(source: &S, at: u64, order: Ordering) -> u64 {
    u64::from_le(source.load((at / 8) as usize, order))
}

/// Append the `len` bytes from `at`.
fn copy<S: Source>(source: &S, at: u64, len: u64, out: &mut Vec<u8>) {
    out.reserve(len as usize);
    for at in (at..at + len).step_by(8) {
        let word = source.load((at / 8) as usize, Ordering::Relaxed);
        out.extend_from_slice(&word.to_ne_bytes());
    }
}

/// What was counted, whatever records were kept. The numbers are
/// [`Counter`](comline_runtime::observe::Counter)'s.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub handshakes_failed: u64,
    pub frames_sent: u64,
    pub frames_received: u64,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub calls: u64,
    pub replies: u64,
    pub calls_failed: u64,
    pub requests: u64,
    pub recovered: u64,
    pub refused: u64,
    pub transport_failures: u64,

    /// Connections there was no room to describe.
    pub undescribed: u64,

    /// Records too long to be kept.
    pub skipped: u64,
}

impl Totals {
    fn plus(self, other: Self) -> Self {
        // Wrapping, as they do: what's in the memory isn't to be trusted.
        let sum = u64::wrapping_add;
        Self {
            handshakes_failed: sum(self.handshakes_failed, other.handshakes_failed),
            frames_sent: sum(self.frames_sent, other.frames_sent),
            frames_received: sum(self.frames_received, other.frames_received),
            bytes_sent: sum(self.bytes_sent, other.bytes_sent),
            bytes_received: sum(self.bytes_received, other.bytes_received),
            calls: sum(self.calls, other.calls),
            replies: sum(self.replies, other.replies),
            calls_failed: sum(self.calls_failed, other.calls_failed),
            requests: sum(self.requests, other.requests),
            recovered: sum(self.recovered, other.recovered),
            refused: sum(self.refused, other.refused),
            transport_failures: sum(self.transport_failures, other.transport_failures),
            undescribed: sum(self.undescribed, other.undescribed),
            skipped: sum(self.skipped, other.skipped),
        }
    }
}

/// One of a region's sections: a ring, and what's beside it.
#[derive(Debug)]
pub struct Section<'r, S> {
    region: &'r Region<S>,
    index: usize,
    at: u64,
}

impl<S: Source> Section<'_, S> {
    fn word(&self, at: u64, order: Ordering) -> u64 {
        word(&self.region.source, self.at + at, order)
    }

    /// Where its last whole record ends, in bytes since it was made.
    pub fn written(&self) -> u64 {
        self.word(WRITTEN, Ordering::Acquire)
    }

    /// Where the oldest record it still has starts.
    pub fn oldest(&self) -> u64 {
        self.word(OLDEST, Ordering::Relaxed)
    }

    pub fn totals(&self) -> Totals {
        let counter = |index: u64| match index < self.region.counters {
            true => self.word(COUNTERS + index * 8, Ordering::Relaxed),
            false => 0,
        };
        Totals {
            handshakes_failed: counter(0),
            frames_sent: counter(1),
            frames_received: counter(2),
            bytes_sent: counter(3),
            bytes_received: counter(4),
            calls: counter(5),
            replies: counter(6),
            calls_failed: counter(7),
            requests: counter(8),
            recovered: counter(9),
            refused: counter(10),
            transport_failures: counter(11),
            undescribed: self.word(UNDESCRIBED, Ordering::Relaxed),
            skipped: self.word(SKIPPED, Ordering::Relaxed),
        }
    }

    /// What each connection speaks, those that closed lately included.
    pub fn slots(&self) -> impl Iterator<Item = Slot> + '_ {
        (0..self.region.slots).map(|index| self.slot(index))
    }

    fn slot(&self, index: u64) -> Slot {
        let at = self.region.slots_at + index * self.region.slot_size;
        for _ in 0..TRIES {
            let version = self.word(at, Ordering::Acquire);
            if version == 0 {
                return Slot::Unused;
            }

            let closed_at = self.word(at + 8, Ordering::Relaxed);
            let mut records = Vec::new();
            let (from, len) = (at + SLOT_HEAD, self.region.slot_size - SLOT_HEAD);
            copy(&self.region.source, self.at + from, len, &mut records);
            fence(Ordering::Acquire);

            let after = self.word(at, Ordering::Relaxed);
            if version % 2 == 0 && after == version {
                return Slot::Used {
                    closed_at: (closed_at != OPEN).then_some(closed_at),
                    records,
                };
            }
            std::hint::spin_loop();
        }
        Slot::BeingWritten
    }

    /// Read its records from the oldest it still has.
    pub fn follow(&self) -> Follower {
        self.follow_from(self.oldest())
    }

    /// Read them from `position`, which a record starts at.
    pub fn follow_from(&self, position: u64) -> Follower {
        Follower {
            section: self.index,
            at: position,
            clock: 0,
            gave_up: false,
            bytes: Vec::new(),
        }
    }
}

/// Where one connection is described.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Slot {
    Unused,

    /// Its process is at it, or died in the middle of it.
    BeingWritten,

    Used {
        /// Where the ring was when the connection closed. `None` while it's open.
        closed_at: Option<u64>,

        /// The bytes of its records: [`records`](Self::records) reads them.
        records: Vec<u8>,
    },
}

impl Slot {
    /// What it says of its connection: what it speaks, and what it runs over if
    /// that's known.
    pub fn records(&self) -> Records<'_> {
        Records::new(match self {
            Self::Used { records, .. } => records,
            _ => &[],
        })
    }
}

/// Reads one section's records as they come.
#[derive(Debug, Clone)]
pub struct Follower {
    section: usize,
    at: u64,
    clock: u64,
    gave_up: bool,
    bytes: Vec<u8>,
}

/// What a [`Follower`] found since the last time.
#[derive(Debug)]
pub struct Batch<'f> {
    /// How many bytes of records were overwritten before they were read. They came
    /// before `records`.
    pub lost: u64,

    /// Whether the section can't be read any further: what's in it isn't records.
    pub gave_up: bool,

    records: Records<'f>,
}

impl<'f> Batch<'f> {
    pub fn records(&self) -> impl Iterator<Item = Record<'f>> + 'f {
        self.records.clone()
    }
}

impl Follower {
    /// Where it reads from next.
    pub fn position(&self) -> u64 {
        self.at
    }

    /// What was recorded since the last time. `region` is the one it's of.
    pub fn read<S: Source>(&mut self, region: &Region<S>) -> Batch<'_> {
        self.bytes.clear();
        let mut lost = 0;
        if !self.gave_up {
            lost = self.copy(&region.section(self.section));
        }

        // Go through them once, to know where to go on from.
        let mut records = Records::after(&self.bytes, self.clock);
        let mut clock = self.clock;
        for record in records.by_ref() {
            if let crate::record::Kind::Clock { .. } = record.kind {
                clock = record.time;
            }
        }
        self.gave_up |= !records.rest().is_empty();
        let read = (self.bytes.len() - records.rest().len()) as u64;
        self.at = self.at.saturating_add(read);

        let before = std::mem::replace(&mut self.clock, clock);
        Batch {
            lost,
            gave_up: self.gave_up,
            records: Records::after(&self.bytes, before),
        }
    }

    /// Copy what's new, and drop what was overwritten meanwhile. Returns how much
    /// was lost.
    fn copy<S: Source>(&mut self, section: &Section<'_, S>) -> u64 {
        let size = section.region.ring_size;
        let start = self.at;

        // What's gone already isn't worth copying.
        self.at = self.at.max(section.oldest());
        let written = section.written();
        let len = written.saturating_sub(self.at);
        if len > size {
            self.at = written - size;
        }
        let ring = section.at + section.region.ring_at;
        let from = self.at % size;
        let len = len.min(size);
        let first = len.min(size - from);
        let source = &section.region.source;
        copy(source, ring + from, first, &mut self.bytes);
        copy(source, ring, len - first, &mut self.bytes);

        fence(Ordering::Acquire);
        let oldest = section.oldest();
        if oldest > self.at {
            let passed = usize::try_from(oldest - self.at).unwrap_or(usize::MAX);
            self.bytes.drain(..passed.min(self.bytes.len()));
            self.at = oldest;
        }
        self.at - start
    }
}
