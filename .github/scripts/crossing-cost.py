#!/usr/bin/env python3
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

"""What crossing the C ABI costs, as a section of bench.yml's job summary:
each call's instructions through its `extern "C"` function (`ffi/abi/...`)
against the same work's on the core directly (`ffi/core/...`).

    .github/scripts/crossing-cost.py REPORT.json
"""

import json
import pathlib
import sys

ABI, CORE = "ffi/abi/", "ffi/core/"

benches = json.loads(pathlib.Path(sys.argv[1]).read_text())["benches"]
counts = {bench: metrics["instructions"]["value"] for bench, metrics in benches.items()}

print(f"""### Crossing cost

Each C ABI call (`{ABI}...`) against the same work done on the core directly
(`{CORE}...`), at the head: what the boundary costs (the pointer and overlap
checks, the handle, `catch_unwind`, the envelope chosen at run time, the event
as spans). Not a gate: each side is gated on its own.

| Call | Core | ABI | Crossing | |
|---|---:|---:|---:|---:|""")
for bench, abi in sorted(counts.items()):
    call = bench.removeprefix(ABI)
    core = counts.get(CORE + call)
    if core:
        print(f"| `{call}` | {core:,} | {abi:,} | {abi - core:+,} | {(abi - core) / core:+.1%} |")
