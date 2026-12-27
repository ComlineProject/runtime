//! The process's one trace, for the connections that record when the environment asks
//! for it ([`FromEnv`](crate::observe::FromEnv)).

use std::fs;
use std::sync::OnceLock;

use crate::observe::say;

use super::LiveTrace;

pub(crate) type Recording = super::Recording;

struct Opened {
    trace: LiveTrace,

    /// Which process it's of. A forked child has a copy of this.
    process: u32,
}

impl Opened {
    fn is_ours(&self) -> bool {
        self.process == std::process::id()
    }
}

/// `None` in it when no trace is asked for, or none can be had.
static OPENED: OnceLock<Option<Opened>> = OnceLock::new();

/// The observer of one more connection, if this process records. The first one opens
/// the trace.
pub(crate) fn recording() -> Option<Recording> {
    let opened = OPENED.get_or_init(open).as_ref()?;
    // A child would write to its parent's memory, each holding a lock of its own.
    opened.is_ours().then(|| opened.trace.recording())
}

fn open() -> Option<Opened> {
    let trace = LiveTrace::builder().open_from_env();
    let trace = trace.unwrap_or_else(|error| {
        say(format_args!("not recording: {error}"));
        None
    })?;
    // What's static is never dropped. If this can't be had, the file stays as a killed
    // process's does.
    comline_trace_host::at_exit(remove);
    Some(Opened {
        trace,
        process: std::process::id(),
    })
}

/// Remove the file, as dropping the trace would. What others still record isn't found
/// any more, and goes nowhere.
extern "C" fn remove() {
    let opened = OPENED.get().and_then(Option::as_ref);
    if let Some(opened) = opened.filter(|opened| opened.is_ours()) {
        let _ = fs::remove_file(opened.trace.path());
    }
}
