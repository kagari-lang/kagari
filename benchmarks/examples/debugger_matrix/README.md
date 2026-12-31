# Debugger actor matrix

Run from the workspace root. Use normal Cargo parallelism and the unmodified
workspace release profile. The tests exercise a batch of real calls with the
same assertions as the timed workers.

```sh
cargo test --locked -p kagari-bench --example debugger_matrix
cargo test --locked -p kagari-bench --example debugger_matrix --features debugger
uv run python benchmarks/tools/debugger_matrix.py build
```

The [driver](../../tools/debugger_matrix.py) builds only this example, first
without and then with `kagari-bench/debugger`. It checks `debugger` on the
actual example, SDK and runtime compiler artifacts, including Cargo cache hits.
Do not use a workspace build: another package can enable the runtime feature.
Both executables are copied out of Cargo's shared example path. Keep the
checkout stable across builds. Check `target/debugger-matrix/build.json` for
the revision, local edits, machine, toolchain, features and executable hashes.

Once other builds, tests and profilers have stopped, run separately:

```sh
uv run python benchmarks/tools/debugger_matrix.py measure
```

This verifies both binaries and replaces `target/debugger-matrix/samples.csv`.
If there is contention, repeat **only** `measure` when idle. Rebuild after
changing source, features or toolchain. Keep raw files out of Git.

## Reading the rows

Five rounds launch a fresh process per case, serially, reversing case order
on alternate rounds. `compile` includes Core engine/session setup, checking
and encoding the [fixture](loop.kgr) as checked Debug Compact. `load` includes
Debuggable admission from memory, linking, binding and actor creation. No
persistent compilation cache, JIT preparation, DAP server or network is used.

One untimed call initializes the static array. The worker then installs the
requested control state, warms three batches and times eleven batches of 16
synchronous `run(4096)` calls. Each checks the triangular sum plus the last
array element. `execute` includes typed calls, result checks and, for stopping
rows, controller wakeups, commands and assertions. It excludes source-site
lookup, rule parsing, thread creation, printing and teardown.

| Case | Work per call |
| --- | --- |
| `off`, `disabled` | Ordinary actor in the respective binary; no endpoint |
| `listening`, `attached` | Live endpoint before or after Attach; no breakpoints |
| `sparse` | One breakpoint after the loop, then Continue |
| `step` | One pre-loop breakpoint, 64 StepInto stops, then Continue |
| `rules` | Two conditions per iteration; interpolate and check logs at 0 and 1, stop at 4095 |
| `inspect` | Same stop as sparse; stack, locals, first and last 64 children of a 1,048,576-element array |

The [controller](control.rs) checks event order, stop reasons and coordinates,
step progress, live totals, array size, indices and values including distinct
endpoints. `first_page` and `last_page` time only the blocking child request
and reply, excluding client verification. These intervals are **inside**
`execute`, not additional costs. CSV `ns` is the batch total; the summary
reports median, minimum and maximum of process medians of `ns / calls` per
phase. Compare rows separately; see the [matrix results](../../../docs/performance/debugger.md).
