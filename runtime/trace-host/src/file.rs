use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rustix::fs::{
    fallocate, flock, linkat, AtFlags, FallocateFlags, FlockOperation, Mode, OFlags, CWD,
};

use crate::Memory;

/// What a trace's file name ends with, after the process's id.
const EXTENSION: &str = "ctrace";

/// How many traces of processes that are gone are kept for each program, the newest
/// ones.
const KEPT_OF_EACH: usize = 3;

/// How many of them are kept in all. A test's executable has another name each time
/// it's built.
const KEPT: usize = 16;

/// How many traces one process can have at once, and names it tries for one.
const NAMES: u32 = 64;

/// A trace's file that has no name yet, so nobody else sees it. It's gone if the
/// process ends now.
#[derive(Debug)]
pub struct Unnamed {
    file: File,
    words: usize,
    directory: PathBuf,
}

impl Unnamed {
    /// Make one of `words` words in `directory`, and make room there first.
    pub fn create(directory: &Path, words: usize) -> io::Result<Self> {
        let mut private = DirBuilder::new();
        private.recursive(true).mode(0o700).create(directory)?;
        // Room for this one matters more than an old one that can't be removed.
        let _ = remove_old(directory);

        let flags = OFlags::RDWR | OFlags::TMPFILE | OFlags::CLOEXEC;
        let file = rustix::fs::open(directory, flags, Mode::RUSR | Mode::WUSR)?;

        // All of it now: writing to a page there's no room for kills the process.
        fallocate(&file, FallocateFlags::empty(), 0, words as u64 * 8)?;

        // Held until the process ends, however it does: that's what says it runs.
        let file = File::from(file);
        lock(&file)?;
        Ok(Self {
            file,
            words,
            directory: directory.into(),
        })
    }

    /// All of it, as memory that whoever opens the file shares.
    pub fn map(&self) -> io::Result<Memory> {
        Memory::map(&self.file, self.words)
    }

    /// Give it a name, which is what others find it by: this process's id, with a
    /// number after it if that's taken.
    pub fn publish(self) -> io::Result<Published> {
        let process = std::process::id();
        let this = format!("/proc/self/fd/{}", self.file.as_raw_fd());
        for number in 0..NAMES {
            let name = match number {
                0 => format!("{process}.{EXTENSION}"),
                _ => format!("{process}-{number}.{EXTENSION}"),
            };
            let path = self.directory.join(name);
            match linkat(CWD, &this, CWD, &path, AtFlags::SYMLINK_FOLLOW) {
                Ok(()) => {
                    return Ok(Published {
                        file: self.file,
                        path,
                        process,
                    });
                }
                Err(rustix::io::Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }
}

/// A file others can open, until this is dropped.
#[derive(Debug)]
pub struct Published {
    /// Its lock.
    file: File,

    path: PathBuf,

    /// Which process made it.
    process: u32,
}

impl Published {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether this process made it. A child made with `fork` has a copy of this, and
    /// the file is its parent's.
    pub fn is_ours(&self) -> bool {
        self.process == std::process::id()
    }

    /// Remove it, and say that this process is done with it. As dropping it does.
    pub fn close(&self) {
        if !self.is_ours() {
            return;
        }
        // Its own still: nobody removes one that's locked, or takes its name.
        let _ = fs::remove_file(&self.path);
        // Closing the file isn't enough: any child made with `fork` has the lock too,
        // and one that's about to run another program, until it does.
        let _ = flock(&self.file, FlockOperation::Unlock);
    }
}

impl Drop for Published {
    fn drop(&mut self) {
        self.close();
    }
}

/// Lock it, or fail if someone else has. As `File::try_lock` does, which Rust 1.85
/// doesn't have: generated code builds with that.
fn lock(file: &File) -> io::Result<()> {
    Ok(flock(file, FlockOperation::NonBlockingLockExclusive)?)
}

/// Remove what processes that are gone left behind, but for the newest of each
/// program.
fn remove_old(directory: &Path) -> io::Result<()> {
    let mut old: Vec<(SystemTime, PathBuf, File)> = Vec::new();
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == EXTENSION)
        {
            // One that can't be opened isn't this user's to remove.
            if let Ok(Some((made, file))) = left_behind(&path) {
                old.push((made, path, file));
            }
        }
    }

    old.sort_by_key(|(made, ..)| std::cmp::Reverse(*made));
    let mut kept = Vec::new();
    for (_, path, file) in old {
        let program = program(&file);
        let of_it = kept.iter().filter(|&other| *other == program).count();
        if kept.len() < KEPT && of_it < KEPT_OF_EACH {
            kept.push(program);
        } else {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// The bytes of the program's name in the trace `file` holds, none when it doesn't
/// say.
///
/// Only to tell programs apart: a file that isn't a trace may give anything.
fn program(file: &File) -> Vec<u8> {
    let read = || {
        // The lengths of the runtime's name, its version and the program's name. The
        // texts themselves come 8 bytes after these.
        const LENGTHS: u64 = 64;
        let mut lengths = [0; 6];
        file.read_exact_at(&mut lengths, LENGTHS)?;
        let length = |at: usize| u16::from_le_bytes([lengths[at], lengths[at + 1]]);

        let mut name = vec![0; length(4).into()];
        let before = u64::from(length(0)) + u64::from(length(2));
        file.read_exact_at(&mut name, LENGTHS + 8 + before)?;
        io::Result::Ok(name)
    };
    read().unwrap_or_default()
}

/// The trace at `path`, locked, and when it was made, if its process is gone.
fn left_behind(path: &Path) -> io::Result<Option<(SystemTime, File)>> {
    let flags = (OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(path)?;
    if lock(&file).is_err() {
        return Ok(None);
    }

    // Someone else may have removed it before it was locked, and a new process
    // taken the name. From here on, neither can happen.
    let (locked, named) = (file.metadata()?, fs::symlink_metadata(path)?);
    let same = locked.is_file() && (locked.dev(), locked.ino()) == (named.dev(), named.ino());
    Ok(match same {
        true => Some((locked.modified()?, file)),
        false => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As a child has that was just made with `fork`.
    #[test]
    fn a_closed_file_is_let_go_whoever_has_a_copy() {
        let shm = Some(PathBuf::from("/dev/shm")).filter(|shm| shm.is_dir());
        let name = format!("comline-trace-host-{}", std::process::id());
        let directory = shm.unwrap_or_else(std::env::temp_dir).join(name);
        let file = Unnamed::create(&directory, 8).unwrap().publish().unwrap();

        let follower = File::open(file.path()).unwrap();
        let _copy = file.file.try_clone().unwrap();
        assert!(lock(&follower).is_err());
        drop(file);
        assert!(lock(&follower).is_ok());
        fs::remove_dir(&directory).unwrap();
    }
}
