# Published reports

This branch is written by CI only; don't push to it by hand. It holds the
latest verification reports of `main`, which the docs
(Reference → Languages → Rust) and the
[Observatory](https://comlineproject.github.io/observatory/) read from here:

- `rust.bench.json`: instruction counts of the runtime's and the C ABI's
  benches, from `.github/workflows/bench.yml` on every push to `main`: on
  x86_64 Linux, and under `targets` on ARM Linux (`aarch64-linux`) and, the
  runtime's only, on 32-bit x86 Linux (`i586-linux`).
  The ids are the ones in `runtime/conformance/spec/benches/README.md` on
  `main`. Format: langsframew's bench report; the versions before it are in
  that README's own format.
- `rust.fuzz.json`: the fuzz targets and the property tests, from
  `.github/workflows/fuzz.yml` on every push to `main`; the nightly run doesn't
  publish. Format: `runtime/fuzz/README.md` on `main`.
- `rust.size.json`, `rust.coverage.json`, `rust.compile.json`: the C ABI
  crate's artifact sizes (cdylib, staticlib, wasm32), line/function coverage
  per crate, and a clean release build's seconds per crate, from
  `.github/workflows/reports.yml` on every push to `main`. Formats:
  langsframew's `docs/reference/DATA.md` (`size`, `coverage`, `compile`).
- `rust.claims.json`: the runtime's conformance claims against the
  specification's wire features, a subject per target (`x86_64-linux`,
  `aarch64-linux`, `aarch64-macos`, `x86_64-windows`, `s390x-linux`,
  `powerpc-linux`, `armv5te-linux`, `i586-linux`, `wasm32-wasip1`, and with no
  operating system `thumbv7em-none`, `thumbv6m-none`, `riscv32imc-none`,
  `armv4t-none`, `armebv7r-none`): what the vectors came to on each, all but the
  first four under emulation or cross-compiled, from
  `.github/workflows/claims.yml` on every push to `main`. The first four each
  publish when they finish, and the others together: a subject measured at
  another commit than the report's names it in `commit`.
  Versions without a target are `runtime/conformance/reports/rust.json`,
  which was held to the vectors on `x86_64-linux`. Format: langsframew's
  claims report. Its versions before 2026-12-21 were backfilled once from that
  file's history on `main`, converted from the runtime shape langsframew no
  longer reads.
- `c-abi.claims.json`: the C ABI's conformance claims against the features of
  the specification's `protocol-core` role, native (`x86_64-linux`) and
  `wasm32`: what its C and Node harnesses found, replaying the vectors
  through it on that commit (`runtime/ffi/README.md` on `main`), from
  `.github/workflows/reports.yml` on every push to `main`. Format:
  langsframew's claims report.

Each report names the `main` commit it measured. Every publish is one commit
here, so `git log -- rust.bench.json` is the series. The publishing step is langsframew's
`publish-report` action.
