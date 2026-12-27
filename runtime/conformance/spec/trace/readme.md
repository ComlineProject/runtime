# Trace cases

What a writer and a reader of
[`comline.trace@1`](https://github.com/ComlineProject/docs/blob/main/docs/docs/proposals/comline.trace@1.md)
have to agree on, as data. A trace is what a process writes down about its own
connections, in a file or in shared memory another process follows. No peer
receives one, so it isn't part of the wire: these cases aren't in
[`vectors/`](../README.md#the-corpus), and a runtime that writes no traces has
nothing to claim.

| What | Where |
| --- | --- |
| The cases, one JSON file a group | [`cases/<group>.json`](cases) |
| The format of a file, in CUE, and as JSON Schema | [`specs/trace.cue`](../specs/trace.cue), [`specs/gen/trace.schema.json`](../specs/gen/trace.schema.json) |
| What the schema can't say, checked by `jq` | [`specs/trace.jq`](../specs/trace.jq) |

## The groups

| Group | A case gives | An implementation shows |
| --- | --- | --- |
| `records` | a `record` and its `bytes` | writing the record gives the bytes, and reading them gives the record and their length |
| `headers` | a `header` and its `bytes` | the same for a header |
| `files` | a whole file's `bytes` | reading it gives `result` |
| `reads` | a `ring`, and the positions a reader loads: `written` before it copies, `oldest` after | reading from `from` gives `result` |
| `writes` | records to `append` to a ring, each a number of `times` | the ring, its positions and what was skipped end up as `result` says |
| `regions` | a whole region | reading it gives `result` |

A writer answers for `records`, `headers` and `writes`, and a reader for all but
`writes`.

- **`expect`** is as in the vectors, in `records` and `headers`. `accept` is bytes
  to read as the input, which writing it needn't give: a record longer than
  known, a kind or an error nobody knows yet. `reject` is bytes to refuse.
- **`files`:** `times` is each record's time, a zero one taken from the `clock`
  record before it. `cut` says the file goes on after its last record with
  something that isn't a whole one, as when the process died while writing it.
- **`reads`:** `ring` is the memory as the reader copies it. `next` is where it
  reads from next, and `lost` the bytes it missed. With `gave_up`, it met a
  length that can't be, and stops after the records before it.
- **`writes`:** the ring starts empty, at position 0, unless `initial` says
  otherwise. `skipped` counts the records too long for it.
- **`regions`:** `ready` is `false` while the magic isn't there. A slot is `unused`,
  `being_written` (its version is odd: a live reader tries again), `open` or
  `closed`.

## How things are written

- **Memory** (`ring`, `at`) is a list of `{offset, bytes}` in `size` bytes that are
  zero everywhere else.
- **64-bit numbers** are decimal strings, and bytes lowercase hex, as in the vectors.
- **`null`** is what a record says it doesn't know: no connection, no request id, no
  protocol, no package, no wall-clock time.
- **Codes are written as names,** in the order the format's page lists them:
  - **outcomes:** `none`, `ok`, `err`, `fault`;
  - **recoveries:** `params_refused`, `handler_failed`, `handler_panicked`,
    `unknown_call`, `reply_too_large`, `nested_too_deep`, `too_many_unanswered`;
  - **errors:** `transport`, `encode`, `decode`, `envelope`, `timeout`,
    `unknown_call`, `remote`, `provider`, `handshake`, `frame_too_large`, `busy`,
    `buffer_too_small`, `bound_exceeded`, `refused`, `unavailable`,
    `peer_refused`;
  - **why a value was refused:** `truncated`, `malformed`, `type`, `missing`,
    `unknown`, `utf8`, `trailing_bytes`, `unsupported`, `other`.

  An error's other parts have the names [`specs/trace.cue`](../specs/trace.cue)
  gives, in the page's order too.

## What holds them

Edit `cases/` directly. `specs/check.sh` vets the files, and `specs/trace.jq` writes
every record, header and whole file a second time and compares the bytes. It also
requires a case for every kind of record and every error.

It doesn't read anything back. What a reader makes of a file, a ring or a region
was checked against a model when the cases were written, and is an
implementation's to prove. No runtime does yet
([runtime#159](https://github.com/ComlineProject/runtime/issues/159) is the first).

The cases can't show that a ring is read correctly *while* another thread writes
it. That takes a test of the implementation itself.
