use core::sync::atomic::{fence, AtomicU64, Ordering};

use crate::contract::ConnectionId;
use crate::observe::{Direction, Observation};

#[cfg(feature = "std")]
use super::recorder::Frames;
use super::ring::{Positions, Ring, FEWEST_WORDS, SHORTEST};
use super::words::Words;
use super::{Header, Record};

/// The layout's words, after the header.
const LAYOUT: usize = 4;

/// Parts of a region start at a multiple of this many words.
const ALIGNED: usize = 8;

/// The first word of a section's counters, after its positions.
const COUNTERS_AT: usize = 8;

const COUNTERS: usize = 12;

/// The first word of a section's slots.
const SLOTS_AT: usize = (COUNTERS_AT + COUNTERS).next_multiple_of(ALIGNED);

/// What a slot starts with: its version, and when its connection closed.
const SLOT_HEAD: usize = 2;

/// A slot's "closed at" while its connection is open.
const OPEN: u64 = u64::MAX;

/// The header's bits for a region, and for payloads, in its second word.
const IS_REGION: u64 = 1 << 32;
const HAS_PAYLOADS: u64 = 1 << 33;

/// How a region's memory is divided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    /// How many sections, each with a ring, totals and slots of its own. One
    /// [`Recorder`](super::Recorder) at a time writes a section.
    pub sections: u32,

    /// How many connections each section can describe at once. Any more are
    /// recorded too, and described in the ring only, where that's overwritten
    /// in time.
    pub slots: u32,

    /// A slot's size in bytes, a multiple of 8. The official handshakes, formats
    /// and envelopes fit in 256.
    pub slot_size: u32,

    /// A ring's size in bytes: a power of two, 4096 at least.
    pub ring_size: u64,
}

impl Default for Layout {
    /// One section, which describes 64 connections and keeps 1 MiB of records.
    fn default() -> Self {
        Self {
            sections: 1,
            slots: 64,
            slot_size: 256,
            ring_size: 1 << 20,
        }
    }
}

impl Layout {
    /// For [`Recorders`](super::Recorders): a section for each core, 16 at most,
    /// with 256 KiB of records each.
    #[cfg(feature = "std")]
    pub fn per_core() -> Self {
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        Self {
            sections: cores.min(16) as u32,
            ring_size: 1 << 18,
            ..Self::default()
        }
    }

    /// How many words a region laid out like this takes, after `header`. `None`
    /// when it can't be laid out so, or not on this target.
    pub fn words(&self, header: &Header<'_>) -> Option<usize> {
        let sections = usize::try_from(self.sections).ok()?;
        let all = self.section_words()?.checked_mul(sections)?;
        first_section(header).checked_add(all)
    }

    fn slot_words(&self) -> usize {
        self.slot_size as usize / 8
    }

    /// The ring's first word in a section.
    fn ring_at(&self) -> Option<usize> {
        (self.slots as usize)
            .checked_mul(self.slot_words())?
            .checked_add(SLOTS_AT)?
            .checked_next_multiple_of(ALIGNED)
    }

    fn ring_words(&self) -> Option<usize> {
        let words = usize::try_from(self.ring_size / 8).ok()?;
        let fits = self.ring_size.is_power_of_two() && words >= FEWEST_WORDS;
        fits.then_some(words)
    }

    fn section_words(&self) -> Option<usize> {
        let slots = self.slot_size % 8 == 0 && self.slot_words() > SLOT_HEAD;
        if self.sections == 0 || !slots {
            return None;
        }
        self.ring_at()?.checked_add(self.ring_words()?)
    }
}

fn first_section(header: &Header<'_>) -> usize {
    (header.encoded_len() / 8 + LAYOUT).next_multiple_of(ALIGNED)
}

/// Memory laid out for recorders to write to, and for another process to read
/// meanwhile if it shares it.
///
/// `M` is the memory: a `Vec<AtomicU64>` or a `Box`, or whatever a host maps.
/// With several sections it's shared between them, so it's an `Arc` or a
/// reference.
#[derive(Debug, Clone)]
pub struct Region<M> {
    memory: M,
    layout: Layout,
    first: usize,
    section_words: usize,
    ring_at: usize,
    ring_words: usize,
}

