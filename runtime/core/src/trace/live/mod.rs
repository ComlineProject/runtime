//! A trace that other processes can follow while this one runs.
//!
//! [`LiveTrace`] records connections into memory shared through a file, one for
//! each process, in the user's runtime directory:
//!
//! ```no_run
//! use comline_runtime::trace::LiveTrace;
//!
//! let trace = LiveTrace::open()?;
//! // One for each connection, given to its builder's `observer`.
//! let observer = trace.recording();
//! # Ok::<(), std::io::Error>(())
//! ```
//!
//! Or only when whoever starts the program asks for it, with [an environment
//! variable](LiveTrace::from_env):
//!
//! ```no_run
//! use comline_runtime::trace::LiveTrace;
//!
//! let trace = LiveTrace::from_env()?;
//! // `None` observes nothing, and costs next to nothing.
//! let observer = trace.as_ref().map(LiveTrace::recording);
//! # Ok::<(), std::io::Error>(())
//! ```
//!
//! What this process does for it is write to memory. Reading, naming and adding
//! up is the other process's.
//!
//! - **Where it is:** `$XDG_RUNTIME_DIR/comline/trace/<process id>.ctrace`, unless
//!   [set otherwise](Builder::directory).
//! - **How large it is:** about 4.5 MiB at most, a section for each CPU core, unless
//!   [set otherwise](Builder::layout).
//! - **Only this user can open it.** It holds what calls carry only with
//!   [`Builder::payloads`].
//! - **Whether the process still runs** is what a lock (`flock`) on the file says. The
//!   process holds it until it ends, however it does.
//! - **It outlives a crash.** The file is removed when the `LiveTrace` is dropped,
//!   and a process that was killed leaves its own. The next process to open a trace
//!   keeps the three newest of those of each program, 16 in all, and removes the rest.
//! - **Its times** are `CLOCK_MONOTONIC`'s. Where reading that is slow, as in some
//!   virtual machines, they're the CPU's own counter's, if the CPU says it's steady
//!   and the system lists it as usable. The file says which, and how fast it counts.
//! - **A process that can't have one can still run.** `Option<O>` is an observer
//!   when `O` is, so `LiveTrace::open().ok()` and
//!   `trace.as_ref().map(LiveTrace::recording)` do.
//!
//! Linux only, for now, and with the `live-trace` feature, which is on by default.
//! What it asks of the system is in `comline-trace-host`.

mod environment;

use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use comline_trace_host::{boot_id, Clock as HostClock, Published, Unnamed};

use super::{Clock, Header, Layout, Recorder, Recorders, Region};
use environment::Asked;

pub use comline_trace_host::Memory;

/// The recorder a [`LiveTrace`]'s connections share.
type Shared<const PAYLOADS: bool> = Recorder<Memory, fn() -> u64, (), PAYLOADS>;

/// The observer of one connection.
pub type Recording<const PAYLOADS: bool = false> =
    super::Recording<std::sync::Arc<std::sync::Mutex<Shared<PAYLOADS>>>>;

/// This process's trace, while others can follow it. See the
/// [module docs](self).
///
/// Dropping it removes the file. Whoever has it open can still read it, and
/// connections that still record to it can go on.
#[derive(Debug)]
pub struct LiveTrace<const PAYLOADS: bool = false> {
    recorders: Recorders<Shared<PAYLOADS>>,
    file: Published,
}

impl LiveTrace {
    /// One that keeps calls and failures, in the user's runtime directory.
    pub fn open() -> io::Result<Self> {
        Self::builder().open()
    }

    /// One when the environment asks for it, so that a program can be followed
    /// without a new build. `COMLINE_TRACE` says:
    ///
    /// - nothing, when it isn't set, is empty or is `0`: `None`;
    /// - `1`: as [`open`](Self::open);
    /// - an absolute path: in that directory, which should be on a filesystem in
    ///   memory ([`Builder::directory`]).
    ///
    /// Anything else is an error. It never makes a trace hold what calls carry, and
    /// says nothing in a program that has more rights than whoever starts it, such
    /// as a setuid one.
    pub fn from_env() -> io::Result<Option<Self>> {
        Self::builder().open_from_env()
    }

    pub fn builder() -> Builder {
        Builder {
            layout: Layout::per_core(),
            directory: None,
            everything: false,
            cpu_clock: false,
            program: None,
        }
    }
}

impl<const PAYLOADS: bool> LiveTrace<PAYLOADS> {
    /// The observer for one more connection.
    pub fn recording(&self) -> Recording<PAYLOADS> {
        self.recorders.recording()
    }

    /// The file it's in.
    pub fn path(&self) -> &Path {
        self.file.path()
    }

    /// The recorders themselves, to write out what they hold.
    pub fn recorders(&self) -> &Recorders<Shared<PAYLOADS>> {
        &self.recorders
    }
}

/// Settings for a [`LiveTrace`].
#[derive(Debug, Clone)]
pub struct Builder<const PAYLOADS: bool = false> {
    layout: Layout,
    directory: Option<PathBuf>,
    everything: bool,
    cpu_clock: bool,
    program: Option<String>,
}

impl<const PAYLOADS: bool> Builder<PAYLOADS> {
    /// How much it holds, for how many connections: [`Layout::per_core`] unless
    /// set.
    pub fn layout(self, layout: Layout) -> Self {
        Self { layout, ..self }
    }

