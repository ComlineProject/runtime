// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Instruction-count benchmarks of what an observer costs the blocking
//! drivers: the calls `drivers.rs` measures, with
//!
//! - `none`: `()`, which observes nothing;
//! - `counter`: a [`Counter`], which keeps numbers;
//! - `events`: an observer that keeps each observation;
//! - `payload`: one that keeps each frame's bytes too;
//! - `recorder`: a [`Recorder`] as it comes, which counts everything and keeps
//!   calls, less its clock;
//! - `shared`: the same behind a lock, as [`Recorders`] has it.
//!
//! **Compare a call's observers here, not with `drivers.rs`.** Each call is
//! one function, compiled for every observer in this one binary, so what
//! differs between its counts is the observer. What the copies share isn't
//! inlined here and is in `drivers.rs`, where `()` is the only observer.

use std::hint::black_box;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

use gungraun::{library_benchmark, library_benchmark_group, main, LibraryBenchmarkConfig};

use comline_runtime::contract::{ConnectionId, Outcome, Peer};
use comline_runtime::observe::{Counter, Observation, Observer};
use comline_runtime::trace::{Clock, Header, Layout, Recorder, Recorders, Recording, Region};

mod definitions;
mod scripted;

use definitions::{Reading, CONNECTION_PROTOCOL, COUNT_COPIES_AS_LOOPS};
use scripted::{
    calling, client, record_call, server, serving, Scripted, ScriptedClient, ScriptedConnection,
    ScriptedServer,
};

/// Keeps every observation, and with `PAYLOAD` every frame's bytes, in room
/// made in setup: what a recorder does, less its clock.
struct Kept<const PAYLOAD: bool> {
    observations: Vec<(ConnectionId, Observation<'static>)>,
    bytes: Vec<u8>,
}

impl<const PAYLOAD: bool> Default for Kept<PAYLOAD> {
    fn default() -> Self {
        Self {
            observations: Vec::with_capacity(16),
            bytes: Vec::with_capacity(1024),
        }
    }
}

impl<const P: bool> Observer for Kept<P> {
    const PAYLOAD: bool = P;

