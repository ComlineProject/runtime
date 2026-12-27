# Runtime Standard


## Live trace

`trace::LiveTrace` records this process's connections into memory that another
process can follow while it runs, as
[`comline.trace@1`](https://github.com/ComlineProject/docs/blob/main/docs/docs/proposals/comline.trace@1.md).
Linux only, for now.

- **Where:** `$XDG_RUNTIME_DIR/comline/trace/<process id>.ctrace`, which only this
  user can open.
- **How much:** about 4.5 MiB at most, a section for each CPU core, unless set
  otherwise.
- **Whether its process still runs:** it holds a lock (`flock`) on the file until it
  ends, however it does.
- **When:** `LiveTrace::open` always records. `LiveTrace::from_env` does when
  `COMLINE_TRACE` is `1`, or the absolute path of a directory to record in, so a
  program that has this one line can be followed without a new build.
- **Which program it is:** the executable's file name, or what `Builder::program` says,
  or what `COMLINE_TRACE_NAME` says, which comes first.
- **After a crash:** the file stays. The next process to open a trace keeps the three
  newest of those of each program, 16 in all, and removes the rest.
- **The clock:** `CLOCK_MONOTONIC`. Where reading that is slow, as in some virtual
  machines, the CPU's own counter, if the CPU says it's steady and the system lists
  it as usable. The file says which, and how fast it counts. Many virtual machines
  don't say, and `Builder::cpu_clock` uses it anyway.


## Capacity Management


### Resources for ideas and inspirations
https://www.youtube.com/watch?v=m64SWl9bfvk

