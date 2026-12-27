# Runtime wire conformance

The Rust runtime's proof that it implements the
[Comline specification](https://github.com/ComlineProject/specification): its
byte-exact vectors, the profiles of the official wire names, and the ops
protocol. The case format, the ops, how answers are judged and the spec's
changes are all in the specification's README.

## The vendored spec

[`spec/`](spec/README.md) is the specification at the revision in
[`spec/REV`](spec/REV), unchanged. [`vendor-spec.sh`](vendor-spec.sh) writes
it:

```sh
runtime/conformance/vendor-spec.sh <rev>    # vendor <rev> and pin it
runtime/conformance/vendor-spec.sh --check  # CI: spec/ still matches spec/REV
```

`runner::SPEC_VERSION` is the vendored `spec/VERSION`.

The specification's catalog of names comes with it, as the `comline-catalog`
crate in `spec/rust`. This crate depends on it by path, so it's always the
revision `spec/REV` pins: the profiles' fact names and values are held to it
(`facts_are_the_catalogs`), and `comline-runtime`'s wire-name constants are
too, from a dev-dependency (`runtime/core/tests/catalog.rs`).

What stays here is the Rust runtime's own: [`support/rust.json`](support/rust.json)
and [`reports/rust.json`](reports/rust.json). [`check.sh`](check.sh) vets them
against the vendored specs, and any claims report it's given, such as
[the C ABI's](../ffi/README.md#proving-the-boundary).

## Where the vectors come from

The Rust runtime is the reference implementation. [`src/lib.rs`](src/lib.rs)
computes every case from `comline-runtime`, and `vectors_are_current` fails
when `spec/vectors/` differs. A changed vector is a wire-protocol change.

The spec leads, so a wire change goes:

1. Change the runtime, then write its output into the vendored copy:

   ```sh
   CONFORMANCE_BLESS=1 cargo test -p comline-runtime-conformance
   ```

2. Propose the changed vectors (and profiles, specs, `VERSION` and the
   changelog) to the specification. `vendor-spec.sh --check` fails here until
   it merges.
3. Re-vendor at the merged revision.

A `decode` case's reader type is built through `TypeSeed`
([`src/seed.rs`](src/seed.rs)), which makes exactly the calls a plain `serde`
derive makes, so the cases prove generated code, not a hand-written decoder.
[`tests/seed_vs_derive.rs`](tests/seed_vs_derive.rs) holds it to real
derives, on valid and mutated bytes in every format.

[`tests/properties.rs`](tests/properties.rs) checks the reference's properties
over random types and values with `proptest`, and
[`runtime/fuzz`](../fuzz/README.md) fuzzes it with `cargo-fuzz`. Cases they
find become `found-*` vectors; the fuzz README says how.

`profiles_are_proven` checks that every case each profile fact names exists,
passes against `comline-runtime`, and shows the stated value.

A fact takes a value, or, for a handshake's `schema_comparison`, may be left
out, which reads as the catalog's default (`whole_schema`:
`HandshakeFacts::schema_comparison` gives either). It is shown by cases of its
value's own kind: `whole_schema` by `handshake_check` cases, one agreeing and
one refused for the fingerprint alone (`comline.handshake@1`); `per_protocol` by a
`handshake2_negotiate` that is accepted with one protocol refused for its line
and another accepted (`comline.handshake@2`). A handshake's other facts
(`schema_agreement`, `wire_agreement`) are booleans.

The exception to "computed here" is the `sizes-*` features: their cases (a
type, its byte range, and values that reach the ends of it with the bytes they
encode to) are written in the specification, from a model of the encoders, and
this runtime is what proves them. `run` asks the real encoders to write each
witness's value as its type, requires exactly the witness's bytes, and
requires `WireFormat::encoded_len` to give the witness's length;
`size_rules_are_proven` holds every rule a profile's `sizes` states to cases
that pass. A witness that disagrees with the encoder is a fault in the
specification's vectors, fixed there, unless the encoder is what's wrong.
`tests/properties.rs` checks `encoded_len` against `encode` over random values.

## Traces

`comline.trace@1` isn't part of the wire, so it's in no feature and no claim. Its
cases are in `spec/trace/`, and [`tests/trace.rs`](tests/trace.rs) holds
`comline_runtime::trace` to those a writer answers for: `records`, `headers` and
`writes`. Of `regions`, a reader's, a `Recorder` also has to leave behind the two it
can: `regions/new` and `regions/two-sections`.
[`comline-trace`](../trace) reads traces, and its own tests hold it to every group
a reader answers for.

## Support, and its proof

Rust's claims are in [`support/rust.json`](support/rust.json), held to the
vectors by the specification's rules. `rust_support_is_proven` writes
[`reports/rust.json`](reports/rust.json): the claims, with the cases that
prove each and the level their evidence reached, as a langsframew claims
report written with `langsframew-runner`'s `claims`. The report is
drift-checked like the vectors, and the docs' language reference is rendered
from it.

A supported feature, every case of which passes, is at the level `passes`, or
at `fuzzed` when its claim names what fuzzes it: `fuzzed_by`, targets of
[`runtime/fuzz`](../fuzz/README.md) and property tests as
`proptest/<property>`. The Observatory grants `fuzzed` only if they ran clean in
the fuzz report. A new target or property that exercises a feature belongs in
its claim.

The Observatory has a column per target instead: `claims.yml` runs the same
test on each (`x86_64-linux`, `aarch64-linux`, `aarch64-macos`,
`x86_64-windows`, and emulated or cross-compiled: `s390x-linux`,
`powerpc-linux`, `armv5te-linux`, `i586-linux`, `wasm32-wasip1`) with
`CONFORMANCE_CLAIMS=<path>` and `CONFORMANCE_TARGET=<target>`, which writes what
the cases came to there, a failing one included, and publishes the columns to
`rust.claims.json` as they are measured: a target that couldn't be keeps its last
one. Only `x86_64-linux` is fuzzed, so only its claims are at `fuzzed`.

With no operating system (`thumbv7em-none`, `thumbv6m-none`,
`riscv32imc-none`, `armv4t-none`, `armebv7r-none`) the test can't run, so
[`examples/claims.rs`](examples/claims.rs) asks the corpus's questions of
[`comline-reference`](../reference/README.md#on-bare-metal) on an emulated
core, and judges the answers on the host. There the runtime has no `std`, so
no JSON or MessagePack format: their features are `unsupported`, and an
envelope is `partial` where one of its cases carries MessagePack params. JSON
params are written by the harness ([`src/params.rs`](src/params.rs)), as an
application's own format would.

## The runner as a library

Other crates depend on this one by git rev
(`comline-runtime-conformance`, `runtime/conformance`). Its
[`runner`](src/runner.rs) module:

- `load_corpus(dir)`: `vectors/*.json` and `profiles/*.json` under `dir`, a
  copy of the specification such as `spec/`; `load_vectors(path)` and
  `load_profile(path)` for single files;
- `Corpus::cases_for(profile)`: every case of the features its facts are
  proven from; `Corpus::prove(profile, outcomes)`: each fact, proven or why
  not;
- `questions(case)`, `judge(case, answers)` and `byte_diff(got, expected)`;
- the `Implementation` trait, with `InProcess` (`comline-runtime`) and
  `Lines` (any reader and writer speaking the ops protocol, such as a
  child process's stdout and stdin); `run_all(cases, implementation)`. These
  come with the `langsframew` feature, on by default. Without it (`std`
  alone) a caller runs the implementation itself, as `comline conformance`
  does: `Question::request` and `parse_reply` are the ops protocol's lines.

[`comline-reference`](../reference/README.md) is `comline-runtime` as a
process speaking the ops protocol, for comparing another runtime with the
reference on inputs no vector holds.
