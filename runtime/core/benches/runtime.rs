// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Instruction-count benchmarks of the runtime, by Callgrind through
//! `iai-callgrind`: the work `runtime/conformance/spec/benches/` defines, so every
//! language measures the same thing.
//!
//! Run them with `cargo bench -p comline-runtime`. They need Valgrind and
//! `iai-callgrind-runner` at the same version as the `iai-callgrind`
//! dev-dependency. CI fails a pull request when one grows by more than 1%,
//! unless it accepts the cost in `accepted-regressions.toml`; see
//! `CONTRIBUTING.md` at the repository's root.
//!
//! Each benchmark's inputs (values, buffers, encoded bytes) are built by a
//! setup function, which isn't measured, and handed back in the result, so
//! dropping them isn't measured either. Encoding writes into a buffer that
//! already has room, as the call system's reused buffer does.

use std::hint::black_box;

use iai_callgrind::{library_benchmark, library_benchmark_group, main};
use serde::de::DeserializeOwned;
use serde::Serialize;

use comline_runtime::client::Client;
use comline_runtime::handshake::v2::{V2, Message, Params};
use comline_runtime::connection::{Connection, Event, State};
use comline_runtime::contract::{
    Call, ConnectionEnvelope, Call2Envelope, Call3Envelope, Call1Envelope, Outcome, Frame, Envelope,
    HandshakeFrame, WireFormat, Dispatch, Kind, Peer, Reply, RuntimeError, ConnectionId,
};
use comline_runtime::observe::{Counter, Observation, Observer};
use comline_runtime::serve::Server;
use comline_runtime::transport::Transport;
use comline_runtime::format::{Json, MsgPack, Packed};
use comline_runtime::envelope::JsonRpcEnvelope;

mod definitions;

use definitions::*;

// ── encode and decode, per format, per shape ────────────────────────────────

#[derive(Debug, Clone, Copy)]
enum Format {
    Json,
    MsgPack,
    Packed,
}

#[inline(always)]
fn encode<T: Serialize>(format: Format, value: &T, out: &mut Vec<u8>) {
    match format {
        Format::Json => Json.encode(value, out),
        Format::MsgPack => MsgPack.encode(value, out),
        Format::Packed => Packed.encode(value, out),
    }
    .expect("bench values encode");
}

#[inline(always)]
fn decode<T: DeserializeOwned>(format: Format, bytes: &[u8]) -> T {
    match format {
        Format::Json => Json.decode(bytes),
        Format::MsgPack => MsgPack.decode(bytes),
        Format::Packed => Packed.decode(bytes),
    }
    .expect("bench bytes decode")
}

fn encoded<T: Serialize>(format: Format, value: &T) -> Vec<u8> {
    let mut out = Vec::new();
    encode(format, value, &mut out);
    out
}

/// A shape's mirror type, and how to build its value.
trait Shape: Serialize + DeserializeOwned {
    fn make() -> Self;
}

impl Shape for Reading {
    fn make() -> Self {
        small_scalar()
    }
}

impl Shape for Profile {
    fn make() -> Self {
        string_heavy()
    }
}

impl Shape for Order {
    fn make() -> Self {
        nested()
    }
}

impl Shape for Vec<Sample> {
    fn make() -> Self {
        large_array()
    }
}

impl Shape for Job {
    fn make() -> Self {
        enum_heavy()
    }
}

/// The value, and room to encode it.
fn shape_encode_setup<T: Shape>(format: Format) -> (Format, T, Vec<u8>) {
    let value = T::make();
    let room = encoded(format, &value).len();
    (format, value, Vec::with_capacity(room))
}

/// The value's bytes.
fn shape_decode_setup<T: Shape>(format: Format) -> (Format, Vec<u8>) {
    (format, encoded(format, &T::make()))
}

