# Fuzzing the reference

Coverage-guided fuzz targets (`cargo-fuzz`, libFuzzer) against
`comline-runtime` and the conformance crate's `TypeSeed`: the Rust runtime is
the reference every other runtime is checked against, so its decoders must be
strict, canonical and panic-free. Three more fuzz the C ABI over it
(`comline-runtime-ffi`), which every non-Rust runtime is built on, and
`sizes_vs_core` the sizes the compiler computes.
[`conformance/tests/properties.rs`](../conformance/tests/properties.rs)
covers the structured side with `proptest` (round trips over random types and
values), and [`conformance/tests/payload.rs`](../conformance/tests/payload.rs)
what a payload can do to the frame around it. Both run on stable with
`cargo test`.

This crate is outside the workspace and needs nightly.

## Running

```sh
cargo install cargo-fuzz --locked
runtime/fuzz/seed-corpus.sh                  # writes runtime/fuzz/corpus/<target>/
cargo +nightly fuzz run --fuzz-dir runtime/fuzz decode_no_panic -- \
    -max_total_time=120 -rss_limit_mb=2048 -malloc_limit_mb=512
```

- Run from the repository root; `--fuzz-dir` points at this crate.
- Pass `--target-dir <dir>` to keep the instrumented build apart from the
  workspace's `target/`: it is built with sanitizer flags, and sharing a
  directory rebuilds both.
- **Always pass `-rss_limit_mb` and `-malloc_limit_mb`.** Bounded allocation is
  part of what `decode_no_panic` checks: a single allocation past
  `-malloc_limit_mb` is a crash, and so is the process passing `-rss_limit_mb`.
- `PROPTEST_CASES=100000 cargo test --release -p comline-runtime-conformance --test properties --test payload`
  is the property tests' long run, and
  `PROPTEST_CASES=100000 cargo test --release -p comline-runtime-ffi --test differential`
  the C ABI's.

## Targets

| Target | Input | Property |
|---|---|---|
| `decode_no_panic` | a format, a type, bytes | `decode_typed` never panics, stays within the memory limits, and anything it accepts passes `check` |
| `packed_canonical` | a type, bytes | bytes that decode as the type in `comline.packed@1` re-encode to exactly themselves |
| `envelope_decode` | bytes | through `comline.call@1` request and response decode, `comline.call@2`, JSON-RPC request, response and connection decode, `Outcome::decode` and `HandshakeFrame::decode`; no panic, and see below |
| `seed_vs_derive` | a format, a mirror, bytes | `TypeSeed` accepts and refuses what the mirror's `serde` derive does, and reads the same value; the mirrors are [`conformance/tests/common`](../conformance/tests/common/mod.rs) |
| `stream_split` | a limit (`u32` LE), bytes | stream framing: `split_frame` never panics and reports exactly what the prefix declares (a frame within the limit and the buffer, `NeedMore` counting the prefix in, `TooLarge` only over the limit); splitting the whole buffer consumes it in order; `put_prefix` refuses only a length over the limit, and what it writes splits back to the same frame |
| `ffi_feed` | a config, then operations (see below) | the C ABI on its own rules: no panic crosses and no handle is poisoned, every status is one the function documents, every span lies inside the frame and the frame inside that `feed`'s input, `NEED_MORE` and `BUFFER_TOO_SMALL` report sizes a retry succeeds with, refusals spend no request id, and nothing allocates after `comline_connection_new` |
| `ffi_vs_core` | `ffi_feed`'s | `ffi_feed`'s checks, and each call made again through `State`, the connection envelopes and `HandshakeFrame` directly, which must give the same status, bytes, request id, `*consumed` and event (spans at the same offsets) |
| `ffi_handshake2` | options, then frames | a `comline.handshake@2` connection under any side and parameters, fed any frames: no panic crosses and no handle is poisoned, every status is one the function documents, `COMLINE_EVENT_SEND` means `start` has a message, and a finished or refused handshake's readers answer |
| `sizes_vs_core` | a type graph, then values | `comline-core`'s byte range for the type in `comline.packed@1`, `msgpack@1` and `json@1` holds every value's real encoded length (and `encoded_len` agrees), and core's least and most witnesses encode to exactly `min` and `max`; see below |

