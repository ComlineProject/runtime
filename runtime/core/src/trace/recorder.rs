use core::sync::atomic::AtomicU64;

use crate::contract::{ConnectionId, OutcomeKind};
use crate::observe::{Observation, Observer};

use super::record::Short;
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
/// It's not an observer itself: a [`Recording`] is, one for each connection.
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
    fn keep_short(&mut self, record: Short, failed: bool) {
        let time = (self.now)();
        self.section.append_short(&record.at(time));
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

    fn record(&mut self, connection: ConnectionId, observation: &Observation<'_>);

    /// This side is done with `connection`.
    fn end(&mut self, connection: ConnectionId);
}

impl<M, C, S, const PAYLOADS: bool> Records for Recorder<M, C, S, PAYLOADS>
where
    M: AsRef<[AtomicU64]>,
    C: Fn() -> u64,
    S: Sink,
{
    const PAYLOAD: bool = PAYLOADS;

    #[inline(always)]
    fn record(&mut self, connection: ConnectionId, observation: &Observation<'_>) {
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
            _ => match record.parts().short(Some(connection)) {
                Some(short) => self.keep_short(short, is_failure(observation)),
                None => self.keep_long(connection, observation),
            },
        }
    }

    fn end(&mut self, connection: ConnectionId) {
        let time = (self.now)();
        self.section.append(&Record::Ended, time, Some(connection));
        self.section.close(connection);
    }
}

impl<R: Records> Records for &mut R {
    const PAYLOAD: bool = R::PAYLOAD;

    #[inline(always)]
    fn record(&mut self, connection: ConnectionId, observation: &Observation<'_>) {
        (**self).record(connection, observation);
    }

    fn end(&mut self, connection: ConnectionId) {
        (**self).end(connection);
    }
}

#[cfg(feature = "std")]
impl<R: Records> Records for std::sync::Arc<std::sync::Mutex<R>> {
    const PAYLOAD: bool = R::PAYLOAD;

    #[inline(always)]
    fn record(&mut self, connection: ConnectionId, observation: &Observation<'_>) {
        self.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record(connection, observation);
    }

    fn end(&mut self, connection: ConnectionId) {
        self.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .end(connection);
    }
}

/// The observer that records one connection to `R`, a [`Recorder`] of its own or
/// a shared one.
///
/// It says when this side is done with the connection, which is when it's
/// dropped. On a [`Server`](crate::serve::Server), which keeps its observer from
/// one connection to the next, it's also when the next one starts.
#[derive(Debug)]
pub struct Recording<R: Records> {
    records: R,
    connection: Option<ConnectionId>,
}

impl<R: Records> Recording<R> {
    pub fn new(records: R) -> Self {
        Self {
            records,
            connection: None,
        }
    }

    #[cold]
    fn moved_on(&mut self, connection: ConnectionId) {
        if let Some(last) = self.connection.replace(connection) {
            self.records.end(last);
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
        self.records.record(connection, observation);
    }
}

impl<R: Records> Drop for Recording<R> {
    fn drop(&mut self) {
        if let Some(connection) = self.connection {
            self.records.end(connection);
        }
    }
}