/// The encode and decode benchmarks of one shape, `$ty`.
macro_rules! shape_benches {
    ($encode:ident, $decode:ident, $ty:ty) => {
        #[library_benchmark]
        #[bench::json(args = (Format::Json), setup = shape_encode_setup::<$ty>)]
        #[bench::msgpack(args = (Format::MsgPack), setup = shape_encode_setup::<$ty>)]
        #[bench::comline_packed(args = (Format::Packed), setup = shape_encode_setup::<$ty>)]
        fn $encode(input: (Format, $ty, Vec<u8>)) -> ($ty, Vec<u8>) {
            let (format, value, mut out) = input;
            encode(format, &value, &mut out);
            (value, out)
        }

        #[library_benchmark]
        #[bench::json(args = (Format::Json), setup = shape_decode_setup::<$ty>)]
        #[bench::msgpack(args = (Format::MsgPack), setup = shape_decode_setup::<$ty>)]
        #[bench::comline_packed(args = (Format::Packed), setup = shape_decode_setup::<$ty>)]
        fn $decode(input: (Format, Vec<u8>)) -> ($ty, Vec<u8>) {
            let (format, bytes) = input;
            let value: $ty = decode(format, &bytes);
            (value, bytes)
        }
    };
}

shape_benches!(encode_small_scalar, decode_small_scalar, Reading);
shape_benches!(encode_string_heavy, decode_string_heavy, Profile);
shape_benches!(encode_nested, decode_nested, Order);
shape_benches!(encode_large_array, decode_large_array, Vec<Sample>);
shape_benches!(encode_enum_heavy, decode_enum_heavy, Job);

library_benchmark_group!(
    name = formats;
    benchmarks =
        encode_small_scalar, decode_small_scalar,
        encode_string_heavy, decode_string_heavy,
        encode_nested, decode_nested,
        encode_large_array, decode_large_array,
        encode_enum_heavy, decode_enum_heavy
);

// ── envelope encode and decode, per envelope, per payload size ────────────────

const _: () = assert!(
    PAYLOAD_SIZES[0] == 16
        && PAYLOAD_SIZES[1] == 256
        && PAYLOAD_SIZES[2] == 4096
        && PAYLOAD_SIZES[3] == 65536,
    "the bench ids below name the sizes"
);

/// The payload, and room for the frame around it.
fn encode_setup(size: usize) -> (Vec<u8>, Vec<u8>) {
    (payload(size), Vec::with_capacity(size + 64))
}

fn call1_frame(size: usize) -> Vec<u8> {
    let mut out = Vec::new();
    Call1Envelope.encode_response_ok(FRAME_REQUEST_ID, &payload(size), &mut out);
    out
}

fn call2_frame(size: usize) -> Vec<u8> {
    let mut out = Vec::new();
    Call2Envelope.encode_reply(
        FRAME_PROTOCOL,
        FRAME_REQUEST_ID,
        &Outcome::Ok(&payload(size)),
        &mut out,
    );
    out
}

fn call3_frame(size: usize) -> Vec<u8> {
    let mut out = Vec::new();
    Call3Envelope.encode_reply(
        FRAME_PROTOCOL,
        FRAME_REQUEST_ID,
        &Outcome::Ok(&payload(size)),
        &mut out,
    );
    out
}

fn jsonrpc1_frame(size: usize) -> Vec<u8> {
    let mut out = Vec::new();
    Envelope::encode_response_ok(&JsonRpcEnvelope, FRAME_REQUEST_ID, &payload(size), &mut out);
    out
}

#[library_benchmark]
#[bench::b16(args = (16), setup = encode_setup)]
#[bench::b256(args = (256), setup = encode_setup)]
#[bench::b4096(args = (4096), setup = encode_setup)]
#[bench::b65536(args = (65536), setup = encode_setup)]
fn encode_call1(input: (Vec<u8>, Vec<u8>)) -> (Vec<u8>, Vec<u8>) {
    let (payload, mut out) = input;
    Call1Envelope.encode_response_ok(FRAME_REQUEST_ID, &payload, &mut out);
    (payload, out)
}

