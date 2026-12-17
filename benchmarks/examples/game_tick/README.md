# Batched game tick

Use [game_tick.py](../../tools/game_tick.py) from the repository root with
the workspace Rust toolchain, Go and a JDK 17 or newer on PATH. Set
`JAVA_HOME` and prepend its `bin` to PATH when comparing specific HotSpot
versions. The runner uses the shared benchmark metadata and CSV reader.
It builds all workers serially and writes raw samples, toolchains, commands,
worker digests and per-process results beneath `target/bench/runs`.

```sh
uv run python benchmarks/tools/game_tick.py --check
uv run python benchmarks/tools/game_tick.py --runs 4 --seed 271
```

Each actor holds 128 distinct players in a reference array. Rust supplies
the script's initial roster as owned values through a typed call during
setup. Each tick
reads an input derived from its own previous result, refreshes or expires
an equipment buff, accrues energy, awards points at the energy threshold
and commits one batch result. The next tick observes both the new player
state and the committed points. The order is fixed across all workers.

| Worker | Timed route |
| --- | --- |
| `fixed` | Same scalar call as `jit` on a detached image with dedicated Scratch. |
| `jit` | Rust passes a scalar to [one script call](world.kgr) per actor. The Host type is registered and no handle has been issued. |
| `issued` | Same scalar route after one scoped call on the empty roster during setup. That scope has ended and its capability is revoked. |
| `host` | A scoped script entry calls Rust to read and commit once each around the same script loop. This includes the wrapper, capability checks and two callbacks. |
| [Rust](rust.rs), [Go](tick.go), [Java](GameTick.java) | Direct service loops with the same inputs, reference arrays and commit order. |

