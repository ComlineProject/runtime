//! Writing `comline.trace@1`: what a connection did, as records a tool reads
//! afterwards from a file, or while the process runs from memory it shares.
//!
//! - A [`Record`] is one thing that happened. Most are an
//!   [`Observation`](crate::observe::Observation), written as it is; a host adds
//!   the others, such as a clock's reading or what a connection runs over.
//! - A [`Header`] starts a file, or a region of shared memory.
//! - A [`Ring`] keeps the latest records in memory it's given, which another
//!   process can read as they're written.
//! - A [`Region`] is such memory, laid out: rings, totals, and what each open
//!   connection speaks.
//! - A [`Recorder`] writes what connections do into a region, and
//!   [`Recording`] is the observer that hands it that. [`Recorders`] has one for
//!   each section, for any number of connections.
//!
//! None of these allocates, formats text, reads a clock or calls the system.
//! Records are whole words, written to any [`Words`]: a ring, or a `Vec<u8>`.
//!
//! [`LiveTrace`](live::LiveTrace) puts them together: a trace that other processes
//! can follow while this one runs (Linux only, for now).
//!
//! The format is specified in the docs (`proposals/comline.trace@1.md`), and its
//! cases in the specification (`trace/`) hold this to it.

mod codes;
#[cfg(feature = "std")]
mod environment;
mod header;
#[cfg(all(feature = "live-trace", target_os = "linux", target_has_atomic = "64"))]
pub mod live;
#[cfg(all(
    feature = "std",
    not(all(feature = "live-trace", target_os = "linux", target_has_atomic = "64"))
))]
#[path = "no_live.rs"]
pub(crate) mod process;
mod record;
#[cfg(target_has_atomic = "64")]
mod recorder;
#[cfg(target_has_atomic = "64")]
mod region;
#[cfg(target_has_atomic = "64")]
mod ring;
mod words;

pub use header::{Clock, Header};
#[cfg(all(feature = "live-trace", target_os = "linux", target_has_atomic = "64"))]
pub(crate) use live::process;
#[cfg(all(feature = "live-trace", target_os = "linux", target_has_atomic = "64"))]
pub use live::LiveTrace;
pub use record::{Address, Link, Opened, Record};
#[cfg(all(feature = "std", target_has_atomic = "64"))]
pub use recorder::Recorders;
#[cfg(target_has_atomic = "64")]
pub use recorder::{Frames, Recorder, Recording, Records, Sink};
#[cfg(target_has_atomic = "64")]
pub use region::{Layout, Region, Section, Trace};
#[cfg(target_has_atomic = "64")]
pub use ring::{Positions, Ring};
pub use words::Words;
