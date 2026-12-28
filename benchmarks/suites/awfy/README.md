# Are We Fast Yet? in Kagari

Use this suite to compare execution of complete algorithms, not a particular
standard library or foreign function interface. See [the benchmark guide](../../README.md)
for paired regression gates, smaller mechanism tests and profiling. The [pinned
sources](../../upstream/awfy/README.md) include Java and Lua implementations and
license notices. Kagari ports are derived from those sources; retain the notices.

## Daily workflow

Run from the repository root. Save the last known good build once under
a new name, then compare as many candidates as needed.

```sh
uv run python scripts/bench.py quick awfy --save before
uv run python scripts/bench.py quick awfy --baseline before
uv run python scripts/bench.py accept awfy --baseline before
# Optional investigation of a specific signal
uv run python scripts/bench.py precise awfy --baseline before --engines jit --only json
```

| Action | Live workers per input and engine | Warmups / samples per process | Measurement budget |
| --- | --- | --- | --- |
| `quick` | Candidate once | 2 / 3 | 180 s |
| `accept` | Two live pairs, reverse order on round two | 2 / 5 | 600 s including controls |
| `precise` | Four rounds, paired when given a baseline | 30 / 11 | Explicit request only |

Both bounded actions require **all 14 official cases on both VM and JIT**.
Run one case per process, serially, at checked arithmetic and normal GC.
Check every invocation, probe VM in the first round and JIT in every
process. A mixed or fallback JIT route fails. The timer includes stripped
artifact preparation, startup, probes, warmups and samples. The driver
builds the release workers first and uses the executable paths that Cargo
reports for this build. It reports setup, measurement and total time separately.
A timeout leaves the logs and an inconclusive status. It cannot publish a
result or a baseline. Builds, tests and diagnostic counts run separately.

- `quick` needs no baseline. With `--save` it freezes the executable and
  28 verified sample logs under `target/bench/baselines/NAME/awfy-screen`.
  With `--baseline` it reports candidate / historical median. Check the
  machine, toolchain, Cargo lock, harness, settings, binary, samples,
  sources and stripped bytes before reuse. Choose a new name on mismatch.
- `accept` reruns the saved executable beside the candidate. Take the
  median of within-pair ratios of process medians. Report the range
  and the geometric mean across 14 cases per engine. The driver flags
  increases above 5% in both pairs, a ratio spread above 5% or an overall
  VM increase above 3% in both rounds for review.
  A noisy result does not schedule another run. Compare cancellation off
  and on, retained and fresh handlers, direct and aggregate calls with
  expansion enabled and disabled, and the called CLIF control separately.
  The warmed retained loop must stay within 1.20× of fresh in each mode.
- `accept` can display **historical**, unpaired Go and HotSpot medians
  using `--references DIR` with the output of
  `uv run python benchmarks/tools/go_awfy.py WORKER --java`. It checks
  machine, toolchains, flags, input hashes and every logged observation.
  Refresh the external rotation separately for a changed reference or a
  new live cross-language score. No historical row enters a live pair.
- `precise` allows `--only` and `--engines`. Use it when a small
  difference matters. Review the per-process evidence, including spread,
  before attributing a change. No bounded command invokes it.

Each run prints its directory under `target/bench/runs`. Inspect
`metadata.json` for build and timing context, `results.json` for
process samples, ratios, controls and follow-up cases, and the worker
logs for raw evidence. These names are separate from the VM-only
historical snapshots below.

For a compiler or foundation change that can alter stripped bytecode, add
`--compare-producers` to the command with `--baseline`. The driver still
requires identical sources, cases, policies and harness. Each binary
uses its own checked artifact cache. A live baseline must reproduce
the saved hashes. The report lists changed artifacts in `metadata.json`.
The ratio includes the effect of changed generated code. Omit this flag
for a comparison that requires byte-identical products across workers.

## Exploratory runs

```sh
uv run python scripts/bench.py list awfy
uv run python scripts/bench.py run awfy
uv run python scripts/bench.py run awfy --only list,json
uv run python scripts/bench.py run awfy --bench --group macro
uv run python scripts/bench.py check awfy --engines vm,lua,jit
uv run python scripts/bench.py count awfy --only json,richards --reduced
uv run python scripts/bench.py profile awfy --only list
```

