// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Instruction-count benchmarks of the blocking drivers: `Client`, `Server`
//! and `Connection`, each around one call to `record` with `small-scalar` as
//! its params, the connection step's, over a scripted transport.
//!
//! The conformance spec doesn't define these: they're this runtime's own, so
//! a change to the drivers shows here. They're run and gated as `runtime.rs`'s
//! are.
//!
//! **A bench target of their own.** The drivers call what `runtime.rs`
//! measures (`State`, `comline.packed@1`). In one binary with it, the compiler
//! stops inlining what both call, and `runtime.rs`'s benchmarks grow with
//! nothing in the runtime changed. The same calls with an observer are in
//! `observers.rs` for the same reason. These name none, so they also hold the
//! default to costing nothing in a release build.

use std::hint::black_box;

use gungraun::{library_benchmark, library_benchmark_group, main, LibraryBenchmarkConfig};

use comline_runtime::contract::{Outcome, Peer};

mod definitions;
mod scripted;

use definitions::{Reading, CONNECTION_PROTOCOL, COUNT_COPIES_AS_LOOPS};
use scripted::{
    calling, client, record_call, server, serving, Scripted, ScriptedClient, ScriptedConnection,
    ScriptedServer,
};

#[library_benchmark]
#[bench::call(setup = client)]
fn client_call(input: (ScriptedClient, Reading)) -> (ScriptedClient, Reading) {
    let (mut client, params) = input;
    let (outcome, _) = client
        .call(record_call(), &params)
        .expect("the call is answered");
    assert!(matches!(outcome, Outcome::Ok(_)));
    black_box(outcome);
    (client, params)
}

#[library_benchmark]
#[bench::serve_one(setup = server)]
fn server_serve_one(input: (ScriptedServer, Scripted)) -> (ScriptedServer, Scripted) {
    let (mut server, mut transport) = input;
    assert!(server
        .serve_one(&mut transport)
        .expect("the call is served"));
    black_box(&transport.sent);
    (server, transport)
}

#[library_benchmark]
#[bench::call(setup = calling)]
fn connection_call(input: (ScriptedConnection, Reading)) -> (ScriptedConnection, Reading) {
    let (mut conn, params) = input;
    let (outcome, _) = conn
        .call(CONNECTION_PROTOCOL, record_call(), &params)
        .expect("the call is answered");
    assert!(matches!(outcome, Outcome::Ok(_)));
    black_box(outcome);
    (conn, params)
}

#[library_benchmark]
#[bench::serve_one(setup = serving)]
fn connection_serve_one(conn: ScriptedConnection) -> ScriptedConnection {
    let mut conn = conn;
    assert!(conn.serve_one().expect("the call is served"));
    conn
}

library_benchmark_group!(
    name = drivers,
    benchmarks = [
        client_call,
        server_serve_one,
        connection_call,
        connection_serve_one
    ]
);

main!(
    config = LibraryBenchmarkConfig::default()
        .env(COUNT_COPIES_AS_LOOPS.0, COUNT_COPIES_AS_LOOPS.1),
    library_benchmark_groups = [drivers]
);
