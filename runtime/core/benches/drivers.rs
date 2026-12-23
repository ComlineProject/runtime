// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Instruction-count benchmarks of the blocking drivers: `Client`, `Server`
//! and `Connection`, each around one call to `record` with `small-scalar` as
//! its params, the connection step's.
//!
//! The conformance spec doesn't define these: they're this runtime's own, so
//! a change to the drivers shows here. They're run and gated as `runtime.rs`'s
//! are.
//!
//! **A bench target of their own.** The drivers call what `runtime.rs`
//! measures (`State`, `comline.packed@1`). In one binary with it, the compiler
//! stops inlining what both call, and `runtime.rs`'s benchmarks grow with
//! nothing in the runtime changed.
//!
//! The transport is scripted: `recv` hands back one frame prepared in setup,
//! and `send` keeps the last frame sent, so only the driver's work is counted.

use std::hint::black_box;

use gungraun::{library_benchmark, library_benchmark_group, main};

use comline_runtime::client::Client;
use comline_runtime::connection::{Connection, State};
use comline_runtime::contract::{
    Call, Call1Envelope, Call2Envelope, ConnectionEnvelope, Dispatch, Envelope, Kind, Outcome,
    Peer, Reply, RuntimeError, WireFormat,
};
use comline_runtime::format::Packed;
use comline_runtime::serve::Server;
use comline_runtime::transport::Transport;

mod definitions;

use definitions::{small_scalar, Reading, CONNECTION_CALL, CONNECTION_PROTOCOL};

struct Scripted {
    incoming: Vec<u8>,
    sent: Vec<u8>,
}

impl Scripted {
    fn new(incoming: Vec<u8>) -> Self {
        let sent = Vec::with_capacity(incoming.len() + 64);
        Self { incoming, sent }
    }
}

impl Transport for Scripted {
    fn send(&mut self, frame: &[u8]) -> Result<(), RuntimeError> {
        self.sent.clear();
        self.sent.extend_from_slice(frame);
        Ok(())
    }

    fn recv(&mut self, buf: &mut Vec<u8>) -> Result<(), RuntimeError> {
        buf.clear();
        buf.extend_from_slice(&self.incoming);
        Ok(())
    }
}

/// Answers `CONNECTION_CALL` with an empty `ok`, after decoding its params.
struct Record;

impl Dispatch for Record {
    fn calls(&self) -> &'static [&'static str] {
        &["", CONNECTION_CALL.1]
    }

    fn dispatch<W: WireFormat>(
        &self,
        call: Kind,
        params: &[u8],
        format: &W,
        reply: &mut Reply,
    ) -> Result<(), RuntimeError> {
        assert_eq!(
            call.resolve(self.calls()),
            Some(usize::from(CONNECTION_CALL.0))
        );
        black_box(format.decode::<Reading>(params)?);
        reply.ok(&[]);
        Ok(())
    }
}

fn record_call() -> Call {
    Call::new(CONNECTION_CALL.0, CONNECTION_CALL.1)
}

// ── a client and a server ───────────────────────────────────────────────────

fn client_setup() -> (Client<Scripted, Packed>, Reading) {
    let mut reply = Vec::new();
    Call1Envelope.encode_response_ok(0, &[], &mut reply);
    let client = Client::new_unverified(Scripted::new(reply), Packed);
    (client, small_scalar())
}

#[library_benchmark]
#[bench::call(setup = client_setup)]
fn client_call(input: (Client<Scripted, Packed>, Reading)) -> (Client<Scripted, Packed>, Reading) {
    let (mut client, params) = input;
    let (outcome, _) = client
        .call(record_call(), &params)
        .expect("the call is answered");
    assert!(matches!(outcome, Outcome::Ok(_)));
    black_box(outcome);
    (client, params)
}

fn server_setup() -> (Server<Record, Packed>, Scripted) {
    let mut request = Vec::new();
    Call1Envelope
        .encode_request(record_call(), 0, &small_scalar(), &Packed, &mut request)
        .expect("the request encodes");
    (Server::new(Record, Packed), Scripted::new(request))
}

#[library_benchmark]
#[bench::serve_one(setup = server_setup)]
fn server_serve_one(
    input: (Server<Record, Packed>, Scripted),
) -> (Server<Record, Packed>, Scripted) {
    let (mut server, mut transport) = input;
    assert!(server
        .serve_one(&mut transport)
        .expect("the call is served"));
    black_box(&transport.sent);
    (server, transport)
}

// ── a connection ────────────────────────────────────────────────────────────

fn connection_call_setup() -> (Connection<Scripted, Packed>, Reading) {
    let mut reply = Vec::new();
    Call2Envelope.encode_reply(CONNECTION_PROTOCOL, 0, &Outcome::Ok(&[]), &mut reply);
    let conn = Connection::new_unverified(Scripted::new(reply), Packed);
    (conn, small_scalar())
}

#[library_benchmark]
#[bench::call(setup = connection_call_setup)]
fn connection_call(
    input: (Connection<Scripted, Packed>, Reading),
) -> (Connection<Scripted, Packed>, Reading) {
    let (mut conn, params) = input;
    let (outcome, _) = conn
        .call(CONNECTION_PROTOCOL, record_call(), &params)
        .expect("the call is answered");
    assert!(matches!(outcome, Outcome::Ok(_)));
    black_box(outcome);
    (conn, params)
}

fn connection_serve_setup() -> Connection<Scripted, Packed> {
    let mut request = Vec::new();
    State::default()
        .encode_request(
            &Call2Envelope,
            CONNECTION_PROTOCOL,
            record_call(),
            &small_scalar(),
            &Packed,
            true,
            &mut request,
        )
        .expect("the request encodes");
    let mut conn = Connection::new_unverified(Scripted::new(request), Packed);
    conn.provide(CONNECTION_PROTOCOL, Record)
        .expect("an unverified connection takes any protocol");
    conn
}

#[library_benchmark]
#[bench::serve_one(setup = connection_serve_setup)]
fn connection_serve_one(conn: Connection<Scripted, Packed>) -> Connection<Scripted, Packed> {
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

main!(library_benchmark_groups = [drivers]);
