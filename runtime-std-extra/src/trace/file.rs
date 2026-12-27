use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rustix::fs::{fallocate, linkat, AtFlags, FallocateFlags, Mode, OFlags, CWD};

/// What a trace's file name ends with, after the process's id.
const EXTENSION: &str = "ctrace";

/// How many traces of processes that are gone are kept, the newest ones.
const KEPT: usize = 3;

/// How many traces one process can have at once, and names it tries for one.
const NAMES: u32 = 64;

/// A file that has no name yet, so nobody else sees it. It's gone if the process
/// ends now.
pub(super) struct Unnamed {
    file: File,
    directory: PathBuf,
}

/// Make one of `words` words in `directory`, and make room there first.
pub(super) fn create(directory: &Path, words: usize) -> io::Result<Unnamed> {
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
    file.try_lock()?;
    Ok(Unnamed {
        file,
        directory: directory.into(),
    })
}

impl Unnamed {
    pub(super) fn file(&self) -> &File {
        &self.file
    }

    /// Give it a name, which is what others find it by: this process's id, with a
    /// number after it if that's taken.
    pub(super) fn publish(self) -> io::Result<Published> {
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
                        _file: self.file,
                        path,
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
pub(super) struct Published {
    // Its lock.
    _file: File,
    path: PathBuf,
}

impl Published {
    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Published {
    fn drop(&mut self) {
        // Its own still: nobody removes one that's locked, or takes its name.
        let _ = fs::remove_file(&self.path);
    }
}

/// Remove what processes that are gone left behind, but for the newest.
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
    for (_, path, _locked) in old.into_iter().skip(KEPT) {
        fs::remove_file(path)?;
    }
    Ok(())
}

/// The trace at `path`, locked, and when it was made, if its process is gone.
fn left_behind(path: &Path) -> io::Result<Option<(SystemTime, File)>> {
    let flags = (OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(path)?;
    if file.try_lock().is_err() {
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
