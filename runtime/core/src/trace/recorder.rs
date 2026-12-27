#[cfg(feature = "std")]
use alloc::vec::Vec;
use core::sync::atomic::AtomicU64;

use crate::contract::{ConnectionId, OutcomeKind};
use crate::observe::{Direction, Observation, Observer};

use super::record::Short;
#[cfg(feature = "std")]
use super::region::Region;
use super::region::{Section, Trace};
use super::Record;

/// How much of a frame is kept, unless told otherwise.
const PAYLOAD_LIMIT: usize = 4096;

/// Keeps the latest of what connections do, in a [`Section`] of a
/// [`Region`](super::Region): a flight recorder. Another process that shares the
/// memory can follow it live.
///
/// - **It keeps each call's start and end, handshakes and every failure.**
///   Frames, and when a call starts to be encoded, only with
///   [`everything`](Self::everything): they'd more than double what a call costs.
/// - **It counts everything,** whatever it keeps.
/// - **`now` is its clock,** the one the region's header names. It's read once for
///   each record, which costs more than writing it does.
/// - **What frames carry** is kept only with [`payloads`](Self::payloads).
/// - **A [`Sink`]** is handed what it holds when something fails.
///
/// It's not an observer itself: a [`Recording`] is, one for each connection. For
/// any number of connections, there's [`Recorders`].
#[derive(Debug)]
pub struct Recorder<M, C, S = (), const PAYLOADS: bool = false> {
    section: Section<M>,
    now: C,
    sink: S,
    everything: bool,
    payload_limit: usize,
}

impl<M, C> Recorder<M, C>
where
    M: AsRef<[AtomicU64]>,
    C: Fn() -> u64,
{
    pub fn new(section: Section<M>, now: C) -> Self {
        Self {
            payload_limit: PAYLOAD_LIMIT.min(section.ring_size() / 4),
            section,
            now,
            sink: (),
            everything: false,
        }
    }
}

impl<M, C, S, const PAYLOADS: bool> Recorder<M, C, S, PAYLOADS>
where
    M: AsRef<[AtomicU64]>,
    C: Fn() -> u64,
    S: Sink,
{
    /// Keep every observation, not only calls and failures.
    pub fn everything(self) -> Self {
        Self {
            everything: true,
            ..self
        }
    }

    /// Keep [`everything`](Self::everything), and what frames carry with it, up
    /// to a [limit](Self::payload_limit) for each. The region's header says so,
    /// as a warning to whoever shares the trace.
    pub fn payloads(self) -> Recorder<M, C, S, true> {
        self.section.has_payloads();
        Recorder {
            section: self.section,
            now: self.now,
            sink: self.sink,
            everything: true,
            payload_limit: self.payload_limit,
        }
    }

    /// Keep at most `limit` bytes of a frame, so that a large one can't push out
    /// everything before it. 4096 by default, or a quarter of a small ring.
    pub fn payload_limit(self, limit: usize) -> Self {
        Self {
            payload_limit: limit,
            ..self
        }
    }

    /// Hand `sink` what's held whenever a call fails, or something is refused.
    pub fn sink<T: Sink>(self, sink: T) -> Recorder<M, C, T, PAYLOADS> {
        Recorder {
            section: self.section,
            now: self.now,
            sink,
            everything: self.everything,
            payload_limit: self.payload_limit,
        }
    }

    /// What it holds now, to write out.
    pub fn trace(&self) -> Trace<'_> {
        self.section.trace((self.now)())
    }

    #[inline(always)]
    fn keeps(&self, observation: &Observation<'_>) -> bool {
        match observation {
            Observation::Frame { .. } | Observation::Encoding => self.everything,
            _ => true,
        }
    }

    /// What a connection speaks, where it isn't overwritten while it's open. In
    /// the ring only when there's no room for it there.
    #[cold]
    fn open(&mut self, connection: ConnectionId, observation: &Observation<'_>) {
        let (record, time) = (Record::Observed(observation), (self.now)());
        if !self.section.describe(&record, time, connection) {
            self.section.append(&record, time, Some(connection));
        }
    }

    /// Out of line, so that each place a driver observes from has only the
    /// record's words to put together.
    #[inline(never)]
    fn keep_words<const N: usize>(&mut self, mut record: [u64; N], failed: bool) {
        let time = (self.now)();
        record[1] = time;
        self.section.append_words(record);
        if failed {
            self.failed(time);
        }
    }

    /// A record with something of any length in it, a long frame's cut.
    #[inline(never)]
    fn keep_long(&mut self, connection: ConnectionId, observation: &Observation<'_>) {
        let time = (self.now)();
        let cut = match *observation {
            Observation::Frame {
                direction,
                len,
                bytes: Some(bytes),
            } => Observation::Frame {
                direction,
                len,
                bytes: Some(&bytes[..bytes.len().min(self.payload_limit)]),
            },
            other => other,
        };
        let record = Record::Observed(&cut);
        self.section.append(&record, time, Some(connection));
    }

    #[cold]
    fn failed(&mut self, time: u64) {
        self.sink.failed(&self.section.trace(time));
    }
}

