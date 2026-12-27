//! A trace other processes can follow: what they find in its file, and what's
//! left of one whose process is gone.
#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

use comline_runtime::contract::ConnectionId;
use comline_runtime::observe::{Direction, Observation, Observer};
use comline_runtime::trace::{Clock, Header, Layout};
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

/// The trace of a process that's gone, made `age` seconds ago.
fn left(directory: &Path, age: u64, program: Option<&str>) -> PathBuf {
    let header = Header {
        region: true,
        payloads: false,
        process: 0,
        clock: Clock::None,
        clock_id: [0; 16],
        ticks_per_second: 0,
        started: 0,
        started_unix: 0,
        runtime: "comline-rust",
        runtime_version: "0.1.0",
        program,
    };
    let mut bytes = Vec::new();
    header.write(&mut bytes);

    let path = directory.join(format!("{age}.ctrace"));
    fs::write(&path, bytes).unwrap();
    let made = SystemTime::now() - Duration::from_secs(age);
    let file = fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(made).unwrap();
    path
}

/// One that keeps crashing doesn't push out what another one left.
#[test]
fn the_newest_traces_of_each_program_are_kept() {
    let directory = Directory::new();
    fs::create_dir(&directory.0).unwrap();
    let left = |age, program| left(&directory.0, age, program);
    let mut expected = vec![left(900, Some("shop")), left(800, None)];
    for age in 1..=5 {
        let path = left(age, Some("crashes"));
        if age <= 3 {
            expected.push(path);
        }
    }

    let trace = open(&directory.0);
    expected.push(trace.path().into());
    expected.sort();
    assert_eq!(directory.files(), expected);
}

#[test]
fn only_so_many_programs_traces_are_kept() {
    let directory = Directory::new();
    fs::create_dir(&directory.0).unwrap();
    let programs = (1..=20).map(|age| (age, format!("test-{age}")));
    let all = programs.map(|(age, program)| left(&directory.0, age, Some(&program)));
    let mut expected: Vec<_> = all.collect();
    expected.truncate(16);

    let trace = open(&directory.0);
    expected.push(trace.path().into());
    expected.sort();
    assert_eq!(directory.files(), expected);
}

#[test]
fn a_program_can_say_its_name() {
    let directory = Directory::new();
    let builder = LiveTrace::builder().layout(SMALL).directory(&directory.0);
    let trace = builder.program("shop").open().unwrap();
    let region = fs::read(trace.path()).unwrap();
    let header = &region[..u32_at(&region, 8)];
    let end = header.iter().rposition(|&byte| byte != 0).unwrap() + 1;
    assert!(header[..end].ends_with(b"shop"));
}

const ENVIRONMENT_CHILD: &str = "COMLINE_LIVE_TRACE_ENVIRONMENT_CHILD";

/// Not a test of its own: what [`environment`] runs with other variables. It says
/// what came of asking for a trace, and the header of the one it got.
#[test]
fn environment_child() {
    let Some(directory) = std::env::var_os(ENVIRONMENT_CHILD) else {
        return;
    };
    let builder = LiveTrace::builder().layout(SMALL).directory(directory);
    match builder.program("code").open_from_env() {
        Ok(None) => println!("\nnone"),
        Ok(Some(trace)) => {
            let region = fs::read(trace.path()).unwrap();
            let texts = &region[72..u32_at(&region, 8)];
            let texts = String::from_utf8_lossy(texts);
            let flags = u32_at(&region, 12);
            let path = trace.path().parent().unwrap().display();
            println!("\n{path} {flags} {}", texts.trim_end_matches('\0'));
        }
        Err(error) => println!("\nerror {error}"),
    }
}

/// What a process says that has `variables`, and records in `directory` unless they
/// say otherwise.
fn environment(directory: &Path, variables: &[(&str, &str)]) -> String {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["environment_child", "--exact", "--nocapture"])
        .env(ENVIRONMENT_CHILD, directory)
        .env_remove("COMLINE_TRACE")
        .env_remove("COMLINE_TRACE_NAME")
        .envs(variables.iter().copied())
        .output()
        .unwrap();
    let output = String::from_utf8(output.stdout).unwrap();
    let said = |line: &&str| {
        ["none", "error", "/"]
            .iter()
            .any(|start| line.starts_with(start))
    };
    output.lines().find(said).expect(&output).into()
}

#[test]
fn the_environment_switches_it_on() {
    let directories = [Directory::new(), Directory::new()];
    let [own, other] = directories.each_ref().map(|one| one.0.to_str().unwrap());
    let run = |variables: &[_]| environment(Path::new(own), variables);
    let runtime = concat!("comline-rust", env!("CARGO_PKG_VERSION"));

    assert_eq!(run(&[]), "none");
    assert_eq!(run(&[("COMLINE_TRACE", "0")]), "none");
    assert!(!Path::new(own).exists(), "nothing was made");

    let asked = run(&[("COMLINE_TRACE", "1")]);
    assert_eq!(asked, format!("{own} 1 {runtime}code"));
    let asked = run(&[("COMLINE_TRACE", other), ("COMLINE_TRACE_NAME", "shop")]);
    assert_eq!(asked, format!("{other} 1 {runtime}shop"));
    let asked = run(&[("COMLINE_TRACE", "1"), ("COMLINE_TRACE_NAME", "")]);
    assert_eq!(asked, format!("{own} 1 {runtime}code"));

    let asked = run(&[("COMLINE_TRACE", "yes")]);
    assert!(
        asked.starts_with("error COMLINE_TRACE is \"yes\""),
        "{asked}"
    );
}
