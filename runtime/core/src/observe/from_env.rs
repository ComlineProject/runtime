use std::fmt;
use std::io::{self, Write};

use crate::contract::ConnectionId;
use crate::trace::process::{self, Recording};

use super::{Observation, Observer};

/// Records what a connection does when whoever runs the program asks for it, so that a
/// program can be followed without a new build:
///
/// ```no_run
/// use comline_runtime::connection::Connection;
/// use comline_runtime::contract::Call2Envelope;
/// use comline_runtime::format::Packed;
/// use comline_runtime::observe::FromEnv;
///
/// # let (transport, _peer) = comline_runtime::transport::duplex();
/// let conn = Connection::builder(transport, Packed, Call2Envelope)
///     .observer(FromEnv::new())
///     .unverified();
/// ```
///
/// In debug builds, a connection that names no observer
/// [has it already](super::DefaultObserver). A release build needs the line.
///
/// `COMLINE_TRACE` in the environment asks for it:
///
/// - not set, empty or `0`: nothing is recorded;
/// - `1`: in the user's runtime directory, where tools look;
/// - an absolute path: in that directory, which should be on a filesystem in memory.
///
/// `COMLINE_TRACE_NAME` says what tools call the program: its executable's file name
/// unless set. Both do nothing in a program that has more rights than whoever starts
/// it, such as a setuid one.
///
/// - **One trace for the process.** Every connection that has this records to it. It's
///   opened when the first of them observes something, and removed when the process
///   ends normally. One that's killed leaves it, to be looked at. What a child made with
///   `fork` alone does isn't recorded, if its parent already was: they'd write over
///   each other.
/// - **Never what calls carry.** For that, and for settings of your own, there's
///   `trace::LiveTrace`.
/// - **It can't fail.** If a trace is asked for and can't be had, that's said once on
///   stderr, and the program goes on. That's always so outside Linux, for now, and
///   without the `live-trace` feature.
///
/// # Printed failures
///
/// **In debug builds,** while nothing is recorded, it prints a line on stderr for each
/// failure that the driver [recovered from](Observation::Recovered), such as a call
/// whose arguments didn't decode. Nothing else tells the program of those. All other
/// failures are returned to it.
#[derive(Debug, Default)]
pub struct FromEnv {
    /// `None` until something is observed, `Some(None)` when it isn't recorded.
    recording: Option<Option<Recording>>,

    #[cfg(debug_assertions)]
    failures: Failures,
}

impl FromEnv {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Observer for FromEnv {
    #[inline]
    fn observe(&mut self, connection: ConnectionId, observation: &Observation<'_>) {
        // Not when it's made: a connection may be given another observer in its place.
        let recording = self.recording.get_or_insert_with(process::recording);
        recording.observe(connection, observation);

        // Whoever follows the recording sees them there.
        #[cfg(debug_assertions)]
        if recording.is_none() {
            if let Some(failure) = self.failures.next(connection, observation) {
                say(format_args!("{failure}"));
            }
        }
    }
}

/// Print a line on stderr. If that can't be written to, the line is lost, and the
/// program goes on.
pub(crate) fn say(what: fmt::Arguments<'_>) {
    // In one piece, so that what others print doesn't end up in it.
    let line = format!("comline: {what}\n");
    let _ = io::stderr().write_all(line.as_bytes());
}

/// The failures that nothing tells the program of, in words.
#[cfg(debug_assertions)]
#[derive(Debug, Default)]
struct Failures {
    /// The latest requests, to say which call a failure is of.
    requests: std::collections::VecDeque<Request>,
}

#[cfg(debug_assertions)]
#[derive(Debug)]
struct Request {
    connection: ConnectionId,
    id: u64,
    protocol: Option<crate::contract::ProtocolNumber>,
    call: Option<u16>,
}

#[cfg(debug_assertions)]
impl Failures {
    /// How many requests are kept.
    const KEPT: usize = 64;

    /// What to say of `observation`, if it's one of them.
    fn next(&mut self, connection: ConnectionId, observation: &Observation<'_>) -> Option<String> {
        match *observation {
            Observation::RequestReceived {
                request_id,
                protocol,
                call,
            } => {
                if self.requests.len() == Self::KEPT {
                    self.requests.pop_front();
                }
                self.requests.push_back(Request {
                    connection,
                    id: request_id,
                    protocol,
                    call,
                });
                None
            }
            Observation::Recovered {
                request_id,
                recovery,
            } => {
                let is_it = |request: &&Request| {
                    (request.connection, request.id) == (connection, request_id)
                };
                let request = self.requests.iter().rev().find(is_it);
                let of = request.map_or(String::new(), Request::shown);
                let ConnectionId(connection) = connection;
                Some(format!(
                    "connection {connection}, request {request_id}{of}: {recovery}"
                ))
            }
            _ => None,
        }
    }
}

#[cfg(debug_assertions)]
impl Request {
    /// ` (protocol 2 function 5)`, as far as it's known.
    fn shown(&self) -> String {
        let protocol = self.protocol.map(|number| format!("protocol {number}"));
        let call = self.call.map(|number| format!("function {number}"));
        let known: Vec<_> = protocol.into_iter().chain(call).collect();
        match known.is_empty() {
            true => String::new(),
            false => format!(" ({})", known.join(" ")),
        }
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    use crate::observe::Recovery;

    fn requested(
        request_id: u64,
        protocol: Option<u16>,
        call: Option<u16>,
    ) -> Observation<'static> {
        Observation::RequestReceived {
            request_id,
            protocol,
            call,
        }
    }

    fn failed(request_id: u64) -> Observation<'static> {
        Observation::Recovered {
            request_id,
            recovery: Recovery::HandlerPanicked,
        }
    }

    #[test]
    fn a_failure_says_which_call_it_is_of() {
        let mut failures = Failures::default();
        let mut next =
            |connection, observation| failures.next(ConnectionId(connection), &observation);
        assert_eq!(next(1, requested(7, Some(2), Some(5))), None);
        assert_eq!(next(2, requested(7, None, Some(3))), None);
        assert_eq!(next(2, requested(8, None, None)), None);

        let said = [(1, 7), (2, 7), (2, 8), (3, 7)].map(|(on, id)| next(on, failed(id)).unwrap());
        assert_eq!(
            said,
            [
                "connection 1, request 7 (protocol 2 function 5): its handler panicked",
                "connection 2, request 7 (function 3): its handler panicked",
                "connection 2, request 8: its handler panicked",
                "connection 3, request 7: its handler panicked",
            ]
        );
    }

    #[test]
    fn only_so_many_requests_are_kept() {
        let mut failures = Failures::default();
        for id in 0..1000 {
            failures.next(ConnectionId(1), &requested(id, Some(0), Some(0)));
        }
        assert_eq!(failures.requests.len(), Failures::KEPT);
    }
}