#[library_benchmark]
#[bench::b16(args = (16), setup = encode_setup)]
#[bench::b256(args = (256), setup = encode_setup)]
#[bench::b4096(args = (4096), setup = encode_setup)]
#[bench::b65536(args = (65536), setup = encode_setup)]
fn encode_call2(input: (Vec<u8>, Vec<u8>)) -> (Vec<u8>, Vec<u8>) {
    let (payload, mut out) = input;
    Call2Envelope.encode_reply(
        FRAME_PROTOCOL,
        FRAME_REQUEST_ID,
        &Outcome::Ok(&payload),
        &mut out,
    );
    (payload, out)
}

#[library_benchmark]
#[bench::b16(args = (16), setup = encode_setup)]
#[bench::b256(args = (256), setup = encode_setup)]
#[bench::b4096(args = (4096), setup = encode_setup)]
#[bench::b65536(args = (65536), setup = encode_setup)]
fn encode_call3(input: (Vec<u8>, Vec<u8>)) -> (Vec<u8>, Vec<u8>) {
    let (payload, mut out) = input;
    Call3Envelope.encode_reply(
        FRAME_PROTOCOL,
        FRAME_REQUEST_ID,
        &Outcome::Ok(&payload),
        &mut out,
    );
    (payload, out)
}

#[library_benchmark]
#[bench::b16(args = (16), setup = encode_setup)]
#[bench::b256(args = (256), setup = encode_setup)]
#[bench::b4096(args = (4096), setup = encode_setup)]
#[bench::b65536(args = (65536), setup = encode_setup)]
fn encode_jsonrpc1(input: (Vec<u8>, Vec<u8>)) -> (Vec<u8>, Vec<u8>) {
    let (payload, mut out) = input;
    Envelope::encode_response_ok(&JsonRpcEnvelope, FRAME_REQUEST_ID, &payload, &mut out);
    (payload, out)
}

#[library_benchmark]
#[bench::b16(args = (16), setup = call1_frame)]
#[bench::b256(args = (256), setup = call1_frame)]
#[bench::b4096(args = (4096), setup = call1_frame)]
#[bench::b65536(args = (65536), setup = call1_frame)]
fn decode_call1(frame: Vec<u8>) -> Vec<u8> {
    let decoded = Call1Envelope.decode_response(&frame);
    assert!(matches!(decoded, Some((FRAME_REQUEST_ID, Outcome::Ok(_)))));
    black_box(decoded);
    frame
}

#[library_benchmark]
#[bench::b16(args = (16), setup = call2_frame)]
#[bench::b256(args = (256), setup = call2_frame)]
#[bench::b4096(args = (4096), setup = call2_frame)]
#[bench::b65536(args = (65536), setup = call2_frame)]
fn decode_call2(frame: Vec<u8>) -> Vec<u8> {
    let decoded = Call2Envelope.decode(&frame);
    assert!(matches!(
        decoded,
        Some(Frame::Reply {
            request_id: FRAME_REQUEST_ID,
            outcome: Outcome::Ok(_),
            ..
        })
    ));
    black_box(decoded);
    frame
}

#[library_benchmark]
#[bench::b16(args = (16), setup = call3_frame)]
#[bench::b256(args = (256), setup = call3_frame)]
#[bench::b4096(args = (4096), setup = call3_frame)]
#[bench::b65536(args = (65536), setup = call3_frame)]
fn decode_call3(frame: Vec<u8>) -> Vec<u8> {
    let decoded = Call3Envelope.decode(&frame);
    assert!(matches!(
        decoded,
        Some(Frame::Reply {
            request_id: FRAME_REQUEST_ID,
            outcome: Outcome::Ok(_),
            ..
        })
    ));
    black_box(decoded);
    frame
}

