use core::sync::atomic::{fence, AtomicU64, Ordering};

use crate::contract::ConnectionId;

use super::record::Short;
use super::words::Words;
use super::Record;

/// A ring's fewest words: 4096 bytes.
pub(super) const FEWEST_WORDS: usize = 512;

/// A record's shortest length.
pub(super) const SHORTEST: u64 = 24;

/// Where a ring's records are, and what isn't in it: what a section of a region
/// starts with, borrowed from the memory they lie in.
///
/// Both positions count bytes since the ring was made. They only grow, and are
/// always between two records. Every number here is little-endian in memory,
/// whatever the target: read one with `u64::from_le`.
#[derive(Debug, Clone, Copy)]
pub struct Positions<'m> {
    /// Where the last finished record ends.
    pub written: &'m AtomicU64,

    /// Where the oldest record still kept starts.
    pub oldest: &'m AtomicU64,

    /// Connections there was no room to describe.
    pub undescribed: &'m AtomicU64,

    /// Records too long for the ring.
    pub skipped: &'m AtomicU64,
}

impl<'m> From<&'m [AtomicU64; 4]> for Positions<'m> {
    /// The four of them, in the order they lie in memory.
    #[inline]
    fn from([written, oldest, undescribed, skipped]: &'m [AtomicU64; 4]) -> Self {
        Self {
            written,
            oldest,
            undescribed,
            skipped,
        }
    }
}

/// The latest records, in memory it's given: the oldest make way for new ones.
///
/// Another thread, or a process sharing the memory, can read it as it's written
/// and never holds this side up. It copies what's between its own position and
/// [`written`](Positions::written), then drops what
/// [`oldest`](Positions::oldest) passed meanwhile.
///
/// **One at a time writes.** A `Ring` keeps its own count of the positions, so a
/// second one over the same memory would overwrite the first's records. Several
/// connections share one through a lock.
#[derive(Debug)]
pub struct Ring<'m> {
    pub(super) words: &'m [AtomicU64],
    pub(super) positions: Positions<'m>,
    pub(super) written: u64,
    pub(super) oldest: u64,
}

impl<'m> Ring<'m> {
    /// A ring in `words`, which goes on from where `positions` says: from
    /// nothing, when they're zero.
    ///
    /// `None` when there aren't a power of two words, 512 at least, or the
    /// positions can't be a ring's of that size.
    pub fn new(words: &'m [AtomicU64], positions: Positions<'m>) -> Option<Self> {
        let written = u64::from_le(positions.written.load(Ordering::Relaxed));
        let oldest = u64::from_le(positions.oldest.load(Ordering::Relaxed));

        let kept = written.checked_sub(oldest)?;
        let whole = written % 8 == 0 && oldest % 8 == 0;
        if !words.len().is_power_of_two() || words.len() < FEWEST_WORDS || !whole {
            return None;
        }

        let ring = Self {
            words,
            positions,
            written,
            oldest,
        };
        (kept <= ring.size()).then_some(ring)
    }

    /// How many bytes of records it holds.
    pub fn size(&self) -> u64 {
        self.words.len() as u64 * 8
    }

    /// Write `record`, at `time`, about `connection`, over the oldest ones if
    /// there's no room left. `false` when it's longer than the whole ring: it's
    /// counted as [`skipped`](Positions::skipped) instead.
    #[inline]
    pub fn append(
        &mut self,
        record: &Record<'_>,
        time: u64,
        connection: Option<ConnectionId>,
    ) -> bool {
        let parts = record.parts();
        let len = parts.len() as u64;
        if len > self.size() {
            self.skip();
            return false;
        }

        self.reserve(len);
        let mut out = Cursor {
            words: self.words,
            at: (self.written / 8) as usize,
        };
        parts.write(time, connection, &mut out);
        self.finish(len);
        true
    }

    /// Write a record that's these words, and fits any ring.
    #[inline]
    pub(super) fn append_short(&mut self, record: &Short) {
        let record = record.words();
        let len = record.len() as u64 * 8;
        self.reserve(len);

        let at = self.index(self.written);
        match self.words.get(at..at + record.len()) {
            Some(words) => {
                for (to, word) in words.iter().zip(record) {
                    to.store(word.to_le(), Ordering::Relaxed);
                }
            }
            None => {
                for (offset, word) in record.iter().enumerate() {
                    let to = &self.words[(at + offset) & (self.words.len() - 1)];
                    to.store(word.to_le(), Ordering::Relaxed);
                }
            }
        }
        self.finish(len);
    }

    #[inline]
    fn reserve(&mut self, len: u64) {
        if self.written + len - self.oldest > self.size() {
            self.make_room(len);
        }
    }

    /// Only now is the record there, for a reader and after a crash.
    #[inline]
    fn finish(&mut self, len: u64) {
        self.written += len;
        self.positions
            .written
            .store(self.written.to_le(), Ordering::Release);
    }

    /// Give up the oldest records, until `len` bytes fit. `oldest` moves past
    /// them before they're overwritten, so that a reader which copied any of the
    /// new bytes also sees that it has.
    fn make_room(&mut self, len: u64) {
        while self.written + len - self.oldest > self.size() {
            let first = self.words[self.index(self.oldest)].load(Ordering::Relaxed);
            let old = u64::from(u64::from_le(first) as u32);

            // Not this ring's doing: another process that can write here may
            // have. Going on by such a length could go round forever.
            let whole = old >= SHORTEST && old % 8 == 0;
            if !whole || old > self.written - self.oldest {
                self.oldest = self.written;
                break;
            }
            self.oldest += old;
        }

        self.positions
            .oldest
            .store(self.oldest.to_le(), Ordering::Relaxed);
        fence(Ordering::Release);
    }

    #[cold]
    fn skip(&mut self) {
        let skipped = u64::from_le(self.positions.skipped.load(Ordering::Relaxed));
        self.positions
            .skipped
            .store((skipped + 1).to_le(), Ordering::Relaxed);
    }

    fn index(&self, position: u64) -> usize {
        (position / 8) as usize & (self.words.len() - 1)
    }
}

/// Writes a record's words round the ring.
struct Cursor<'m> {
    words: &'m [AtomicU64],
    at: usize,
}

impl Words for Cursor<'_> {
    #[inline]
    fn word(&mut self, word: u64) {
        let at = self.at & (self.words.len() - 1);
        self.words[at].store(word.to_le(), Ordering::Relaxed);
        self.at = self.at.wrapping_add(1);
    }
}
