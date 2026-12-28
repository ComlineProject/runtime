//! In place of the process's trace where it can't have one that others can follow.

use crate::observe::say;

use super::environment::{asked, Asked, TRACE};

/// Observes nothing.
pub(crate) type Recording = ();

/// Always `None`. The first time, it says so if a trace is asked for: a program that's
/// silent would look as if it made no calls.
pub(crate) fn recording() -> Option<Recording> {
    static ASKED: std::sync::Once = std::sync::Once::new();

    ASKED.call_once(|| match asked(std::env::var_os(TRACE)) {
        Ok(Asked::Nothing) => {}
        Ok(_) if cfg!(feature = "live-trace") => say(format_args!(
            "not recording, though {TRACE} asks for it: that's only on Linux, for now"
        )),
        Ok(_) => say(format_args!(
            "not recording, though {TRACE} asks for it: this program was built without \
             comline-runtime's `live-trace` feature"
        )),
        Err(error) => say(format_args!("not recording: {error}")),
    });
    None
}