`run awfy` now defaults to **all 14 cases on the interpreter**. Use `--only`
or `--group micro|macro` to focus. The old six-case `--quick` selection is
replaced by smaller, independently verified inputs, not fewer cases. See
[cases.csv](cases.csv) for the nine [micro](micro/) and five [macro](macro/)
inputs and ordered [SOM dependencies](som/). AWFY micro cases are independent
of `bench.py run micro`.

| Command or scale | Default engines | Rounds × warmups / samples | Target per sample | Isolation |
| --- | --- | --- | --- | --- |
| `check awfy` | VM, Lua | one verification only | none | grouped |
| `run awfy` or `--dev` | VM | 1 × 1 / 3 | 50 ms | grouped |
| `run awfy --bench` | VM | 1 × 1 / 5 | 100 ms | grouped |
| `run awfy --full` | VM | 2 × 2 / 3 | one official invocation | per case |

Override `--runs`, `--warmups` and `--samples` for a specific experiment. A
worker estimates the batch length from its last warmup (round up to the target,
clamp to 1–1024). It repeats **the same verified invocation**, not a different
problem size, and divides each sample's elapsed ns by its batch length. The
target is not a timeout. A slow invocation can exceed it. Every invocation
checks its oracle. `count` observes VM instructions on full inputs unless
`--reduced` selects check inputs. `profile` samples one full VM case on Windows
x64 or macOS. Neither is a timing run.

## Reuse results instead of rerunning controls

```sh
# Optional, once per scale/environment. Select --engines lua for Lua only.
uv run python scripts/bench.py reference awfy
# Before a change; choose a new name for each freeze.
uv run python scripts/bench.py freeze --name before --suite awfy
# After a change; the same freeze also supports a subset.
uv run python scripts/bench.py run awfy --baseline before
uv run python scripts/bench.py run awfy --baseline before --only list
```

- `reference` measures all 14 cases on `lua,java-int,java-jit` by default. It
  refreshes only selected engines under `target/bench/references/awfy/<scale>/`.
  VM runs automatically display compatible historical reference time divided by
  current VM time, with timestamps. Explicitly selected live engines take
  precedence. No Java classes are built when reusing Java results; the driver
  checks the installed JVM version. Missing or incompatible references are
  skipped, never substituted for live pairs.
- `freeze` stores validated VM **results**, not an executable, in
  `target/bench/baselines/NAME/awfy.json`. It never replaces an existing freeze.
  `--baseline NAME` reports elapsed change against these historical medians;
  positive means slower. Only a complete set reports the geometric mean change.
  An absent, incompatible or corrupt named baseline fails before timing.
