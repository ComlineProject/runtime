# Changes

What each version of the Comline specification ([`VERSION`](VERSION))
changes, newest first. While Comline is in its early days (0.x), a minor
version may change anything; see [the spec](README.md#the-spec).

## 0.31

`@unverified` is `@waives` (core#370, the
[One marker proposal](https://comlineproject.github.io/docs/proposals/guarantee-marker/waives-one-marker/)),
a full rename with no aliases kept for the old names:

- in a schema, `@unverified` is `@waives`, in the same forms; in `config.idp`,
  `unverified` is `waives`, `accept_unverified` is `accept_waivers`, and
  `annotations.unverified` is `annotations.waives`;
- the codes `unverified::*` are `waiver::*`, with the same endings;
- the text a case matches for a protocol that isn't accepted, "protocol `P` is
  unverified, giving up schema agreement", is "protocol `P` waives schema
  agreement".

The compiler cases and their format (a dependency's `accept_waivers`) use the new
names. Every case keeps its id, and what it expects is the same but for those names.

No vector and no catalog entry changes, and a runtime has nothing to do. A
connection made without a handshake is still *unverified*, so a runtime's
`new_unverified` and `serve_unverified` keep their names.

## 0.30

A generator feature, `connection-sets`: a package puts its protocols in named sets
with `@connection = <set>`, and each set gets a connection of its own in the
generated code, on the wire `connections` in `config.idp` gives it, else the
package's (core#300). A generator states whether it supports them, so a package with
sets is refused by one that doesn't, and never generated with one connection for all
of its protocols. Nothing on the wire changes.

## 0.29

A `comline.handshake@2` Hello says what each wire number stands for (core#440).
Until a release fixes its numbers, two builds of a package can give one number to
different items. The handshake accepted such a pair, and a call ran another
function, or the right one with its arguments swapped, or carried one enum variant
that arrived as another.

**Identities.** Four bytes now follow the number of every protocol and every
function: its `identity`, which a schema compiler makes and a runtime only compares.
Where the two ends' identities differ, the number is judged as two numbers would be:

- a protocol is refused as `unknown_protocol`, before its line and its shape are
  compared;
- a function is one the peer lacks. It's in the answer's `missing`, calls to it fail
  locally, and `newer_consumer = refuse` refuses for it.

**Additions.** The release that fixes a function's number fixes its identity, so the
identity doesn't show what was added to the function's calls later. Two things can be
added without breaking older peers, and both travel by a number: an enum variant,
where the format writes its position, and an error the function can end with. A
protocol lists them after its functions, in `additions`: the `place` (which enum or
error), the `functions` that use it, and in `added` each new number with an identity
of its own. Where both ends list one number at one place with different identities,
the functions either of them lists for that place are ones the peer lacks. What only
one end lists changes nothing.

This changes the format in place. The bytes of every Hello change, answers and
verdicts keep theirs, and a Hello as 0.28 wrote it is refused as malformed. It costs
4 bytes for each protocol and function, one more for each protocol, and for each
place that has additions the bytes that list them.

In the cases and in `benches/handshake2.json`, a protocol gains `identity` and, where
it has any, `additions`, and `functions` lists `number` and `identity` instead of
numbers. The new cases:

- messages: `hello-additions`, `reject-without-identities`, `reject-unsorted-places`,
  `reject-repeated-place`, `reject-unsorted-place-functions` and
  `reject-repeated-addition`;
- another item under a number: `offer-another-function`,
  `offer-another-function-refuse`, `offer-another-protocol`,
  `offer-another-protocol-line`, `symmetric-another-function` and
  `symmetric-another-protocol`;
- additions: `offer-another-addition`, `offer-another-addition-refuse`,
  `offer-another-addition-older-consumer`, `offer-fewer-additions`,
  `offer-no-additions`, `offer-additions-elsewhere` and `symmetric-another-addition`.

A runtime without this handshake has nothing to do.

## 0.28

A support claim may name what fuzzes its feature, `fuzzed_by`: keys of the
runtime's own fuzz report (its fuzz targets, and its property tests as
`proptest/<property>`), which the report carries. An observatory grants the
`fuzzed` level, checked since 0.20, only when they ran clean, in a fuzz report at
most 30 days older than the claim. See
[Support, and its proof](README.md#support-and-its-proof). No vector changes, and
a runtime that names none stays at `passes`.

## 0.27

Traces: a header says which program it's from (docs#291), in four bytes that
were zero, and the text after the runtime's version. The format is still
`comline.trace@1`, and no bytes of an earlier case change: their headers now read
with `program` as `null`. New cases: `headers/program`, `headers/program-longer`,
`headers/program-without-a-runtime-name`, `headers/program-past-the-end` and
`regions/program`. A runtime that writes no traces has nothing to do.

## 0.26

Traces: [`trace/`](trace/readme.md) holds cases of `comline.trace@1`, what a
process writes down about its own connections (docs#242): every kind of record
and every error, headers, whole files, reading and writing the ring, and regions
of shared memory. A trace isn't part of the wire, so no vector and no feature
changes, and a runtime that writes no traces has nothing to do.

## 0.25

Benchmarks: a new format shape, `byte-array`, is 64 KiB in one `u8[]`, so a
runtime that encodes or decodes bytes one at a time shows it (runtime#215). No
vector changes. A runtime that reports benchmarks gains
`format/<encode|decode>/byte-array/<format>`.

## 0.24

`jsonrpc@1` refuses frames JSON-RPC 2.0 doesn't allow, which a payload that
isn't one JSON value could make out of a good reply (runtime#206):

- a response with both `result` and `error`, a `null` one too: `null` used to
  count as absent beside the other. A peer that writes `"result": null` beside
  its errors, or `"error": null` beside its results, is refused now;
- an `error` that isn't an object, and a message that isn't one;
- on a connection, a `method` beside a `result` or an `error`.

New cases for the first two, in a response, a request and a peer's refusal:
`reject-response-null-result-and-error`, `reject-response-result-and-null-error`,
`reject-response-null-error`, `reject-response-error-list`,
`reject-response-list`, `reject-request-list`,
`reject-peer-refusal-null-result-and-error` and
`reject-peer-refusal-error-list`. The third has none: a `reject` case can't
say that a frame is read on a connection. No frame a runtime writes changes.

## 0.23

A constant, an error after `!` and a validator are named by the rule for types
(core#298): by a name the schema declares or a `use` brings in, or by a path
from a name in scope or a root. So `common::LIMIT` works after
`use package::common`, and a bare `LIMIT` doesn't. The `references` group gains
48 cases, and three refusals are stated:

- a path from a name in scope to nothing (`types::Nowhere`) is
  `reference::not-in-scope`, a type's too;
- two errors of one name, both thrown in one schema, are
  `reference::defined-twice`, whichever way the functions write them;
- so is a thrown error with the name of something the schema declares.

## 0.22

`stream`: the default frame limit is 32,767 bytes on a target whose sizes are
16 bits (AVR), where 16 MiB can't be stated and an allocation can be no larger
(runtime#196). It stays 16 MiB in every other runtime, and no vector changes.

## 0.21

Roles: the catalog names the wire features a kind of implementation answers
for, and `features.json` carries them as its `role`, which langsframew 0.9
reads. The first is `protocol-core`, the shared runtime core: the name hash,
the handshakes, outcomes, the envelopes and stream framing, without the codecs
(`format-*`) and their sizes (`sizes-*`), which are its host's. A subject
naming it in a claims report shows those as not applicable, rather than
missing. A subject in `specs/report.cue` gains an optional `role`.

## 0.20

`features.json` and the new `codegen.json` are langsframew
0.7 catalogs of the `comline` project: each names its `project`, a feature
renamed by 0.17 lists its former ids in `replaces` (`outcome` replaces
`envelope`, `handshake-1` `handshake`, `envelope-call1`..`3`
`framing-datagram`..`3`, `envelope-jsonrpc` `framing-jsonrpc`,
`handshake-2` `handshake-comline2`), and the `fuzzed` level is checked: a
claim reaches it only when the fuzz targets it names ran clean in a fuzz
report at most 30 days older than it. `codegen.json` moves the generators'
catalog here from generation, which checks its features against it.

## 0.19

Reports are [langsframew](https://github.com/Kinflou/langsframew)
claims reports: `{ format: 1, subjects: [{ name, claims }] }`, one subject
per runtime, each claim with a `level` and `failing` (empty unless
partial). `features.json` is a langsframew catalog: the `wire` ladder,
`passes` then `fuzzed`, and each feature's `requires` (`passes` for all of
them). See [Support, and its proof](README.md#support-and-its-proof).

## 0.18

`reference::ambiguous` (core#179): a bare name two `*`s bring in
from different schemas is an error where it is used, as in Rust, and fine
where it isn't or where a declaration or a `use` of the name decides which.
Three new cases in the `references` group.

## 0.17

The envelope rename (core#341, the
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

## 0.16

Guarantee chains in the compiler cases (core#314, core#222;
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

## 0.15

Set names in the `connection` compiler cases (named connection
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

## 0.14

A handshake states `schema_comparison` (named connection sets,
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

## 0.13

Conformance cases for named connection sets (`@connection`,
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

## 0.12

`comline@2` cases for a Hello that lists a subset of the package's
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

## 0.11

A framing states `protocol`: `named`, when a request's frame names the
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

## 0.10

A framing states `directions`: `both`, when a frame says whether it's
a request or a response so calls can go both ways on one transport, or `one`,
when it doesn't. A profile without it is refused. New cases, on `datagram@2`,
`@3` and `jsonrpc@1`: `reject-response-as-request` and
`reject-request-as-response`; on `datagram@1`: `accept-request-as-response`.
No frame's bytes change. `jsonrpc@1` refuses a response with neither `result`
nor `error`, which JSON-RPC 2.0 doesn't allow and which it used to read as a
`null` result, a request's frame among them; new case
`reject-response-no-outcome`.

## 0.9

New op `peer_refusal`: JSON-RPC 2.0's answer to a request a peer
can't read, an error whose `id` is `null`, is read as that. It answers no call,
so it stays no `response`, and a `null` id on anything else stays refused. It
answers `not_implemented` on an implementation without the op.

## 0.8

`jsonrpc@1` leaves `params` out of a request without any, where it
wrote `"params": null`, which JSON-RPC 2.0 doesn't allow. Readers still take
`null` as none. New cases: `request-no-params`, `notification-no-params`,
`accept-request-params-null`.

## 0.7

A framing states `payload` (`opaque` or `json`) and a format states
`output` (`bytes` or `json`), and a profile without them is refused. New
`"expect": "accept"`. New cases on `jsonrpc@1`: a member written twice is
refused, in a request, a response and an error object; a payload in
`msgpack@1` or `packed@1` is refused; unknown members are read. Request params
a framing can't carry answer `not_implemented` by these facts, which replaces
0.6's rule on `jsonrpc@1` by name, and now covers params that aren't an array,
an object or `null`.

## 0.6

`calls` and `errors` facts must be shown by their cases, where any
passing case used to do: a `calls` naming anything but exact requests, or a
`by_name` whose frames lack the method's name (or a number whose frames hold
it), is unproven, and so is an `errors` naming no exact error response. New
cases: request params in `msgpack@1` and `packed@1` on `datagram@1`, `@2` and
`@3`; `name-hash/datagram@3` and `handshake/packed-datagram3`. Request params
in a format other than `json@1` on `jsonrpc@1` aren't JSON-RPC, and answer
`not_implemented`. New benchmarks: `datagram@3` framing, and `comline2.json`.

## 0.5

The corpus's format is specified in [`specs/`](specs/readme.md),
and every file may name its schema in a top-level `$schema`, which a reader
ignores. The runner reads inputs and profiles by their shape, and refuses at
load what it used to fail per case or per fact: an `input` with a field its
op doesn't have or spelled another way (`"protocol": null`), a profile fact
or value its kind doesn't have, a case id that isn't `<feature>/<name>` or
appears twice, and hex that isn't lowercase. A decode's answer is compared
by what it holds, so `1` gives back `{"f64": 1.0}`. Benchmark shapes may be
`generate`d. No vector's bytes change.

## 0.4

`datagram@3` and `comline@2` (runtime#15). New features
`framing-datagram3` (a `request`'s `call_id` is the function's wire
number, and `protocol` the protocol's) and `handshake-comline2`, with the
ops `comline2_message` (encode and decode) and `comline2_negotiate`
(decode only). A `comline@2` handshake fact is shown by
`comline2_negotiate` cases: one accepted with every protocol, and
refusals (of the connection or one protocol) for `line_mismatch` and
`package_mismatch` (`schema_agreement`) or `encoding_mismatch` and
`exchange_mismatch` (`encoding_agreement`). New profiles `datagram@3`
(`calls = by_id`) and `comline@2`. Nothing earlier changes.

## 0.3

Bounds and `char` (core#98). New type descriptions `"char"`,
`bounded_string`, `bounded_array`, `recursive` and `"self"`, and the value
`{"char": ...}`. An `encode` case may carry a `type`, and an `encode`
rejection asks only to encode, which must fail. Each format's vectors
gain a single `char` (ASCII, 2-, 3- and 4-byte, and bytes that aren't one
character), bounded strings and arrays at, under and over their maximum
(multi-byte characters near it, a byte length over 4 × N), and the depth
limit, decoded and encoded. No profile facts change.

## 0.2

Handshake profiles state `schema_agreement` and
`encoding_agreement`, as JSON booleans (`"value": true`); a fact stated
`false` names no cases, and a handshake profile may leave a fact out,
which reads as `false`. New op `handshake_check` (decode only), whose
cases prove them; `comline@1` has a profile.

## 0.1

The first published version.