impl<M: AsRef<[AtomicU64]>> Region<M> {
    /// Lay `memory` out, whatever was in it. `None` when it's shorter than
    /// [`Layout::words`], or that's `None`.
    ///
    /// A reader takes it for a region once this is done, not before.
    pub fn new(memory: M, header: &Header<'_>, layout: Layout) -> Option<Self> {
        let words = memory.as_ref().get(..layout.words(header)?)?;
        let first = first_section(header);
        let section_words = layout.section_words()?;
        let ring_at = layout.ring_at()?;
        let ring_words = layout.ring_words()?;

        // The magic goes, then comes back last.
        let magic = &words[0];
        magic.store(0, Ordering::Relaxed);
        fence(Ordering::Release);

        for section in words[first..].chunks_exact(section_words) {
            for word in &section[..ring_at] {
                word.store(0, Ordering::Relaxed);
            }
        }
        let mut out = Late {
            words: &words[1..first],
            first: None,
        };
        let header = Header {
            region: true,
            ..*header
        };
        header.write(&mut out);
        out.word(u64::from(layout.sections) | u64::from(layout.slots) << 32);
        out.word(u64::from(layout.slot_size) | (COUNTERS as u64) << 32);
        out.word(section_words as u64 * 8);
        out.word(layout.ring_size);

        let first_word = out.first.unwrap_or(0);
        for rest in out.words {
            rest.store(0, Ordering::Relaxed);
        }
        magic.store(first_word.to_le(), Ordering::Release);

        Some(Self {
            memory,
            layout,
            first,
            section_words,
            ring_at,
            ring_words,
        })
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The section numbered `index`, to write to. `None` when there are fewer, or
    /// something else wrote over its positions.
    ///
    /// **One at a time writes to a section:** a second one made of the same
    /// `index` would overwrite the first's records.
    pub fn section(&self, index: u32) -> Option<Section<M>>
    where
        M: Clone,
    {
        self.clone().into_section(index)
    }

    /// The same, for memory that isn't shared: a region of one section.
    pub fn into_section(self, index: u32) -> Option<Section<M>> {
        if index >= self.layout.sections {
            return None;
        }
        let at = self.first + index as usize * self.section_words;
        let slot_words = self.layout.slot_words();
        let slots = at + SLOTS_AT;
        let mut section = Section {
            at,
            counters: at + COUNTERS_AT,
            slots,
            slots_end: slots + self.layout.slots as usize * slot_words,
            ring: at + self.ring_at,
            slot_words,
            ring_words: self.ring_words,
            memory: self.memory,
            written: 0,
            oldest: 0,
        };

        // It goes on from where the last one to write here stopped.
        let ring = Ring::new(section.ring_words(), section.positions())?;
        (section.written, section.oldest) = (ring.written, ring.oldest);
        Some(section)
    }
}

/// Writes words in order, but keeps the first back.
struct Late<'m> {
    words: &'m [AtomicU64],
    first: Option<u64>,
}

impl Words for Late<'_> {
    fn word(&mut self, word: u64) {
        if self.first.is_none() {
            self.first = Some(word);
            return;
        }
        if let Some((next, rest)) = self.words.split_first() {
            next.store(word.to_le(), Ordering::Relaxed);
            self.words = rest;
        }
    }
}

/// One of a [`Region`]'s sections, as its one writer has it.
#[derive(Debug)]
pub struct Section<M> {
    memory: M,

    // Where it starts and its parts do, in words from the memory's start.
    at: usize,
    counters: usize,
    slots: usize,
    slots_end: usize,
    ring: usize,

    slot_words: usize,
    ring_words: usize,

    written: u64,
    oldest: u64,
}

impl<M: AsRef<[AtomicU64]>> Section<M> {
    #[inline(always)]
    fn ring_words(&self) -> &[AtomicU64] {
        &self.memory.as_ref()[self.ring..self.ring + self.ring_words]
    }