    /// Where the file goes, instead of `comline/trace` in the user's runtime
    /// directory. Tools that list the processes to follow look only there.
    ///
    /// It has to be on a filesystem in memory: anywhere else, the system writes
    /// what's recorded to the disk every few seconds.
    pub fn directory(self, directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: Some(directory.into()),
            ..self
        }
    }

    /// What tools call this program: its executable's file name unless set.
    ///
    /// For when that name says little, as `server` does, or when one executable runs
    /// many programs. The traces that killed processes leave are kept by it, too.
    ///
    /// `COMLINE_TRACE_NAME` in the environment comes before it.
    pub fn program(self, name: impl Into<String>) -> Self {
        Self {
            program: Some(name.into()),
            ..self
        }
    }

    /// Keep every observation, not only calls and failures.
    pub fn everything(self) -> Self {
        Self {
            everything: true,
            ..self
        }
    }

    /// Keep everything, and what frames carry with it: whatever the calls do,
    /// secrets included.
    pub fn payloads(self) -> Builder<true> {
        Builder {
            layout: self.layout,
            directory: self.directory,
            everything: true,
            cpu_clock: self.cpu_clock,
            program: self.program,
        }
    }

    /// Read the time from the CPU's own counter (x86-64 only).
    ///
    /// It's used without this where the system's clock is slow and the CPU says
    /// that its counter is steady. Many virtual machines don't say, and there every
    /// record then costs a system call. Set this where the counter is known to be
    /// good: if it isn't, the trace's times are wrong.
    pub fn cpu_clock(self) -> Self {
        Self {
            cpu_clock: true,
            ..self
        }
    }

    /// As the environment asks, `None` when it doesn't ask for a trace.
    fn asked(self) -> io::Result<Option<Self>> {
        Ok(match environment::asked()? {
            Asked::Nothing => None,
            Asked::Recording => Some(self),
            Asked::RecordingIn(directory) => Some(self.directory(directory)),
        })
    }

    fn make<const KEPT: bool>(
        self,
        recorder: impl Fn(Recorder<Memory, fn() -> u64>) -> Shared<KEPT>,
    ) -> io::Result<LiveTrace<KEPT>> {
        let directory = match self.directory {
            Some(directory) => directory,
            None => default_directory()?,
        };

        let clock = match self.cpu_clock {
            true => HostClock::cpu()?,
            false => HostClock::choose(),
        };
        let program = environment::program().or(self.program).or_else(executable);
        let since_1970 = SystemTime::now().duration_since(UNIX_EPOCH);
        let header = Header {
            region: true,
            payloads: KEPT,
            process: std::process::id(),
            clock: match clock.cpu {
                true => Clock::Cpu,
                false => Clock::Monotonic,
            },
            clock_id: boot_id(),
            ticks_per_second: clock.ticks_per_second,
            started: (clock.now)(),
            started_unix: since_1970.map_or(0, |since| since.as_nanos() as u64),
            runtime: "comline-rust",
            runtime_version: env!("CARGO_PKG_VERSION"),
            program: program.as_deref(),
        };
        let unfit = || io::Error::new(io::ErrorKind::InvalidInput, "no region has such a layout");
        let words = self.layout.words(&header).ok_or_else(unfit)?;

        let unnamed = Unnamed::create(&directory, words)?;
        let region = Region::new(unnamed.map()?, &header, self.layout).ok_or_else(unfit)?;
        let recorders = Recorders::new(&region, |section| {
            recorder(Recorder::new(section, clock.now))
        });
        let recorders = recorders.ok_or_else(unfit)?;

        // Only whole ones are ever seen.
        let file = unnamed.publish()?;
        Ok(LiveTrace { recorders, file })
    }
}

impl Builder {
    pub fn open(self) -> io::Result<LiveTrace> {
        let everything = self.everything;
        self.make(|recorder| match everything {
            true => recorder.everything(),
            false => recorder,
        })
    }

    /// One when the environment asks for it ([`LiveTrace::from_env`]), with these
    /// settings. A directory it names comes before the one set here.
    pub fn open_from_env(self) -> io::Result<Option<LiveTrace>> {
        self.asked()?.map(Self::open).transpose()
    }
}

impl Builder<true> {
    pub fn open(self) -> io::Result<LiveTrace<true>> {
        self.make(Recorder::payloads)
    }

    /// One when the environment asks for it ([`LiveTrace::from_env`]), with these
    /// settings. It holds what calls carry because the program says so.
    pub fn open_from_env(self) -> io::Result<Option<LiveTrace<true>>> {
        self.asked()?.map(Self::open).transpose()
    }
}

/// `comline/trace` in the user's runtime directory: in memory, and only this
/// user's.
pub fn default_directory() -> io::Result<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    match runtime.filter(|runtime| runtime.is_absolute()) {
        Some(runtime) => Ok(runtime.join("comline/trace")),
        None => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "this process's user has no runtime directory (XDG_RUNTIME_DIR isn't set)",
        )),
    }
}

/// The file name of what this process runs.
fn executable() -> Option<String> {
    let path = std::env::current_exe().ok()?;
    let name = path.file_name()?.to_string_lossy();
    // What the system adds once the program was built again.
    let name = name.strip_suffix(" (deleted)").unwrap_or(&name);
    Some(name.into())
}
