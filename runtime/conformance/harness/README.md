# Conformance harness

Runs a corpus of cases against any implementation and judges what it
answers. Nothing in it is Comline's: `comline-runtime-conformance` is one
user, whose cases are the wire vectors.

- A **case** (`Case`) poses questions fixed by the case alone, never by
  earlier answers, and judges the answers to them: `Pass`, `Fail(why)` or
  `NotImplemented(what)`. Its id is `<feature>/<name>` by convention.
- An **implementation** (`Implementation`) answers questions: in process, or
  a process speaking newline-delimited JSON on stdin and stdout (`Lines`,
  with your questions as `Request` and answers as `Reply`). Since no question
  depends on an answer, an untrusted process can run once, with a time limit.
- `run_all` gives every case's outcome; `passed` holds a claim to the cases
  it names: each must exist and have passed.

`NotImplemented` and `Fail` are kept apart on purpose: one is a feature the
implementation doesn't have, the other a feature it has wrong. A
[langsframew](https://github.com/Kinflou/langsframew) claims report keeps them
apart the same way, as a claim's `state` and its `level`.