**What `envelope_decode` checks.**
- The binary frames are canonical, so what decodes re-encodes to exactly the
  input.
- Two decoders read a prefix and ignore the rest: a `Fault` outcome (its tag
  alone) and the fixed-size handshake. They behave the same way in
  comline-typescript. Their re-encoding must be a prefix of the input.
- JSON-RPC isn't byte-canonical: whitespace, member order and escapes vary. A
  response or reply is re-encoded and decoded again, and must decode the same.
  JSON-RPC requests are only decoded, since encoding needs a `'static` method
  name.

**What `sizes_vs_core` checks.** The compiler's size rules
([ComlineProject/core#242](https://github.com/ComlineProject/core/pull/242),
the specification's `sizes`), held to the encoders that write the bytes. The
input is its own grammar, [`src/sizes.rs`](src/sizes.rs): a bounded type graph
of up to six declarations, then values.
- **The types** are what the compiler freezes (`TypeRef`s, with a `Lookup`
  over the declarations), so core sizes them as it sizes a package's:
  every primitive including the 128-bit integers and `char`; `char[max N]`,
  `char[N]`, `T[]`, `T[max N]` and `T[N]` with bounds at the tiers where a
  header grows (15/16, 31/32, 127/128, 255/256, 16383/16384, 65535/65536,
  2^21) and past what any header says; structs of up to 20 fields, some
  `optional`; unit enums of up to 200 variants, with names up to 300 bytes;
  aliases; and recursion under `@max_depth` 1 to 4, or none, through an
  `optional` field or an array, as a schema with a value of every type has it.
- **The values** are built by `Gen`, in three styles: the simplest (which
  exists exactly when core sizes the type), a random one, and one at the
  bounds: full-length strings of the worst characters (four-byte UTF-8,
  control characters JSON writes as `\u00XX`), the longest counts, the widest
  numbers (`i128::MIN`, floats with the longest text), present options, the
  last and the longest-named variant. Each is checked to be of the type, then
  encoded with the real format through the conformance crate's `Wire`: its
  length lies in `[min, max]`, and `encoded_len` says the same.
- **The witnesses** are core's least and most values of each type, the root's
  and each declaration's. The least must encode to exactly `min` bytes and the
  most to exactly `max` (unless the range is marked an upper bound), which is
  what makes a range tight, not only sound. How much a witness may take to
  build is bounded, but by what it holds: one of mostly characters may be
  `2^23`, which reaches a string of 2^21 characters (a four-byte varint); one
  of nodes, `2^18`, which reaches a MessagePack array of 65536 items (a
  five-byte header).
- **The tiers the vectors can't store** (a value of megabytes) are the
  deterministic tests of [`tests/sizes.rs`](tests/sizes.rs), which is also the
  proptest twin of the target: random graphs over the same bytes, every
  scalar over its range, a MessagePack array of 65536 items, strings and
  arrays whose length is a three- and a four-byte varint, an enum of 200
  variants, recursion to its limit, and the longest `f32` and `f64` in JSON
  (a scan finds none longer than core's maximum, and reaches it). Run it in
  release: `cargo test --release --manifest-path runtime/fuzz/Cargo.toml --test sizes`.
  `PROPTEST_CASES` raises its count.

A disagreement is one of three things, and which decides what changes: the
sizer (core), a rule in the specification's catalog, or an encoder. A sizer
bug is fixed in core, a rule's in the specification, and an encoder's here,
each with the minimized input as a vector or a unit test.

This crate depends on `comline-core` by git rev, with default features off
(the IR alone, no parser); the runtime library never does.

**What the C ABI targets run.** A `comline_config`, any value allowed (the
supported envelopes, other names, any handshake, mode, ordering, limit and
room), then operations: this side's `start`, `encode_request`,
`encode_reply`, `abandon` and `is_waiting`; frames the peer sends (its
handshake, agreeing or not, and requests and replies the core's envelopes
write, or raw bytes); flipped bytes; and deliveries, which feed what arrived
in arbitrary chunks (stream mode) or a message at a time. The checks are
[`ffi/tests/common/drive/`](../ffi/tests/common/drive/mod.rs), which
[`ffi/tests/differential.rs`](../ffi/tests/differential.rs) also runs on
proptest's sequences; the input grammar is [`src/ffi.rs`](src/ffi.rs).

**The input grammar.** A type is read from the front of the input, one byte
per choice (see [`src/lib.rs`](src/lib.rs)). This is deliberately not a derived
`Arbitrary`: [`examples/seed_corpus.rs`](examples/seed_corpus.rs) writes any
vector's type back in it, so the seeds reach the vectors' shapes.

The generated types have the same bounds as the property tests:
- depth 4;
- up to 6 fields per struct and 5 variants per enum;
- fixed arrays up to 40 over a scalar and up to 4 over anything else;
- names from fixed pools, since the interner leaks one entry per distinct name.

Neither generator produces an array of a type that carries no data (unit,
`T[0]`, a struct of only such fields). Core refuses such a schema
(ComlineProject/core#141, `validation::array-of-dataless-type`). `comline.packed@1`
refuses a count past the bytes left even for such an element, and the vector
`format-packed/reject-count-past-input` pins that.

## Seed corpora

`seed-corpus.sh` runs `examples/seed_corpus.rs`, which writes the following into
`corpus/<target>/`, prefixed as each target reads them:
- every conformance vector's bytes, from `reference_cases()` (the `stream`
  vectors, behind their limit, seed `stream_split`);
- every mirror's samples, in every format;
- for `ffi_handshake2`: the `handshake-2` messages, fed first;
- for `ffi_feed` and `ffi_vs_core`: the `envelope-call2`,
  `envelope-call3` and `envelope-jsonrpc` frames fed to a connection of that envelope, in both
  modes; the `handshake` frames fed to a connection they name; and a whole
  exchange under every envelope, mode, handshake and ordering, so the fuzzer
  starts past the handshake.

`sizes_vs_core` has none: its input is a type graph and values in its own
grammar, which no vector is written in, and the vectors' sizes are what
`tests/sizes.rs` and the conformance crate already run.

The corpora are generated, so they aren't committed (`.gitignore`), and neither
are `artifacts/`.

## CI

[`.github/workflows/fuzz.yml`](../../.github/workflows/fuzz.yml):

- **Every pull request:** each target runs for 60 seconds, seeded from the
  vectors.
- **Every push to `main`, nightly, and by hand:**
  - each target runs for 10 minutes on a corpus cached between runs, with a
    process on every core of the runner (libFuzzer's `-fork=N`, which merges
    what each process finds into the corpus);
  - the property tests run with `PROPTEST_CASES=100000`: the conformance
    crate's, and the C ABI's differential test.

  A failure uploads the crash and opens an issue titled after the target,
  unless one with that title is already open. It doesn't block anyone's pull
  request.

- **All of them:** the `sizes` job runs `tests/sizes.rs`, the proptest twin of
  `sizes_vs_core` and the tiers too large for a vector: on a pull request at
  proptest's default count, otherwise with `PROPTEST_CASES=20000`.

Every run writes [`rust.fuzz.json`](#the-report) as an artifact and to its
summary. A push to `main`, or a manual run there, also commits it to the
[`reports`](https://github.com/ComlineProject/runtime/tree/reports) branch,
where the docs and the Observatory read it:
`https://raw.githubusercontent.com/ComlineProject/runtime/reports/rust.fuzz.json`.
The nightly run doesn't, so each version there is a change to the code. Runs
elsewhere, pull requests included, do a dry run of that publish.

## The report

`rust.fuzz.json`, written by langsframew's
[`report-fuzz`](https://github.com/Kinflou/langsframew/tree/main/.github/actions/report-fuzz)
action (its `fuzz` kind):

```json
{
  "runtime": "rust",
  "commit": "<the commit fuzzed>",
  "toolchain": "rustc 1.100.0-nightly (787af2b8c 2026-08-25)",
  "date": "2026-10-26T03:41:07Z",
  "run": "https://github.com/ComlineProject/runtime/actions/runs/<id>",
  "targets": {
    "decode_no_panic": { "seconds": 600, "executions": 18734210, "corpus": 2841, "findings": 0 }
  },
  "proptest": {
    "cases": 100000,
    "properties": { "json_round_trips": "pass" }
  }
}
```

- `commit`: on `main`, the commit the run checked out; on a pull request, its
  head. `date` is when the report was written, in UTC.
- `targets`: one entry per cargo-fuzz target.
  - `seconds`: how long it fuzzed, from libFuzzer's `Done N runs in S
    second(s)`, or `INFO: exiting: C time: Ss` in fork mode. A run that stops
    on a finding doesn't print that, so it's the step's wall-clock time then.
  - `executions`: `stat::number_of_executed_units` (`-print_final_stats=1`),
    or in fork mode the count on the last `#N: cov: …` line, summed over
    every process.
  - `corpus`: the number of inputs in its corpus after the run.
  - `findings`: the inputs libFuzzer saved (`crash-`, `leak-`, `timeout-`,
    `oom-`, `slow-unit-`). libFuzzer stops at the first, so it's 0 or 1.
  - `error`, only when the target didn't run (it didn't build, or its job
    left no stats); the numbers are `null` then.
- `proptest`: the property tests' long run, or `null` when the run had none (a
  pull request's).
  - `cases`: `PROPTEST_CASES`, which every property runs.
  - `properties`: each test's verdict, `pass` or `fail`.
  - `error`, only when the harness reported no tests.

## A finding becomes a vector

1. **Minimize it.**

   ```sh
   cargo +nightly fuzz tmin --fuzz-dir runtime/fuzz <target> artifacts/<target>/crash-…
   ```

   Proptest shrinks by itself and saves the seed beside the test, in
   `conformance/tests/properties.proptest-regressions` or
   `payload.proptest-regressions`.
2. **Decide whether it's a bug in the runtime or the seed, or in the target.**
   Never weaken an assertion to make a finding go away. If the behaviour is
   intended, the property was wrong, and its doc comment says why.
3. **For a runtime or seed bug:**
   - fix it, with a unit test where the bug is;
   - add the minimized input to `reference_cases()` in
     [`conformance/src/reference/`](../conformance/src/reference/mod.rs) as a
     `found-*` case (a format's go in `found_cases()`), such as
     `format-json/found-f64-exact-digits`. Its expected bytes, value or refusal
     come from the reference like every other case.
   - write it into the vectors with
     `CONFORMANCE_BLESS=1 cargo test -p comline-runtime-conformance`, and
     [propose it to the specification](../conformance/README.md#where-the-vectors-come-from).

   Every runtime that vendors the version with the case checks it on every run.
4. **For behaviour that is intended but was implicit,** pin it with a
   vector, as `format-packed/reject-count-past-input` does.

### Found so far

- `format-json/found-f64-exact-digits`: `serde_json`'s default float parser
  read `4.520618856987477e-279` back one ulp off. `comline-runtime` now
  enables serde_json's `float_roundtrip` feature, which makes float parsing
  slower (serde_json estimates about 2x).
- `format-packed/reject-count-past-input`: `comline.packed@1` couldn't read back an
  array of data-less elements, such as `[Empty {}]`, which is `01`. Core now
  refuses such schemas (ComlineProject/core#141), and the decoder stays strict.
- `envelope-jsonrpc/found-request-method-escaped-slash`,
  `found-request-method-unicode-escapes` and
  `found-request-method-needs-escapes`, found by comline-typescript's
  differential tests (runtime#41): `jsonrpc@1` refused a method name written
  with any escape, such as `"app.Chat\/count"`, and wrote one unescaped, so a
  name with a `"` in it made invalid JSON.
- `envelope-jsonrpc/found-reject-*-invalid-utf8-*`, also from comline-typescript
  (runtime#42): serde_json skips a member it doesn't read without checking its
  UTF-8, so `jsonrpc@1` accepted invalid bytes in `jsonrpc`, `error.message`
  or an unknown member. It now checks the whole frame first.

### Open

- **`jsonrpc@1` decode allocates**, found by
  [`ffi/tests/differential.rs`](../ffi/tests/differential.rs). The C ABI
  promises that nothing allocates after `comline_connection_new`, but the
  envelope parses with serde_json, which allocates for any error (every
  refused frame), to unescape a member name, and to skip or borrow a value
  with brackets inside brackets (`"params":[[1]]`, an everyday frame).
  `ffi/tests/rules.rs` pins it (`jsonrpc_decode_allocates_nothing`, ignored
  until it's fixed), and the C ABI targets allow exactly those cases.
