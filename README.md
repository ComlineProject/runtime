# comline-runtime

The Comline RPC/IPC runtime — the surface-4 contract (`Dispatch`, `WireFormat`,
`Outcome`, `Handshake`, …), envelope, transports, the `Client` / `Server`
call path, and `Connection`, which carries calls in both directions and several
protocols over `comline.call@2`. `no_std`-first; `alloc` and `std` are additive
features.

| Feature | Adds |
|---|---|
| `alloc` | owned generated types, the frame transport, `Client`, `Server`, `Connection` |
| `std` (default) | the MessagePack and JSON formats, the in-memory and TCP transports, and framing over any other byte stream |
| `async` | `AsyncConnection`: the async driver for connections, on any executor (only the `futures` crates) |
| `tokio` | tokio's TCP and other byte streams as async transports, and its clock for call timeouts |

**Targets without atomic read-modify-write** (Cortex-M0, RISC-V without the A
extension): `alloc` needs the application to say how to do one, by depending
on [`portable-atomic`](https://docs.rs/portable-atomic/#optional-features) with
its `critical-section` feature and an implementation of it (on Cortex-M,
`cortex-m`'s `critical-section-single-core`), or `unsafe-assume-single-core`.

Generated protocol code (`comline-codegen-<lang>` output) links this crate.

## License

**Mozilla Public License 2.0** ([LICENSE](LICENSE) or
<https://www.mozilla.org/MPL/2.0/>).

Weak, file-level copyleft: modifications to this crate's own files stay open
when distributed, but linking it into a proprietary application is explicitly
fine (MPL §3.3). It is the one piece of Comline meant to ship *inside* your
program, which is why it is not GPL like the toolchain. Contributions are
MPL-2.0. See [`design/licensing.md`](https://github.com/ComlineProject/docs)
for the rationale and the per-repo split.
