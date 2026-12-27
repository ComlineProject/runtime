//! What recording a trace that others can follow asks of the system: a file they find,
//! memory shared through it, and a clock that's quick to read.
//!
//! For `comline_runtime::trace::live`, which says what's recorded and is what programs
//! use. Linux only, for now: there's nothing here on other systems.
#![cfg(all(target_os = "linux", target_has_atomic = "64"))]

mod clock;
mod file;
mod memory;

use std::ffi::{c_int, c_ulong};

pub use clock::{boot_id, Clock};
pub use file::{Published, Unnamed};
pub use memory::Memory;

/// Whether this process has rights that whoever started it doesn't, as a setuid
/// program has. What they ask for could then make it write where they can't.
pub fn has_more_rights() -> bool {
    const AT_SECURE: c_ulong = 23;

    extern "C" {
        fn getauxval(kind: c_ulong) -> c_ulong;
    }

    // SAFETY: it takes any number, and only reads what the system gave the process
    // when it started.
    unsafe { getauxval(AT_SECURE) != 0 }
}

/// Have `hook` called when this process ends normally: `main` returns, or something
/// calls `exit`. Not when it's killed or aborts. Children made with `fork` alone have
/// the hook too.
///
/// Whether it will be: there's room for at least 32.
pub fn at_exit(hook: extern "C" fn()) -> bool {
    extern "C" {
        fn atexit(hook: extern "C" fn()) -> c_int;
    }

    // SAFETY: it keeps the function's address, and calls it as it is.
    unsafe { atexit(hook) == 0 }
}
