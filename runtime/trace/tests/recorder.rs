//! What `comline_runtime`'s own recorder writes, read back: from its memory while
//! it writes, and through the file a process shares.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;

use comline_runtime::contract::{ConnectionId, OutcomeKind};
use comline_runtime::handshake::Facts;
use comline_runtime::observe::{Observation, Observer};
use comline_runtime::trace::{Clock, Header, Layout, Recorder, Recorders, Region as Written};
use comline_trace::{Kind, Record, Region, Slot};

const HEADER: Header<'static> = Header {
    region: true,
    payloads: false,
    process: 1,
    clock: Clock::None,
    clock_id: [0; 16],
    ticks_per_second: 0,
    started: 0,
    started_unix: 0,
    runtime: "test",
    runtime_version: "0",
    program: None,
};

fn memory(layout: Layout) -> Arc<[AtomicU64]> {
    let words = layout.words(&HEADER).unwrap();
    (0..words).map(|_| AtomicU64::new(0)).collect()
}

fn open(observer: &mut impl Observer, connection: u64) {
    let started = Observation::HandshakeStarted {
        name: "comline.handshake@2",
        local: &Facts::new(connection, "comline.packed@1", "comline.call@2"),
        package: None,
    };
    observer.observe(ConnectionId(connection), &started);
}

fn call(observer: &mut impl Observer, connection: u64, request_id: u64) {
    let sent = Observation::CallSent {
        request_id,
        protocol: Some(2),
        call: 5,
        one_way: false,
        len: 21,
    };
    let replied = Observation::ReplyReceived {
        request_id,
        outcome: OutcomeKind::Ok,
    };
    observer.observe(ConnectionId(connection), &sent);
    observer.observe(ConnectionId(connection), &replied);
}

/// Two threads record while this one follows. Every record read is whole and in
/// its place, every byte is read or known to be lost, and the totals miss nothing.
#[test]
fn a_recorder_is_followed_while_it_writes() {
    const CALLS: u64 = 60_000;
    let layout = Layout {
        sections: 2,
        slots: 4,
        slot_size: 256,
        ring_size: 1 << 14,
    };
    let memory = memory(layout);
    let written = Written::new(memory.clone(), &HEADER, layout).unwrap();
    let recorders = Recorders::new(&written, |section| Recorder::new(section, || 1)).unwrap();
    let recordings = [recorders.recording(), recorders.recording()];
    let region = Region::new(&memory[..]).unwrap();
    let done = AtomicBool::new(false);

    // Before anything is written: what's gone when a follower starts isn't lost to it.
    let mut followers = region.follow();
    let (mut read, mut lost) = (0, 0);
    thread::scope(|scope| {
        let writers: Vec<_> = (0..)
            .zip(recordings)
            .map(|(connection, mut recording)| {
                scope.spawn(move || {
                    open(&mut recording, connection);
                    for request_id in 0..CALLS {
                        call(&mut recording, connection, request_id);
                        if request_id % 64 == 0 {
                            thread::yield_now();
                        }
                    }
                })
            })
            .collect();
        scope.spawn(|| {
            for writer in writers {
                writer.join().unwrap();
            }
            done.store(true, Ordering::Release);
        });

        let mut next = [0; 2];
        loop {
            let last = done.load(Ordering::Acquire);
            for (section, follower) in followers.iter_mut().enumerate() {
                let batch = follower.read(&region);
                assert!(!batch.gave_up);
                lost += batch.lost;
                for record in batch.records() {
                    read += check(&record, section as u64, &mut next[section]);
                }
            }
            if last {
                break;
            }
        }
    });

    let end: u64 = region.sections().map(|section| section.written()).sum();
    assert_eq!(read + lost, end, "every byte is accounted for");
    assert!(read > 0);

    let totals = region.totals();
    assert_eq!((totals.calls, totals.replies), (2 * CALLS, 2 * CALLS));
    for (section, connection) in region.sections().zip(0..) {
        let slot = section.slots().next().unwrap();
        assert!(matches!(
            slot,
            Slot::Used {
                closed_at: Some(_),
                ..
            }
        ));
        let opened = slot.records().next().unwrap();
        assert_eq!(opened.connection, Some(ConnectionId(connection)));
        assert!(matches!(opened.kind, Kind::Opened(opened) if opened.ir_hash == connection));
    }
}

/// One of `connection`'s records, its calls in order. Returns its length.
fn check(record: &Record<'_>, connection: u64, next: &mut u64) -> u64 {
    assert_eq!(record.connection, Some(ConnectionId(connection)));
    match record.kind {
        Kind::CallSent {
            request_id,
            protocol: Some(2),
            call: 5,
            one_way: false,
            len: 21,
        } => {
            assert!(request_id >= *next, "{request_id} after {next}");
            *next = request_id;
            40
        }
        Kind::ReplyReceived {
            request_id,
            outcome: OutcomeKind::Ok,
        } => {
            assert!(request_id >= *next, "{request_id} after {next}");
            *next = request_id + 1;
            32
        }
        Kind::Ended => 24,
        other => panic!("nobody recorded {other:?}"),
    }
}

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
mod live {
    use std::path::{Path, PathBuf};

