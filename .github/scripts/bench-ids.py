#!/usr/bin/env python3
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

"""Gives a bench report's benchmarks their ids, which Rust's names can't
spell: bench.yml's `rewrite-ids`.

langsframew names a benchmark `<group>/<function>/<case>`. The runtime's
(runtime/core/benches/runtime.rs) get the shared definitions' ids, from
runtime/conformance/spec/benches/README.md, and the blocking drivers'
(runtime/core/benches/drivers.rs), their observers'
(runtime/core/benches/observers.rs), the async driver's
(runtime/core/async-bench/benches/asynchronous.rs) and the C ABI's
(runtime/ffi/bench/benches/ffi.rs) the same style under `drivers/`,
`observers/`, `async/` and `ffi/`:

    formats/encode_small_scalar/json    format/encode/small-scalar/json@1
    envelopes/decode_call2/256          envelope/decode/comline.call@2/256
    handshake/handshake_check/frame     handshake/check
    drivers/client_call/call            drivers/client-call
    observers/client_call/counter       observers/client-call/counter
    asynchronous/handle_call/none       async/handle-call/none
    abi/abi_feed_jsonrpc1/stream_b16    ffi/abi/feed/jsonrpc@1/stream/16
    core/core_name_hash/name            ffi/core/name-hash

A benchmark of any other group keeps its name.

    .github/scripts/bench-ids.py REPORT.json
"""

import json
import pathlib
import sys

FORMATS = {"json": "json@1", "msgpack": "msgpack@1", "comline_packed": "comline.packed@1"}
ENVELOPES = {
    "call1": "comline.call@1",
    "call2": "comline.call@2",
    "call3": "comline.call@3",
    "jsonrpc1": "jsonrpc@1",
}


def bench_id(name):
    group, function, *case = name.split("/")
    op, _, rest = function.partition("_")
    match group:
        case "formats":
            return f"format/{op}/{rest.replace('_', '-')}/{FORMATS[case[0]]}"
        case "envelopes":
            return f"envelope/{op}/{ENVELOPES[rest]}/{case[0]}"
        case "handshake" | "handshake2" | "connection":
            return f"{group}/{rest}"
        case "drivers":
            return f"{group}/{function.replace('_', '-')}"
        case "observers":
            return f"{group}/{function.replace('_', '-')}/{case[0]}"
        # `async` is a keyword, which a Rust name can't be.
        case "asynchronous":
            return f"async/{function.replace('_', '-')}/{case[0]}"
        case "abi" | "core":
            call, _, envelope = rest.rpartition("_")
            if envelope in ENVELOPES:
                mode, size = case[0].split("_b")
                return f"ffi/{group}/{call.replace('_', '-')}/{ENVELOPES[envelope]}/{mode}/{size}"
            return f"ffi/{group}/{rest.replace('_', '-')}"
    return name


def main():
    path = pathlib.Path(sys.argv[1])
    report = json.loads(path.read_text())
    benches = {}
    for name, metrics in report["benches"].items():
        bench = bench_id(name)
        if bench in benches:
            sys.exit(f"{name}: another benchmark has its id, {bench}")
        benches[bench] = metrics
    path.write_text(json.dumps(report | {"benches": benches}, indent=2) + "\n")


if __name__ == "__main__":
    main()
