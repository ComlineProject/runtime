//! The processes of this user whose traces can be followed, and their memory.
//!
//! Each shares its trace through a file, `comline/trace/<process id>.ctrace` in the
//! user's runtime directory. A process holds a lock on its file until it ends.

use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::mm::{mmap, munmap, MapFlags, ProtFlags};

use crate::region::{Region, Source};

/// What a trace's file name ends with.
const EXTENSION: &str = "ctrace";

/// `O_NOFOLLOW | O_NONBLOCK`: a trace is a file itself, and opening one that isn't
/// a file at all mustn't wait.
const FLAGS: i32 =
    (rustix::fs::OFlags::NOFOLLOW.bits() | rustix::fs::OFlags::NONBLOCK.bits()) as i32;

/// Where processes put their traces: `None` when this user has no runtime
/// directory.
pub fn directory() -> Option<PathBuf> {
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    runtime.is_absolute().then(|| runtime.join("comline/trace"))
}

/// The traces in `directory`, those of processes that are gone included. None when
/// it doesn't exist: no process ever had one.
pub fn traces(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(directory) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut traces = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == EXTENSION)
        {
            traces.push(path);
        }
    }
    traces.sort();
    Ok(traces)
}

/// A process's trace, open to be read.
#[derive(Debug)]
pub struct Live {
    region: Region<Mapping>,
    file: File,
}

impl Live {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(FLAGS)
            .open(path)?;
        let invalid = |error| io::Error::new(io::ErrorKind::InvalidData, error);
        let region = Region::new(Mapping::new(&file)?).map_err(invalid)?;
        Ok(Self { region, file })
    }

    pub fn region(&self) -> &Region<Mapping> {
        &self.region
    }

    /// Whether its process still runs: it holds the file's lock until it ends.
    pub fn is_running(&self) -> bool {
        match self.file.try_lock_shared() {
            // Given back at once: it's how the others tell, too.
            Ok(()) => {
                let _ = self.file.unlock();
                false
            }
            Err(_) => true,
        }
    }
}

/// A file's memory, which this process only reads.
///
/// Its process reserves all of it before anyone can find the file, and only this
/// user could cut it short. Reading what was cut off would end this process.
#[derive(Debug)]
pub struct Mapping {
    start: NonNull<c_void>,
    words: usize,
}

// SAFETY: it's memory that stays where it is until this is dropped, and is only
// read, atomically.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

impl Mapping {
    fn new(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        let words = usize::try_from(metadata.len() / 8).unwrap_or(0);
        if !metadata.is_file() || words == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }

        // SAFETY: the system picks an address that nothing else is at.
        let start = unsafe {
            mmap(
                std::ptr::null_mut(),
                words * 8,
                ProtFlags::READ,
                MapFlags::SHARED,
                file,
                0,
            )?
        };
        let start = NonNull::new(start).ok_or(io::ErrorKind::OutOfMemory)?;
        Ok(Self { start, words })
    }
}

impl Source for Mapping {
    fn words(&self) -> usize {
        self.words
    }

    #[inline]
    fn load(&self, at: usize, order: Ordering) -> u64 {
        assert!(at < self.words, "word {at} of {}", self.words);

        // SAFETY: it's one of the words mapped, at a page's start and so aligned.
        // Another process may write it, which an atomic load allows. On a 64-bit
        // target, the only ones this is built for, that load is a plain one, which
        // memory that's only readable will do for.
        let word = unsafe { self.start.cast::<AtomicU64>().add(at).as_ref() };
        word.load(order)
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: it's what was mapped, and nothing borrows from it.
        let _ = unsafe { munmap(self.start.as_ptr(), self.words * 8) };
    }
}