- Use the same scale and sampling options for all three commands. Checks cover
  workload and harness bytes, inputs, sampling, machine, environment and relevant
  toolchains. The Kagari implementation itself may change between runs.
  [Snapshot validation](../../tools/awfy_snapshots.py) keeps original samples and
  provenance separate from live scores. **These are unpaired trends, not gates.**
  Recheck large changes on the same case and inspect raw samples. Use the
  [paired workflow](../../README.md#beforeafter-workflow) for regression gates.

## Official-size comparison

```sh
uv run python scripts/bench.py run awfy --full --engines vm,lua,java-int
uv run python scripts/bench.py run awfy --full --engines vm,lua,jit,java-int,java-jit
```

Only `run --full` uses [official inner arguments](../../upstream/awfy/rebench.conf)
for scoring. A five-engine run can take **over 20 minutes**. Times are medians
of process medians. For speed, pair by round, divide live Lua time by engine
time and take the median of those ratios per case. Higher is faster. Only 14
valid, unmixed live pairs earn an equally weighted geometric mean. No imputed
times, reused historical results, smaller inputs or stdlib rows count.

`jit` and `aot` request Kagari native code; AOT deployment requires x86-64
Windows MSVC. `java-int` and `java-jit` need `java` and `javac` on PATH (tested
with JDK 17). Both use `-Xss16m`; only `java-int` uses `-Xint`. `java-jit`
means JVM defaults, not verified C2 compilation or convergence. No system Lua,
external benchmark checkout or JDK is needed for VM and vendored Lua runs.

### HotSpot acceptance

For the [NA07 and NA09 scorecard](../../../docs/native-execution-architecture-design.md#scorecard)
use all 14 full inputs, ordinary GC, a release JIT worker and explicit
wrapping script arithmetic. The default checked policy still applies
to `quick` and `accept`. A checked JIT result cannot fill this score.

```sh
uv run python scripts/bench.py run awfy --full --engines jit,java-jit --overflow-checks off --runs 4 --warmups 30 --samples 11
```

Use fresh processes and only complete, verified, full-native JIT rows.
For each case divide the median JIT process median by the median HotSpot
process median. Take geometric means for micro, macro and all cases.
Separately divide the two process medians within each round and report
the median, range and number of pairs at or above 2×. Lower is better.
These ratios use the recorded process times, independently of the
Lua comparison. Use [paired runtime changes](#paired-runtime-changes)
with `--compare-overflow` for the separate cost of checked arithmetic.

### Paired runtime changes

For a VM or JIT change, save the two Release workers before timing. Build
each with the same harness, features and Cargo settings. Keep each revision
and its build details with the worker hash. For example, after saving the
before build in `target/before` and the candidate in `target/after`:

```sh
uv run python benchmarks/tools/awfy_pair.py target/before target/after --full --engines vm,jit
```

The [paired driver](../../tools/awfy_pair.py) uses the same input selection,
cache validator, frame checks and oracles as the official run. The driving
checkout records the environment. It cannot infer how a saved worker was
built. Both workers prepare their own products before timing. By default
any byte difference stops the comparison. Within each case and engine, alternate AB and BA by
case and round. Each letter is a new process. A mixed route invalidates
the native comparison. The summary prints A and B in ms, then median
paired B/A and the minimum and maximum paired ratios. A value below one
means the candidate ran faster. Only a complete suite gets an aggregate.

For a change to the compiler or bundled library, use `--compare-producers`.
This compares checked builds of matching inputs, reports every artifact
difference and includes changes to generated code in the result. Use
`--compare-overflow` with the **same** binary twice for checked (A) and
wrapping (B). Each pair must have identical source digests and distinct
artifacts. Workers verify the requested policy at load.

```sh
W=target/release/kagari-bench
uv run python benchmarks/tools/awfy_pair.py "$W" "$W" --full --engines vm,jit --runs 4 --compare-overflow
```

## Execution and evidence

[The scheduler](../../tools/awfy.py) builds once and groups cold KBC misses into
at most four compiler processes, all joined before timing. The key covers the
worker binary, manifest, component bytes, scale, script overflow checks and Havlak passes. Java classes
use a separate key covering JDK versions, flags, environment and Java sources.
Delete `target/bench/cache/` to rebuild disposable inputs. Keep other builds,
profiling and competing workloads out of measurements.

For short runs [the Rust worker](../../src/awfy.rs) shares SDK setup within an
engine round. Each case still verifies and links its own program and creates
its own actor or Lua state. Engines rotate by round. Full runs rotate by case
and round with a new process for every case and engine. Java always gets a
fresh JVM per case. Timers are `Instant` or `System.nanoTime`; normal GC stays
on. The Rust worker stack is 64 MiB. Compact permits 32 MiB of execution
storage for Havlak DFS.

The [Java worker](../../tools/AwfyRunner.java) allocates one duration per
sample before warmup. It formats batch and sample lines only after all
verified invocations have finished. Linking a reporting expression can
invalidate a class hierarchy assumption in already compiled benchmark
code. Check compilation and GC in separate fresh processes. Keep these
diagnostic samples out of comparisons. See the
[investigation](../../../docs/jit-v2-architecture-design.md#jv82-defer-java-reporting-until-after-measurement).

VM-only development timing has no frame probe. Correctness checks and the first
full VM round verify execution frames. Native requests always probe the selected
input on a separate actor, never during timing. This proves frame routing, not
native instruction coverage. Mixed routes retain timings but no speed score;
all-interpreted fallback and unavailable AOT have no native timing.

Each run writes metadata and worker logs under `target/bench/runs/`. Timing adds
`samples.csv` (batch and ns per invocation), `results.json` and `report.md` (ms).
For multiple `run` rounds, `checkpoint-N/` contains completed rounds through N,
not a final report. No checkpoint publishes a freeze or refreshes a reference.

## Local Go comparison

The [Go controls](go/README.md) cover all nine micro and five macro
cases at official sizes. Add `--java` to the local Go driver to rotate
Go, HotSpot and a checked JIT worker in fresh processes. Report these
local ports separately from the official Lua-relative score. The
pointer-slot Storage layout and its untaken branch experiment have
separate invocations and scores.

## Native transfers and managed storage

Locate a checked KBC in the normal worker's cache metadata. Build a
separate diagnostic worker to explain the observed cost. See
[code inspection](../../README.md#inspect-jit-code) to match a wire
function and call PC to the relocated machine code.

```sh
uv run python scripts/bench.py run awfy --only storage --full --engines jit --overflow-checks on
cargo build --release --locked -p kagari-bench --bin kagari-bench --features jit-dump
KAGARI_JIT_METRICS=1 target/release/kagari-bench awfy jit full 2 1 0 false storage 0 PATH_TO_KBC
```

With two warmups and one unbatched sample, read the last group on
stderr. The separate observed probe checks canonical frame counts.
Each group covers one synchronous top-level unobserved JIT invocation
and nested execution on the same thread, including reentry. Discard
timing columns from this worker.

* `JIT_ENTRIES` separates entries from Runtime and children entered
  directly by machine code. The latter exclude inlined work. One
  chain can publish several frames. A finish callback completes a
  published child or handles an exceptional return.
* `JIT_SITE` gives image ID, body index, word PC, opcode and count
  for ordinary call and effect callbacks. `JIT_HELPER` totals those
  callbacks by opcode. Body indices in a regular full image follow
  wire order. Image IDs are process-local.
* `JIT_HEAP` counts physical reservations by charged size including
  inline allocations. Individual objects use separate blocks. Page
  counts include attachments from a pool. `reserve` and `miss` count
  reservation callback attempts and misses. A failed inline charge
  transfers straight to the ordinary effect without this callback.
  The separate Native leaf count includes successful and failed attempts.
* `JIT_INLINE` counts successful inline reservations by slot stride in
  increasing order (16, 32, 48, 64, 128, 256 and 512 bytes). The
  callback handles word exhaustion and closure registration.
* `JIT_GC` counts commits, lengths of the VM root slices, traced
  objects and scanned reference-tail slots including
  holes. Root length includes nulls and immediate values. Mark time
  includes root release and page preparation. Sweep time excludes the
  intervening weak pass. Total and maximum duration include all three
  and cover each transaction separately. Use [GC_POLL](../../README.md)
  for pauses spanning contiguous transactions. Counting affects durations,
  especially on small collections.
* `JIT_SPACE` samples each collecting heap at commit and after each
  sweep step, in bytes. The last sample reports managed charge including
  frozen storage awaiting reclamation, unpublished string
  reservations and retained backing (attached pages plus individual
  blocks). Slack is retained minus live and reserved, including page
  headers, free slots and page tails. Slot rounding is charged to live
  objects. Peaks are independent maxima over these samples, excluding
  the shared pool and side tables. A pure sweep updates the sample
  without adding to the commit count.

The [window diagnostic](../../tools/storage_windows.py) runs a checked
`run(200)` perturbation separately. It expands the dynamic `Tree::Empty`
repeat into ten literal arms for this diagnostic only. By default it changes the size of
an untaken array arm. Pass `--scalars` to change the number of arguments
of a cold call, or `--rare` to take the extra arm once per tree. Compare
logical frames only within one variant. Keep these cases out of the full score.

## What is comparable

Algorithms and data structures under test run in Script, including the JSON
parser, Richards task functions, CD red-black tree and Havlak loop finder. Basic
arrays, `Buffer`, strings and math remain language services. Notable differences:

- [List](micro/list.kgr) uses `Option<Element>` rather than nullable pointers.
  [Storage](micro/storage.kgr) creates variable-size arrays as in Java;
  [Lua](../../upstream/awfy/lua/storage.lua#L41) stores the length in a table.
- [JSON](macro/json.kgr#L291) assembles the 25,820-byte input in a static
  initializer once per actor, then parses it `n` times per invocation. DeltaBlue
  uses Script strength lookup and a local sort.
- [Havlak](macro/havlak.kgr#L427) builds the full 5,213-node graph even at `n=1`.
  Dev and bench retain the first recognition, nesting and original result oracle,
  but run **1 or 5** additional discarded passes on every engine. [Java](../../tools/AwfyRunner.java)
  calls the upstream loop tester. The pinned Lua tester is private; the worker
  adjusts only its iteration argument in memory, accounting for the inclusive
  zero-based loop. Full and check retain the original 50 additional passes in
  Java/Kagari and 51 in [Lua](../../upstream/awfy/lua/havlak.lua#L576). Lua also
  connects trees differently. Do not infer interpreter cost from this ratio alone.

See the [interpreter controls](../../../docs/performance/applications.md#portable-windows-versus-arm64)
and the [native comparison with HotSpot](../../../docs/performance/native-workloads.md#windows-awfy-and-the-redesign-decision).
The two comparisons use different denominators.