#[library_benchmark]
#[bench::b16(args = (16), setup = jsonrpc1_frame)]
#[bench::b256(args = (256), setup = jsonrpc1_frame)]
#[bench::b4096(args = (4096), setup = jsonrpc1_frame)]
#[bench::b65536(args = (65536), setup = jsonrpc1_frame)]
fn decode_jsonrpc1(frame: Vec<u8>) -> Vec<u8> {
    let decoded = Envelope::decode_response(&JsonRpcEnvelope, &frame);
    assert!(matches!(decoded, Some((FRAME_REQUEST_ID, Outcome::Ok(_)))));
    black_box(decoded);
    frame
}

library_benchmark_group!(
    name = envelopes;
    benchmarks =
        encode_call1, decode_call1,
        encode_call2, decode_call2,
        encode_call3, decode_call3,
        encode_jsonrpc1, decode_jsonrpc1
);

// ── the handshake ───────────────────────────────────────────────────────────

fn handshake_frame() -> HandshakeFrame {
    HandshakeFrame::new(
        HANDSHAKE_IR_HASH,
        HANDSHAKE_WIRE_FORMAT,
        HANDSHAKE_ENVELOPE,
        HANDSHAKE_CAPABILITIES,
    )
}

fn handshake_bytes() -> Vec<u8> {
    let mut out = Vec::new();
    handshake_frame().encode(&mut out);
    out
}

fn handshake_encode_setup() -> (HandshakeFrame, Vec<u8>) {
    (
        handshake_frame(),
        Vec::with_capacity(handshake_bytes().len()),
    )
}

fn handshake_pair() -> (HandshakeFrame, HandshakeFrame) {
    (handshake_frame(), handshake_frame())
}

#[library_benchmark]
#[bench::frame(setup = handshake_encode_setup)]
fn handshake_encode(input: (HandshakeFrame, Vec<u8>)) -> Vec<u8> {
    let (frame, mut out) = input;
    frame.encode(&mut out);
    out
}

#[library_benchmark]
#[bench::frame(setup = handshake_bytes)]
fn handshake_decode(bytes: Vec<u8>) -> (Option<HandshakeFrame>, Vec<u8>) {
    (HandshakeFrame::decode(&bytes), bytes)
}

#[library_benchmark]
#[bench::frame(setup = handshake_pair)]
fn handshake_check(pair: (HandshakeFrame, HandshakeFrame)) {
    let (ours, theirs) = pair;
    black_box(ours.check(&theirs)).expect("the frames agree");
}

library_benchmark_group!(
    name = handshake;
    benchmarks = handshake_encode, handshake_decode, handshake_check
);

// ── the comline.handshake@2 handshake ─────────────────────────────────────────────────

fn handshake2_message() -> Message {
    Message::Hello(handshake2_hello())
}

fn handshake2_bytes() -> Vec<u8> {
    handshake2_message().to_bytes()
}

fn handshake2_encode_setup() -> (Message, Vec<u8>) {
    (handshake2_message(), Vec::with_capacity(handshake2_bytes().len()))
}

fn handshake2_answer_setup() -> (V2, Vec<u8>) {
    (
        V2::new(Params::default(), handshake2_hello()),
        handshake2_bytes(),
    )
}

#[library_benchmark]
#[bench::hello(setup = handshake2_encode_setup)]
fn handshake2_encode(input: (Message, Vec<u8>)) -> (Message, Vec<u8>) {
    let (message, mut out) = input;
    message.encode(&mut out);
    (message, out)
}

#[library_benchmark]
#[bench::hello(setup = handshake2_bytes)]
fn handshake2_decode(bytes: Vec<u8>) -> Vec<u8> {
    let decoded = Message::decode(&bytes);
    assert!(matches!(decoded, Ok(Message::Hello(_))));
    let _ = black_box(decoded);
    bytes
}

