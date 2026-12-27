//! What a connection has that names no observer, and [`FromEnv`]: what they print, and
//! the trace they keep. Each test runs [`child`] in a process with variables of its own.
#![cfg(feature = "std")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;

use comline_runtime::connection::{Connection, ConnectionBuilder};
use comline_runtime::contract::{
    Call, Call2Envelope, Dispatch, Kind, Peer, Reply, RuntimeError, SerializationCause, WireFormat,
};
use comline_runtime::format::Packed;
use comline_runtime::observe::{FromEnv, Observer};
use comline_runtime::transport::{duplex, InMemory};

const SHOP: u16 = 2;
const BUY: Call = Call::new(0, "buy");
const REFUND: Call = Call::new(1, "refund");

struct Shop;

impl Dispatch for Shop {
    fn calls(&self) -> &'static [&'static str] {
        &["buy", "refund"]
    }

    /// Refuses what `refund` is given.
    fn dispatch<W: WireFormat>(
        &self,
        call: Kind,
        _: &[u8],
        _: &W,
        reply: &mut Reply,
    ) -> Result<(), RuntimeError> {
        match call.resolve(self.calls()) {
            Some(0) => reply.ok(&[]),
            _ => reply.failed(RuntimeError::Decode {
                cause: SerializationCause::Missing,
            }),
        }
        Ok(())
    }
}

type Builder<O> = ConnectionBuilder<InMemory, Packed, Call2Envelope, O>;

/// Makes `calls` to a provider that `set_up` finishes. The caller isn't observed.
fn call<O: Observer + Send + 'static>(
    set_up: impl FnOnce(ConnectionBuilder<InMemory, Packed>) -> Builder<O>,
    calls: &[Call],
) {
    let (dialler, acceptor) = duplex();
    let provider = set_up(Connection::builder(acceptor, Packed, Call2Envelope));
    let provider = thread::spawn(move || {
        let mut conn = provider.unverified();
        conn.provide(SHOP, Shop).unwrap();
        conn.serve().unwrap();
    });
    let caller = Connection::builder(dialler, Packed, Call2Envelope);
    let mut caller = caller.observer(()).unverified();
    for &call in calls {
        caller.call(SHOP, call, &()).unwrap();
    }
    drop(caller);
    provider.join().unwrap();
}

const CHILD: &str = "COMLINE_FROM_ENV_CHILD";

/// Not a test of its own: what the others run. It says how many traces there are in
/// the directory it's given, once it did what it's asked to.
#[test]
fn child() {
    let Some(does) = std::env::var_os(CHILD) else {
        return;
    };
    let does = does.to_str().unwrap();
    match does {
        "names none" => call(|provider| provider, &[BUY, REFUND, REFUND]),
        "names it" => call(|provider| provider.observer(FromEnv::new()), &[BUY, REFUND]),
        "names another" => call(|provider| provider.observer(()), &[BUY, REFUND]),
        _ => {
            call(|provider| provider, &[BUY, REFUND]);
            call(|provider| provider.observer(FromEnv::new()), &[BUY, REFUND]);
        }
    }

    let directory = std::env::var_os("COMLINE_TRACE").unwrap_or_default();
    println!("\ntraces: {}", files(Path::new(&directory)).len());
    match does {
        "exits" => std::process::exit(0),
        "is killed" => std::process::abort(),
        _ => {}
    }
}

fn files(directory: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(directory).into_iter().flatten();
    entries.map(|entry| entry.unwrap().path()).collect()
}

/// What a process had that ran [`child`].
struct Ran {
    /// How many traces there were at its end.
    traces: String,

    /// The lines the runtime printed.
    said: Vec<String>,
}

fn run(does: &str, trace: Option<&str>) -> Ran {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["child", "--exact", "--nocapture"])
        .env(CHILD, does)
        .env_remove("COMLINE_TRACE")
        .env_remove("COMLINE_TRACE_NAME");
    if let Some(trace) = trace {
        command.env("COMLINE_TRACE", trace);
    }
    let output = command.output().unwrap();
    let (out, err) = (
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    );
    let traces = out.lines().find_map(|line| line.strip_prefix("traces: "));
    let said = err
        .lines()
        .filter_map(|line| line.strip_prefix("comline: "));
    Ran {
        traces: traces.unwrap_or_else(|| panic!("{out}\n{err}")).into(),
        said: said.map(String::from).collect(),
    }
}

/// Nothing tells the program of these but this. What it's told of itself isn't here.
#[cfg(debug_assertions)]
#[test]
fn a_debug_build_prints_what_nobody_is_told_of() {
    let refused = "(protocol 2 function 1): its arguments were refused: decode failed: ";
    let said = run("names none", None).said;
    assert_eq!(said.len(), 2, "one line for each: {said:#?}");
    for line in &said {
        assert!(line.starts_with("connection "), "{line}");
        assert!(line.contains(refused), "{line}");
    }
    assert!(said[0].contains("request 1 "), "{said:#?}");
    assert!(said[1].contains("request 2 "), "{said:#?}");

    assert_eq!(run("names it", None).said.len(), 1);
    assert_eq!(run("names another", None).said, [] as [String; 0]);
}

/// A program that's silent would look as if it made no calls.
#[test]
fn a_value_that_says_nothing_is_said_once() {
    let ran = run("names both", Some("yes"));
    let of_it = ran
        .said
        .iter()
        .filter(|line| line.contains("not recording"));
    let of_it: Vec<_> = of_it.collect();
    assert_eq!(of_it.len(), 1, "{:#?}", ran.said);
    assert!(of_it[0].contains("COMLINE_TRACE is \"yes\""), "{of_it:?}");
}

#[cfg(all(feature = "live-trace", target_os = "linux", target_has_atomic = "64"))]
mod recording {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    /// A directory of the test's own, removed after it.
    struct Directory(PathBuf);

    impl Directory {
        fn new() -> Self {
            static MADE: AtomicU32 = AtomicU32::new(0);
            let number = MADE.fetch_add(1, Ordering::Relaxed);
            let name = format!("comline-from-env-{}-{number}", std::process::id());
            let parent = Some(PathBuf::from("/dev/shm")).filter(|shm| shm.is_dir());
            Self(parent.unwrap_or_else(std::env::temp_dir).join(name))
        }

        fn run(&self, does: &str) -> Ran {
            run(does, Some(self.0.to_str().unwrap()))
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// And its failures aren't printed: they're in the trace.
    #[test]
    fn a_process_has_one_trace_until_it_ends() {
        for does in ["names both", "exits"] {
            let directory = Directory::new();
            let ran = directory.run(does);
            assert_eq!(ran.traces, "1", "{does}");
            assert_eq!(ran.said, [] as [String; 0], "{does}");
            assert_eq!(files(&directory.0), [] as [PathBuf; 0], "{does}");
        }
    }

    #[test]
    fn a_killed_process_leaves_its_trace() {
        let directory = Directory::new();
        assert_eq!(directory.run("is killed").traces, "1");
        assert_eq!(files(&directory.0).len(), 1);
    }

    /// It would be empty, and look like a program without calls.
    #[test]
    fn connections_that_name_another_observer_open_no_trace() {
        let directory = Directory::new();
        assert_eq!(directory.run("names another").traces, "0");
    }
}

#[cfg(not(all(feature = "live-trace", target_os = "linux", target_has_atomic = "64")))]
#[test]
fn a_trace_that_cannot_be_had_is_said_once() {
    let ran = run("names both", Some("1"));
    let of_it = ran
        .said
        .iter()
        .filter(|line| line.contains("not recording"));
    assert_eq!(of_it.count(), 1, "{:#?}", ran.said);
}
