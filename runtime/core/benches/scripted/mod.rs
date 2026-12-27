// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! What `drivers.rs` and `observers.rs` set up: a `Client`, a `Server` and a
//! `Connection` at either end of one call to `record` with `small-scalar` as
//! its params, the connection step's, each watched by an `O`.
//!
//! The transport is scripted: `recv` hands back one frame prepared in setup,
//! and `send` keeps the last frame sent, so only the driver's work is counted.

use std::hint::black_box;

use comline_runtime::client::Client;
use comline_runtime::connection::{Connection, State};
use comline_runtime::contract::{
    Call, Call1Envelope, Call2Envelope, ConnectionEnvelope, Dispatch, Envelope, Kind, Outcome,
    Reply, RuntimeError, WireFormat,
};
use comline_runtime::format::Packed;
use comline_runtime::observe::{DefaultObserver, Observer};
use comline_runtime::serve::Server;
use comline_runtime::transport::Transport;

use crate::definitions::{small_scalar, Reading, CONNECTION_CALL, CONNECTION_PROTOCOL};

pub struct Scripted {
    incoming: Vec<u8>,
    pub sent: Vec<u8>,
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
pub struct Record;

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

pub fn record_call() -> Call {
    Call::new(CONNECTION_CALL.0, CONNECTION_CALL.1)
}

pub type ScriptedClient<O = DefaultObserver> = Client<Scripted, Packed, Call1Envelope, O>;
pub type ScriptedServer<O = DefaultObserver> = Server<Record, Packed, Call1Envelope, O>;
pub type ScriptedConnection<O = DefaultObserver> = Connection<Scripted, Packed, Call2Envelope, O>;

/// A client about to call, and the params: the reply is there already.
pub fn client<O: Observer + Default>() -> (ScriptedClient<O>, Reading) {
    let mut reply = Vec::new();
    Call1Envelope.encode_response_ok(0, &[], &mut reply);
    let client = Client::builder(Scripted::new(reply), Packed, Call1Envelope)
        .observer(O::default())
        .unverified();
    (client, small_scalar())
}

/// A server, and the transport the request waits on.
pub fn server<O: Observer + Default>() -> (ScriptedServer<O>, Scripted) {
    let mut request = Vec::new();
    Call1Envelope
        .encode_request(record_call(), 0, &small_scalar(), &Packed, &mut request)
        .expect("the request encodes");
    let server = Server::new(Record, Packed).observed(O::default());
    (server, Scripted::new(request))
}

fn connection<O: Observer + Default>(incoming: Vec<u8>) -> ScriptedConnection<O> {
    Connection::builder(Scripted::new(incoming), Packed, Call2Envelope)
        .observer(O::default())
        .unverified()
}

/// A connection about to call, and the params: the reply is there already.
pub fn calling<O: Observer + Default>() -> (ScriptedConnection<O>, Reading) {
    let mut reply = Vec::new();
    Call2Envelope.encode_reply(CONNECTION_PROTOCOL, 0, &Outcome::Ok(&[]), &mut reply);
    (connection(reply), small_scalar())
}

/// A connection a request waits on.
pub fn serving<O: Observer + Default>() -> ScriptedConnection<O> {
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
    let mut conn = connection(request);
    conn.provide(CONNECTION_PROTOCOL, Record)
        .expect("an unverified connection takes any protocol");
    conn
}