    #[inline(always)]
    fn positions(&self) -> Positions<'_> {
        let words = self.memory.as_ref().get(self.at..);
        let positions = words.and_then(|words| words.first_chunk::<4>());
        Positions::from(positions.expect("a section starts with its positions"))
    }

    pub(super) fn ring_size(&self) -> usize {
        self.ring_words * 8
    }

    /// The region is to hold payloads: its header warns of them, whether or not
    /// whoever wrote it knew.
    pub(super) fn has_payloads(&self) {
        self.memory.as_ref()[1].fetch_or(HAS_PAYLOADS.to_le(), Ordering::Relaxed);
    }

    /// Write `record` to the ring.
    pub(super) fn append(
        &mut self,
        record: &Record<'_>,
        time: u64,
        connection: Option<ConnectionId>,
    ) -> bool {
        self.ring(|ring| ring.append(record, time, connection))
    }

    /// Write a record of a few words to the ring.
    #[inline(always)]
    pub(super) fn append_words<const N: usize>(&mut self, record: [u64; N]) {
        self.ring(|ring| ring.append_words(record));
    }

    #[inline(always)]
    fn ring<R>(&mut self, write: impl FnOnce(&mut Ring<'_>) -> R) -> R {
        let mut ring = Ring {
            words: self.ring_words(),
            positions: self.positions(),
            written: self.written,
            oldest: self.oldest,
        };
        let done = write(&mut ring);
        (self.written, self.oldest) = (ring.written, ring.oldest);
        done
    }

    /// Add what `observation` comes to, to the totals. The same numbers as
    /// [`Counter`](crate::observe::Counter)'s, in the order it has them.
    ///
    /// Always inlined, as that one is: what's left is the total it adds to.
    #[inline(always)]
    pub(super) fn count(&self, observation: &Observation<'_>) {
        let counter = match *observation {
            Observation::HandshakeFailed { .. } => 0,
            Observation::Frame { direction, len, .. } => {
                let frames = match direction {
                    Direction::Sent => 1,
                    Direction::Received => 2,
                };
                self.add(frames + 2, len as u64);
                frames
            }
            Observation::CallSent { .. } => 5,
            Observation::ReplyReceived { .. } => 6,
            Observation::CallFailed { .. } | Observation::CallAbandoned { .. } => 7,
            Observation::RequestReceived { .. } => 8,
            Observation::Recovered { .. } => 9,
            Observation::StaleReply
            | Observation::FrameRefused { .. }
            | Observation::CutOff { .. } => 10,
            Observation::TransportFailed { .. } => 11,
            Observation::HandshakeStarted { .. }
            | Observation::HandshakeDone { .. }
            | Observation::Closed
            | Observation::Encoding
            | Observation::Handled { .. } => return,
        };
        self.add(counter, 1);
    }

    /// Frames counted elsewhere, in the totals now.
    #[cfg(feature = "std")]
    #[inline]
    pub(super) fn count_frames(&self, frames: Frames) {
        self.add(1, frames.sent);
        self.add(2, frames.received);
        self.add(3, frames.bytes_sent);
        self.add(4, frames.bytes_received);
    }

    #[inline(always)]
    fn add(&self, counter: usize, by: u64) {
        add(&self.memory.as_ref()[self.counters + counter], by);
    }

    /// Say what `connection` speaks, in a free slot. `false` when there's none,
    /// or `record` doesn't fit one: it's counted.
    pub(super) fn describe(
        &mut self,
        record: &Record<'_>,
        time: u64,
        connection: ConnectionId,
    ) -> bool {
        let fits = record.encoded_len() / 8 <= self.slot_words - SLOT_HEAD;
        let slot = self.slots().find(|slot| slot.is_free(self.oldest));
        let Some(slot) = slot.filter(|_| fits) else {
            add(self.positions().undescribed, 1);
            return false;
        };

        // An odd version, while it's written.
        let version = slot.version();
        slot.set_version(version | 1);
        fence(Ordering::Release);

        slot.closed.store(OPEN.to_le(), Ordering::Relaxed);
        let mut out = Rest(slot.records);
        record.write(time, Some(connection), &mut out);
        for word in out.0 {
            word.store(0, Ordering::Relaxed);
        }
        slot.set_version((version | 1).wrapping_add(1));
        true
    }

    /// `connection`'s last record is written: its slot is free again once the
    /// ring has none of its records left.
    pub(super) fn close(&mut self, connection: ConnectionId) {
        let slot = self.slots().find(|slot| {
            let its = || u64::from_le(slot.records[2].load(Ordering::Relaxed));
            slot.version() != 0 && slot.closed_at() == OPEN && its() == connection.0
        });
        if let Some(slot) = slot {
            slot.closed.store(self.written.to_le(), Ordering::Release);
        }
    }

    fn slots(&self) -> impl Iterator<Item = Slot<'_>> {
        slots(
            &self.memory.as_ref()[self.slots..self.slots_end],
            self.slot_words,
        )
    }

    /// What it holds, as a trace of its own that ends at `time`.
    pub(super) fn trace(&self, time: u64) -> Trace<'_> {
        let memory = self.memory.as_ref();
        let header = u64::from_le(memory[1].load(Ordering::Relaxed)) as u32 as usize / 8;
        Trace {
            header: &memory[..header],
            slots: &memory[self.slots..self.slots_end],
            slot_words: self.slot_words,
            ring: self.ring_words(),
            written: self.written,
            oldest: self.oldest,
            time,
        }
    }
}

