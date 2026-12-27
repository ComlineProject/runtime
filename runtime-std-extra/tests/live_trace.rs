//! A trace other processes can follow: what they find in its file, and what's
//! left of one whose process is gone.
#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use comline_runtime::contract::ConnectionId;
use comline_runtime::observe::{Direction, Observation, Observer};
use comline_runtime::trace::Layout;
use comline_runtime_extra_std::trace::LiveTrace;

const SMALL: Layout = Layout {
    sections: 2,
    slots: 2,
    slot_size: 256,
    ring_size: 4096,
};

/// A directory of the test's own, removed after it.
struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        static MADE: AtomicU32 = AtomicU32::new(0);
        let number = MADE.fetch_add(1, Ordering::Relaxed);
        let name = format!("comline-live-trace-{}-{number}", std::process::id());
        // Shared memory where there is some, as in a container without a user's
        // runtime directory.
        let parent = Some(PathBuf::from("/dev/shm")).filter(|shm| shm.is_dir());
        Self(parent.unwrap_or_else(std::env::temp_dir).join(name))
    }

    fn files(&self) -> Vec<PathBuf> {
        let entries = fs::read_dir(&self.0).unwrap();
        let mut files: Vec<_> = entries.map(|entry| entry.unwrap().path()).collect();
        files.sort();
        files
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn open(directory: &Path) -> LiveTrace {
    let builder = LiveTrace::builder().layout(SMALL).directory(directory);
    builder.open().unwrap()
}

fn u32_at(bytes: &[u8], at: usize) -> usize {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

/// The bytes written to each section's ring.
fn written(region: &[u8]) -> Vec<u64> {
    let layout = u32_at(region, 8);
    let first = (layout + 32).next_multiple_of(64);
    let size = u64_at(region, layout + 16) as usize;
    let sections = 0..u32_at(region, layout);
    sections
        .map(|section| u64_at(region, first + section * size))
        .collect()
}

fn call(observer: &mut impl Observer, connection: u64) {
    let sent = Observation::CallSent {
        request_id: 0,
        protocol: Some(0),
        call: 0,
        one_way: false,
        len: 3,
    };
    observer.observe(ConnectionId(connection), &sent);
}

#[test]
fn another_process_finds_what_is_recorded() {
    let directory = Directory::new();
    let trace = open(&directory.0);
    let process = std::process::id();
    assert_eq!(trace.path(), directory.0.join(format!("{process}.ctrace")));

    let region = fs::read(trace.path()).unwrap();
    assert_eq!(&region[..8], b"COTRACE\x01");
    assert_eq!(u32_at(&region, 12), 0b01, "a region, without payloads");
    assert_eq!(u32_at(&region, 16) as u32, process);
    assert_ne!(region[24..40], [0; 16], "the boot's id");
    assert!(u64_at(&region, 40) > 0, "the clock's speed");
    assert_eq!(written(&region), [0, 0]);

    // Connections are spread over its sections, and seen as they record.
    let mut first = trace.recording();
    let mut second = trace.recording();
    call(&mut first, 1);
    assert_eq!(written(&fs::read(trace.path()).unwrap()), [40, 0]);
    call(&mut second, 2);
    call(&mut second, 2);
    assert_eq!(written(&fs::read(trace.path()).unwrap()), [40, 80]);
}

#[test]
fn only_its_user_can_open_it() {
    let directory = Directory::new();
    let trace = open(&directory.0);
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(trace.path()), 0o600);
    assert_eq!(mode(&directory.0), 0o700);
}

/// Connections may outlive it: they go on recording, to memory nobody finds.
#[test]
fn dropping_it_removes_the_file() {
    let directory = Directory::new();
    let trace = open(&directory.0);
    let mut recording = trace.recording();
    call(&mut recording, 1);
    drop(trace);
    assert_eq!(directory.files(), [] as [PathBuf; 0]);
    call(&mut recording, 1);
}

#[test]
fn a_process_can_have_several() {
    let directory = Directory::new();
    let (first, second) = (open(&directory.0), open(&directory.0));
    assert_ne!(first.path(), second.path());
    assert_eq!(directory.files().len(), 2);

    drop(first);
    assert_eq!(directory.files(), [second.path()]);
}

#[test]
fn payloads_are_kept_only_when_asked_for() {
    let directory = Directory::new();
    let secret = b"a secret in a frame";
    let frame = Observation::Frame {
        direction: Direction::Sent,
        len: secret.len(),
        bytes: Some(secret),
    };
    let holds = |path: &Path| {
        let region = fs::read(path).unwrap();
        let flags = u32_at(&region, 12);
        let kept = region.windows(secret.len()).any(|bytes| bytes == secret);
        (flags, kept)
    };

    let trace = open(&directory.0);
    trace.recording().observe(ConnectionId(0), &frame);
    assert_eq!(holds(trace.path()), (0b01, false));

    let builder = LiveTrace::builder().layout(SMALL).directory(&directory.0);
    let trace = builder.payloads().open().unwrap();
    trace.recording().observe(ConnectionId(0), &frame);
    assert_eq!(holds(trace.path()), (0b11, true));
}

#[test]
fn a_layout_that_cannot_be_is_refused() {
    let directory = Directory::new();
    let layout = Layout {
        ring_size: 5000,
        ..SMALL
    };
    let builder = LiveTrace::builder().layout(layout);
    let error = builder.directory(&directory.0).open().unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
}

const CHILD: &str = "COMLINE_LIVE_TRACE_CHILD";

/// Not a test of its own: what [`a_killed_process_leaves_its_trace`] runs in a
/// process to be killed. It records a call, says where, and waits.
#[test]
fn child() {
    let Some(directory) = std::env::var_os(CHILD) else {
        return;
    };
    let trace = open(Path::new(&directory));
    let mut recording = trace.recording();
    call(&mut recording, 7);
    println!("\nready");
    loop {
        std::thread::park();
    }
}

/// Runs [`child`] until it recorded something, then kills it.
fn killed(directory: &Path) -> PathBuf {
    use std::io::{BufRead, BufReader};

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["child", "--exact", "--nocapture"])
        .env(CHILD, directory)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = BufReader::new(child.stdout.take().unwrap());
    let ready = output.lines().any(|line| line.unwrap() == "ready");
    let path = directory.join(format!("{}.ctrace", child.id()));
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(ready);
    path
}

#[test]
fn a_killed_process_leaves_its_trace() {
    let directory = Directory::new();
    let running = open(&directory.0);
    let left: Vec<_> = (0..5).map(|_| killed(&directory.0)).collect();
    for path in &left[2..] {
        assert_eq!(written(&fs::read(path).unwrap()), [40, 0]);
    }

    // The next one to open a trace leaves the newest three, and what still runs.
    let next = open(&directory.0);
    let mut expected = left[2..].to_vec();
    expected.extend([running.path().into(), next.path().into()]);
    expected.sort();
    assert_eq!(directory.files(), expected);
}
