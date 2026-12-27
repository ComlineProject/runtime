//! Reading `comline.trace@1`: what a process recorded of its connections, from a
//! file, or from the memory it shares while it runs.
//!
//! - [`Header::read`] and [`Records`] read a file.
//! - [`Region`] reads the memory of a recorder that may still be writing, and a
//!   [`Follower`] its records as they come.
//! - `live`, on 64-bit Linux, finds the processes that can be followed.
//!
//! Nothing read is trusted: what can't be is refused, never followed out of
//! bounds.

mod bytes;
mod codes;
mod header;
#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
pub mod live;
mod record;
mod region;
#[cfg(test)]
mod tests;

pub use codes::Error;
pub use header::{Clock, Header};
pub use record::{
    Address, Agreed, AgreedProtocol, Kind, Link, Opened, Package, ProtocolState, Record, Records,
    Version,
};
pub use region::{Batch, Follower, NotReadable, Region, Section, Slot, Source, Totals};
