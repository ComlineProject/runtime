# comline-trace

Reads [`comline.trace@1`](https://github.com/ComlineProject/docs/blob/main/docs/docs/proposals/comline.trace@1.md),
what a process recorded of its Comline connections. `comline_runtime::trace` writes
it. This is for the tools that show it.

- **`Records`** goes through a file's records, or a part of a ring's.
- **`Region`** reads the memory a recorder writes to, while it does: its totals,
  what each open connection speaks, and through a `Follower` the records as they
  come. It never makes the recorder wait. A reader that falls behind is told how
  many bytes it lost.
- **`live`** finds the processes of this user that can be followed, and opens their
  memory, read-only. 64-bit Linux only, for now.

Nothing it reads is trusted: a length or a text that can't be stops it, and never
sends it out of bounds.

Its tests hold it to the specification's cases (`runtime/conformance/spec/trace`),
all the groups a reader answers for, and to what the recorder really writes.
