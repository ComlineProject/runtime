use std::sync::atomic::{AtomicUsize, Ordering};

/// How much may pile up on one side of an
/// [`AsyncConnection`](super::AsyncConnection), by number and by bytes:
/// whichever is reached first.
///
/// It's full once either is reached, so the frame that reaches the bytes may
/// go over them: at most by its own length, which the connection's frame limit
/// bounds. It also means a frame larger than `bytes` still gets through alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backlog {
    frames: usize,
    bytes: usize,
}

impl Backlog {
    /// 1,024 frames, 64 MiB.
    pub const DEFAULT: Self = Self::new(1024, 64 << 20);

    /// No limit. For a peer that's trusted not to send, or leave unread, more
    /// than there's memory for.
    pub const UNLIMITED: Self = Self::new(usize::MAX, usize::MAX);

    /// At most `frames`, and `bytes` in all. Zero counts as one: a side that
    /// takes nothing couldn't be talked to.
    pub const fn new(frames: usize, bytes: usize) -> Self {
        Self {
            frames: if frames == 0 { 1 } else { frames },
            bytes: if bytes == 0 { 1 } else { bytes },
        }
    }

    pub(super) fn is_full(&self, held: Held) -> bool {
        held.frames >= self.frames || held.bytes >= self.bytes
    }
}

impl Default for Backlog {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// What has piled up.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Held {
    pub(super) frames: usize,
    pub(super) bytes: usize,
}

/// This side's own frames, from being queued by a handle until the driver has
/// written them.
pub(super) struct Unsent {
    frames: AtomicUsize,
    bytes: AtomicUsize,
    max_frames: AtomicUsize,
    max_bytes: AtomicUsize,
}

impl Unsent {
    pub(super) fn new(max: Backlog) -> Self {
        Self {
            frames: AtomicUsize::new(0),
            bytes: AtomicUsize::new(0),
            max_frames: AtomicUsize::new(max.frames),
            max_bytes: AtomicUsize::new(max.bytes),
        }
    }

    pub(super) fn set_max(&self, max: Backlog) {
        self.max_frames.store(max.frames, Ordering::Relaxed);
        self.max_bytes.store(max.bytes, Ordering::Relaxed);
    }

    /// Checked and then [`add`](Self::add)ed to under the lock on the calls,
    /// so that handles don't pass it together.
    pub(super) fn is_full(&self) -> bool {
        let max = Backlog {
            frames: self.max_frames.load(Ordering::Relaxed),
            bytes: self.max_bytes.load(Ordering::Relaxed),
        };
        max.is_full(Held {
            frames: self.frames.load(Ordering::Relaxed),
            bytes: self.bytes.load(Ordering::Relaxed),
        })
    }

    pub(super) fn any(&self) -> bool {
        self.frames.load(Ordering::Relaxed) != 0
    }

    pub(super) fn add(&self, len: usize) {
        self.frames.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(len, Ordering::Relaxed);
    }

    pub(super) fn written(&self, len: usize) {
        self.frames.fetch_sub(1, Ordering::Relaxed);
        self.bytes.fetch_sub(len, Ordering::Relaxed);
    }
}