/// Only one writes, so it needn't be one atomic step.
#[inline]
fn add(total: &AtomicU64, by: u64) {
    let sum = u64::from_le(total.load(Ordering::Relaxed)).wrapping_add(by);
    total.store(sum.to_le(), Ordering::Relaxed);
}

/// Writes a record's words into a slot.
struct Rest<'m>(&'m [AtomicU64]);

impl Words for Rest<'_> {
    fn word(&mut self, word: u64) {
        if let Some((next, rest)) = self.0.split_first() {
            next.store(word.to_le(), Ordering::Relaxed);
            self.0 = rest;
        }
    }
}

/// Where one connection is described.
struct Slot<'m> {
    version: &'m AtomicU64,
    closed: &'m AtomicU64,
    records: &'m [AtomicU64],
}

fn slots(words: &[AtomicU64], slot_words: usize) -> impl Iterator<Item = Slot<'_>> {
    words.chunks_exact(slot_words).map(|slot| Slot {
        version: &slot[0],
        closed: &slot[1],
        records: &slot[SLOT_HEAD..],
    })
}

impl<'m> Slot<'m> {
    fn version(&self) -> u64 {
        u64::from_le(self.version.load(Ordering::Relaxed))
    }

    fn set_version(&self, version: u64) {
        self.version.store(version.to_le(), Ordering::Release);
    }

    fn closed_at(&self) -> u64 {
        u64::from_le(self.closed.load(Ordering::Relaxed))
    }

    /// Never used, or no record of its connection is left.
    fn is_free(&self, oldest: u64) -> bool {
        self.version() == 0 || (self.closed_at() != OPEN && self.closed_at() <= oldest)
    }

    /// The words of the records in it.
    fn written(&self) -> &'m [AtomicU64] {
        if self.version() == 0 {
            return &[];
        }
        let mut end = 0;
        while let Some(first) = self.records.get(end) {
            let len = u64::from(u64::from_le(first.load(Ordering::Relaxed)) as u32);
            let words = (len / 8) as usize;
            if len < SHORTEST || len % 8 != 0 || words > self.records.len() - end {
                break;
            }
            end += words;
        }
        &self.records[..end]
    }
}

/// What a recorder holds, ready to be written out: a whole `comline.trace@1`
/// file, with what each connection speaks before the records.
#[derive(Debug, Clone, Copy)]
pub struct Trace<'t> {
    header: &'t [AtomicU64],
    slots: &'t [AtomicU64],
    slot_words: usize,
    ring: &'t [AtomicU64],
    written: u64,
    oldest: u64,
    time: u64,
}

impl Trace<'_> {
    /// Write it to `out`. A `Vec<u8>` has the file's bytes afterwards.
    pub fn write<S: Words>(&self, out: &mut S) {
        let load = |word: &AtomicU64| u64::from_le(word.load(Ordering::Relaxed));

        for (at, word) in self.header.iter().enumerate() {
            let word = load(word);
            out.word(if at == 1 { word & !IS_REGION } else { word });
        }
        for slot in slots(self.slots, self.slot_words) {
            for word in slot.written() {
                out.word(load(word));
            }
        }
        for at in self.oldest / 8..self.written / 8 {
            out.word(load(&self.ring[at as usize & (self.ring.len() - 1)]));
        }
        Record::Clock { unix: None }.write(self.time, None, out);
    }

    /// How many bytes [`write`](Self::write) writes.
    pub fn encoded_len(&self) -> usize {
        let slots: usize = slots(self.slots, self.slot_words)
            .map(|slot| slot.written().len())
            .sum();
        let clock = Record::Clock { unix: None }.encoded_len();
        (self.header.len() + slots) * 8 + (self.written - self.oldest) as usize + clock
    }
}