/// Where a [`Recorder`]'s trace goes when something fails: a file, a buffer, or
/// nowhere, with `()`.
///
/// A closure is one. It's called while the connection waits, and with a shared
/// recorder every other connection on it does too: copy the trace, and do
/// anything slow elsewhere. It's called for each failure, so when many follow one
/// another, not writing them all out is the sink's to decide.
pub trait Sink {
    /// A call failed or something was refused, and `trace` is what led to it, the
    /// failure included.
    fn failed(&mut self, trace: &Trace<'_>);
}

impl Sink for () {
    fn failed(&mut self, _: &Trace<'_>) {}
}

impl<F: FnMut(&Trace<'_>)> Sink for F {
    fn failed(&mut self, trace: &Trace<'_>) {
        self(trace);
    }
}

/// Whether a sink is handed the trace over `observation`.
#[inline(always)]
fn is_failure(observation: &Observation<'_>) -> bool {
    match observation {
        Observation::HandshakeFailed { .. }
        | Observation::CallFailed { .. }
        | Observation::Recovered { .. }
        | Observation::FrameRefused { .. }
        | Observation::CutOff { .. } => true,
        Observation::ReplyReceived { outcome, .. } => *outcome == OutcomeKind::Fault,
        _ => false,
    }
}

/// What a [`Recording`] hands its connection's observations to: a [`Recorder`],
/// or one shared by several connections, an `Arc<Mutex<Recorder>>`.
pub trait Records {
    /// Whether it's handed what frames carry.
    const PAYLOAD: bool;

    /// Whether others record to it too, so that each time has a lock to take.
    const SHARED: bool;

    /// Whether frames are kept, not only counted.
    fn keeps_frames(&self) -> bool;

    /// Record `observation`, after counting `before`: the frames of this
    /// connection that nobody told it of yet.
    fn record(
        &mut self,
        connection: ConnectionId,
        observation: &Observation<'_>,
        before: &mut Frames,
    );

    /// This side is done with `connection`.
    fn end(&mut self, connection: ConnectionId, before: &mut Frames);
}

/// Frames counted apart from the totals, until there's a record to write.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Frames {
    pub(super) sent: u64,
    pub(super) received: u64,
    pub(super) bytes_sent: u64,
    pub(super) bytes_received: u64,
}

impl Frames {
    #[inline(always)]
    fn add(&mut self, direction: Direction, len: usize) {
        let (frames, bytes) = match direction {
            Direction::Sent => (&mut self.sent, &mut self.bytes_sent),
            Direction::Received => (&mut self.received, &mut self.bytes_received),
        };
        *frames += 1;
        *bytes += len as u64;
    }
}

impl<M, C, S, const PAYLOADS: bool> Records for Recorder<M, C, S, PAYLOADS>
where
    M: AsRef<[AtomicU64]>,
    C: Fn() -> u64,
    S: Sink,
{
    const PAYLOAD: bool = PAYLOADS;
    const SHARED: bool = false;

    fn keeps_frames(&self) -> bool {
        self.everything
    }

    #[inline(always)]
    fn record(&mut self, connection: ConnectionId, observation: &Observation<'_>, _: &mut Frames) {
        self.section.count(observation);
        if !self.keeps(observation) {
            return;
        }

        let record = Record::Observed(observation);
        match observation {
            Observation::HandshakeStarted { .. } => self.open(connection, observation),
            Observation::HandshakeDone { .. } | Observation::Frame { bytes: Some(_), .. } => {
                self.keep_long(connection, observation);
            }
            _ => match (
                record.parts().short(Some(connection)),
                is_failure(observation),
            ) {
                (Some(Short::Three(words)), failed) => self.keep_words(words, failed),
                (Some(Short::Four(words)), failed) => self.keep_words(words, failed),
                (Some(Short::Five(words)), failed) => self.keep_words(words, failed),
                (None, _) => self.keep_long(connection, observation),
            },
        }
    }

    fn end(&mut self, connection: ConnectionId, _: &mut Frames) {
        let time = (self.now)();
        self.section.append(&Record::Ended, time, Some(connection));
        self.section.close(connection);
    }
}

impl<R: Records> Records for &mut R {
    const PAYLOAD: bool = R::PAYLOAD;
    const SHARED: bool = R::SHARED;

    fn keeps_frames(&self) -> bool {
        (**self).keeps_frames()
    }

    #[inline(always)]
    fn record(
        &mut self,
        connection: ConnectionId,
        observation: &Observation<'_>,
        before: &mut Frames,
    ) {
        (**self).record(connection, observation, before);
    }

