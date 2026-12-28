# Contributing to comline-runtime

Contributions are MPL-2.0 (see the [README](README.md#license)). Pull requests
go to `main` from a branch.

## Benchmarks and the instruction-count gate

The runtime's benchmarks are in [`runtime/core/benches`](runtime/core/benches):
`runtime.rs` measures the work [`runtime/conformance/spec/benches`](runtime/conformance/spec/benches/README.md)
defines, `drivers.rs` this runtime's own blocking `Client`, `Server` and
`Connection`, and `observers.rs` what each kind of observer costs them. The
async driver's are in [`runtime/core/async-bench`](runtime/core/async-bench), a
package of its own since they need the `async` feature. The C ABI's are in
[`runtime/ffi/bench`](runtime/ffi/bench): each call through its `extern "C"`
function, and the same work on the core directly, so the crossing's cost is
measured. They count instructions with Callgrind, through Gungraun; run them
with `cargo bench -p comline-runtime`, `cargo bench -p
comline-runtime-async-bench` and `cargo bench -p comline-runtime-ffi-bench`
(they need Valgrind, and `gungraun-runner` at the version the dev-dependency
pins).

Every bench target sets `COUNT_COPIES_AS_LOOPS`
([`definitions/mod.rs`](runtime/core/benches/definitions/mod.rs)): without it,
glibc on x86_64 copies large payloads with one repeated instruction, which
Callgrind counts once per byte. A new bench target sets it too.

On every pull request, CI ([`bench.yml`](.github/workflows/bench.yml)) runs
every bench target (`BENCH_TARGETS` in it) on the base and on the head, and
**fails if any benchmark's instruction count grows by more than 1%**, the
limit the ledger below names. The job summary has the full comparison, and a
table of what each C ABI call costs over the core. A target the base doesn't
have yet is recorded only.

A benchmark is named by its id, unique across targets: the runtime's are the
shared definitions' (`handshake/check`), the drivers' start with `drivers/`
(`drivers/client-call`), their observers' with `observers/`
(`observers/client-call/counter`), the async driver's with `async/`
(`async/handle-call/none`), and the C ABI's with `ffi/`
(`ffi/abi/feed/comline.call@2/stream/16`).
[`bench-ids.py`](.github/scripts/bench-ids.py) makes them from the benches'
Rust names, so a new format or envelope needs its name there.

### When a fix costs instructions

No standard is lowered to let a change through: not the limit, and not the
tests. But a correctness fix can legitimately cost instructions. When it does,
the pull request accepts that cost explicitly, in
[`runtime/core/benches/accepted-regressions.yaml`](runtime/core/benches/accepted-regressions.yaml),
by appending one entry per benchmark to its `accepted` list, at the end of
the file (one ledger for every target):

```yaml
  - pr: 123
    bench: "handshake/check"
    metric: "instructions"
    max_percent: 2.37
    reason: "check the peer's ids in constant time (#120)"
```

- `pr` is this pull request's number, and `bench` and `metric` the benchmark's
  id and the metric that grew, as the job summary names them.
- `max_percent` is the most it may grow. When the gate fails, the job summary
  prints the entry to paste, with the measured growth rounded up to 0.01%.
- `reason` says why the cost is the price of the change; the review is where
  that's agreed.
- Strings are double-quoted: unquoted, YAML reads some words (`no`, `on`) as
  booleans.

The rules, which the gate enforces:

- An entry counts only in the pull request that adds it. Once merged, later
  pull requests compare against a base that already includes the cost, and
  the entry loosens nothing for them; it stays as the record.
- It covers that one benchmark, up to `max_percent`. Another benchmark, or a
  bigger growth, still fails.
- It must be needed: an entry for a benchmark that stayed within 1% fails.
- The ledger is append-only: changing or removing an existing entry fails.

### Removing or renaming a benchmark

A benchmark the base had and the head doesn't run also fails the gate, so a
slowed benchmark can't get through by being renamed or dropped in the same
pull request. When that's intended, append an entry to `removed`, under the
same rules (this pull request's `pr`, needed, append-only):

```yaml
  - pr: 123
    bench: "handshake/check"
    renamed_to: "handshake/verify"   # only for a rename
    reason: "the check is now called verify (#121)"
```

A renamed benchmark is compared under its new id against its old id's base
count, so it's still held to 1%, or to an `accepted` entry for the new id.
A new benchmark that isn't a rename has nothing to regress from, and is
recorded only.

### Where it shows

The accepted regressions are listed, with their base and head counts, in the
job summary, as are removals and renames, and each entry is annotated in the
pull request's diff. Nothing else accepts a regression: no label, setting or
default.