The four script workers use eager JIT and checked script arithmetic.
All except `fixed` subscribe to a shared live installation. Compare
`jit` with `fixed` for actual public costs and repeat with the
[matched Scratch control](../../../docs/jit-v2-architecture-design.md#publication-admission-and-retained-code)
to separate storage effects. The `issued` contrast isolates persistent
effects of Host history, including any change to allocation admission.
It adds a setup call, so its first tick can already have warmed code.
Compare `host` to `issued` for the additional scoped route. Inspect
[Host slots](../../../crates/kagari-runtime/src/host/store.rs) and
[invocation admission](../../../crates/kagari-runtime/src/vm/jit.rs)
before interpreting a gap.

All player fields and scores are signed 32-bit values. Base power is
20 to 50, gear is 0 to 9 and a buff adds 13. Since energy stays below
200, a tick can cross the threshold at most once per player. A pulse
is at most 112 and points per player are at most 184. With at most
4,096 players, a seed up to one million and at most one million ticks,
initialization, feedback and scoring all fit i32. Rust Release, Go and
Java use ordinary integer operators. Overflow behavior outside these
bounds differs. Each language allocates persistent players behind
pointers. Object headers, alignment, reference width and allocators
differ. A transient update is a script object, a Java record and a
returned struct value in Go and Rust. Actual allocation depends on
optimization. The controls do not model actor quotas, reload, scoped
borrows or script failure handling.

## Sampling and validation

The untimed probe compares 64 ticks and all final fields against an
independent Python model using expiry deadlines and cumulative energy.
It includes the interpreter and checks backend frame counts separately.
The probe counts actual Runtime entries with private calls enabled. Timed workers exclude observation.
A fresh Rust run supplies the complete trace for the other fresh processes,
including every warmup result. State rows encode each player's base, gear,
buff and energy without collisions in their admitted ranges. The driver
rejects missing results or a different trajectory.

One tick covers a serial round over one or eight actors on one thread.
Eight actors measure aggregate round latency and pressure from distinct
resident states. They provide no parallel scalability result. Scores and
durations go into preallocated storage. Output and final state reads occur
after measurement. Integer nanoseconds can be quantized by the platform
clock, especially for the single-actor native controls. Keep engine creation, source export, KBC load and binding,
actor initialization and the first tick separate. The worker logs those
setup phases on stderr. After one cold tick and 16,384 warm ticks, retain
8,192 timed rounds. Compare process medians, nearest-rank p95 and p99,
maximum and total player updates per second. Process order reverses on
alternate runs. Report paired ratios and spread, separately for each actor
count. Tail outliers can include scheduling, GC and compiler activity.
Keep this diagnostic separate from the AWFY score.

## Separating physical allocation from call admission

Use separate worktrees and the same command, seed and actor counts. Compare
`jit` and `issued` for the original script and each edit. Keep all score,
state and observation checks. These source edits are diagnostic controls for
this fixed execution without reload, faults or a binding quota. They change
call or mutation boundaries and do not justify compiler transformations.

1. Return a scalar. Change the return type of `resolve` to `i32`. Replace
   its constructor with assignments of `energy` to `p.energy` and `buff` to
   `p.buff`, in that order, and return `points`. Replace the four caller
   statements from `val update` through the addition with
   `total += resolve(p, pulse);`. Remove the unused `Update` declaration.
2. Inline the original `resolve` body at the call, retaining the constructor
   as `val update = Update { energy, buff, points };` and its three field
   reads. Remove the unused function.
3. In the inlined version, assign the two scalar variables to the player
   and add `points` directly. Remove the constructor and type declaration.

Check the [JIT dump](../../README.md#inspect-jit-code) for `tick` and
`resolve` together. A fully expanded call can still request a heap slot
and transfer to Runtime at the original call PC on a miss. Compare the
counter `jit_entries` in each process log to the number of actor ticks.
That counter records Runtime transfers into JIT code, including
reentries. Only the diagnostic build adds private machine calls.
Use the separate observed probe for Runtime frames and interpreter
transitions.

## Separate diagnostics

```sh
mkdir -p target/game-profile
go build -gcflags='command-line-arguments=-m=2 -d=ssa/check_bce/debug=1' -o target/game-profile/tick benchmarks/examples/game_tick/tick.go 2>target/game-profile/go.log
go tool objdump -s 'main\.\(\*actor\)\.tick|main\.\(\*player\)\.resolve' target/game-profile/tick >target/game-profile/go.s
TICK_COUNTERS=1 target/game-profile/tick 8 128 24577 271 >target/game-profile/go.csv
javac --release 17 -d target/game-profile benchmarks/examples/game_tick/GameTick.java
TICK_COUNTERS=1 java -cp target/game-profile GameTick 8 128 24577 271 >target/game-profile/java.csv
java -XX:+UnlockDiagnosticVMOptions -XX:+PrintCompilation -XX:+PrintInlining -Xlog:gc -cp target/game-profile GameTick 8 128 24577 271 >target/game-profile/java.log
java -XX:+UnlockDiagnosticVMOptions -XX:+LogCompilation -XX:LogFile=target/game-profile/hotspot.xml -cp target/game-profile GameTick 8 128 24577 271 >target/game-profile/hotspot.csv
cargo build --locked --release -p kagari-bench --features jit-dump --example game_tick
KAGARI_JIT_DUMP=target/game-profile/inspect target/release/examples/game_tick jit 1 128 64 271 >target/game-profile/check.csv
cargo build --locked -p kagari-bench --release --features diagnostics --example game_tick
target/release/examples/game_tick jit 8 128 24577 271 >target/game-profile/trace.csv
```

Use `TICK_COUNTERS=1` only on individual diagnostic workers. Before and
after the complete tick sequence, Go reads [MemStats](https://pkg.go.dev/runtime#MemStats)
for cumulative allocation bytes, cycle count and stop time. Java reads
[per-collector MXBeans](https://docs.oracle.com/en/java/javase/17/docs/api/java.management/java/lang/management/GarbageCollectorMXBean.html)
for collection count and approximate elapsed collection time in milliseconds
when available. Java collection time can include concurrent work. Both
measure process effects in the interval, excluding the later CSV writer.

Repeat the Rust diagnostic binary with `issued` and `host`. Its thread-local
allocator records requests, requested bytes and net growth across all ticks
including warmup. Timing this binary would include instrumentation.
A single managed page can serve many updates. The actor API exposes no
per-collection pause counter, so allocator requests cannot identify GC
pauses or physical object counts. Go bounds diagnostics include indexing
in the worker and CSV writer. Attribute checks only to the relevant source
loop and inspect the corresponding optimized instructions.

For HotSpot, locate the level 4 compilation of `GameTick.tick`. Within
that task in the XML, resolve `eliminate_allocation` by matching its type
to the local `GameTick$Update` class ID and trace its `jvms` entries to
`resolve` and `tick`. IDs can change between compilation tasks and runs.
A zero collection count alone cannot establish scalar replacement.
