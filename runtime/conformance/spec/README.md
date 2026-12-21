# Comline specification

What every Comline implementation is held to: the wire contract as byte-exact
conformance vectors, the facts each official format, envelope and handshake
states and how they're proven, the formats of these files, and the catalog of
names they share. A runtime, a third-party format, envelope or handshake, or a
tool implements against this repository, and pins it like any other
dependency. Comline's own runtimes do the same.

Version: **0.20** ([`VERSION`](VERSION)). While Comline is in its early days
(0.x), a minor version may change anything, and the change is named in the
pull request that makes it and in [the changes](#changes) below.

## The catalog

[`catalog/`](catalog/readme.md) defines once every name that more than one
program has to agree on: the guarantees, the facts and the values each may
take, the official formats, envelopes and handshakes with their aliases, and the wire features, with
the sets they form. The profiles' facts and `features.json` come from it, and
[`catalog/gen/catalog.json`](catalog/gen/catalog.json) holds it as JSON for
readers without CUE, and the `comline-catalog` crate ([`rust/`](rust)) as
Rust constants. See [the proposal](https://github.com/ComlineProject/docs/pull/162)
and [core#219](https://github.com/ComlineProject/core/issues/219) for what
will read it.

## The corpus

- [`features.json`](features.json), generated from the catalog: the wire
  features, with stable ids:
  `name-hash`, `handshake-1`, `outcome`, `envelope-call1`, `envelope-call2`,
  `envelope-call3`, `handshake-2`, `envelope-jsonrpc`, `stream`, `format-json`, `format-msgpack`,
  `format-packed`, `sizes-packed`, `sizes-msgpack` and `sizes-json`.
- [`codegen.json`](codegen.json), generated from the catalog: the language
  features a generator implements, which each generator's claims are made
  against: `structs`, `enums`, `unions`, `protocols`, `envelope-call3`, ...
- `vectors/<feature>.json`: that feature's cases.
- [`benches/`](benches/README.md): the benchmarks every runtime runs, in the
  same value encoding.
- [`compiler/`](compiler/readme.md): compiler conformance cases, schema
  graphs with the guarantees they give up and the diagnostics a build must
  report, for a compiler or any tool that judges a package.
- [`specs/`](specs/readme.md): the format of each of these files, in CUE, and
  the JSON Schemas generated from it, which each file names in `$schema`.

A case is one operation and the bytes it must produce:

```json
{
  "id": "outcome/err",
  "op": "outcome",
  "input": { "kind": "err", "id": 258, "body": "6669656c6473" },
  "bytes": "0102016669656c6473"
}
```

The ops, and what their `input` holds:

| `op` | `input` | checked |
|---|---|---|
| `name_hash` | `name` | the hash, 8 bytes little-endian |
| `handshake` | `ir_hash`, `wire_format`, `envelope` (names, unhashed), `capabilities` | encode and decode |
| `handshake_check` | one end's `ir_hash`, `wire_format`, `envelope`, `capabilities` | decode: `bytes`, the peer's `comline.handshake@1` frame, is accepted (giving the input back) when the fingerprint, format and envelope agree, and refused when one differs |
| `outcome` | `kind`: `ok` with `payload`, `err` with `id` and `body`, or `fault` | encode and decode |
| `request` | `envelope`, `call_id`, `method`, `request_id`, `format`, `params`, and `one_way` when `true` | encode and decode |
| `response` | `envelope`, `request_id`, and an outcome's fields | encode and decode |
| `peer_refusal` | `envelope` | decode: `bytes` are the peer saying it couldn't read a request, without saying which |
| `encode` | `format`, `value`, and `type` when its bounds matter | encode; a rejection's encode must fail |
| `decode` | `format`, `type`, `value` | decode: `bytes` read as `type` give `value` |
| `stream_prefix` | `len`, `max` | encode and decode: the 4-byte length prefix of a `len`-byte frame under the limit `max` |
| `handshake2_message` | a `comline.handshake@2` message: `type` (`hello`, `answer` or `verdict`) and `message` | encode and decode |
| `handshake2_negotiate` | `step`, and as the step needs `side`, `params`, `local` (this end's hello), `pending`; then `reply` and `result` | decode: `bytes`, the peer's message, run through `step` give exactly `reply` (the message this end sends, or `null`) and `result` (`accepted`, or `refused` with its reason and side) |
| `size` | `format`, `type`, `min`, `max` (`null` for no bound), `witnesses`, and `upper_bound` when `max` is only a bound | encode: every witness's `value`, as `type`, gives its `bytes`, and a witness's length is as the case says (see [Sizes](#sizes)) |
| `stream_split` | `max`, `frames`, `rest`, `needed` | encode and decode: a byte stream of `frames`, each behind its prefix, then `rest` |

- **Encode and decode:** encoding the input gives exactly `bytes`, and decoding
  `bytes` gives the input back.
  - A `comline.call` request carries the call id but not the method name; JSON-RPC
    carries the name but not the id. Decoding takes the other from the input.
  - Decoded request params must be exactly `params` encoded in `format`.
  - `one_way` is a one-way call on a connection: JSON-RPC sends it as a
    notification, with no `id`, and decoding one gives `request_id` `"0"`.
- **`"compare": "json"`:** for bytes that are JSON text (JSON values and
  JSON-RPC frames), the output must equal `bytes` as JSON (RFC 8259) rather
  than byte for byte.
  - Whitespace and member order don't matter.
  - Numbers compare as exact decimals: `1` equals `1.0`, but
    `9007199254740992` doesn't equal `9007199254740993`.
  - The same holds for JSON inside a frame: JSON-RPC params, results and
    error data.
  - Strings compare by the text they hold, however they're escaped:
    `"app.Chat\/count"` equals `"app.Chat/count"`. Most such cases' bytes
    are the reference's own output, but a `found-*` case can spell one
    another way, which every runtime must read.
- **`"expect": "reject"`:** decoding `bytes` must fail. The input then names
  only the envelope, where there is one.
  - An `encode` rejection is a value over its `type`'s bounds: encoding it
    must fail, before anything is written. Its `bytes` are empty and aren't
    decoded.
- **`"expect": "accept"`:** decoding `bytes` must give the input, and nothing
  asks to encode it: a frame a runtime must read but has no reason to write,
  such as one with a member JSON-RPC doesn't name.
- **Stream framing** (`stream`): a frame on a byte stream is
  `[len: u32 LE][len bytes]`, and a runtime refuses a `len` over its limit:
  by default 16 MiB (16,777,216 bytes) in every runtime, and `len == max` is
  accepted.
  - `stream_prefix`: a rejection's bytes are a prefix over `max`, and its
    input is `{len, max}`: decoding the bytes and encoding the input must
    both fail.
  - `stream_split`: decoding splits `bytes` frame by frame under `max`
    (`frames`, hex), until what's left (`rest`) isn't a whole frame.
    `needed` is the bytes that incomplete frame takes in all, prefix
    included, or 0 while its prefix is incomplete. A rejection's bytes
    declare a frame over `max`, possibly after whole frames; its input is
    `{max}`.
  - `len`, `max` and `needed` are plain JSON numbers: they stay below
    2^53.
- **Bytes** are lowercase hex.
- **64-bit integers** (`ir_hash`, `request_id`, `u64` and `i64` values) are
  decimal strings, so a reader that holds JSON numbers as doubles keeps them
  exact.

A `decode` case's bytes were written by a *different* type from the one it
reads into: a struct with a field more or one fewer, fields in another order,
an enum whose variants are ordered differently or that has one more, a wider
integer. They show what a reader generated from today's schema does with what
another version wrote, which is what [profiles](#wire-profiles) are about.
`type` describes the reader so any runtime can build one, in every shape a
generated type can have:
- the scalars `"bool"`, `"u8"` to `"u128"`, `"i8"` to `"i128"`, `"f32"`,
  `"f64"`, `"string"`, `"char"` (one Unicode scalar value) and `"unit"`;
- `{"option": T}`, `{"array": T}` for `T[]`, and `{"fixed": {"of": T, "len": N}}`
  for `T[N]`;
- bounds (core#98): `{"bounded_string": {"max": N}}` for `char[max N]`, at
  most N characters (Unicode scalar values, not bytes);
  `{"bounded_array": {"of": T, "max": N}}` for `T[max N]`; and
  `{"recursive": {"max_depth": D, "of": T}}` for a type that can contain
  itself, under `@max_depth = D`, where `"self"` inside `T` stands for the
  recursive type again. The outermost value is level 1, and a value at level
  D + 1 is refused;
- `{"struct": {"name": "Point", "fields": [["x", "i32"], ["y", "i32"]]}}`;
- `{"enum": {"name": "Color", "variants": ["Red", "Green", "Blue"]}}`.

The reference decodes by that description through `TypeSeed`
([`seed.rs`](https://github.com/ComlineProject/runtime/blob/main/runtime/conformance/src/seed.rs) in the Rust reference). It makes exactly the calls a plain `serde`
derive makes, as generated Rust declares its types, so the cases prove
generated code, not a hand-written decoder.
[`seed_vs_derive.rs`](https://github.com/ComlineProject/runtime/blob/main/runtime/conformance/tests/seed_vs_derive.rs) holds it to real
derives, on valid and mutated bytes in every format.

[`properties.rs`](https://github.com/ComlineProject/runtime/blob/main/runtime/conformance/tests/properties.rs) checks the reference's properties
over random types and values with `proptest`, and
[`runtime/fuzz`](https://github.com/ComlineProject/runtime/blob/main/runtime/fuzz/README.md) fuzzes it with `cargo-fuzz`. Cases they
find become `found-*` vectors; the fuzz README says how.

A value is typed, so a runtime knows which width and shape to encode:
`{"u8": 255}`, `{"u64": "18446744073709551615"}` (and `u128`, `i128`, also as
decimal strings), `{"string": "x"}`, `{"char": "é"}`, `{"tuple": [...]}` for `T[N]`,
`{"unit": null}`,
`{"array": [...]}`, `{"option": null}`,
`{"struct": {"name": "Point", "fields": [["x", {"i32": 1}]]}}` and
`{"unit_variant": {"enum": "Color", "index": 1, "variant": "Green"}}`. A value
encodes the way a generated type of the same shape does: a struct is an object
in JSON and an array in MessagePack.


### Where the vectors come from, and changing the spec

This repository is the authority. A wire change starts here: a pull request
that changes the vectors, profiles or specs, and bumps [`VERSION`](VERSION)
with an entry under [the changes](#changes). Every runtime then follows,
Comline's own included.

The Rust runtime is the reference implementation. Its conformance crate
([`runtime/conformance`](https://github.com/ComlineProject/runtime/blob/main/runtime/conformance)) computes every case from
`comline-runtime`, and its `vectors_are_current` test fails when its output
differs from this repository's vectors at the revision it pins. So a spec
change that moves bytes lands here first, and the reference is changed to
match.

Each implementation vendors this repository at a pinned revision and checks in
CI that its copy hasn't drifted (see [Implementing the spec](#implementing-the-spec)).

## The spec

The case format above (`vectors/*.json`, `profiles/*.json`, the ops, values
and types) and the ops protocol
([`comline-reference`'s README](https://github.com/ComlineProject/runtime/blob/main/runtime/reference/README.md#the-protocol)) are a
public spec, at the version in [`VERSION`](VERSION). Third-party
formats and envelopes ship vectors in this format, and `comline conformance --impl`
drives their implementations over this protocol. While Comline is in its
early days (0.x), a minor version may change anything, and the change is
named in the pull request that makes it. The ops protocol keeps its own
number (`protocol: 2` in a `version` reply), under which ops and reply
fields are only ever added. Protocol 2 (spec 0.17) renamed protocol 1's
envelope names: the `version` reply's `framings`, the `framing` input field and
the `comline2_*` ops.

What an implementation answers, and how its answers are judged:

- It reads request lines on stdin and writes one reply line each on stdout,
  as `comline-reference` does, until stdin ends.
- `version` says what it implements: `protocol`, `ops`, and the wire
  names it ships under `formats` and `envelopes` (namespaced names too,
  `com.acme.lines@1`).
- Each case poses the questions the Rust runner's `runner::questions` lists: a rejection asks
  to decode its bytes (a `stream_prefix` rejection also asks to encode its
  input, which must fail); any other case asks to encode its input (unless
  it's a `decode`, a `handshake_check` or a `handshake2_negotiate`) and to decode its bytes (unless it's a `name_hash` or an
  `encode`). The questions never depend on earlier answers.
- `runner::judge` passes a case when every encode gives its bytes (as JSON,
  for `"compare": "json"`), every decode accepts and gives its input back
  exactly, and a rejection is refused. A `not_implemented` answer makes the
  case not implemented; an `error` fails it.
- A profile fact is proven when every case it names passes and shows its
  value (`fact_shown`). An envelope's `calls` is shown by exact `request` cases
  whose bytes hold the method's name for `by_name` and don't otherwise; whether
  a number is an index or a wire number (`by_index`, `by_id`) isn't in the bytes,
  so the profile's word stands for that. Its `directions` is shown by real frames
  read the other way: for `both`, the bytes of an exact request refused as a
  response and those of an exact response refused as a request, and for `one`,
  such bytes accepted as the other. Its `errors` needs an exact error
  response; a response's input holds only the ordinal, so `by_ordinal` and
  `by_name` rest on the case passing. Its `payload` is shown by requests: an
  exact one with non-JSON params for `opaque`, and for `json`, an exact one with
  JSON params and a refusal of that same frame with non-JSON in their place. Its
  `protocol` is shown by exact `request` cases: for `named`, ones whose `protocol`
  is 128 or more, isn't their `call_id`, and whose bytes hold that number as a
  varint; for `unnamed`, ones whose input has no `protocol`, which decoding their
  bytes gives back without one. A
  format's `output` is shown by exact `encode` cases: all JSON for `json`, and
  at least one not for `bytes`. Its other facts are shown by `decode` cases of the
  `Point` and `Color` shapes the official profiles use. A handshake's facts
  are shown by `handshake_check` cases: one the peer agrees in, accepted,
  and, per thing the fact covers, one differing in only that, refused.
  `schema_comparison` is shown by cases in which the two ends' schemas differ:
  for `per_protocol`, a negotiation (`handshake2_negotiate`) refusing the
  protocol that differs while another is accepted; for `whole_schema`, a
  `handshake_check` refused for the one fingerprint.

### Changes

- **0.20:** `features.json` and the new `codegen.json` are langsframew
  0.7 catalogs of the `comline` project: each names its `project`, a feature
  renamed by 0.17 lists its former ids in `replaces` (`outcome` replaces
  `envelope`, `handshake-1` `handshake`, `envelope-call1`..`3`
  `framing-datagram`..`3`, `envelope-jsonrpc` `framing-jsonrpc`,
  `handshake-2` `handshake-comline2`), and the `fuzzed` level is checked: a
  claim reaches it only when the fuzz targets it names ran clean in a fuzz
  report at most 30 days older than it. `codegen.json` moves the generators'
  catalog here from generation, which checks its features against it.
- **0.19:** reports are [langsframew](https://github.com/Kinflou/langsframew)
  claims reports: `{ format: 1, subjects: [{ name, claims }] }`, one subject
  per runtime, each claim with a `level` and `failing` (empty unless
  partial). `features.json` is a langsframew catalog: the `wire` ladder,
  `passes` then `fuzzed`, and each feature's `requires` (`passes` for all of
  them). See [Support, and its proof](#support-and-its-proof).
- **0.18:** `reference::ambiguous` (core#179): a bare name two `*`s bring in
  from different schemas is an error where it is used, as in Rust, and fine
  where it isn't or where a declaration or a `use` of the name decides which.
  Three new cases in the `references` group.
- **0.17:** the envelope rename (core#341, the
  [Envelopes proposal](https://comlineproject.github.io/docs/proposals/envelopes/)),
  a full rename with no aliases kept for the old names:
  - The layer called framing is the **envelope**, in prose, facts, fields and
    keys: a profile's and a fact's `kind`/`applies_to` `"framing"` is
    `"envelope"`, the catalog's sets `framings` and `framing_facts` are
    `envelopes` and `envelope_facts` (`sets::ENVELOPES`,
    `sets::ENVELOPE_FACTS`, `Kind::Envelope` in the crate), and the
    conformance field `"framing"` (in `handshake`, `handshake_check`,
    `request`, `response` and `peer_refusal` inputs) is `"envelope"`, as is
    the `version` reply's `framings`. Framing now means only the stream prefix
    (`stream`), which keeps the word.
  - The ops protocol is **2** (`protocol: 2` in a `version` reply): protocol 1
    promised only additions, and the `version` reply's `framings`, the
    `framing` input field and the `comline2_*` ops are renamed.
  - A reply's envelope (the outcome byte `00`/`01`/`02` and what follows) is
    the **outcome**: feature and op `envelope` are `outcome`, so
    `vectors/envelope.json` is `vectors/outcome.json` and its cases
    `outcome/*`; the `*-without-envelope` cases are `*-without-outcome`.
  - Wire names: `datagram@1`, `@2`, `@3` (and `@4`, unbuilt) are
    `comline.call@1` to `@4`; `comline@1` and `comline@2` are
    `comline.handshake@1` and `@2`; `packed@1` is `comline.packed@1`.
    `jsonrpc@1`, `json@1` and `msgpack@1`, and `jsonrpc@1`'s aliases, keep
    their names. The aliases `datagram` and `comline.datagram` are removed.
    Every renamed encoding has a `frozen_as` with its old name
    (`comline.call@1` keeps `datagram`), since core's stored IR keeps the old
    spellings until a later IR format step; a frozen spelling is no longer
    required to be an alias, and isn't accepted as one: the new
    `sets.frozen` (`sets::FROZEN`, and `thaw` in the crate) maps each to its
    wire name, and `resolve` no longer reads it.
  - Profiles: `profiles/datagram@N.json` are `profiles/comline.call@N.json`,
    `profiles/comline@N.json` `profiles/comline.handshake@N.json`, and
    `profiles/packed@1.json` `profiles/comline.packed@1.json`.
  - Feature ids and vector files: `framing-datagram`, `framing-datagram2`,
    `framing-datagram3` and `framing-jsonrpc` are `envelope-call1`,
    `envelope-call2`, `envelope-call3` and `envelope-jsonrpc`; `envelope` is
    `outcome`; `handshake` is `handshake-1` and `handshake-comline2`
    `handshake-2`. `format-packed` and `sizes-packed` keep their names. Case
    ids follow their feature, and those that named a datagram follow the
    name: `handshake/json-datagram` is `handshake-1/json-call1`
    (`msgpack-call1`, `msgpack-call2`, `packed-call2`, `packed-call3`),
    `name-hash/datagram@N` and `name-hash/packed@1` are
    `name-hash/comline.call@N` and `name-hash/comline.packed@1`,
    `handshake-1/check-reject-framing` is `check-reject-envelope`, and
    `handshake-2/reject-comline1-frame` is `reject-handshake1-frame`.
  - Ops: `comline2_message` and `comline2_negotiate` are `handshake2_message`
    and `handshake2_negotiate`. In a `comline.handshake@2` message the hello's
    `encodings` is `wire`, its entries' `kind` `"framing"` is `"envelope"`, and
    the refusal reason `encoding_mismatch` is `wire_mismatch` (cases
    `handshake-2/offer-wire-mismatch` and
    `handshake-2/verdict-refuse-wire_mismatch`, formerly
    `offer-encoding-mismatch` and `verdict-refuse-encoding_mismatch`); the
    bytes of the kind and the reason don't change.
  - Benches: `benches/framings.json` is `benches/envelopes.json` (its
    `framings` key `envelopes`, its ids `envelope/...`), `benches/comline2.json`
    `benches/handshake2.json` (ids `handshake2/...`), and `connection.json`'s
    and `handshake.json`'s `framing` is `envelope`.
  - The umbrella over formats, envelopes and handshakes is the **wire**. The
    catalog's `encodings` (in CUE, `catalog/encodings.cue`, now
    `catalog/wire.cue`, and `catalog/gen/catalog.json`) is `wire`, and in the
    crate `Encoding` is `WireEntry`, `ENCODINGS` `WIRE`, the `encoding`
    module and function `wire`. The
    guarantees and fact `encoding_agreement` and `encoding_conformance` are
    `wire_agreement` and `wire_conformance` (a guarantee's `comes_from`
    `"encoding"` is `"wire"`, `Origin::Wire` in the crate), and a chain's
    cause kind `encoding` is `wire`. Diagnostic codes:
    `unverified::encoding-agreement` and `unverified::encoding-conformance` are
    `unverified::wire-agreement` and `unverified::wire-conformance`,
    `connection::unsupported-encoding` and `connection::encoding-mismatch`
    `connection::unsupported-wire` and `connection::wire-mismatch`, and core's
    `config::encoding{,-name,-profile}`,
    `validation::reverse-calls-need-framing` and
    `validation::format-doesnt-fit-framing` are
    `config::wire-declaration{,-name,-profile}`,
    `validation::reverse-calls-need-envelope` and
    `validation::format-doesnt-fit-envelope`.
  - The compiler cases write `config.idp` as it now is: the handshake and a
    package's own declarations move under `wire`
    (`wire = { format, envelope, handshake = { name, ... }, declares = { ... } }`,
    `kind = "envelope"`), `wire.framing` is `wire.envelope`, `@framing` is
    `@envelope` and `settings.annotations.framing`
    `settings.annotations.envelope`. The `connection` cases
    `comline1-datagram3-refused` and `comline2-datagram2-refused` are
    `handshake1-call3-refused` and `handshake2-call2-refused`.
  - Frames don't change, but bytes that hash a name do: the `name-hash` cases
    of the renamed names, the `handshake-1` cases (frames carry the format's
    and envelope's name hashes), and the `handshake-2` cases whose parameter
    hashes cover the encodings' names. Their bytes here are still the old
    names' until the Rust reference re-blesses them.
- **0.16:** guarantee chains in the compiler cases (core#314, core#222;
  core#224): a protocol's `chains`, optional, state for a guarantee it gives
  up the path to each cause, package by package: the `hops` in the full
  namespace (`c::api::Order.blob`), the `cause` (its kind, and the type for a
  value without a maximum or a depth), for each package on the chain whether it
  was `asked` and whether it `acknowledged`, and the `origin_reason`. A package
  is asked about what its own protocols reach, acknowledges once, anywhere on
  its part of the path or through a protocol of its own, and the origin's marker
  satisfies only the origin; a package none of whose protocols reaches the cause
  is not asked. New code `unverified::unseen`, for a part of a chain a build
  can't see (fail closed); no case yet, since a full build sees every part.
  New `chain` cases `three-packages-one-asked`, `two-causes-one-unacknowledged`,
  `upstream-markers-dont-satisfy-the-consumer`,
  `upstream-marker-doesnt-satisfy-b`, `b-acknowledges-its-own-path`,
  `acknowledges-through-its-own-protocol` and
  `marked-struct-that-contains-itself` (core#321). No existing case changes
  and no vector or byte changes.
- **0.15:** set names in the `connection` compiler cases (named connection
  sets, core#300): generated code always names a set `<set>` + "connection" in
  the target's casing (`public_connection`, `PublicConnection`), never
  escaped, so core keeps no keyword lists for sets. `connection::bad-set-name`
  now means only a name that isn't lowercase snake_case, a trailing or doubled
  underscore included (new cases `name-trailing-underscore`,
  `name-double-underscore`). The cases that refused a keyword or a
  connection-module item as a set name (`name-keyword-rust`,
  `name-keyword-typescript`, `name-module-item-serve`,
  `name-module-item-services`) now build, with `name-keyword-python` and
  `name-keyword-lua`. New code `connection::name-taken`: a set whose generated
  name is already a name in the package, a schema `<set>_connection`
  (`name-taken-schema`) or a protocol `<Set>Connection`
  (`name-taken-protocol`), with `name-not-taken` for names that only look alike.
  No vector or byte changes.
- **0.14:** a handshake states `schema_comparison` (named connection sets,
  core#300): what it compares to judge two ends' schemas, `per_protocol` (each
  protocol on its own, by its line and shape: `comline@2`) or `whole_schema`
  (the whole package by one fingerprint, so any change refuses every protocol:
  `comline@1`). Sets of protocols need `per_protocol`, and a tool reads that
  from the fact, not from the handshake's name. Unlike `schema_agreement` and
  `encoding_agreement` it isn't a boolean: it takes the values the catalog
  lists. A handshake profile may leave it out, which reads as its default,
  `whole_schema` (such a handshake can't carry sets, and nothing that loads
  today breaks); `comline@1` and `comline@2` state it. `none` has no profile and is unchanged. No vector, case or byte
  changes. `comline@2` shows `per_protocol` by `offer-accept` and
  `offer-line-mismatch` (one protocol refused alone, the other accepted);
  `comline@1` shows `whole_schema` by `handshake/check-agree` and
  `handshake/check-reject-ir-hash`.
- **0.13:** conformance cases for named connection sets (`@connection`,
  specification#21, epic core#300): a package declares sets of protocols, each
  with its own connection and its own Hello. No existing case changes and no
  bytes move.
  - Compiler cases: a new `connection` group, 39 cases, and eight new codes, the
    `connection::` family (`unassigned`, `not-on-a-connection`,
    `bad-set-name`, `unsupported-encoding`, `encoding-mismatch`,
    `unknown-set`, `duplicate-set`, `empty-list`), and one existing,
    `validation::annotation-value-mismatch`; see
    [`compiler/`](compiler/readme.md#named-connection-sets). A set needs
    `comline@2` or later with `datagram@3`.
  - `handshake-comline2` cases, for a package with three protocols (Admin 0,
    Public 1, Health 2) and two sets, `admin` = {0, 2} and `public` = {1, 2}:
    `hello-set-admin` and `hello-set-public` (each set's Hello lists only its
    members, with the package's numbers, and Health, which is in both, is the
    same entry in both), and `offer-set-shared-only` (a client of `admin`
    reaching the `public` endpoint: the set's name isn't on the wire, so the
    connection carries what the two Hellos share, Health; Admin is refused
    `unknown_protocol` in the answer and absent from the responder's result,
    and Public, which the offer didn't list, is refused in it). The bytes are
    the Rust reference's, as for 0.12's.
  - No compat cases: the corpus has none yet (the version rules for sets,
    which core#302 and the frozen IR carry, are in the epic: adding a set or a
    protocol to one is minor, removing either or renaming a set is major).
- **0.12:** `comline@2` cases for a Hello that lists a subset of the package's
  protocols (named connections, specification#13): an end provides some of the
  package's protocols and calls some of the other side's, and its Hello lists
  exactly those. No existing case changes. New cases, all in
  `handshake-comline2`:
  - `hello-subset`: the `hello` case's bytes with protocol 0's entry gone and
    the count one. `hello` is the default, a Hello that lists every protocol on
    the package's connection: its bytes are what they were.
  - `offer-subset-offered`: the offer lists protocol 0 alone, and the responder,
    which also has protocol 1, answers only what was offered. Under
    `scope = protocol` its result has protocol 1 refused on its own
    (`unknown_protocol`): calls to it fail locally.
  - `offer-subset-local`: the responder lists protocol 1 alone and the offer
    both, so protocol 0 is refused (`unknown_protocol`) in the answer and the
    responder's result has no protocol 0.
  - `conclude-subset`: the initiator offered protocol 0 alone and the answer
    takes it. `conclude-answer-beyond-offer`: an answer that also names
    protocol 1, which the offer didn't list, is `malformed`.
  - `symmetric-subset-local`: an end listing protocol 0 alone, against a peer
    that lists both: its verdict refuses protocol 1, and its result has no
    protocol 1.
  - `finish-refused-unlisted`: the peer's verdict refuses protocol 1, which this
    end never listed, and what this end agreed doesn't change.

  A protocol a result doesn't hold, and one it holds as refused, are the ones
  whose calls fail locally (`Unavailable`) and that `provide` refuses on a
  connection that ran a Hello. That behaviour is the runtime's, not a message or
  a negotiation step, so no case states it: the ops have nothing to ask a
  runtime about a call or about providing (runtime#124 holds it in the
  runtime's own tests, and
  [specification#13](https://github.com/ComlineProject/specification/issues/13)
  the question of whether the corpus should).
- **0.11:** a framing states `protocol`: `named`, when a request's frame names the
  protocol it calls into, by number or wire id, so several protocols can share one
  transport, or `unnamed`, when it doesn't and a call names only its function. A
  profile without it is refused. `datagram@2` and `datagram@3` are `named`;
  `datagram@1` and `jsonrpc@1` are `unnamed`. JSON-RPC's `qualified` method names
  (`chat.Chat/send`, which `request-qualified-method` shows) are a parameter of
  the framing, not part of its profile: a request holds a method, and writing the
  protocol into it is the caller's choice, so the framing doesn't name one.
  Reused cases:
  `framing-datagram2/request-two-byte-protocol` for `datagram@2`,
  `framing-datagram/request` and `request-large-id` for `datagram@1`, and
  `framing-jsonrpc/request` and `request-large-id` for `jsonrpc@1`. New case, on
  `datagram@3`: `request-two-byte-protocol` (protocol 300, call 1, so the protocol's two
  varint bytes are in the frame and no function number can be mistaken for
  them); its bytes are `datagram@2`'s case of the same name with the call id
  as `datagram@3` writes it, a varint (`01`), not `datagram@2`'s two bytes (`0100`). A runtime must reproduce it. No frame's
  bytes change, and no other case. `specs/protocol.jq` holds each framing's
  `protocol` to its cases, in `specs/check.sh`.
- **0.10:** a framing states `directions`: `both`, when a frame says whether it's
  a request or a response so calls can go both ways on one transport, or `one`,
  when it doesn't. A profile without it is refused. New cases, on `datagram@2`,
  `@3` and `jsonrpc@1`: `reject-response-as-request` and
  `reject-request-as-response`; on `datagram@1`: `accept-request-as-response`.
  No frame's bytes change. `jsonrpc@1` refuses a response with neither `result`
  nor `error`, which JSON-RPC 2.0 doesn't allow and which it used to read as a
  `null` result, a request's frame among them; new case
  `reject-response-no-outcome`.
- **0.9:** new op `peer_refusal`: JSON-RPC 2.0's answer to a request a peer
  can't read, an error whose `id` is `null`, is read as that. It answers no call,
  so it stays no `response`, and a `null` id on anything else stays refused. It
  answers `not_implemented` on an implementation without the op.
- **0.8:** `jsonrpc@1` leaves `params` out of a request without any, where it
  wrote `"params": null`, which JSON-RPC 2.0 doesn't allow. Readers still take
  `null` as none. New cases: `request-no-params`, `notification-no-params`,
  `accept-request-params-null`.
- **0.7:** a framing states `payload` (`opaque` or `json`) and a format states
  `output` (`bytes` or `json`), and a profile without them is refused. New
  `"expect": "accept"`. New cases on `jsonrpc@1`: a member written twice is
  refused, in a request, a response and an error object; a payload in
  `msgpack@1` or `packed@1` is refused; unknown members are read. Request params
  a framing can't carry answer `not_implemented` by these facts, which replaces
  0.6's rule on `jsonrpc@1` by name, and now covers params that aren't an array,
  an object or `null`.
- **0.6:** `calls` and `errors` facts must be shown by their cases, where any
  passing case used to do: a `calls` naming anything but exact requests, or a
  `by_name` whose frames lack the method's name (or a number whose frames hold
  it), is unproven, and so is an `errors` naming no exact error response. New
  cases: request params in `msgpack@1` and `packed@1` on `datagram@1`, `@2` and
  `@3`; `name-hash/datagram@3` and `handshake/packed-datagram3`. Request params
  in a format other than `json@1` on `jsonrpc@1` aren't JSON-RPC, and answer
  `not_implemented`. New benchmarks: `datagram@3` framing, and `comline2.json`.
- **0.5:** the corpus's format is specified in [`specs/`](specs/readme.md),
  and every file may name its schema in a top-level `$schema`, which a reader
  ignores. The runner reads inputs and profiles by their shape, and refuses at
  load what it used to fail per case or per fact: an `input` with a field its
  op doesn't have or spelled another way (`"protocol": null`), a profile fact
  or value its kind doesn't have, a case id that isn't `<feature>/<name>` or
  appears twice, and hex that isn't lowercase. A decode's answer is compared
  by what it holds, so `1` gives back `{"f64": 1.0}`. Benchmark shapes may be
  `generate`d. No vector's bytes change.
- **0.4:** `datagram@3` and `comline@2` (runtime#15). New features
  `framing-datagram3` (a `request`'s `call_id` is the function's wire
  number, and `protocol` the protocol's) and `handshake-comline2`, with the
  ops `comline2_message` (encode and decode) and `comline2_negotiate`
  (decode only). A `comline@2` handshake fact is shown by
  `comline2_negotiate` cases: one accepted with every protocol, and
  refusals (of the connection or one protocol) for `line_mismatch` and
  `package_mismatch` (`schema_agreement`) or `encoding_mismatch` and
  `exchange_mismatch` (`encoding_agreement`). New profiles `datagram@3`
  (`calls = by_id`) and `comline@2`. Nothing earlier changes.
- **0.3:** bounds and `char` (core#98). New type descriptions `"char"`,
  `bounded_string`, `bounded_array`, `recursive` and `"self"`, and the value
  `{"char": ...}`. An `encode` case may carry a `type`, and an `encode`
  rejection asks only to encode, which must fail. Each format's vectors
  gain a single `char` (ASCII, 2-, 3- and 4-byte, and bytes that aren't one
  character), bounded strings and arrays at, under and over their maximum
  (multi-byte characters near it, a byte length over 4 × N), and the depth
  limit, decoded and encoded. No profile facts change.
- **0.2:** handshake profiles state `schema_agreement` and
  `encoding_agreement`, as JSON booleans (`"value": true`); a fact stated
  `false` names no cases, and a handshake profile may leave a fact out,
  which reads as `false`. New op `handshake_check` (decode only), whose
  cases prove them; `comline@1` has a profile.
- **0.1:** the first published version.

## Support, and its proof

Each runtime declares, per feature, `supported`, `partial` or `unsupported`,
with an optional `note` and `tracking` issue. A claim must hold against the
vectors:

- **supported:** every case of the feature passes;
- **partial:** every case passes except those listed in `failing`, which must
  fail. A listed case that starts passing fails the check, so the claim is
  upgraded as soon as it can be;
- **unsupported:** the runtime reports every case as not implemented. A
  runtime that passes them should claim the feature.

A feature with no claim, or no cases, fails.

A claim's `level` says how far its evidence got, on the ladder
`features.json` declares, weakest first:

- **passes:** every case of the feature passes. A supported claim that holds
  is at least this.
- **fuzzed:** it passes, and a fuzz target covering the feature ran clean.
  An observatory checks this one: the claim names its targets in
  `fuzzed_by`, and they must have run with no findings in a fuzz report at
  most 30 days older than the claim.

Each feature's `requires` is the level a claim needs to be proven: `passes`
for every feature, for now.

Each runtime keeps its claims (`support/<runtime>.json`) and the report the
check writes (`reports/<runtime>.json`) in its own repository, in the formats
[`specs/support.cue`](specs/support.cue) and [`specs/report.cue`](specs/report.cue)
define. A report is a [langsframew](https://github.com/Kinflou/langsframew)
claims report, so an observatory reads it as it is. Rust's are in [`runtime/conformance`](https://github.com/ComlineProject/runtime/blob/main/runtime/conformance).


## Sizes

How many bytes each kind of value takes in a format is data too: each official
format's `sizes` in the [catalog](catalog/readme.md#size-rules) (and in its
profile, which must say the same), from which a compiler computes the least
and most bytes a type can take, and every rule is proven by `size` cases in
`vectors/sizes-<format>.json`.

A `size` case gives a `type`, in the notation of a `decode` case's plus
`{"fixed_string": {"len": N}}` for `char[N]`, a string of exactly N characters
(`{"string"...}` of any kind counts characters, not bytes), the range
`[min, max]` the rules give it in `format`, and values that encode to the
ends of it, with the bytes each encodes to:

```json
{
  "id": "sizes-msgpack/string-max-8",
  "op": "size",
  "input": {
    "format": "msgpack@1",
    "type": { "bounded_string": { "max": 8 } },
    "min": 1,
    "max": 34,
    "witnesses": {
      "min": { "value": { "string": "" }, "bytes": "a0" },
      "max": { "value": { "string": "😀😀😀😀😀😀😀😀" }, "bytes": "d920f09f9880..." },
      "between": [ { "value": { "string": "a" }, "bytes": "a161" } ]
    }
  }
}
```

- `witnesses.min` encodes to exactly `min` bytes, and `witnesses.max` to exactly
  `max`. Where `max` is `null` (no bound), no value reaches it and there is no
  `max` witness. Where `upper_bound` is `true`, `max` is only a bound, which no
  value is known to reach, and there is none either. No official format's rule
  is one today: they are all reached.
- `between` holds values that encode to lengths from `min` to `max`, at the
  edges of a header's tiers where the format has them: a MessagePack string of 31
  and 32 bytes, an array of 15 and 16 items, a varint's 127 and 128.
- A witness's bytes are exactly what `value` encodes to as `type`, not just JSON
  that is equal: the length of a float's text counts. Floats appear only where
  `serde_json`'s older and newer float writers (`ryu`, `zmij`) print the same
  text; a float in exponent notation, which they spell differently, has no
  witness.
- The runtime's `encode` writes the bytes of every witness: that run is the
  proof of them, not this repository's checks. `specs/check.sh` checks what a
  file alone can: every rule names `proven_by` cases that exist, are for its
  format and have its kind of value in their type (a scalar's rule is proven by
  the case of that scalar alone, with the same bounds), every case proves a
  rule, and each witness is as long as its case says.

What the vectors don't witness, and the rules say all the same, from the
definitions of the formats: a varint of 4 or 5 bytes (a count from 2^21: a
witness would be 2 MiB or more), and MessagePack's 5-byte array header (a count
from 65536: 65,536 values, more than the spec tooling checks in reasonable
time). A float's longest JSON text is witnessed (24 bytes for an `f64`, 16 for an
`f32`), but that no float is longer follows from how `serde_json` writes one
(at most 24 bytes in either writer, and 16 for an `f32`, where an exhaustive
check of the decade that could be longer finds none), not from a vector.

## Wire profiles

[`profiles/`](profiles) holds one profile per official wire name
(`json@1.json`, `msgpack@1.json`, `comline.packed@1.json`, `comline.call@1.json`,
`comline.call@2.json`, `comline.call@3.json`, `jsonrpc@1.json`, `comline.handshake@1.json`,
`comline.handshake@2.json`): facts
about how it encodes, which the version comparison turns into bumps. A format
states `struct_fields`, `unknown_field`, `missing_optional`, `enum_variants`,
`unknown_variant`, `integer_width` and `output`, and may state `sizes`; an envelope states `calls`,
`directions`, `errors` and `payload`; a handshake states `schema_agreement`
and `wire_agreement` (booleans) and, optionally, `schema_comparison`. The catalog gives each fact's values and
what they mean ([`catalog/facts.cue`](catalog/facts.cue)).

`payload` says what an envelope needs of a payload, and `output` what a format
writes. An envelope takes a format when its `payload` is `opaque` (it carries the
bytes as they are) or the two name the same grammar (`jsonrpc@1`'s is `json`).
Tools decide by these two facts alone, so a third-party format or envelope is held to the
same rule as an official one. `json` also bounds a request's params to what
JSON-RPC 2.0 allows: an array or an object, with `params` left out for none. Neither is
enforced on the wire: a runtime refuses what it can't read, and refusing a pair
that can't work is up to tools that know both, such as a schema compiler.

A handshake states what it establishes between the two ends, as booleans:
`schema_agreement` (both were built from the same schema) and
`wire_agreement` (both speak the same format and envelope). One it
doesn't state as `true` isn't established, and core makes a protocol using
the handshake give it up (`@unverified`). `comline.handshake@1` states both, proven by
the `handshake-1/check-*` cases: it accepts an agreeing peer and refuses one
whose fingerprint, format or envelope differs. `comline.handshake@2` states both too,
proven by `handshake-2/offer-*` negotiations: a peer accepted, and
peers refused for a moved line, another package, another wire or
another exchange.

```json
"schema_agreement": { "value": true, "proven_by": ["handshake-1/check-agree", "handshake-1/check-reject-ir-hash"] }
```

```json
"unknown_field": { "value": "rejected", "proven_by": ["format-msgpack/decode-unknown-field"] }
```

Every fact names the cases that prove it, and `profiles_are_proven` checks
that each named case exists, passes against `comline-runtime`, and shows the
stated value: a rejection where the fact says `rejected`, the decoded value
where it says `by_name` or `by_position`. A profile is fixed for its version:
changing a fact means a new `@N`.

Whether a one-way call gets a reply frame is behaviour, not bytes, so no
profile states it until live cross-runtime calls can prove it (see below).

## Implementing the spec

A compiler or another tool that judges packages vendors `compiler/cases/`
instead, and runs it as [`compiler/readme.md`](compiler/readme.md) says.

Vendor `features.json`, `vectors/` and `profiles/` at a pinned commit of this
repository, and `specs/gen/` too if you want their `$schema` to resolve; a
reader ignores it. `catalog/gen/catalog.json` holds the names and their
meanings. `benches/` carries its own schema, so it vendors whole on
its own. Keep the pinned revision in your repository and check in CI that your
copy still matches it. comline-typescript does this in
`runtime/test/conformance/`.

Drive your implementation through the ops, check your claims by the rules
above, and write a report of the same shape.

Behavioural features (transports, timeouts, one-way calls) aren't here: a
vector can't prove them. They're for live cross-runtime calls, later.

### Asking the reference directly

Beyond the fixed vectors, [`comline-reference`](https://github.com/ComlineProject/runtime/blob/main/runtime/reference/README.md) is
`comline-runtime` as a process: it answers any `op`/`input`/`bytes` question
in this corpus's encoding, newline-delimited JSON on stdin and stdout, so a
fuzzer in another language can compare its implementation with the reference
on inputs no vector holds.

## License

MPL-2.0, see [LICENSE](LICENSE).
