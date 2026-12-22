// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// The conformance vectors, replayed through the wasm32 build by way of
// `comline.mjs`: the cases `examples/export_vectors.rs` writes out, with the
// checks `tests/vectors.rs` makes from Rust and `tests/c/vectors.c` makes
// from C. The export's module doc gives the line format and what each op
// does; each `case*` below follows the function of the same name in
// `tests/vectors.rs`.
//
//     node --test runtime/ffi/js/test/vectors.test.mjs
//
// The whole replay runs once per way of loading the module (`LOADERS`), so
// each is proven on every case. Every encode is sized by `encodeBound`: with
// everything the frame holds given, the bound must be the exact size the
// ABI writes, so the encode never needs a retry; with only the lengths, it
// must be no smaller.
//
// `COMLINE_VECTORS` is the export's directory and `COMLINE_WASM` the module;
// they default to `ffi-vectors` and the `wasm` profile's wasm32 build under
// `CARGO_TARGET_DIR` (or the repository's `target`). Each file fails on any
// mismatch, a malformed line, or a number of cases other than its header's.
//
// `COMLINE_RESULTS`, when set, is a file to write what each case came to in, in
// `examples/claims.rs`' format. A case passed when it did under every loader.

import { after, before, describe, test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import {
  instantiate,
  instantiateStreaming,
  instantiateSync,
  encodeBound,
  EventFlag,
  EventKind,
  Handshake,
  PREFIX_LEN,
  Side,
  Status,
} from "../comline.mjs";

const ROOT = fileURLToPath(new URL("../../../../", import.meta.url));
const TARGET = process.env.CARGO_TARGET_DIR || join(ROOT, "target");
const VECTORS = process.env.COMLINE_VECTORS || join(TARGET, "ffi-vectors");
const WASM =
  process.env.COMLINE_WASM ||
  join(TARGET, "wasm32-unknown-unknown", "wasm", "comline_runtime_ffi.wasm");
const RESULTS = process.env.COMLINE_RESULTS;

const FILES = [
  "name-hash",
  "handshake-1",
  "handshake-2",
  "outcome",
  "envelope-call1",
  "envelope-call2",
  "envelope-call3",
  "envelope-jsonrpc",
  "stream",
];

/** How a case went through the ABI, as `tests/vectors.rs` counts it. */
const FULL = "full";
const ID_PATCHED = "id-patched";
const OTHER_KIND = "rejected as the other kind";
const READ_ONLY = "read only";
const NOT_MAPPED = "not mapped";

const bytes = readFileSync(WASM);
const served = (type) => new Response(bytes, { headers: { "content-type": type } });

/** Every way of loading the module, each run on every case. */
const LOADERS = {
  "instantiate (bytes)": () => instantiate(bytes),
  "instantiate (module)": () => instantiate(new WebAssembly.Module(bytes)),
  "instantiateSync (bytes)": async () => instantiateSync(bytes),
  "instantiateSync (module)": async () => instantiateSync(new WebAssembly.Module(bytes)),
  "instantiateStreaming": () => instantiateStreaming(served("application/wasm")),
  "instantiateStreaming (from bytes)": () =>
    instantiateStreaming(Promise.resolve(served("application/octet-stream"))),
};

/** The instance the cases below run on: each loader's in turn. */
let comline;

/** A failed check: the replay records it against the case and goes on. */
class Mismatch extends Error {}

function check(ok, why) {
  if (!ok) throw new Mismatch(typeof why === "function" ? why() : why);
}

// ── fields ─────────────────────────────────────────────────────────────────

function bytesField(field) {
  if (field === "-") return new Uint8Array(0);
  check(/^(?:[0-9a-f]{2})+$/.test(field), `not hex: ${field}`);
  return Uint8Array.from(field.match(/../g), (h) => parseInt(h, 16));
}

/** A decimal field up to `max` (a BigInt). */
function u64Field(field, max = 0xffff_ffff_ffff_ffffn) {
  check(/^[0-9]+$/.test(field), `not a decimal: ${field}`);
  const v = BigInt(field);
  check(v <= max, `${field} is over ${max}`);
  return v;
}

const numField = (field, max) => Number(u64Field(field, BigInt(max)));

const hex = (b) => (b.length ? Buffer.from(b).toString("hex") : "-");

function sameBytes(got, want, what = "bytes") {
  check(
    got !== undefined && got.length === want.length && got.every((b, i) => b === want[i]),
    () => `${what}: got ${got ? hex(got) : "nothing"}, want ${hex(want)}`,
  );
}

/** The bytes a span names in `input`, when it lies inside it. */
function at(input, span) {
  check(span.offset + span.len <= input.length, () => {
    return `span ${span.offset}+${span.len} outside a ${input.length}-byte input`;
  });
  return input.subarray(span.offset, span.offset + span.len);
}

// ── the ABI, wrapped as tests/common/mod.rs wraps it ───────────────────────

/** No handshake, message mode, room for 16 waiting calls. */
function plain(envelope) {
  return {
    envelope,
    wireFormat: "json@1",
    irHash: 0x0102030405060708n,
    capabilities: 0,
    handshake: Handshake.NONE,
    maxWaiting: 16,
  };
}

/** A connection, freed when `body` returns. */
function withConn(setup, body) {
  const { status, connection } = comline.connectionNew(setup);
  check(status === Status.OK, `new gave ${status}`);
  try {
    return body(connection);
  } finally {
    connection.free();
  }
}

/** Spends request ids with one-way calls until the next one is `id`. */
function spendIds(conn, id) {
  for (let expected = 0n; expected < id; expected++) {
    const sent = conn.encodeRequest(0, 0, "spend", false, "null", 256);
    check(sent.status === Status.OK && sent.requestId === expected, () => {
      return `spending id ${expected} gave ${sent.status}, id ${sent.requestId}`;
    });
  }
}

/** A method name span, unescaped through `methodNameUnescape` when the
 * event says it's escaped. */
function methodName(input, ev) {
  const spelled = at(input, ev.callName);
  if (!(ev.flags & EventFlag.NAME_ESCAPED)) return spelled;
  const sized = comline.methodNameUnescape(spelled, 0);
  let needed;
  if (sized.status === Status.BUFFER_TOO_SMALL) needed = sized.written;
  else if (sized.status === Status.OK) needed = 0;
  else throw new Mismatch(`unescape gave ${sized.status}`);
  const out = comline.methodNameUnescape(spelled, needed);
  check(out.status === Status.OK && out.written === needed, () => {
    return `unescape gave ${out.status}, ${out.written} bytes`;
  });
  return out.bytes;
}

/** A reply event holds `(outcome, errorId, body)`. */
function checkReply(input, fed, outcome, errorId, body) {
  check(
    fed.status === Status.OK &&
      fed.event.kind === EventKind.REPLY &&
      fed.event.outcome === outcome &&
      fed.event.errorId === errorId &&
      (fed.event.flags & EventFlag.BODY_ABSENT) === 0,
    () => `feed gave ${JSON.stringify(fed, big)}`,
  );
  sameBytes(at(input, fed.event.body), body, "body");
}

const big = (_, v) => (typeof v === "bigint" ? v.toString() : v);

// ── the cases ──────────────────────────────────────────────────────────────

function caseNameHash(how, f) {
  check(how === "exact" && f.length === 2, "malformed");
  const { status, hash } = comline.nameHash(bytesField(f[0]));
  check(status === Status.OK, `name_hash gave ${status}`);
  const le = new Uint8Array(8);
  new DataView(le.buffer).setBigUint64(0, hash, true);
  sameBytes(le, bytesField(f[1]), "hash");
  return FULL;
}

/** One end's frame against its peer's: OK when they agree. */
function caseHandshakeCheck(how, f) {
  check((how === "exact" || how === "reject") && f.length === 2, "malformed");
  const { status } = comline.handshakeCheck(bytesField(f[0]), bytesField(f[1]));
  const want = how === "reject" ? Status.ERR_HANDSHAKE : Status.OK;
  check(status === want, `check gave ${status}, expected ${want}`);
  return FULL;
}

function caseHandshake(how, f) {
  if (how === "reject") {
    check(f.length === 1, "malformed");
    const frame = bytesField(f[0]);
    const some = comline.handshakeEncode(1n, "json@1", "comline.call@2", 0, 64);
    check(some.status === Status.OK, "a valid frame");
    const checked = comline.handshakeCheck(some.bytes, frame);
    check(checked.status === Status.ERR_HANDSHAKE, `check gave ${checked.status}`);
    check(checked.peer === null, "a frame that doesn't parse gave a peer");
    // And on a connection, as the first frame fed.
    const setup = { ...plain("comline.call@2"), handshake: Handshake.COMLINE };
    withConn(setup, (conn) => {
      const fed = conn.feed(frame);
      check(fed.status === Status.ERR_HANDSHAKE, `feed gave ${fed.status}`);
      check(conn.feed(frame).status === Status.ERR_STATE, "a refused handshake leaves it open");
    });
    return FULL;
  }
  check(how === "exact" && f.length === 6, "malformed");
  const irHash = u64Field(f[0]);
  const [wireFormat, envelope] = [f[1], f[2]];
  const capabilities = numField(f[3], 0xffff_ffff);
  const input = bytesField(f[4]);
  const want = bytesField(f[5]);

  // Encode.
  const tooSmall = comline.handshakeEncode(irHash, wireFormat, envelope, capabilities, 30);
  check(tooSmall.status === Status.BUFFER_TOO_SMALL && tooSmall.written === 31, () => {
    return `30 bytes of room gave ${tooSmall.status}, ${tooSmall.written}`;
  });
  const encoded = comline.handshakeEncode(irHash, wireFormat, envelope, capabilities, 64);
  check(encoded.status === Status.OK, `encode gave ${encoded.status}`);
  sameBytes(encoded.bytes, want, "encoded");

  // Decode: the peer's frame read back holds the input.
  const { status, peer } = comline.handshakeCheck(encoded.bytes, input);
  check(status === Status.OK, `check gave ${status}`);
  const wantPeer = {
    irHash,
    wireFormat: comline.nameHash(wireFormat).hash,
    envelope: comline.nameHash(envelope).hash,
    capabilities,
  };
  check(JSON.stringify(peer, big) === JSON.stringify(wantPeer, big), () => {
    return `decodes to ${JSON.stringify(peer, big)}`;
  });

  // On a connection, when the envelope is a connection envelope.
  if (comline.supports(envelope)) {
    const setup = {
      ...plain(envelope),
      handshake: Handshake.COMLINE,
      irHash,
      wireFormat,
      capabilities,
    };
    withConn(setup, (conn) => {
      const started = conn.start(64);
      check(started.status === Status.OK, `start gave ${started.status}`);
      sameBytes(started.bytes, input, "start");
      const fed = conn.feed(input);
      check(
        fed.status === Status.OK &&
          fed.event.kind === EventKind.HANDSHAKE_OK &&
          fed.event.capabilities === capabilities &&
          fed.consumed === input.length,
        () => `feed gave ${JSON.stringify(fed, big)}`,
      );
    });
  }
  return FULL;
}

/** Encode with `cap` set to `exact`, the bound with everything given,
 * which must be exactly what's written; `loose`, the bound from lengths
 * alone, must be no smaller. */
function sizedEncode(exact, loose, encode) {
  check(loose >= exact, `the loose bound ${loose} is under the exact ${exact}`);
  const encoded = encode(exact);
  check(encoded.status === Status.OK, `encode at the bound ${exact} gave ${encoded.status}`);
  check(encoded.written === exact, `wrote ${encoded.written}, the bound is ${exact}`);
  return encoded;
}

/** An `*Into` encode of a `size`-byte frame: one byte short is
 * `BUFFER_TOO_SMALL` with `size` and leaves the array as it was (the module
 * refuses before it commits an id); then into an array with room to spare,
 * which must be the frame and then the spare bytes untouched. `.check(want,
 * what)` compares the frame. */
function intoEncode(size, encode) {
  if (size > 0) {
    const short = new Uint8Array(size - 1).fill(0xa5);
    const refused = encode(short);
    check(
      refused.status === Status.BUFFER_TOO_SMALL && refused.written === size,
      () => `into ${size - 1} bytes gave ${JSON.stringify(refused, big)}`,
    );
    check(short.every((b) => b === 0xa5), "a refused encode wrote into its array");
  }
  const dest = new Uint8Array(size + 7).fill(0x5a);
  const result = encode(dest);
  check(result.status === Status.OK && result.written === size, () => {
    return `into ${size + 7} bytes gave ${JSON.stringify(result, big)}`;
  });
  check(!("bytes" in result), "an encode into an array also gave bytes");
  check(dest.subarray(size).every((b) => b === 0x5a), "an encode wrote past its frame");
  result.check = (want, what) => sameBytes(dest.subarray(0, size), want, what);
  return result;
}

/** A `comline.call@2` connection waiting on request 0, freed after `body`. */
function waitingOnZero(body) {
  return withConn(plain("comline.call@2"), (conn) => {
    const sent = conn.encodeRequest(0, 0, "", true, new Uint8Array(0), 64);
    check(sent.status === Status.OK && sent.requestId === 0n, () => {
      return `request gave ${sent.status}, id ${sent.requestId}`;
    });
    return body(conn);
  });
}

function caseOutcome(how, f) {
  if (how === "reject") {
    check(f.length === 1, "malformed");
    const frame = bytesField(f[0]);
    const fed = waitingOnZero((conn) => conn.feed(frame));
    check(fed.status === Status.ERR_ENVELOPE, () => `feed gave ${JSON.stringify(fed, big)}`);
    return FULL;
  }
  check(how === "exact" && f.length === 5, "malformed");
  const outcome = numField(f[0], 255);
  const errorId = numField(f[1], 0xffff);
  const body = bytesField(f[2]);
  const frame = bytesField(f[3]);
  const want = bytesField(f[4]);
  withConn(plain("comline.call@2"), (conn) => {
    const reply = { envelope: "comline.call@2", kind: "reply", outcome, bodyLen: body.length };
    const encoded = sizedEncode(
      encodeBound({ ...reply, protocol: 0, requestId: 0n, errorId }),
      encodeBound(reply),
      (cap) => conn.encodeReply(0, 0n, outcome, errorId, body, cap),
    );
    sameBytes(encoded.bytes, want, "encoded");
    intoEncode(want.length, (dest) =>
      conn.encodeReplyInto(dest, 0, 0n, outcome, errorId, body),
    ).check(want, "encoded into");
  });
  const fed = waitingOnZero((conn) => conn.feed(frame));
  checkReply(frame, fed, outcome, errorId, body);
  return FULL;
}

/** A rejected request or response: `feed` refuses it as malformed, or reads
 * it as the other kind of frame. */
function rejectFrame(envelope, frame, isRequest) {
  const fed = withConn(plain(envelope), (conn) => conn.feed(frame));
  if (fed.status !== Status.OK) {
    // A refusal is no response, and has a status of its own.
    check(
      fed.status === Status.ERR_ENVELOPE || fed.status === Status.ERR_PEER_REFUSED,
      `feed gave ${fed.status}`,
    );
    return FULL;
  }
  if (isRequest) {
    check(fed.event.kind !== EventKind.REQUEST, "read a request it must reject");
  } else {
    check(
      fed.event.kind !== EventKind.REPLY && fed.event.kind !== EventKind.STALE,
      "read a reply it must reject",
    );
  }
  return OTHER_KIND;
}

function caseRequest(how, f) {
  if (how === "reject") {
    check(f.length === 2 && comline.supports(f[0]), "malformed");
    return rejectFrame(f[0], bytesField(f[1]), true);
  }
  // `accept` is a frame a connection reads and needn't write.
  const [patched, accept] = [how === "patched", how === "accept"];
  check((patched || accept || how === "exact") && f.length === 10, "malformed");
  const envelope = f[0];
  const isCall = envelope === "comline.call@2" || envelope === "comline.call@3";
  check(isCall || envelope === "jsonrpc@1", `envelope ${envelope}`);
  const protocol = numField(f[1], 0xffff);
  const callId = numField(f[2], 0xffff);
  const method = bytesField(f[3]);
  const oneWay = numField(f[4], 1) === 1;
  const requestId = u64Field(f[5]);
  const drive = u64Field(f[6], 1000n);
  const params = bytesField(f[7]);
  const input = bytesField(f[8]);
  const want = bytesField(f[9]);

  // Encode, at the vector's id when the connection can be driven to it,
  // else at 0, for which the export's bytes are.
  if (!accept) withConn(plain(envelope), (conn) => {
    spendIds(conn, drive);
    // `null` params are left out, which `encodeBound` can't see from a length:
    // it's exact when told there are none.
    const none = new TextDecoder().decode(params) === "null";
    const request = { envelope, kind: "request", bodyLen: none ? 0 : params.length };
    const encoded = sizedEncode(
      encodeBound({
        ...request, protocol, callId, name: method, expectsReply: !oneWay, requestId: drive,
      }),
      encodeBound({ ...request, nameLen: method.length }),
      (cap) => conn.encodeRequest(protocol, callId, method, !oneWay, params, cap),
    );
    if (!oneWay) {
      check(encoded.requestId === drive, `encoded as request ${encoded.requestId}`);
    }
    sameBytes(encoded.bytes, want, "encoded");
    // A one-way call doesn't wait, and a call that expects a reply does.
    const waiting = conn.isWaiting();
    check(waiting.status === Status.OK && waiting.waiting === !oneWay, "waiting");
  });

  // The same encode into a caller's array: the same bytes, the same id.
  if (!accept) withConn(plain(envelope), (conn) => {
    spendIds(conn, drive);
    const into = intoEncode(want.length, (dest) =>
      conn.encodeRequestInto(dest, protocol, callId, method, !oneWay, params),
    );
    into.check(want, "encoded into");
    if (!oneWay) check(into.requestId === drive, `encoded into as request ${into.requestId}`);
  });

  // Decode, on a fresh connection.
  const fed = withConn(plain(envelope), (conn) => conn.feed(input));
  const ev = fed.event;
  check(
    fed.status === Status.OK &&
      ev.kind === EventKind.REQUEST &&
      fed.consumed === input.length &&
      ev.requestId === requestId &&
      ((ev.flags & EventFlag.ONE_WAY) !== 0) === oneWay,
    () => `feed gave ${JSON.stringify(fed, big)}`,
  );
  sameBytes(at(input, ev.frame), input, "frame");
  if (new TextDecoder().decode(params) === "null") {
    // Params that say nothing are left out of the frame.
    check(
      (ev.flags & EventFlag.BODY_ABSENT) !== 0 && ev.body.len === 0,
      () => `feed gave ${JSON.stringify(fed, big)}`,
    );
  } else {
    sameBytes(at(input, ev.body), params, "params");
  }
  if (isCall) {
    check(
      (ev.flags & EventFlag.HAS_PROTOCOL) !== 0 &&
        (ev.flags & EventFlag.CALL_BY_NAME) === 0 &&
        ev.protocol === protocol &&
        ev.callId === callId,
      () => `feed gave ${JSON.stringify(fed, big)}`,
    );
  } else {
    check(
      (ev.flags & EventFlag.HAS_PROTOCOL) === 0 && (ev.flags & EventFlag.CALL_BY_NAME) !== 0,
      () => `feed gave ${JSON.stringify(fed, big)}`,
    );
    sameBytes(methodName(input, ev), method, "method");
  }
  return patched ? ID_PATCHED : FULL;
}

function caseResponse(how, f) {
  if (how === "reject") {
    check(f.length === 2 && comline.supports(f[0]), "malformed");
    return rejectFrame(f[0], bytesField(f[1]), false);
  }
  const accept = how === "accept";
  check((accept || how === "exact") && f.length === 8, "malformed");
  const envelope = f[0];
  check(comline.supports(envelope), `envelope ${envelope}`);
  const protocol = numField(f[1], 0xffff);
  // A reply id too large to wait on isn't exported.
  const requestId = u64Field(f[2], 1000n);
  const outcome = numField(f[3], 255);
  const errorId = numField(f[4], 0xffff);
  const body = bytesField(f[5]);
  const input = bytesField(f[6]);
  const want = bytesField(f[7]);

  // Encode: a reply carries the peer's request id, so nothing to drive.
  if (!accept) withConn(plain(envelope), (conn) => {
    const reply = { envelope, kind: "reply", outcome, bodyLen: body.length };
    const encoded = sizedEncode(
      encodeBound({ ...reply, protocol, requestId, errorId }),
      encodeBound(reply),
      (cap) => conn.encodeReply(protocol, requestId, outcome, errorId, body, cap),
    );
    sameBytes(encoded.bytes, want, "encoded");
    intoEncode(want.length, (dest) =>
      conn.encodeReplyInto(dest, protocol, requestId, outcome, errorId, body),
    ).check(want, "encoded into");
  });

  // Decode, on a connection waiting on the vector's request id.
  withConn(plain(envelope), (caller) => {
    spendIds(caller, requestId);
    const sent = caller.encodeRequest(protocol, 0, "call", true, "null", 256);
    check(sent.status === Status.OK && sent.requestId === requestId, () => {
      return `request gave ${sent.status}, id ${sent.requestId}`;
    });
    const fed = caller.feed(input);
    checkReply(input, fed, outcome, errorId, body);
    check(fed.event.requestId === requestId, `the reply answers ${fed.event.requestId}`);
    const waiting = caller.isWaiting();
    check(waiting.status === Status.OK && waiting.waiting === false, "still waiting");
  });
  return FULL;
}

/** A peer saying it couldn't read a request has its own status, and nothing
 * else has it. */
function casePeerRefusal(how, f) {
  check((how === "exact" || how === "reject") && f.length === 2, "malformed");
  check(comline.supports(f[0]), `envelope ${f[0]}`);
  const frame = bytesField(f[1]);
  const fed = withConn(plain(f[0]), (conn) => conn.feed(frame));
  const refusal = fed.status === Status.ERR_PEER_REFUSED;
  if (how === "reject") check(!refusal, "read as a refusal");
  else {
    check(refusal && fed.consumed === frame.length, () => {
      return `feed gave ${JSON.stringify(fed, big)}`;
    });
  }
  return FULL;
}

/** A `comline.handshake@2` connection with `hello` as its facts, on `comline.call@3`. */
function handshake2Setup(hello, side, scope, newerConsumer, sameVersionDiffers, exchange) {
  return {
    envelope: "comline.call@3",
    wireFormat: "comline.packed@1",
    handshake: Handshake.HANDSHAKE2,
    maxWaiting: 16,
    handshake2: { hello, side, scope, newerConsumer, sameVersionDiffers, exchange },
  };
}

function caseHandshake2Message(how, f) {
  if (how === "reject") {
    check(f.length === 1, "malformed");
    const { status, kind, reason } = comline.handshake2MessageCheck(bytesField(f[0]));
    check(status === Status.ERR_HANDSHAKE && kind === 0 && reason !== 0, `check gave ${status}`);
    return FULL;
  }
  check(how === "exact" && f.length === 3, "malformed");
  const type = numField(f[0], 3);
  const exchange = numField(f[1], 1);
  const frame = bytesField(f[2]);
  const { status, kind, reason } = comline.handshake2MessageCheck(frame);
  check(status === Status.OK && kind === type && reason === 0, `check gave ${status}, kind ${kind}`);
  if (type === 1) {
    // A hello is what a connection given it writes.
    withConn(handshake2Setup(frame, Side.INITIATOR, 0, 0, 0, exchange), (conn) => {
      const hello = conn.start(4096);
      check(hello.status === Status.OK, `start gave ${hello.status}`);
      sameBytes(hello.bytes, frame, "hello");
    });
  }
  return FULL;
}

const joined = (numbers) => (numbers.length ? numbers.join("+") : "-");

/** What the handshake came to, as `tests/common/cases.rs`' `outcome_of` writes
 * it, read through the ABI alone. */
function outcomeOf(conn) {
  const refusal = conn.refusal();
  if (refusal.status === Status.OK) {
    const { reason, side, protocol } = refusal.refusal;
    return `refused/${reason}/${side}/${protocol ?? "-"}`;
  }
  const version = conn.peerVersion(64);
  check(version.status === Status.OK, `peerVersion gave ${version.status}`);
  const protocols = conn.protocols(32);
  check(protocols.status === Status.OK, `protocols gave ${protocols.status}`);
  const rendered = protocols.protocols.map((p) => {
    if (p.reason !== 0) return `${p.number}:r:${p.reason}`;
    const lacks = conn.peerLacks(p.number, 64);
    check(lacks.status === Status.OK, `peerLacks gave ${lacks.status}`);
    return `${p.number}:a:${joined(lacks.numbers)}`;
  });
  const warnings = conn.warnings(32);
  check(warnings.status === Status.OK, `warnings gave ${warnings.status}`);
  const { major, minor, patch } = version.version;
  return (
    `accepted/${major}/${minor}/${patch}/${version.pre || "-"}/` +
    `${rendered.length ? rendered.join(",") : "-"}/${joined(warnings.numbers)}`
  );
}

function caseHandshake2Negotiate(how, f) {
  check(how === "exact" && f.length === 10, "malformed");
  const [side, scope, newer, svd, exchange] = f.slice(0, 5).map((v) => numField(v, 1));
  const local = bytesField(f[5]);
  const first = bytesField(f[6]);
  const input = bytesField(f[7]);
  const want = bytesField(f[8]);
  const outcome = f[9];
  const refused = outcome.startsWith("refused");
  withConn(handshake2Setup(local, side, scope, newer, svd, exchange), (conn) => {
    check(conn.start(4096).status === Status.OK, "start");
    if (first.length) {
      const fed = conn.feed(first);
      check(fed.status === Status.OK, `the first feed gave ${fed.status}`);
      check(conn.start(4096).status === Status.OK, "start after the first feed");
    }
    const fed = conn.feed(input);
    const expected = refused ? Status.ERR_REFUSED : Status.OK;
    check(fed.status === expected, `feed gave ${fed.status}, expected ${expected}`);
    check(fed.consumed === input.length, `consumed ${fed.consumed}`);
    check(((fed.event.flags & EventFlag.SEND) !== 0) === (want.length !== 0), "the SEND flag");
    const reply = conn.start(4096);
    if (refused && want.length === 0) {
      // Nothing left to say: the refusal closed it.
      check(reply.status === Status.ERR_STATE, `start gave ${reply.status}`);
    } else {
      check(reply.status === Status.OK, `start gave ${reply.status}`);
      sameBytes(reply.bytes, want, "reply");
    }
    const got = outcomeOf(conn);
    check(got === outcome, `came to ${got}, expected ${outcome}`);
  });
  return FULL;
}

/** Stream mode, with `max` as the frame limit. */
const streaming = (max) => ({ ...plain("comline.call@2"), stream: true, maxFrame: max });

/** A limit over the ABI's ceiling: the config is refused. */
function caseOverCeiling(how, f) {
  check(how === "refused" && f.length === 1, "malformed");
  const { status, connection } = comline.connectionNew(streaming(u64Field(f[0])));
  connection?.free();
  check(status === Status.ERR_INVALID_ARGUMENT && connection === null, `new gave ${status}`);
  return NOT_MAPPED;
}

/** A prefix over the limit: refused, nothing consumed, and the stream, which
 * can't be read past it, closed. */
function checkTooLarge(conn, input) {
  const fed = conn.feed(input);
  check(fed.status === Status.ERR_FRAME_TOO_LARGE && fed.consumed === 0, () => {
    return `feed gave ${JSON.stringify(fed, big)}`;
  });
  check(conn.feed(input).status === Status.ERR_STATE, "a prefix over the limit leaves it open");
}

/** Bytes with no whole frame at their start: `needed` in all, prefix
 * included, or 0 while the prefix isn't complete. */
function checkNeeds(conn, input, needed) {
  const fed = conn.feed(input);
  check(
    fed.status === Status.NEED_MORE && fed.consumed === 0 && fed.event.frame.len === needed,
    () => `feed gave ${JSON.stringify(fed, big)}, expected ${needed} bytes needed`,
  );
}

function caseStreamPrefix(how, f) {
  const reject = how === "reject";
  check((reject || how === "exact") && f.length === 4, "malformed");
  const setup = streaming(u64Field(f[0]));
  const len = numField(f[1], 0xffff_ffff);
  const prefix = bytesField(f[3]);
  const whole = PREFIX_LEN + len;

  // Read.
  withConn(setup, (conn) => {
    if (reject) checkTooLarge(conn, prefix);
    else if (len === 0) {
      // The whole of an empty frame, which is no envelope's.
      const fed = conn.feed(prefix);
      check(fed.status === Status.ERR_ENVELOPE && fed.consumed === PREFIX_LEN, () => {
        return `feed gave ${JSON.stringify(fed, big)}`;
      });
    } else checkNeeds(conn, prefix, whole);
  });
  if (f[2] === "-") return READ_ONLY;

  // Write, on a connection of its own: a refused prefix closed that one.
  const body = new Uint8Array(numField(f[2], 0xffff_ffff));
  const room = reject ? body.length + 64 : whole;
  const sent = withConn(setup, (conn) => conn.encodeRequest(0, 0, "", true, body, room));
  if (reject) {
    check(sent.status === Status.ERR_FRAME_TOO_LARGE, `encode gave ${sent.status}`);
    return FULL;
  }
  check(sent.status === Status.OK && sent.written === whole, () => {
    return `encode gave ${sent.status}, ${sent.written} bytes`;
  });
  sameBytes(sent.bytes.subarray(0, PREFIX_LEN), prefix, "prefix");
  // Its peer reads it whole.
  const fed = withConn(setup, (peer) => peer.feed(sent.bytes));
  check(
    fed.status === Status.OK &&
      fed.event.kind === EventKind.REQUEST &&
      fed.consumed === whole &&
      fed.event.frame.offset === PREFIX_LEN &&
      fed.event.frame.len === len,
    () => `its peer's feed gave ${JSON.stringify(fed, big)}`,
  );
  return FULL;
}

/** The next frame of `rest` and what's left after it. The frame is no
 * envelope's, so it's refused, and the stream goes on after it. */
function nextFrame(conn, rest) {
  const { status, consumed } = conn.feed(rest);
  check(
    (status === Status.OK || status === Status.ERR_ENVELOPE) &&
      consumed >= PREFIX_LEN &&
      consumed <= rest.length,
    () => `feed gave ${status}, consumed ${consumed} of ${rest.length}`,
  );
  return [rest.subarray(PREFIX_LEN, consumed), rest.subarray(consumed)];
}

function caseStreamSplit(how, f) {
  const setup = streaming(u64Field(f[0]));
  if (how === "reject") {
    check(f.length === 3, "malformed");
    // Whole frames, then one over the limit.
    withConn(setup, (conn) => {
      let rest = bytesField(f[2]);
      for (let left = numField(f[1], 16); left > 0; left--) [, rest] = nextFrame(conn, rest);
      checkTooLarge(conn, rest);
    });
    return FULL;
  }
  check(how === "exact" && f.length >= 5, "malformed");
  const needed = numField(f[1], 0xffff_ffff);
  const frames = f.slice(5);
  check(frames.length === numField(f[4], 16), "malformed");
  withConn(setup, (conn) => {
    let rest = bytesField(f[3]);
    for (const want of frames) {
      let frame;
      [frame, rest] = nextFrame(conn, rest);
      sameBytes(frame, bytesField(want), "frame");
    }
    sameBytes(rest, bytesField(f[2]), "rest");
    checkNeeds(conn, rest, needed);
  });
  // The frames are no envelope's, so no connection writes them.
  return READ_ONLY;
}

/** `comline.call@1`: no ABI operation does it, and the ABI refuses it. */
function caseUnmapped(how, f) {
  check(how === "refused" && f.length === 1, "malformed");
  check(!comline.supports(f[0]), `${f[0]} is supported`);
  const { status, connection } = comline.connectionNew(plain(f[0]));
  connection?.free();
  check(status === Status.ERR_UNKNOWN_ENVELOPE && connection === null, `new gave ${status}`);
  return NOT_MAPPED;
}

const OPS = {
  name_hash: caseNameHash,
  handshake: caseHandshake,
  handshake_check: caseHandshakeCheck,
  handshake2_message: caseHandshake2Message,
  handshake2_negotiate: caseHandshake2Negotiate,
  outcome: caseOutcome,
  request: caseRequest,
  response: caseResponse,
  peer_refusal: casePeerRefusal,
  stream_prefix: caseStreamPrefix,
  stream_split: caseStreamSplit,
  unmapped: caseUnmapped,
  over_ceiling: caseOverCeiling,
};

// ── the results ────────────────────────────────────────────────────────────

/** What each case came to, a word per loader that ran it. */
const results = new Map();

function record(id, result) {
  results.set(id, [...(results.get(id) ?? []), result]);
}

/** A case's one result: the loaders', when every one ran it and they agree,
 * and `failed` otherwise. */
function overall(ran) {
  const agreed = ran.length === Object.keys(LOADERS).length && ran.every((r) => r === ran[0]);
  return agreed ? ran[0] : "failed";
}

if (RESULTS) {
  // Nothing of an earlier run is left, should this one not finish.
  rmSync(RESULTS, { force: true });
  after(() => {
    const lines = [...results].map(([id, ran]) => `${id} ${overall(ran)}\n`);
    mkdirSync(dirname(RESULTS), { recursive: true });
    writeFileSync(RESULTS, `comline-ffi-results 1\n${lines.join("")}end ${lines.length}\n`);
  });
}

// ── the replay ─────────────────────────────────────────────────────────────

/** Replays one export file on `comline`; its counts go to `counts`. */
function replay(feature, counts) {
  const path = join(VECTORS, `${feature}.txt`);
  const text = readFileSync(path, "latin1");
  assert.ok(text.endsWith("\n"), `${path}: unterminated`);
  const [header, ...lines] = text.slice(0, -1).split("\n");
  const head = header.split(" ");
  assert.ok(
    head.length === 4 &&
      head[0] === "comline-ffi-vectors" &&
      head[1] === "3" &&
      head[2] === feature &&
      /^[0-9]+$/.test(head[3]),
    `${path}: not a version 3 export of ${feature}`,
  );
  const expected = Number(head[3]);
  const failures = [];
  let passed = 0;
  for (const line of lines) {
    const [op, id, how, ...fields] = line.split(" ");
    try {
      assert.ok(how !== undefined && OPS[op], `malformed line: ${line.slice(0, 60)}`);
      const ran = OPS[op](how, fields);
      counts[ran]++;
      passed++;
      record(id, ran === NOT_MAPPED ? "unmapped" : "passed");
    } catch (e) {
      failures.push(`${id}: ${e.message}`);
      record(id, "failed");
    }
  }
  if (lines.length !== expected) {
    failures.push(`${path}: replayed ${lines.length} cases, the header says ${expected}`);
  }
  console.log(`${feature}: ${passed}/${expected} passed`);
  assert.deepEqual(failures, []);
}

for (const [loader, load] of Object.entries(LOADERS)) {
  describe(loader, () => {
    const counts = {
      [FULL]: 0, [ID_PATCHED]: 0, [OTHER_KIND]: 0, [READ_ONLY]: 0, [NOT_MAPPED]: 0,
    };
    let instance;
    before(async () => {
      instance = await load();
    });
    for (const feature of FILES) {
      test(feature, () => {
        comline = instance;
        replay(feature, counts);
      });
    }
    after(() => {
      const total = Object.values(counts).reduce((a, b) => a + b, 0);
      console.log(
        `${loader}: ${total} cases: ${counts[FULL]} full, ${counts[ID_PATCHED]} id-patched, ` +
          `${counts[OTHER_KIND]} rejected as the other kind, ${counts[READ_ONLY]} read only, ` +
          `${counts[NOT_MAPPED]} not mapped`,
      );
    });
  });
}