#[library_benchmark]
#[bench::hello(setup = handshake2_answer_setup)]
fn handshake2_answer(input: (V2, Vec<u8>)) -> (V2, Vec<u8>) {
    let (local, peer) = input;
    let step = local.answer_offer(&peer);
    assert!(step.result.is_ok());
    black_box(step);
    (local, peer)
}

library_benchmark_group!(
    name = handshake2;
    benchmarks = handshake2_encode, handshake2_decode, handshake2_answer
);

// ── the connection step ─────────────────────────────────────────────────────

struct Step {
    state: State,
    params: Reading,
    out: Vec<u8>,
    reply: Vec<u8>,
}

fn call(state: &mut State, params: &Reading, out: &mut Vec<u8>) -> u64 {
    state
        .encode_request(
            &Call2Envelope,
            CONNECTION_PROTOCOL,
            Call::new(CONNECTION_CALL.0, CONNECTION_CALL.1),
            params,
            &Packed,
            true,
            out,
        )
        .expect("the call encodes")
}

fn connection_setup() -> Step {
    assert_eq!(CONNECTION_ENVELOPE, Call2Envelope.name());
    assert_eq!(CONNECTION_FORMAT, Packed.name());
    assert_eq!(CONNECTION_PARAMS, "small-scalar");
    let params = small_scalar();
    let mut out = Vec::new();
    let request_id = call(&mut State::default(), &params, &mut out);
    let mut reply = Vec::new();
    Call2Envelope.encode_reply(
        CONNECTION_PROTOCOL,
        request_id,
        &Outcome::Ok(&[]),
        &mut reply,
    );
    Step {
        state: State::default(),
        params,
        out: Vec::with_capacity(out.len()),
        reply,
    }
}

#[library_benchmark]
#[bench::step(setup = connection_setup)]
fn connection_step(step: Step) -> Step {
    let Step {
        mut state,
        params,
        mut out,
        reply,
    } = step;
    let request_id = call(&mut state, &params, &mut out);
    let event = state
        .receive(&Call2Envelope, &reply)
        .expect("the reply is well formed");
    assert!(matches!(event, Event::Reply { request_id: id, .. } if id == request_id));
    black_box(event);
    Step {
        state,
        params,
        out,
        reply,
    }
}

library_benchmark_group!(
    name = connection;
    benchmarks = connection_step
);

// ── the blocking drivers ────────────────────────────────────────────────────
//
// Not defined by the conformance spec: these measure this runtime's own
// blocking `Client`, `Server` and `Connection` around the same call as the
// connection step, so a change to the drivers (an observer hook) shows here.
// The transport is scripted: `recv` hands back one frame prepared in setup,
// and `send` keeps the last frame sent, so only the driver's work is counted.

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
        assert_eq!(call.resolve(self.calls()), Some(usize::from(CONNECTION_CALL.0)));
        black_box(format.decode::<Reading>(params)?);
        reply.ok(&[]);
        Ok(())
    }
}

fn record_call() -> Call {
    Call::new(CONNECTION_CALL.0, CONNECTION_CALL.1)
}

fn client_setup() -> (Client<Scripted, Packed>, Reading) {
    let mut reply = Vec::new();
    Call1Envelope.encode_response_ok(0, &[], &mut reply);
    (Client::new_unverified(Scripted::new(reply), Packed), small_scalar())
}

