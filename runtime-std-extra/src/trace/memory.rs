use std::io;
use std::ptr::NonNull;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

use rustix::mm::{mmap, munmap, MapFlags, ProtFlags};

use super::file::Unnamed;

/// Memory shared with whoever opens the same file, as words that every one of
/// them reads and writes atomically.
#[derive(Debug, Clone)]
pub struct Memory {
    // The mapping's own, here so that using it is one step.
    words: NonNull<AtomicU64>,
    count: usize,
    _mapping: Arc<Mapping>,
}

#[derive(Debug)]
struct Mapping {
    start: NonNull<AtomicU64>,
    len: usize,
}

// SAFETY: it's memory that stays where it is until the last `Memory` is dropped,
// and is only used through `&AtomicU64`.
unsafe impl Send for Memory {}
unsafe impl Sync for Memory {}
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

impl Memory {
    /// The first `count` words of `file`, which has them.
    pub(super) fn map(file: &Unnamed, count: usize) -> io::Result<Self> {
        let len = count * size_of::<AtomicU64>();
        let access = ProtFlags::READ | ProtFlags::WRITE;

        // SAFETY: the system picks an address that nothing else is at.
        let start = unsafe {
            mmap(
                std::ptr::null_mut(),
                len,
                access,
                MapFlags::SHARED,
                file.file(),
                0,
            )?
        };
        let start = NonNull::new(start.cast()).ok_or(io::ErrorKind::OutOfMemory)?;
        Ok(Self {
            words: start,
            count,
            _mapping: Arc::new(Mapping { start, len }),
        })
    }
}

impl AsRef<[AtomicU64]> for Memory {
    #[inline]
    fn as_ref(&self) -> &[AtomicU64] {
        // SAFETY: `count` words are mapped there, at a page's start, for as long as
        // `_mapping` is held. Any bytes are an `AtomicU64`, and another process may
        // change them, which is what atomics allow. The file has them all reserved,
        // and only this user can cut it shorter.
        unsafe { std::slice::from_raw_parts(self.words.as_ptr(), self.count) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: it's what was mapped, and no `Memory` is left to use it.
        let _ = unsafe { munmap(self.start.as_ptr().cast(), self.len) };
    }
}