    fn observe(&mut self, connection: ConnectionId, observation: &Observation<'_>) {
        // Taken apart and put together: a frame's bytes are only borrowed.
        let kept = match *observation {
            Observation::Frame {
                direction,
                len,
                bytes,
            } => {
                if let Some(bytes) = bytes {
                    self.bytes.extend_from_slice(bytes);
                }
                Observation::Frame {
                    direction,
                    len,
                    bytes: None,
                }
            }
            Observation::Encoding => Observation::Encoding,
            Observation::CallSent {
                request_id,
                protocol,
                call,
                one_way,
                len,
            } => Observation::CallSent {
                request_id,
                protocol,
                call,
                one_way,
                len,
            },
            Observation::ReplyReceived {
                request_id,
                outcome,
            } => Observation::ReplyReceived {
                request_id,
                outcome,
            },
            Observation::RequestReceived {
                request_id,
                protocol,
                call,
            } => Observation::RequestReceived {
                request_id,
                protocol,
                call,
            },
            Observation::Handled {
                request_id,
                outcome,
            } => Observation::Handled {
                request_id,
                outcome,
            },
            _ => panic!("not one of these calls' observations"),
        };
        self.observations.push((connection, kept));
    }
}

type Memory = Arc<[AtomicU64]>;
type Standing = Recorder<Memory, fn() -> u64>;

/// A region of one section, and a clock that stands still.
fn region() -> Region<Memory> {
    let header = Header {
        region: true,
        payloads: false,
        process: 0,
        clock: Clock::None,
        clock_id: [0; 16],
        ticks_per_second: 0,
        started: 0,
        started_unix: 0,
        runtime: "",
        runtime_version: "",
        program: None,
    };
    let layout = Layout {
        ring_size: 4096,
        ..Layout::default()
    };
    let words = layout.words(&header).expect("it can be laid out");
    let memory = (0..words).map(|_| AtomicU64::new(0)).collect();
    Region::new(memory, &header, layout).expect("the memory fits")
}

/// A [`Recorder`] of the connection's own.
struct Recorded(Recording<Standing>);

impl Default for Recorded {
    fn default() -> Self {
        let section = region().section(0).expect("there's one");
        Self(Recording::new(Recorder::new(section, still as fn() -> u64)))
    }
}

impl Observer for Recorded {
    #[inline(always)]
    fn observe(&mut self, connection: ConnectionId, observation: &Observation<'_>) {
        self.0.observe(connection, observation);
    }
}

/// One of [`Recorders`], which others may have too.
struct Shared(Recording<Arc<Mutex<Standing>>>);

impl Default for Shared {
    fn default() -> Self {
        let recorders = Recorders::new(&region(), |section| {
            Recorder::new(section, still as fn() -> u64)
        });
        Self(recorders.expect("the region is whole").recording())
    }
}

fn still() -> u64 {
    0
}

impl Observer for Shared {
    #[inline(always)]
    fn observe(&mut self, connection: ConnectionId, observation: &Observation<'_>) {
        self.0.observe(connection, observation);
    }
}

type Events = Kept<false>;
type Payload = Kept<true>;

#[library_benchmark]
#[bench::none(setup = client::<()>)]
#[bench::counter(setup = client::<Counter>)]
#[bench::events(setup = client::<Events>)]
#[bench::payload(setup = client::<Payload>)]
#[bench::recorder(setup = client::<Recorded>)]
#[bench::shared(setup = client::<Shared>)]
fn client_call<O: Observer>(input: (ScriptedClient<O>, Reading)) -> (ScriptedClient<O>, Reading) {
    let (mut client, params) = input;
    let (outcome, _) = client
        .call(record_call(), &params)
        .expect("the call is answered");
    assert!(matches!(outcome, Outcome::Ok(_)));
    black_box(outcome);
    (client, params)
}

#[library_benchmark]
#[bench::none(setup = server::<()>)]
#[bench::counter(setup = server::<Counter>)]
#[bench::events(setup = server::<Events>)]
#[bench::payload(setup = server::<Payload>)]
#[bench::recorder(setup = server::<Recorded>)]
#[bench::shared(setup = server::<Shared>)]
fn server_serve_one<O: Observer>(
    input: (ScriptedServer<O>, Scripted),
) -> (ScriptedServer<O>, Scripted) {
    let (mut server, mut transport) = input;
    assert!(server
        .serve_one(&mut transport)
        .expect("the call is served"));
    black_box(&transport.sent);
    (server, transport)
}

#[library_benchmark]
#[bench::none(setup = calling::<()>)]
#[bench::counter(setup = calling::<Counter>)]
#[bench::events(setup = calling::<Events>)]
#[bench::payload(setup = calling::<Payload>)]
#[bench::recorder(setup = calling::<Recorded>)]
#[bench::shared(setup = calling::<Shared>)]
fn connection_call<O: Observer>(
    input: (ScriptedConnection<O>, Reading),
) -> (ScriptedConnection<O>, Reading) {
    let (mut conn, params) = input;
    let (outcome, _) = conn
        .call(CONNECTION_PROTOCOL, record_call(), &params)
        .expect("the call is answered");
    assert!(matches!(outcome, Outcome::Ok(_)));
    black_box(outcome);
    (conn, params)
}

#[library_benchmark]
#[bench::none(setup = serving::<()>)]
#[bench::counter(setup = serving::<Counter>)]
#[bench::events(setup = serving::<Events>)]
#[bench::payload(setup = serving::<Payload>)]
#[bench::recorder(setup = serving::<Recorded>)]
#[bench::shared(setup = serving::<Shared>)]
fn connection_serve_one<O: Observer>(conn: ScriptedConnection<O>) -> ScriptedConnection<O> {
    let mut conn = conn;
    assert!(conn.serve_one().expect("the call is served"));
    conn
}

library_benchmark_group!(
    name = observers,
    benchmarks = [
        client_call,
        server_serve_one,
        connection_call,
        connection_serve_one
    ]
);

main!(
    config =
        LibraryBenchmarkConfig::default().env(COUNT_COPIES_AS_LOOPS.0, COUNT_COPIES_AS_LOOPS.1),
    library_benchmark_groups = [observers]
);