#[library_benchmark]
#[bench::call(setup = client_setup)]
fn client_call(input: (Client<Scripted, Packed>, Reading)) -> (Client<Scripted, Packed>, Reading) {
    let (mut client, params) = input;
    let (outcome, _) = client.call(record_call(), &params).expect("the call is answered");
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
fn server_serve_one(input: (Server<Record, Packed>, Scripted)) -> (Server<Record, Packed>, Scripted) {
    let (mut server, mut transport) = input;
    assert!(server.serve_one(&mut transport).expect("the call is served"));
    black_box(&transport.sent);
    (server, transport)
}

fn connection_call_setup() -> (Connection<Scripted, Packed>, Reading) {
    let mut reply = Vec::new();
    Call2Envelope.encode_reply(CONNECTION_PROTOCOL, 0, &Outcome::Ok(&[]), &mut reply);
    (Connection::new_unverified(Scripted::new(reply), Packed), small_scalar())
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
    conn.provide(CONNECTION_PROTOCOL, Record).expect("an unverified connection takes any protocol");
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
    name = drivers;
    benchmarks = client_call, server_serve_one, connection_call, connection_serve_one
);

// The same calls, observed: by a `Counter` (the events tier), and by an
// observer that takes frame bytes (the payload tier) and touches each one.

/// The payload tier's observer: reads every frame's bytes it's handed.
#[derive(Default)]
struct Payload {
    bytes: usize,
}

impl Observer for Payload {
    const PAYLOAD: bool = true;

    fn observe(&mut self, _: ConnectionId, observation: &Observation<'_>) {
        if let Observation::Frame { bytes: Some(bytes), .. } = observation {
            self.bytes += black_box(bytes).len();
        }
    }
}

type Observed<O> = Connection<Scripted, Packed, Call2Envelope, O>;
type ObservedServer<O> = Server<Record, Packed, Call1Envelope, O>;

fn connection_call_counted_setup() -> (Observed<Counter>, Reading) {
    let (conn, params) = connection_call_setup();
    (conn.observed(Counter::default()), params)
}

#[library_benchmark]
#[bench::call(setup = connection_call_counted_setup)]
fn connection_call_counted(input: (Observed<Counter>, Reading)) -> (Observed<Counter>, Reading) {
    let (mut conn, params) = input;
    conn.call(CONNECTION_PROTOCOL, record_call(), &params)
        .expect("the call is answered");
    assert_eq!(conn.observer().replies, 1);
    (conn, params)
}

fn connection_call_payload_setup() -> (Observed<Payload>, Reading) {
    let (conn, params) = connection_call_setup();
    (conn.observed(Payload::default()), params)
}

#[library_benchmark]
#[bench::call(setup = connection_call_payload_setup)]
fn connection_call_payload(input: (Observed<Payload>, Reading)) -> (Observed<Payload>, Reading) {
    let (mut conn, params) = input;
    conn.call(CONNECTION_PROTOCOL, record_call(), &params)
        .expect("the call is answered");
    assert!(conn.observer().bytes > 0);
    (conn, params)
}

fn server_counted_setup() -> (ObservedServer<Counter>, Scripted) {
    let (server, transport) = server_setup();
    (server.observed(Counter::default()), transport)
}

#[library_benchmark]
#[bench::serve_one(setup = server_counted_setup)]
fn server_serve_one_counted(
    input: (ObservedServer<Counter>, Scripted),
) -> (ObservedServer<Counter>, Scripted) {
    let (mut server, mut transport) = input;
    assert!(server.serve_one(&mut transport).expect("the call is served"));
    assert_eq!(server.observer().requests, 1);
    (server, transport)
}

fn server_payload_setup() -> (ObservedServer<Payload>, Scripted) {
    let (server, transport) = server_setup();
    (server.observed(Payload::default()), transport)
}

#[library_benchmark]
#[bench::serve_one(setup = server_payload_setup)]
fn server_serve_one_payload(
    input: (ObservedServer<Payload>, Scripted),
) -> (ObservedServer<Payload>, Scripted) {
    let (mut server, mut transport) = input;
    assert!(server.serve_one(&mut transport).expect("the call is served"));
    assert!(server.observer().bytes > 0);
    (server, transport)
}

library_benchmark_group!(
    name = observed;
    benchmarks = connection_call_counted, connection_call_payload,
        server_serve_one_counted, server_serve_one_payload
);

main!(
    library_benchmark_groups = formats,
    envelopes,
    handshake,
    handshake2,
    connection,
    drivers,
    observed
);