    use comline_runtime::observe::{DefaultObserver, FromEnv};
    use comline_runtime::trace::live::{default_directory, LiveTrace};
    use comline_trace::live::{directory, traces, Live};

    use super::*;

    struct Directory(PathBuf);

    impl Directory {
        fn new(name: &str) -> Self {
            let name = format!("comline-trace-{name}-{}", std::process::id());
            let parent = Some(PathBuf::from("/dev/shm")).filter(|shm| shm.is_dir());
            Self(parent.unwrap_or_else(std::env::temp_dir).join(name))
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn trace(directory: &Path) -> LiveTrace {
        LiveTrace::builder().directory(directory).open().unwrap()
    }

    #[test]
    fn a_process_is_found_and_followed() {
        let directory = Directory::new("followed");
        assert_eq!(traces(&directory.0).unwrap(), [] as [PathBuf; 0]);

        let trace = trace(&directory.0);
        let found = traces(&directory.0).unwrap();
        assert_eq!(found, [trace.path()]);

        let live = Live::open(&found[0]).unwrap();
        assert!(live.is_running());
        let header = live.region().header();
        assert_eq!(header.process, std::process::id());
        assert_eq!(header.runtime, "comline-rust");
        let executable = std::env::current_exe().unwrap();
        assert_eq!(header.program, executable.file_name().unwrap().to_str());

        let mut followers = live.region().follow();
        let mut calls = || -> usize {
            let sections = followers.iter_mut();
            let sent = sections.map(|follower| {
                let batch = follower.read(live.region());
                let records = batch.records();
                records
                    .filter(|record| matches!(record.kind, Kind::CallSent { .. }))
                    .count()
            });
            sent.sum()
        };
        let mut recording = trace.recording();
        call(&mut recording, 0, 0);
        assert_eq!(calls(), 1);
        call(&mut recording, 0, 1);
        call(&mut recording, 0, 2);
        assert_eq!(calls(), 2, "only what's new");
        assert_eq!(calls(), 0);
    }

    /// Once its process is done, what it recorded can still be read.
    #[test]
    fn an_open_trace_outlives_its_process() {
        let directory = Directory::new("outlives");
        let trace = trace(&directory.0);
        call(&mut trace.recording(), 0, 0);
        let live = Live::open(trace.path()).unwrap();
        assert!(live.is_running());

        drop(trace);
        assert!(!live.is_running());
        assert_eq!(live.region().totals().calls, 1);
    }

    const CHILD: &str = "COMLINE_TRACE_TEST_CHILD";

    /// Not a test of its own: what [`connections_record_to_one_trace_when_asked`] runs.
    /// It records one call of each observer that the environment decides on, and dies.
    #[test]
    fn child() {
        if std::env::var_os(CHILD).is_none() {
            return;
        }
        let (mut named, mut by_default) = (FromEnv::new(), DefaultObserver::default());
        call(&mut named, 1, 0);
        call(&mut by_default, 2, 0);
        std::process::abort();
    }

    #[test]
    fn connections_record_to_one_trace_when_asked() {
        let directory = Directory::new("asked");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["live::child", "--exact"])
            .env(CHILD, "1")
            .env("COMLINE_TRACE", &directory.0)
            .env("COMLINE_TRACE_NAME", "shop")
            .output()
            .unwrap();
        assert!(!output.status.success());

        let found = traces(&directory.0).unwrap();
        assert_eq!(found.len(), 1);
        let live = Live::open(&found[0]).unwrap();
        assert_eq!(live.region().header().program, Some("shop"));
        // Only debug builds observe a connection that names no observer.
        let observed = 1 + u64::from(cfg!(debug_assertions));
        assert_eq!(live.region().totals().calls, observed);
    }

    #[test]
    fn what_is_no_trace_is_refused() {
        let directory = Directory::new("refused");
        std::fs::create_dir_all(&directory.0).unwrap();
        for (name, bytes) in [("empty", &[][..]), ("text", &[b'a'; 4096][..])] {
            let path = directory.0.join(name).with_extension("ctrace");
            std::fs::write(&path, bytes).unwrap();
            let error = Live::open(&path).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData, "{name}");
        }
        assert!(Live::open(&directory.0).is_err());
    }

    /// The recorder and the reader each know where traces are.
    #[test]
    fn both_look_in_the_same_place() {
        assert_eq!(directory(), default_directory().ok());
    }
}