    fn end(&mut self, connection: ConnectionId, before: &mut Frames) {
        (**self).end(connection, before);
    }
}

#[cfg(feature = "std")]
impl<M, C, S, const PAYLOADS: bool> Records for Shared<Recorder<M, C, S, PAYLOADS>>
where
    M: AsRef<[AtomicU64]>,
    C: Fn() -> u64,
    S: Sink,
{
    const PAYLOAD: bool = PAYLOADS;
    const SHARED: bool = true;

    fn keeps_frames(&self) -> bool {
        lock(self).everything
    }

    #[inline(always)]
    fn record(
        &mut self,
        connection: ConnectionId,
        observation: &Observation<'_>,
        before: &mut Frames,
    ) {
        let mut recorder = lock(self);
        recorder.section.count_frames(core::mem::take(before));
        recorder.record(connection, observation, before);
    }

    fn end(&mut self, connection: ConnectionId, before: &mut Frames) {
        let mut recorder = lock(self);
        recorder.section.count_frames(core::mem::take(before));
        recorder.end(connection, before);
    }
}

#[cfg(feature = "std")]
type Shared<R> = std::sync::Arc<std::sync::Mutex<R>>;

/// A recorder that a panic interrupted still has whole records only.
#[cfg(feature = "std")]
#[inline(always)]
fn lock<R>(recorder: &Shared<R>) -> std::sync::MutexGuard<'_, R> {
    recorder
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A recorder for each of a region's sections, for any number of connections.
///
/// Each new connection is given the recorder that the fewest have, and shares it
/// through a lock. With about as many as the CPU has cores, which is what
/// [`Layout::per_core`](super::Layout::per_core) lays out, connections seldom wait
/// for one another, and the memory stays the same however many there are.
///
/// A few connections that are very fast can have a section each instead, without
/// a lock: a [`Recording`] over a [`Recorder`] of its own.
#[cfg(feature = "std")]
#[derive(Debug)]
pub struct Recorders<R> {
    all: Vec<Shared<R>>,
}

#[cfg(feature = "std")]
impl<M, C, S, const PAYLOADS: bool> Recorders<Recorder<M, C, S, PAYLOADS>>
where
    M: AsRef<[AtomicU64]> + Clone,
    C: Fn() -> u64,
    S: Sink,
{
    /// `recorder` makes each section's. `None` when something else wrote over the
    /// region.
    pub fn new(
        region: &Region<M>,
        mut recorder: impl FnMut(Section<M>) -> Recorder<M, C, S, PAYLOADS>,
    ) -> Option<Self> {
        let sections = (0..region.layout().sections).map(|index| region.section(index));
        let all = sections
            .map(|section| Some(Shared::new(std::sync::Mutex::new(recorder(section?)))))
            .collect::<Option<_>>()?;
        Some(Self { all })
    }

    /// The observer for one more connection.
    pub fn recording(&self) -> Recording<Shared<Recorder<M, C, S, PAYLOADS>>> {
        // Each connection that has one counts, until it's dropped.
        let recorders = self.all.iter();
        let least_used = recorders.min_by_key(|recorder| Shared::strong_count(recorder));
        let recorder = least_used.expect("a region has a section");
        Recording::new(recorder.clone())
    }

    /// Hand `then` what each holds now, a trace of its own.
    pub fn traces(&self, mut then: impl FnMut(&Trace<'_>)) {
        for recorder in &self.all {
            then(&lock(recorder).trace());
        }
    }
}

/// The observer that records one connection to `R`, a [`Recorder`] of its own or
/// a shared one.
///
/// - **It says when this side is done with the connection,** which is when it's
///   dropped. On a [`Server`](crate::serve::Server), which keeps its observer from
///   one connection to the next, it's also when the next one starts.
/// - **It only takes a shared recorder's lock for what's kept.** Frames that are
///   only counted are added to the totals with the connection's next record.
#[derive(Debug)]
pub struct Recording<R: Records> {
    records: R,
    connection: Option<ConnectionId>,
    keeps_frames: bool,
    frames: Frames,
}

impl<R: Records> Recording<R> {
    pub fn new(records: R) -> Self {
        Self {
            keeps_frames: records.keeps_frames(),
            records,
            connection: None,
            frames: Frames::default(),
        }
    }

    #[cold]
    fn moved_on(&mut self, connection: ConnectionId) {
        if let Some(last) = self.connection.replace(connection) {
            self.records.end(last, &mut self.frames);
        }
    }
}

impl<R: Records> Observer for Recording<R> {
    const PAYLOAD: bool = R::PAYLOAD;

    #[inline(always)]
    fn observe(&mut self, connection: ConnectionId, observation: &Observation<'_>) {
        if self.connection != Some(connection) {
            self.moved_on(connection);
        }
        if R::SHARED && !self.keeps_frames {
            match *observation {
                Observation::Frame { direction, len, .. } => {
                    return self.frames.add(direction, len);
                }
                Observation::Encoding => return,
                _ => {}
            }
        }
        self.records
            .record(connection, observation, &mut self.frames);
    }
}

impl<R: Records> Drop for Recording<R> {
    fn drop(&mut self) {
        if let Some(connection) = self.connection {
            self.records.end(connection, &mut self.frames);
        }
    }
}
