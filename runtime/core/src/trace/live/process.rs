//! The process's one trace, for the connections that record when the environment asks
//! for it ([`FromEnv`](crate::observe::FromEnv)).

use std::sync::OnceLock;

use crate::observe::say;

use super::LiveTrace;

pub(crate) type Recording = super::Recording;

/// `None` in it when no trace is asked for, or none can be had.
static OPENED: OnceLock<Option<LiveTrace>> = OnceLock::new();

/// The observer of one more connection, if this process records. The first one opens
/// the trace.
pub(crate) fn recording() -> Option<Recording> {
    let trace = OPENED.get_or_init(open).as_ref()?;
    // A forked child has a copy of its parent's, and would write to the same memory,
    // each holding a lock of its own.
    trace.file.is_ours().then(|| trace.recording())
}

fn open() -> Option<LiveTrace> {
    let trace = LiveTrace::builder().open_from_env();
    let trace = trace.unwrap_or_else(|error| {
        say(format_args!("not recording: {error}"));
        None
    })?;
    // What's static is never dropped. If this can't be had, the file stays as a killed
    // process's does.
    comline_trace_host::at_exit(close);
    Some(trace)
}

/// As dropping it would. What others still record isn't found any more, and goes
/// nowhere.
extern "C" fn close() {
    if let Some(Some(trace)) = OPENED.get() {
        trace.file.close();
    }
}
