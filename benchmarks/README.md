# Kagari benchmarks

Run [scripts/bench.py](../scripts/bench.py) from the repository root with `uv`
and the workspace Rust toolchain. Start by listing the available cases, then
check one workload before measuring it:

```sh
uv run python scripts/bench.py list
uv run python scripts/bench.py list matched
uv run python scripts/bench.py check matched --only calls
uv run python scripts/bench.py run matched --only calls --interpreter-only
```

**Are We Fast Yet? (AWFY) is the sole cross-language aggregate.** Run
`uv run python scripts/bench.py quick awfy` for all 14 official inputs
on the VM and JIT. Use [the bounded workflow](suites/awfy/README.md#daily-workflow)
for paired acceptance and separate precision runs. `run awfy` still
provides reduced VM experiments and `run awfy --full --engines vm,lua`
compares live official-size inputs. See the [AWFY guide](suites/awfy/README.md)
for reference refresh, result freezes and scoring.
For independent runs on multiple machines, use the [architecture validation assignments](architecture.md).
The suites below answer narrower questions. Compare their rows individually;
do not combine them into a language score.

| Question | Suite or workflow |
| --- | --- |
| How long does a complete loop or call take? | [Matched workloads and embedding](#matched-workloads-and-embedding) |
| What changes with a bare JIT, Host registration or reload? | [JIT isolation controls](#jit-isolation-controls) |
| Which operations account for a difference? | [Fast interpreter micro runs](#fast-interpreter-micro-runs), [instruction counts](#instruction-counts) |
| What does it cost to admit tasks, share code or reload? | [Runtime](#runtime) |
| What do 50 loose plugins cost to start, reload and unload? | [Plugin host](#plugin-host) |
| How much does each debugger state cost? | [Debugger matrix](examples/debugger_matrix/README.md) |
| How do collection implementations and provider boundaries compare? | [Standard library](#standard-library) |
| How much work does parsing, lowering or an editor request take? | [Frontend](#frontend) |
| Where does the interpreter spend time? | [Profiling](#profiling) |
| Did a runtime change meet its target? | [Before/after workflow](#beforeafter-workflow) |

Use `list SUITE` to discover groups and, where available, case names. `check`
is for correctness, not performance. Keep builds, tests, profiling, counting
and ordinary timing separate. The driver prints the output directory; keep
raw evidence with the revision, machine, toolchain and build settings.

The Matched and AWFY workers check script integer overflow by default,
including in release builds of the Rust binaries. Pass `--overflow-checks=off`
to compare wrapping scripts with wrapping raw CLIF. Keep checked and wrapping
results separate. The setting participates in cache keys and frozen VM
comparisons. A loaded artifact must match the requested policy. Use the
[AWFY driver](suites/awfy/README.md#paired-runtime-changes) for paired
comparisons between policies.

## Matched workloads and embedding

```sh
uv run python scripts/bench.py run matched
uv run python scripts/bench.py run matched --group numeric
uv run python scripts/bench.py run matched --group cost --runs 7
uv run python scripts/bench.py run embedding --group forms
uv run python scripts/bench.py run embedding --group entry
```

The [matched fixtures](suites/matched/) run in the locked release worker
`kagari-bench`. It embeds vendored PUC Lua 5.4, not LuaJIT; no system Lua is
needed. Independent Rust calculations check results. Matching the algorithm
and inputs does not make integer overflow, bounds checks, GC, table layouts or
error propagation equivalent.

- `matched` defaults to `original`. Select one exact name with `--only`:
  `entry` (1,000 host calls per batch returning 42), `arithmetic` (50,000
  iterations), `branches` (30,000), `calls` (10,000), `fibonacci` (n = 20),
  `arrays` (2,000 elements) or `maps` (1,000 sparse keys). The last two compare
  Std `Vec` and `HashMap` with dense and sparse Lua tables respectively.
- `embedding` defaults to `forms`, the same eleven source forms as `matched
  --group forms`. Each runs 5,000 iterations. `host_callback` uses the same
  Rust helper in both engines; `native` uses a Lua script helper on the Lua
  side. String cases measure byte length. `embedding --group entry` selects
  the original `entry` case, not process startup.
- `numeric` exercises bounded integer and floating-point domains. Kagari uses
  `while`, Lua numeric `for`. These are diagnostics, not paired gates.
- `cost` compares numeric conversions and bit operations, indexed reads and
  writes, calls and reference passing with controls. For each engine, subtract
  the control median from the case median **within each process**, then divide
  by 5,000. `cost_deltas` summarizes these signed ns/iteration differences and
  the within-process Kagari-minus-Lua gap. They include other work changed by
  the contrast, not just one instruction. A range crossing zero warrants caution.

Original, forms and unfiltered micro runs probe JIT by default. Use
`--interpreter-only` to skip native preparation and execution while retaining
Lua. On x86-64 Windows MSVC, `--aot` adds AOT to one of these suites, or run
all workloads together:

```sh
uv run python scripts/bench.py run matched --all-native
```

Read the separate frame probe: **full-native** means only the requested native
backend ran script frames; **mixed** includes interpreted frames. Host work is
not a script frame. Unsupported routes have no timing. Native preparation and
compiled text bytes are per linked image, not hot execution time or RSS.

### Java controls for matched workloads

[MatchedRunner](tools/MatchedRunner.java) uses JDK 17 or later. Compile once.
Omit names to run all controls, including the eight [JIT v2 kernels](../docs/review/jit.md#same-machine-java-controls)
and selected [micro cases](suites/matched/micro_ops/).

```sh
javac -encoding UTF-8 -d target/bench/java-matched benchmarks/tools/MatchedRunner.java
java -cp target/bench/java-matched MatchedRunner
java -Xint -cp target/bench/java-matched MatchedRunner forms_direct forms_helper
java -cp target/bench/java-matched MatchedRunner switch_dispatch switch_call delta_call delta_pair delta_window palette_call
```

For each case the worker reads a volatile input on every invocation, doubles
the batch until it takes at least 20 ms, warms six more batches and measures
eleven. It checks each batch against the sum expected from the independent
Rust oracle. Divide CSV `ns` by `batch` before computing a process median.
Run fresh JVMs sequentially, alternating with the Kagari worker. Record JVM
version, flags, process order and spread. Inspect compilation and inlining
in a separate JVM with `-XX:+UnlockDiagnosticVMOptions -XX:+PrintCompilation -XX:+PrintInlining`.

The loops use checked integer operations. Java uses a single implementation
object for `forms_interface`, three different receiver classes at one
`interface_poly` site, `OptionalInt`, a tagged result record, heap
`IntBuffer`, boxed generic collections and an `int[]` in the packed control.
HotSpot can remove whole objects or simplify a loop. The timings include
those optimizations and cannot establish physical allocation counts.
Java has no matching actor, Host capabilities, reload or VM stack quotas.
Keep these per-case controls separate from the AWFY score.

### Surviving JIT calls

[Check dispatch](tools/jit_calls.py) on the same stripped checked images
in fresh processes with shared inlining enabled and disabled. The
direct loop, exact interface getter and writer, wide closure and
forwarding chain all use the same budget. Joined callbacks still
exercise physical calls. The mutable receiver commits once per call.
The diagnostic run checks public entries, actual machine entries,
Runtime helpers, heap objects and checksums separately.

```sh
cargo build --locked -p kagari-bench --bin kagari-bench --features jit-dump
uv run python benchmarks/tools/jit_calls.py target/debug/kagari-bench
```

Only diagnostic builds with `jit-call-controls` (included by the benchmark's
`jit-dump`) honor `KAGARI_JIT_NO_INLINE=1`. This disables expansion,
including recursive unfolding and guarded prefixes. Scalar replacement
of an already local identity and self-tail restart remain independent.
Leave the variable unset for ordinary planning. Keep the policy fixed
for the life of the process.

For the [terrain workload](tests/fixtures/jit-terrain.kgr) compile and
run `run 50003 5096623`. Compare normal planning with
`raw_cranelift none --inline-terrain --latch`, and with inlining
disabled compare to `raw_cranelift speed --terrain`. The latter checks 15 machine
call sites, eight in setup and seven per iteration. Use `--check` to
exercise running-sum failure. With `jit-call-controls`, set
`KAGARI_JIT_INLINE_BUDGET` to 64, 128 or 256 (default) for the cap sweep.
With `jit-call-controls`, `KAGARI_JIT_PLAN_TIMES=1` writes `JIT_PLAN_NS`
records to stderr. Each thread reports its outer scope separately. Inclusive
nanoseconds include nested work; exclusive nanoseconds partition the scope.
Do not sum parallel threads as wall time. `current` counts standalone current
functions; `core` and `adapter` count linked definitions separately. Byte and
proof-rejection counters omit zeros. Use a separate build without the feature
for raw comparisons.

For timing, omit dumps and entry counting. Use a public `(i32) -> i32`
export and an independent expected result. For example, compare the
direct loop with the checked called increment at all three raw levels
with and without `--latch`.

```sh
cargo build --locked --release -p kagari-bench --bin kagari-bench --example raw_cranelift --features jit-call-controls
worker=target/release/kagari-bench
"$worker" jit-calls compile benchmarks/tests/fixtures/jit-calls.kgr target/calls.kbc
KAGARI_JIT_NO_INLINE=1 "$worker" jit-calls target/calls.kbc direct 50003 1250175006
target/release/examples/raw_cranelift none --increment --latch
```

`SETUP` gives KBC bytes, verification ns, eager link ns and total image
text bytes. Divide each `SAMPLE` total ns by the preceding batch count.
Both workers double to at least 20 ms, warm six batches and measure
eleven. The raw checked helper returns a value and overflow flag. The
caller distinguishes helper overflow from sum overflow, with no actor,
managed values or source metadata. Keep this diagnostic group separate
from the scored suites.

For the 26/27 argument controls, generate the same inputs as CI. Compare
the two surviving calls with the [private CLIF helper](examples/raw_cranelift/pressure.rs).
Screen none, speed and speed_and_size with and without `--latch`.
The untimed checks exercise both cold arms and the first overflowing
sum. Each timed iteration calls a checked six-operation helper.

```sh
uv run python -B -c 'import sys, pathlib
sys.path.insert(0, "benchmarks/tools")
from jit_calls import pressure_source
for width in (26, 27):
    pathlib.Path(f"target/pressure{width}.kgr").write_text(pressure_source(width), encoding="utf-8")'
for width in 26 27; do
    "$worker" jit-calls compile "target/pressure$width.kgr" "target/pressure$width.kbc"
    KAGARI_JIT_NO_INLINE=1 "$worker" jit-calls "target/pressure$width.kbc" run 50003 1250175006
done
target/release/examples/raw_cranelift speed_and_size --pressure --latch
```

For a [two-way closure choice](examples/raw_cranelift/choice.rs), run
`target/release/examples/raw_cranelift speed --choice --latch`.
The odd input 50,003 selects subtraction and returns 1,250,075,000.
The even input 50,002 selects addition and returns 1,250,125,003.
Compare local dispatch with forwarding through one additional helper.
Both read the live tag and capture, call a checked private body, test
status and check the sum. The host supplies a stable root and storage
for one closure. A third tag exercises a checked miss outside timing.
The hand control omits allocation, GC, admission and Runtime publication.
Use `--check` to verify results, failure positions and machine calls
without collecting times.

For [indirect closure dispatch](examples/raw_cranelift/dynamic.rs) use
`dynamic_source(9, "late")` from [the control driver](tools/jit_calls.py).
Compile and invoke `run 50003 1250175006` as above. Compare both off
with `raw_cranelift speed --dynamic --latch` and the other raw levels.
Each iteration reads a live tag, checks machine credit, directory bounds,
signature and entry, then calls a leaf through a paged binding. Its scalar
capture follows the reference tail. The raw host supplies pinned storage.
Cross-page selection, guard failures and both checked overflow positions
run outside timing. The miss callback models a cold exit only. Use the SDK
tests for actual publication, managed storage and replay.

For [private aggregate projection](../crates/kagari-compiler/tests/fixtures/private-components.kgr)
use `joined 50003 275024` and `known 50003 50003`. Compare the former
with `raw_cranelift none --joined --latch`. It updates two separate
objects supplied by the harness. Repeat the [shipping tariff](tests/fixtures/jit-shipping.kgr)
with `quote 50003 36945455`. Set `KAGARI_CALL_VM=1` for uncounted
interpreter timing and `KAGARI_CALL_HEAP_BYTES=4096` for pressure.

For private literal arrays compare `storage 10000 49995000` with
`raw_cranelift none --pair-identity` with inlining disabled.
Both retain a two-word call and checked sum. Use
`sampled 10000 24990000` for a dynamic index that keeps the array.
For [full-width elements](tests/fixtures/jit-readings.kgr) run
`readings 10000 25000000` and `buffered 10000 49995000` against
`raw_cranelift none --wide-array --latch` and
`raw_cranelift none --wide-buffer --latch` respectively.
`intervals` and `latency` both take `10000 25000000`.

For [guarded keys](tests/fixtures/jit-keys.kgr), compare
`keys -50003 0` with [handwritten CLIF](examples/raw_cranelift/keys.rs)
using `raw_cranelift speed --keys --latch`. Both execute the two f64
shifts and a private two-result predicate 50,003 times. The control
uses a host origin and stops at the first acceptance. Check the positive
witness outside timing. Use Kagari `keys 50003 12500` for actual
publication, reservation failures and identity checks. The
[second fixture](../crates/kagari/tests/fixtures/embedding/jit/key-positions.kgr)
feeds the same predicate from scalar-only constructors on both sides.

For [field reuse across a relay](tests/fixtures/jit-fields.kgr), compile
that file with the same worker. Use `run 50003 1250875048` and compare
against `raw_cranelift speed --fields --latch`. The raw worker passes the
same object twice, loads its i64 payload at byte eight once, truncates
to i32 and retains it across two calls inside the scoring function.
Each private result carries an overflow status. Setup uses a stack cell
and omits managed allocation. With both substitutions disabled the JIT
control should execute 150,009 private calls. Check the surviving score
function's loads and checked additions separately from the call count.

### Inspect JIT code

Build a separate diagnostic worker and select an output root explicitly.
Use these workers for checks only. Rebuild without the feature for timing.

```sh
cargo build --locked --release -p kagari-bench --features jit-dump --bin kagari-bench --example raw_cranelift
KAGARI_JIT_DUMP=target/inspect/raw target/release/examples/raw_cranelift speed --check
KAGARI_JIT_DUMP=target/inspect/jit target/release/kagari-bench --check --micro-ops --only=array_i32_rw
```

For placement and offsets, omit private entry counters. Counting inserts
instructions after calls and can shift a later loop. Build the same worker
with only the backend dump feature and its diagnostic controls. Use the
same checked artifact and leave inline overrides unset.

```sh
cargo build --locked --release -p kagari-bench --features jit-call-controls,kagari-codegen-cranelift/jit-dump
target/release/kagari-bench awfy compile full 0 0 0 false bounce 0 target/bounce.kbc
KAGARI_JIT_DUMP=target/inspect/layout target/release/kagari-bench awfy jit full 0 0 0 false bounce 0 target/bounce.kbc
```

An image gets its own directory. Its `perf.map` lists the hexadecimal
start address, hexadecimal length and compiler ID of each finalized
definition. Use only with a sample of that process, before code unload.
Each `funcidN` has CLIF before Cranelift
module definition (after Kagari-specific optimization), CLIF after codegen,
VCode, and finally the relocated function bytes in `.bin`. Read raw kernel
names from the first line of `.before`. For Kagari look up the wire index
and C entry in the first line of `.projected`. Its filename identifies
the call target, which may differ from the C entry. The last line lists
the call PC, target wire index and selected machine FuncId for each planned
site. None means complete expansion. A machine edge can also be the
fallback for a partial expansion. Follow the actual entry and compare
the fast and slow routes in CLIF and final text. Check the plan against
`OUTER_DIRECT_ENTRIES`, which counts direct descendants of an actual
top-level machine invocation. Runtime re-entry starts a separate count.
Lengths exclude inter-function alignment, veneers and the GOT.
Disassemble as native binary data. Treat
absolute addresses and relocations as local to this process.

AWFY uses an existing artifact and one checked invocation, e.g.
`KAGARI_JIT_DUMP=target/inspect/queens target/release/kagari-bench awfy jit full 0 1 0 false queens 0 PATH_TO_KBC`.
The `embedding_jit` and `script_collections` examples also accept
`--check` with this feature. Discard timing columns from these runs.
On Apple silicon, change to a single image directory. For example,
inspect the first function using the host's LLVM tools.

```sh
printf '.text\n.globl _code\n_code:\n.incbin "funcid0.bin"\n' | clang -arch arm64 -x assembler -c -o image.o -
xcrun llvm-objdump --no-show-raw-insn -d image.o
```

### JIT isolation controls

For a paired JIT comparison use the [saved-worker driver](tools/jit_pair.py).
Build each revision with the same harness and release settings. Keep
the selected binaries outside Cargo's output paths before rebuilding.
Record each revision, toolchain, features and build command alongside
its binary hash. The driver records its **own** checkout separately.

```sh
cargo build --locked --release -p kagari-bench --bin kagari-bench \
    --example script_collections --example embedding_jit --example raw_cranelift
# Repeat at each revision, replacing A by B for the second build.
mkdir -p target/bench/A
cp target/release/kagari-bench target/release/examples/script_collections \
   target/release/examples/embedding_jit target/release/examples/raw_cranelift target/bench/A/
a=target/bench/A
b=target/bench/B
uv run python benchmarks/tools/jit_pair.py original "$a/kagari-bench" "$b/kagari-bench" --only fibonacci
uv run python benchmarks/tools/jit_pair.py forms "$a/kagari-bench" "$b/kagari-bench"
uv run python benchmarks/tools/jit_pair.py micro "$a/kagari-bench" "$b/kagari-bench" --only vec_iter,vec_each
uv run python benchmarks/tools/jit_pair.py collections "$a/script_collections" "$b/script_collections"
uv run python benchmarks/tools/jit_pair.py embedding "$a/embedding_jit" "$b/embedding_jit"
uv run python benchmarks/tools/jit_pair.py raw "$a/raw_cranelift" "$b/raw_cranelift" --level speed
```

Four sequential pairs by default. Alternate process order and reverse
both workers' cases in pairs two and three of each four. Each worker
owns calibration, warmups and oracle checks. Compare medians inside
each process, then report the median and range of paired B/A ratios.
Collections already emits one median of eleven per process. Embedding
uses a separate `--check` invocation per binary. Keep setup and code
size separate from execution. The run directory holds original CSVs
and stderr, worker digests and arguments, process medians and ratios.
The raw and collection setup messages stay in stderr. Those examples
have no fixture digest protocol. Use the same benchmark source on both
sides. Run all three raw levels separately before choosing a control.

Each micro worker emits its own KBC from verified identical fixture bytes.
Different products require `--compare-producers`. For original, forms, micro or raw use
`--overflow-checks off` on both sides or `--compare-overflow` with the
same binary twice for checked A and wrapping B. Keep these comparisons
separate from the interpreter gates and [AWFY](tools/awfy_pair.py).

For a native reference keep the two ordinary release binaries above.
At the same revision, build a third worker with the same toolchain and
features plus `kagari/jit-entry-counts`. Run checked and wrapping arithmetic
separately.

```sh
cargo build --locked --release -p kagari-bench --bin kagari-bench --features kagari/jit-entry-counts
cp target/release/kagari-bench "$a/entry-counts"
uv run python benchmarks/tools/jit_reference.py "$a/kagari-bench" "$a/raw_cranelift" \
    --entry-counts "$a/entry-counts" --rounds 4
# For wrapping arithmetic repeat the driver with --overflow-checks off.
```

[The driver](tools/jit_reference.py) rotates nine processes per round.
Three run the original, forms and micro suites. Six cover all three raw
levels with a loop test at the header or the back edge (`--latch`).
Reverse case order on alternating rounds. Verify input, checksum and
policy for every alternative. For each workload use one implementation
and level with the lowest median across the run. Report the median and
range of same-round JIT/reference ratios. Find all candidate times,
phase medians, text sizes and entry counts in `results.json`.

After all timed rounds, the driver replays each micro round with the
entry-count worker. It reuses the same KBC, selected workloads, case order,
three warmups and eleven invocations. The worker verifies results and
emits `entry_check` rows with zero duration. The driver rejects those rows
as timing samples. It checks binary and KBC hashes, fixture bytes, overflow
and cancellation policies, input sizes, checksums and full native routes.
Keep the build records alongside the binaries to establish their common
revision.

Use the fastest called, inline or scalarized control for removable
calls, including `switch_call` and `delta_call`. The latter measures
absolute changes in a repeating signed-byte ramp. Its helper stores
the sample before a potentially trapping subtraction. `delta_pair`
also rebases the stream at indices 2, 10, 18 and so on. At each rebase
the producer writes directly to the baseline Cell, so the two arguments
alias and the change is zero. Otherwise it writes to a separate input
Cell. Both physical controls use the same header and sign-extended
field, with the same ordered writes. The bounded versions use the
signed-byte range and check the trip limit before timing.

[`delta_window`](suites/matched/micro_ops/window.kgr) records each signed
sample in an eight-slot history before measuring a four-sample change.
At slot 2 the two indices coincide and the change must be zero. Otherwise
the read selects the opposite slot, initially zero. The called and flat
CLIF controls use an eight-byte array header and eight packed i32 values.
Only the private caller supplies indices, masked to 0 through 7. The
scalarized control carries the last four samples and selects the new one
at a rebase. Both actual and substituted forms retain the checked and
separately bounded arithmetic variants.

[`palette_call`](suites/matched/micro_ops/palette.kgr) has one ordinary
static call per byte to decode a 16 by 16 indexed tile. Each of the 256
keys occurs at least 195 times. Sixteen different outputs contribute to
the sum of their XORs with the full pixel position. The same-image
planner pays for the complete decision, including keys sharing an arm.
Neither a callee name nor a compiler flag affects its eligibility.
Compare both a 256-key switch and an indexed read of immutable bytes at
each raw boundary. A bounded control uses the sum of i + 80 as an upper
bound. The raw harness checks every prefix through the first complete tile.
Compare called and inline costs within the same implementation and level
to distinguish call overhead from lookup quality.
The Java and Lua controls index the same immutable string. For a separate
source-shaped Java screen, replace the body of `decodePixel` in a temporary
copy with the 16 grouped `case` arms of `decode_pixel`, using commas between
keys and a zero default. Run the same driver on that copy. Verify the
`tableswitch` with `javap -c -private` and inspect compilation separately.

The diagnostic geometric mean gives each row with a limit one vote.
Screen `delta_pair`, `delta_window` and `palette_call` independently.
Only a surviving call receives the ordinary-call allowance against its fastest actual
call. Each `/inline` row compares the same JIT samples with inline and
scalarized versions. A folded or ambiguous site faces all variants
at the removable-call limit. Withhold the mean if no site survives
or any site is ambiguous. A warm diagnostic invocation has one entry plus an
optional wrapper when folded, plus 50,003 more for a surviving call.
The direct, helper, field and captured-cell forms use the same
recurrence as the concrete generic and known interface rows. Keep
their costs visible without weighting that recurrence four more times.

The `UNOBSERVED_JIT_ENTRIES` record contains the workload, counter scope,
cancellation flag, warmup invocations and entries, then post-warmup
invocations and entries. The first invocation can grow Scratch and take a
different route. Both series exclude warmup counts. Ordinary workers
report `runtime_entries_per_invocation` with scope `runtime`. A single
Runtime entry can reach thousands of private calls. Only the diagnostic
worker reports `physical_entries_per_invocation` with scope `physical`,
including private machine entries. Those counts alone feed the call screen.
Counts are a screen. Confirm the actual machine edge with a separate
[diagnostic worker](#inspect-jit-code), `--check --micro-ops`,
`--only=delta_pair`, `--only=delta_window` or `--only=palette_call`, `--fixture-evidence` and
the timed KBC and policy. Check the planned and emitted call from
the actual loop to the two-root field update, indexed write followed by
a read or scalar decoder. The warmed `OUTER_DIRECT_ENTRIES` for
a surviving call must be 50,003 or 50,004
including a possible wrapper, and exactly one less than the matching
unobserved JIT count. If all calls fold, find a surviving ordinary
call before claiming that target.
The raw workers have no actor, quota, collection or reload behavior.
Account separately for those differences even on equivalent payloads.

Run from the repository root. Keep builds and diagnostics outside timing.
The [audit](../docs/review/jit.md#compiler-and-jit-audit)
specifies the case order, aggregation, machine and limits of comparison.

```sh
cargo build --locked --release -p kagari-bench --example raw_cranelift
target/release/examples/raw_cranelift none --check
target/release/examples/raw_cranelift speed --check
target/release/examples/raw_cranelift speed_and_size --check
target/release/examples/raw_cranelift none
target/release/examples/raw_cranelift speed
target/release/examples/raw_cranelift speed_and_size
mkdir -p target/bench/java-matched
javac -encoding UTF-8 -d target/bench/java-matched benchmarks/tools/MatchedRunner.java
java -Dkagari.reusePacked=true -cp target/bench/java-matched MatchedRunner \
  arithmetic branches calls fibonacci forms_direct forms_helper array_i32_rw
```

[Handwritten CLIF](examples/raw_cranelift/kernels.rs) uses checked i32
arithmetic on bounded inputs by default. An unexpected checked overflow
terminates the process. Pass `--overflow-checks=off` for wrapping CLIF.
There is no managed stack, collector or reload. The runner checks multiple
inputs against a Rust oracle before measurement. The first seven rows match
the Java inputs and checksums. Both clear a reused 256-element array with
this JVM option. Without it Java still allocates. Use `--reverse` to reverse
the raw cases. Aggregation and batch calibration match the Java controls.

Compare `calls_inline` and `fib_inline` with the corresponding non-inlined
controls. The raw worker's `--recursion` selection also measures three
through six inlined levels on the bounded domain. All variants evaluate
both children in order and check the same oracle. Keep every depth in
the fastest-reference comparison. `arithmetic_unsigned` uses the nonnegative induction variable.
`branches_specialized` bounds the recurrence by the modulus and
`calls_specialized` proves the second modulus redundant after inlining.
`branches_divisible` also compares a modular product to test divisibility
without computing the quotient. These kernels use the selected accumulation
policy unless the bounded variant discharges the accumulation check.
`forms_specialized` uses the recurrence's proven range, shared by
the helper, concrete generic, field and known interface forms.
`forms_indirect` retains a function pointer call. The floating-point loop
uses exact subtraction. The field pair compares two canonical eight-byte
slots with promotion of both fields to loop parameters. The polymorphic
pair rotates three different receiver and method pairs with either an
indirect call or three invariant reads. Its table replaces managed witness
selection, allocation and root maintenance. Treat these variants as cost
controls and avoid counting the same kernel more than once in an aggregate.

Use `--collections` to run just the packed collection controls at each
Cranelift level. Run the same names in fresh JDK 17 JVMs. Omit
`-Dkagari.reusePacked=true` for a separate allocation-inclusive control.

```sh
for level in none speed speed_and_size; do
    target/release/examples/raw_cranelift "$level" --collections
done
for name in vec_expanded_reserved map_expanded_full map_expanded_clustered; do
    java -Dkagari.reusePacked=true -cp target/bench/java-matched MatchedRunner "$name"
done
cargo run --locked --release -p kagari-bench --example script_collections
```

Compare the `vec_expanded,reserved`, `map_expanded,full` and
`map_expanded,clustered` rows with those same kernels. Each call fills,
updates and sums 1,000 packed i32 entries. The vector has exactly 1,000
slots. Both map streams use two 2,048-word arrays, zero as vacancy, keys
`i * stride + 1` with stride 17 or 8, masked linear probing and a second
search on replacement. Bounds on the inputs rule out growth. CLIF and
reused Java buffers include clearing and verify final occupancy outside
timing. Kagari also constructs managed objects. The generic standard map
uses its own hash, equality and collision policy. Keep those costs separate.

For paired runtime or backend changes the worker also accepts filtered
native runs on identical KBC. Use an empty directory for emission. Discard
it on compiler or artifact changes. Each process still verifies, links,
compiles native code, checks the oracle and probes the execution route.

```sh
cargo build --locked --release -p kagari-bench --bin kagari-bench
mkdir -p target/bench/micro-kbc
target/release/kagari-bench --micro-ops --interpreter-only --kagari-only --emit-kbc=target/bench/micro-kbc
target/release/kagari-bench --micro-ops --only=array_i32_rw,interface_poly --load-kbc=target/bench/micro-kbc
```

```sh
cargo build --locked --release -p kagari-bench --example embedding_jit
cp target/release/examples/embedding_jit target/embedding-plain
cargo build --locked --release -p kagari-bench --example embedding_jit --features kagari/cancellation
cp target/release/examples/embedding_jit target/embedding-cancel
target/embedding-plain --check
target/embedding-cancel --check --reverse
target/embedding-plain
target/embedding-cancel
```

[Embedding](examples/embedding_jit/main.rs) exports the same two package
versions once for the plain and registered installations. A separate
scoped package exercises real Host access. A detached producer selects the
changed ordinary bodies and their exact children. Only patch bytes enter the
live installation. Each `encode_patch` uses the current predecessor, and
`prepare_patch` measures verification and linking of those bytes. Keep the
actor and handles across publication. `--reverse` swaps the first two installations.
`--check` explicitly selects the public entry for frame checks, then checks warm native calls. Ordinary backend observation preserves private calls and sampling.
In timing mode stdout reports unobserved batch totals for ns, checksum
and Runtime-to-JIT entries. Divide by batch. Stderr reports setup in ns. Each
row doubles to at least 10 ms, warms three batches and measures eleven.
Cancellation builds use a live, uncancelled token.

### Cold sites and reload

Build the [saved workers](#jit-isolation-controls) and the Release CLI
with `cargo build --locked --release -p kagari-cli --bin kg`. Run the
[placement driver](tools/storage_windows.py) outside the AWFY score.

```sh
a=target/bench/A
uv run python benchmarks/tools/storage_windows.py target/release/kg "$a/kagari-bench" --sites last
uv run python benchmarks/tools/storage_windows.py target/release/kg "$a/kagari-bench" --sites first
uv run python benchmarks/tools/storage_windows.py target/release/kg "$a/kagari-bench" --sites last --widths 192 193 256
"$a/raw_cranelift" speed_and_size --latch --sites --check
"$a/raw_cranelift" speed_and_size --latch --sites
uv run python benchmarks/tools/storage_windows.py target/release/kg "$a/kagari-bench" --widths 16 17
uv run python benchmarks/tools/storage_windows.py target/release/kg "$a/kagari-bench" --scalars --widths 26 27
uv run python benchmarks/tools/storage_windows.py target/release/kg "$a/kagari-bench" --scalars --rare --widths 23 24 25 26 64
"$a/embedding_jit" --reload --check
"$a/embedding_jit" --reload
"$a/raw_cranelift" speed --reload --check
"$a/raw_cranelift" speed --reload
```

Add `--rare` to either placement and the reference case. Each placement
executes 15,000 required additions of three and zero or one extra addition.
Compare 128 with 129 within one placement. The first-hot variant calls
a step function per iteration. Storage runs 200 trees and verifies the
first leaf in the rare case. Use `--check` for observation alone.
For [diagnostic code](#inspect-jit-code), also set `KAGARI_JIT_METRICS=1`
and run the diagnostic worker with `awfy jit full 2 1 0 false storage 0 PATH_TO_KBC`
on the generated artifact. Compare first and warmed transfers separately.

At 193 last-hot sites compare the surviving edge with `--sites` in
the raw worker. Both take a marker and a delta. The raw CSV input is
the delta, three. Both expand 192 cold additions. The raw driver checks
the first and last rare branch and an unmatched marker before timing
marker zero. Inspect the actual JIT route before choosing the inline
or direct reference. Screen all three optimization levels with and
without `--latch`, then pair the fastest matched one with JIT.

Run four fresh reload processes, reversing actor or kernel order on even
runs with `--reverse`. In the timed handler both versions add 10 after
summing `i + 2`. The separate check distinguishes old and fresh closure
bodies. Compare `unrelated` with `repeated` for the same loop after changing
only main. The raw worker checks the same arithmetic after binding, with
an expanded helper, a direct call and an indirect call. Its normal
calibration uses 20 ms, six warmups and eleven samples. Report public
entry and managed work separately. The reload driver logs
`old,first_retained` before warming either closure. A separate
`--features jit-dump` build of `embedding_jit --reload --check`
waits for 5002 physical entries to fall to two. Repeat with
`--features jit-dump,kagari/cancellation` to check the same route.
Its `old,first_expanded` interval includes sampling and diagnostic
overhead. Use the ordinary build for timings.

For the stripped 100k control, run from the repository root:

```sh
uv run python scripts/hot_reload.py --cases history recovery --sizes 100000 --history 10000 --rounds 4
```

The history worker checks each replacement and resumes retained work.
The separate recovery worker uses a counting allocator and fresh processes.
Alternate path order by round. Compare direct v3 with one, two and 10,000
edits ending at 24. Separate decoding and linking, cold call, first
post-edit call, time from that call through four verified native entries,
and steady calls (median of eleven batches of 32,768). Check the unaffected
caller on every edit. Probe both call chains and their leaves for exactly
one public and one physical entry each. Compare handlers capturing 22
before and after the edits. Each handler tuple records first call,
elapsed through recovery and steady time in ns, then physical entries
and Runtime-to-JIT entries per call. Use a second actor for the fresh
handler. Separately time a new handler created while the old tag is
still occupied on the first actor (`mixed`). Warm the retained handler
before sampling the final heap.
Measure standalone projection separately using the final stripped artifact. Compare linked and final live requested bytes after subtracting
engine and input buffers. Keep process peak, logical tables and native text
separate. See [runtime evidence](../docs/performance/runtime.md#reload-recovery).

## Fast interpreter micro runs

```sh
uv run python scripts/bench.py list micro
uv run python scripts/bench.py check micro --group enum
uv run python scripts/bench.py run micro --only result_chain,option_chain --kagari-only --precompile --runs 2
```

Select one `--group` (`dispatch`, `calls`, `aggregate`, `enum`, `dynamic`,
`string`, `allocation`, `numeric` or `abstraction`) **or** comma-separated, unique exact
names with `--only`. Omit both for all [micro cases](suites/matched/micro_ops/).
Either selector, `--kagari-only` or `--precompile` implies interpreter-only.

- `--kagari-only` skips Lua, not the [Rust oracle](src/micro_ops.rs). Every
  warmup and sample still checks the result.
- `--precompile` compiles selected entries once into the run's `kbc/` instead
  of compiling source in every process. Each process still reads, verifies and
  links its own image's artifacts and initializes a fresh runtime. Omit the
  flag to study source setup. In `results.json`, `time_seconds.measured_phases`
  is **inside** `measurement_wall`; build and precompile wall times are separate.

For repeated experiments, freeze the full matrix **before editing**, then run
only the affected cases against it:

```sh
uv run python scripts/bench.py freeze --name micro-before --suite micro --kagari-only --precompile
# After the change:
uv run python scripts/bench.py run micro --baseline micro-before --kagari-only --precompile --group enum --runs 2
```

Keep the same Lua and precompile settings on both sides. Keep the frozen
`<binary>.micro.kbc/` beside `<binary>.micro.json` and the binary. Each side's
bytes must match its own hashes, not the other side's. A short run is
directional only; a subset cannot establish a full-suite regression result.
See the [before/after workflow](#beforeafter-workflow) for acceptance.

### Abstraction costs within Kagari

Use `run micro --group abstraction --kagari-only --precompile` for the
[contrasts](suites/matched/micro_ops/abstraction.kgr), `count micro` for
the separate observed run and unfiltered `run micro` for native route probes.
Divide one entry's ns by its reported size. Report each operation separately.

- Compare `step_flat` with `step_call`, `step_generic`, `step_forward` and
  the existing `closure_*` cases. Each increments the previous result.
  The generic helper takes an extra argument. Inspect the emitted loop
  before attributing a difference to type handling.
- `field_direct`, `field_getter` and `field_methods` update one shared
  counter before reading it. Forwarding a store may eliminate the read.
- Compare `option_branch` and `result_branch` with the existing
  `option_chain` and `result_chain`. The branches compute the same signed
  sum without the helper calls, value construction or propagation.
- `array_index`, `buffer_read`, `vec_index` and `vec_get` cycle over the
  same eight items. `vec_iter` and `vec_each` restart a cursor per eight
  elements. The latter shares a captured accumulator and callback.
  `array_push_pop` and `vec_push_pop` measure a pair per iteration with
  capacity for one element. These rows cover 50,000 items including the
  amortized setup of a small container. The array has no revision or
  borrow guard. Lua table counterparts check the calculation only.

Use `run matched --group forms` for the separate scalar recurrence,
interface and Native calls. Never include these contrasts in AWFY scores.

## Instruction counts

```sh
uv run python scripts/bench.py count matched --group cost
uv run python scripts/bench.py count micro --group calls
```

`count` checks results and collects candidate observations separately from
ordinary timing. For micro counts, use both engines and source compilation
(no `--kagari-only` or `--precompile`). The observer checks all micro cases
before filtering the report. `micro-evidence/` contains the exact KBC and
`kg inspect` disassembly; `instruction_counts` in `results.json` contains
dynamic counts. Static sites alone do not tell you how often they executed.

Compact opcodes and Lua hook events are different units, neither CPU cycles
nor allocations. A wrapper can add instructions; a nested drive from a Native
callback can escape the outer observer. The timed `tail_recursion` run
uses 1 KiB of Scratch, too little for 1,000 separate frames. Instruction
observation disables self-tail reuse and uses the normal storage budget.
The report records that observed total before subtracting one extra
return per self-call to reconstruct the ordinary path.

## Host interop

Run the [interpreter workloads](examples/host_interop/main.rs) twice in
separate builds. The second command counts allocation requests on the
executing thread. Its compiler timings are instrumented.

```text
cargo run --locked -p kagari-bench --release --example host_interop
cargo run --locked -p kagari-bench --release --example host_interop --features diagnostics
```

Local sample on Windows 11 x64 build 26300, Core i9-12900K, 24 logical
processors, 63.7 GiB, rustc 1.100.0 (0ef1bc386) MSVC. Cargo used default
parallelism, the workspace release profile and warm build artifacts.
The benchmark links SDK source, derive, Std, JIT and Windows AOT build
support. Execution uses one interpreter thread. Each process creates fresh
engines and compiles the embedded sources in memory. Installation plus
compilation took 106.4 ms for the world and 83.6 ms for the tables.
Each timed case has two warmups and nine observations. The times below are
medians of three process medians. Checks and teardown are outside timing.
The allocator build records one observation after two warmups. Bytes are
requested sizes. Net bytes at return include live results, heap capacity
and uncollected objects, excluding allocator overhead and preexisting
inputs. A warm scan can release earlier allocations during collection.

### World updates

Each sample creates the same world and calls one scoped script entry on a
warm actor. The [script](examples/host_interop/world.kgr) updates positions
in ascending slot order. The [host](examples/host_interop/world.rs) counts
callbacks and checks every coordinate and commit. An untimed probe replaces
the third target just before its write. Both routes stop there and preserve
the first two writes, the replacement and the untouched suffix.

| Targets | Route | Host calls | Time (µs) | Requests | Requested bytes | Net bytes |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 1 | individual | 2 | 2.4 | 31 | 1468 | 20 |
| 1 | batch | 2 | 3.3 | 47 | 2084 | 20 |
| 128 | individual | 256 | 231.6 | 3462 | 183176 | 6816 |
| 128 | batch | 2 | 218.1 | 3493 | 206296 | 7848 |

Batching still converts each position in both directions and constructs
arrays. At one target both paths make two Host calls. At 128 targets the
process medians overlap (227.6–362.4 µs individual, 214.6–236.3 µs batch).
The call count reduction is reproducible. Timing alone here provides weak
evidence for a throughput gain.

### Reusing a table

Append `-- --tables` to either command to isolate table queries. Compare
`held_row` (one rooted Shared row), `index_i32` (one list projection then
4,096 scalar indices), `read_shared` (one or four fields per projected row),
`read_value` (ordinary Value records) and `numeric` (the arithmetic loop).
Use matching 4,096-element reads and record installation and compilation
separately. Keep the allocation counter out of the timing build.
See the [controlled projection comparison](../docs/performance/host-interop.md)
for the scalar and list decisions. The setup and reuse study below uses
the original projection implementation.

Each [row](examples/host_interop/tables.rs) has four i32 fields. Building the
common Rust source takes two allocations (296 or 65576 bytes, about 0.1 or
1.9 µs). Setup creates an actor and roots a Value copy or a Shared handle.
The source stays available to the host in both cases. A Shared handle also
keeps that allocation alive if the host drops it.

| Rows | Route | Setup (µs) | Requests | Requested bytes | Net bytes |
| ---: | --- | ---: | ---: | ---: | ---: |
| 16 | Value | 13.2 | 227 | 27276 | 14376 |
| 16 | Shared | 0.4 | 8 | 4680 | 4680 |
| 4096 | Value | 3214.2 | 49256 | 3774276 | 572496 |
| 4096 | Shared | 0.5 | 8 | 4680 | 4680 |

Each pair below gives **Value / Shared** in µs. A warm read uses the
existing root. Totals measure a new setup and the indicated number of
[scans](examples/host_interop/tables.kgr) together. Each scan selects the
list once, then reads one or all four fields for a prefix of rows. The
harness verifies the sum independently. Sub-microsecond timings have
limited resolution. The totals are independent observations.

| Rows | Rows read × fields | Warm read | Setup + one | Setup + eight |
| ---: | ---: | ---: | ---: | ---: |
| 16 | 1 × 1 | 0.4 / 0.6 | 13.6 / 1.1 | 15.2 / 5.2 |
| 16 | 16 × 1 | 0.8 / 5.4 | 13.8 / 4.7 | 17.6 / 31.9 |
| 16 | 16 × 4 | 0.9 / 8.0 | 14.1 / 6.2 | 19.3 / 43.1 |
| 4096 | 256 × 1 | 8.8 / 70.0 | 3116.2 / 62.5 | 3167.2 / 453.7 |
| 4096 | 4096 × 1 | 81.4 / 933.0 | 3185.6 / 910.3 | 3782.4 / 8465.2 |
| 4096 | 4096 × 4 | 135.7 / 1302.7 | 3231.9 / 1301.3 | 4214.7 / 10781.5 |

Shared had the lower total for sparse reads at both reuse counts. Value
had the lower total after eight dense scans at both sizes. The observations
do not locate an exact crossover. A Value scan reuses script rows. A Shared
scan creates projected handles and calls checked getters. For 4096 rows
and four fields, a warm scan took 1 / 4139 allocation requests and
96 / 331856 requested bytes. With setup and eight scans the live actors
retained 572600 / 83656 net bytes, with peaks of 1289324 / 321344 bytes.
The Shared actor can reclaim temporary projections before the last scan.
Repeat on the application's own data and access pattern before choosing.

### Frame transfer

The [media workload](examples/host_interop/media.rs) in both Host interop
commands above prepares a fixed 256 × 240 packed RGB frame and 375 of 512
PCM samples once on a warm interpreter actor. Each [Script entry](examples/host_interop/media.kgr)
uses the same data. The sink expands RGB to RGBA and clamps PCM to
`[-32767, 32767]`. The final copy adds 246,510 bytes to reusable output
vectors and one lock. Independent output checks, scratch checks and resets
run outside timing. Additional checks cover an empty block, 367, 511 and
512 samples and invalid counts. Timing whole groups avoids the old loop's
out-of-range final read at 511 and 512.

A uses 15 values per call. B and C call the same two plain functions once
each. B uses `copy_from_slice` to stage both prefixes in reusable Rust
storage, then consumes that copy. C consumes the views directly. Scratch
and sink contents are checked separately. Lock and payload byte counts
follow from the checked calls, lengths and code paths.

Local sample on Kagari `44d723d6a` plus BX01, Windows x64, Core i9-12900K,
24 logical processors, rustc 1.101.0 MSVC (`4fe83d837`), release fat LTO,
default Cargo parallelism and the Host interop features above. One process
per build with warm artifacts, fresh engine, two warmups and nine timed
observations per row on one interpreter thread. Media installation and
compilation took 68.7 ms in the final timing process. All three rows below
use that same binary. Values are median microseconds per frame.

| Path | Transfer and conversion | With final copy | Calls | Locks with final copy | Staging bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| A · groups of 15 | 790.8 | 839.3 | 4,121 | 4,122 | 0 |
| B · batch and copy | 35.0 | 41.4 | 2 | 3 | 247,260 |
| C · batch and borrow | 30.4 | 35.1 | 2 | 3 | 0 |

The large difference from A to B includes fewer Script reads, calls and
locks. B to C isolates the staging copy. The separate diagnostics process
recorded zero allocation requests and zero requested bytes on the measured
thread for every warm path, including A. Setup and reusable storage are
outside that window.

The unchanged 4,096-call scalar control took 311.7 µs before the adapter
and 177.6 µs after. The ranges overlapped (176.6–338.7 and 174.2–183.4 µs).
The separate baseline process also varied substantially on A. This sample
does not establish a scalar speedup. The [BX01](../docs/spec/host-interop.md#bulk-exchange-scope)
Retro-NES comparison includes the producer and final copy. On Kagari
`44d723d6a` (Windows x64, i9-12900K, 24 logical processors, rustc 1.101.0
MSVC, release ThinLTO, default build parallelism, source, collections,
math, JSON and JIT), the replay warmed each backend for
12 frames before sampling 48 frames. Median emission with groups of 15
and with array loans took 0.8303 and 0.2324 ms on JIT, 12.9149 and
10.4914 ms on VM. RGBA and PCM matched byte for byte. JIT emission
entered native code once with zero interpreted entries. Compilation
was measured separately. Single runs under variable load leave the
whole-frame JIT difference inconclusive.

### UI record production

[The BX03.1 control](examples/ui_records/main.rs) runs the
[queue producer](examples/ui_records/queue.kgr) with ordinary Script arrays.
Run timing and allocation diagnostics separately from the repository root.

```text
cargo run --locked -p kagari-bench --release --example ui_records
cargo run --locked -p kagari-bench --example ui_records --features jit-dump,gc-stats
```

For IP20 timing, both builds run three warmups and eleven samples per
route. Pass `--reverse` to reverse backend, size, treatment and initial
producer order. Set `UI_RECORDS_KBC` to a distinct disposable output path
for each process to compare the exact stripped bytes used for execution.
Use the [IP20 protocol](../docs/performance/records.md#ip20-validation)
for retention. The earlier exploratory numbers below use fewer samples.

The same row builder writes 17 consecutive `i32` words or one `UiNode`
value. This isolates the data representation within the
[UI workload](../docs/spec/host-interop.md#bulk-exchange-scope).
It excludes the KUIF header, UI routing, growth, callback, Host validation
and GPUI. Each variant gets a fresh actor with fixed row and byte capacity.
`reserve` includes array initialization. `backfill` closes parents with a
single word write or a record update. With it off, each parent is written
once after its children. `utf8` controls the byte loop only. Both arms
construct the same strings and compute byte offsets.

An independent Rust `repr(C)` row checks field names, order, scalar kinds,
offsets, stride and alignment in source and decoded stripped layouts.
The stripped program runs on VM and observed JIT. Check byte count on
each invocation and read every word and used byte of the final frame
against a Rust queue after sampling. Earlier readback could allocate
and trigger collection inside a subsequent sample. No record loan is used.

Local sample on `77b2e111e` plus the example and a local Sema lint edit,
Windows x64 MSVC, i9-12900K (24 logical CPUs), Rust 1.101.0, workspace
release profile, default features and build parallelism. Reused builds,
one producer at a time, two warmups followed by nine alternating pairs.
Three processes, median of per-process medians in microseconds with
parent updates and UTF-8 writes enabled. Reserve is one call per process.
Median export took 102.7 ms and loading took 1.9 ms on VM and 54.5 ms on JIT.

| Backend | Nodes | Reserve words | Reserve records | Produce words | Produce records |
| --- | ---: | ---: | ---: | ---: | ---: |
| VM | 513 | 29.8 | 11.6 | 416.1 | 552.9 |
| VM | 10,001 | 129.7 | 142.1 | 8,373.6 | 9,585.9 |
| JIT | 513 | 6.7 | 5.0 | 37.0 | 36.7 |
| JIT | 10,001 | 122.5 | 145.0 | 822.8 | 768.3 |

JIT ordering changed across runs at 10,001 nodes. The allocation signal is
clearer. A separate dev diagnostic after two warmups gave these managed
charges per 10,001-node frame with UTF-8 enabled.

| Backend | Writes | Objects | Bytes | Collections |
| --- | --- | ---: | ---: | ---: |
| VM | Words, either strategy | 12,500 | 320,000 | 0 |
| VM | Records, complete parents | 22,501 | 2,880,256 | 1 |
| VM | Records, parent updates | 27,503 | 4,160,768 | 2 |
| JIT | Either form and strategy | 7,500 | 160,000 | 0 |

Skipping the byte loop saved 5,000 VM objects and 160,000 charged bytes
in both representations. The record delta remained. These are managed
allocation charges, independent of the 68-byte inline array stride.
See the [retired BX03 decision](../docs/spec/host-interop.md#bulk-exchange-scope).

## Incremental builds and source reload

Use the [incremental example](examples/incremental/main.rs) to compare
independent source sessions, an already checked graph and explicit
[compiler records](../docs/architecture.md#local-compiler-sessions).
Run from the repository root.

```text
cargo build --locked -p kagari-bench --example incremental
target/debug/examples/incremental 7
cargo build --locked -p kagari-cli --bin kg
```

The CLI and SDK tables below predate the
[removal of scalar MIR replay](../docs/performance/scale/incremental-builds.md#isolating-scalar-replay).
Current incremental runs report body reuse and rebuild MIR on a delivery miss.

The following local measurements used Windows 11 x64, Core i9-12900K
(24 logical CPUs), 64 GiB RAM and Rust 1.100.0 MSVC. Cargo used the dev
profile (opt-level 1), default features and default build parallelism.
Script builds used dev checked arithmetic and stripped applications.
The SDK benchmark links the benchmark crate's native dependencies and
runs the interpreter. Rust compilation is outside the samples. One
warmup precedes seven measurements. Times are medians in milliseconds
with observed ranges where indicated. Time each phase separately.
Medians of phases need not add to the median of a complete run.

### Fresh CLI processes

Copy the [four-package graph](../crates/kagari/tests/fixtures/sdk/graph/)
and replace `src/lib.kgr` with the [CLI entry](../crates/kagari-cli/tests/fixtures/diamond-entry.kgr).
Start each series with a new project, warm filesystem and empty target.
Run `kg build --jobs 2 --app --message-format=json` in a new process
per observation. Repeat unchanged, then restore that baseline at the
same path for each independent [edit](examples/incremental/workload.rs).
Alternate the order of incremental and `--no-incremental` for the same
edit, restoring the original target for each. Compare application bytes.
Exclude source copying and execution. Use one process at a time.

| Input | Wall ms [min–max] | Forced ms [min–max] | Bodies checked / rebound | MIR rebound / retained | Roots rebuilt |
| --- | ---: | ---: | ---: | ---: | ---: |
| Empty target | 862 [764–886] | | 5 / 0 | 0 / 2 | 1 |
| Unchanged | 417 [368–431] | | 0 / 0 | 0 / 0 | 0 |
| Combat 19 → 20 | 794 [736–933] | 808 [694–883] | 1 / 4 | 2 / 2 | 1 |
| Add a parameter and update the caller | 777 [725–839] | 788 [756–839] | 5 / 0 | 2 / 2 | 1 |
| Also demand `bonus<f64>` | 794 [721–867] | 780 [747–837] | 1 / 4 | 2 / 3 | 1 |

For phase attribution this run used temporary elapsed-time probes at
[project acquisition and build boundaries](../crates/kagari-cli/src/project.rs)
and around delivery verification in the [store](../crates/kagari-cli/src/project/store.rs).
Capture wall time in the parent process, subtract time in `kg()` for
process start and exit, and count the returned generation on a miss.
On an exact hit, start and exit took 25 ms, discovery 4 ms, provider/session
preparation and lock publication 347 ms, target setup and fingerprinting
12 ms, verification and restoring outputs 25 ms. For the body edit the
corresponding first four costs were 23, 4, 301 and 13 ms. Miss lookup
took 4 ms, the SDK build 407 ms, delivery encoding 5 ms, delivery
verification 21 ms and publication 13 ms. No build ran on the exact hit.
Peak process working sets from Windows `GetProcessMemoryInfo` were
46.2 MiB on exact hits and up to 76.7 MiB on edits. Median logical target
size grew from 34,119 to 52,475 bytes on the body edit. One compiler
generation was 3,314 bytes. Absolute paths affect these sizes.

A separate single-root run used `kg build --jobs 2 --message-format=json
--host-contract game=api.contract` with the
[award caller](../crates/kagari/tests/fixtures/sdk/values/award.kgr).
Changing the contract's gold parameter from `i32` to `i64` after the first
successful package took 773 [756–868] ms to reject with E0204.
No replacement was published.

### Resident SDK and local queries

The SDK entry calls `score` directly. It has six script functions including
one generic instance. The example creates Std providers and an engine once
(347 and 4 ms in this run). One worker captures virtual files. The
filesystem read and the baseline check are outside each measured edit.
For the body edit, discovery and capture took 0.175 ms. The additional
fingerprint probe took 0.0014 ms. Peak working set for the complete
process was 80.1 MiB.

| Combat edit phase | Fresh session | After one baseline check |
| --- | ---: | ---: |
| Analyze | 22.89 | 15.84 |
| Check | 252.77 [250–306] | 138.59 [115–150] |
| Lower and verify MIR | 13.73 | 14.37 |
| Emit and verify Compact | 0.389 | 0.393 |
| Encode application | 0.117 | 0.121 |
| Read and verify application | 0.355 | 0.348 |
| Link | 0.072 | 0.068 |
| First bound call | 0.0067 | 0.0066 |

The following builds each use a new session. Supply either no prior
records or one original generation in memory, without timing file I/O.
Both lanes collect a new generation, rebuild one root and check bytes
against an independent compilation. The SDK has no exact delivery store.
The shift changes an origin while leaving the checked structure unchanged.

| Edit | Empty ms | Previous ms [min–max] | Bodies checked / rebound | MIR rebound / retained | Functions emitted |
| --- | ---: | ---: | ---: | ---: | ---: |
| Unchanged | 333 | 322 [289–397] | 0 / 6 | 3 / 3 | 6 |
| Body | 281 | 303 [265–339] | 1 / 5 | 3 / 3 | 6 |
| Signature | 304 | 311 [285–334] | 6 / 0 | 3 / 3 | 6 |
| Specialization | 317 | 321 [302–349] | 1 / 5 | 3 / 4 | 7 |
| Source shift | 311 | 336 [312–364] | 0 / 6 | 3 / 3 | 6 |

A signature edit can invalidate every checked body while fresh checking
still proves the same three scalar MIR inputs. A second specialization
adds a new instance. Compiler records grew from 3,478 to 3,558 bytes
and the application from 1,819 to 1,898 bytes. A separate
[Host edit](examples/incremental/host.rs) changed `score(i32)` to
`score(i64)`. Session creation, decoding and binding took 134 ms.
Checking rejected the unchanged argument with E0204 in 297 ms with
empty inputs and 285 ms with the old generation.

For each compatible edit the `reload` lane uses its own source session
primed with the original checked source. After analysis, `check_prepare`
measures the incremental check, admission, sparse lowering, emission and
Runtime preparation. Separate timers cover analysis, publication and the
first live call.
The body edit must return 43 on the live actor and 42 on the frozen one.
The changed public signature is excluded from this lane. Earlier
whole-program preparation timings do not describe this path.

### Interpretation and next targets

Exact delivery reuse skips compilation. Provider preparation still takes
most of the hit time. In a resident session the main measured cost is
checking. Local records skipped work, but the small graph showed overlapping
edit times. Fresh declaration preparation, checking installed dependencies
and admission remain on the build path. Measure these separately on a
representative larger game before extending persistence. Compact emission
and verification together cost under 0.5 ms on the median body edit.
Keep regenerating Compact to preserve relocation and update evidence.

For the same machine, profiles and fixtures, target medians under 450 ms
for an unchanged CLI build, 150 ms for the resident body check, 25 ms for
candidate preparation from checked inputs and 0.01 ms for publication.
These are local investigation thresholds. A performance claim for partial
reuse needs repeated paired improvements beyond run-to-run variation.

## Plugin host

Run `uv run python scripts/plugin_host.py --runs 5` from the repository root.
The driver builds the release example with cancellation and runs fresh engine,
single-plugin, uncached, empty-store and populated-store processes per block.
Cold and warm share one temporary store, not an engine. The child waits for
the parent to sample memory between timed stages. The raw blocks replace
`target/plugin-host/samples.jsonl`; preserve that file before another run.
See [measurement boundaries and results](../docs/performance/plugin-host.md).

## Runtime

```sh
uv run python scripts/bench.py run runtime --group controls
uv run python scripts/bench.py check runtime --group storage -- --publication 32 4
uv run python scripts/bench.py run runtime --group storage -- --sharing 32 32 shared bytecode
uv run python scripts/bench.py run runtime --group storage -- --sharing 32 32 fresh bytecode
uv run python scripts/bench.py run runtime --group storage -- --reload
uv run python scripts/bench.py run runtime --group lua_field_access -- 0
```

`controls` is the default and the only paired runtime group. It measures
Kagari task admission through `Waiting` separately from retirement by completion
or cancellation. The cases use 1 or 32 tasks in tail order and 256 tasks in
forward or seeded random order. There is no Lua route.

Other groups are standalone probes. Use `--` before probe arguments:

- `initialization` measures session, artifact, linking and actor setup. Use `run`
  with `--compiled` for the calls workload, `--reverse` to swap actor routes.
- `storage` defaults to `--reload`, which checks retained closures and current
  helper selection across publication. Separate setup fields measure the
  initial producer capture and the combined analysis, checking and
  preparation of a change. `--sharing ACTORS FUNCTIONS shared|fresh bytecode`
  compares attaching to one linked image with installing the same
  bytes independently. `--publication ACTORS WORKERS` separates publication
  time from the next synchronized wave of calls.
- `lua_field_access` compares named fields, indexed fields and locals inside
  Lua, not Rust field access. Use process indices 0 through 6 sequentially to
  rotate case order.
- `architecture` and `foundation` are fixed SDK measurements. Use `run` with
  no extra arguments; neither has a `check` mode.

### GC frames

Use [gc_frames.py](tools/gc_frames.py) with saved `kagari-bench` executables.
Run these commands at each revision, substituting the label for A. Pair two
ordinary workers for throughput and two timer workers for pause comparisons.

```sh
mkdir -p target/gc
cargo build --locked --release -p kagari-bench
cp target/release/kagari-bench target/gc/A
cargo build --locked --release -p kagari-bench --features gc-stats
cp target/release/kagari-bench target/gc/A-time
uv run python benchmarks/tools/gc_frames.py target/gc/A jit graph 8 1024 16384 --compare target/gc/B
uv run python benchmarks/tools/gc_frames.py target/gc/A-time jit graph 150 1024 16384 --compare target/gc/B-time --frames 310000 --warmups 2048
uv run python benchmarks/tools/gc_frames.py target/gc/A jit links 1 65536 65536 --warmups 0 --frames 1024
uv run python benchmarks/tools/gc_frames.py target/gc/A jit arena 4 1024 2000 --warmups 512
uv run python benchmarks/tools/gc_frames.py target/gc/A jit buffer 32 1024 1048576 --frames 160 --warmups 0
uv run python benchmarks/tools/gc_frames.py target/gc/A jit fanout 150 1024 16384 --frames 6000 --warmups 0
uv run python benchmarks/tools/gc_frames.py target/gc/A jit writes 150 65536 16384 --warmups 2048
uv run python benchmarks/tools/gc_frames.py target/gc/A vm roots 524288 65536 8 --frames 190 --warmups 0 --heap-bytes 20971520
```

- [Graph](suites/gc/graph.kgr) takes resident MiB at 24 bytes per node
  (16-byte leaf plus array slot on 64-bit hosts), ring slots and new nodes per
  frame. Keep the exact node count across layout changes. Vary the ring
  size independently for survival. Zero resident MiB isolates churn.
  `links` takes the same resident input, a parent count and writes per
  frame. It primes collection with all parents rooted. Time first and
  repeated overwrites separately. Both check every final slot and alias.
  For `drop`, pass MiB, parent count and new nodes per frame with
  `--warmups 0`. Prime and overwrite all parents, check their aliases,
  replace the graph in frame zero, then keep allocating through one ring
  slot on the same actor. Include any pressure stop on the first frame.
  Use a new KBC for each input revision. The driver shares it within a run.
- [Pressure](suites/gc/pressure.kgr) extends that same graph source.
  `buffer` takes resident MiB, retained ring size and u64 elements in
  each replacement array. The previous array stays rooted during allocation.
  `fanout` takes MiB of one-edge parents sharing a single leaf, ring
  size and new nodes per frame. Verify the distinct adjacent parents,
  shared target and ring content. `writes` takes the same parameters as
  `links`. Before each timed batch of old-to-old writes, allocate an
  equal number of new nodes through one ring slot inside the same call.
  Ordinary graph inputs keep their own KBC.
- `vm roots` rotates a fixed count of Host string roots. The other inputs
  are replacements per frame and bytes per string. Drop the oldest root
  before each replacement and check the oldest survivor between frames
  and all remaining strings at the end. No entry into script is involved.
  With 524,288 roots and 65,536 replacements compare eight-byte strings
  against nine-byte strings under a 134,217,728-byte limit and without
  a limit. Check the respective 16- and 20-byte charges, individual blocks
  processed and Sweep transactions. Use identical text lengths on both sides of each
  pair. Use `--heap-bytes` on any workload to set the exact managed limit
  per actor.
- [Arena](suites/gc/arena.kgr) takes actors, players per actor and reload
  interval in measured frames (zero disables reload). A saved closure
  captures the original bonus and calls the current power function. Check
  every actor's score against Rust after each timed frame. Both workers
  compile the same saved copy of the source. Source reload
  includes preparation and publication outside the timer. The first
  call after publication includes adoption.
- Probe eager JIT frame counts in a separate process. Run fresh serial
  processes in alternating order. Include zero-GC frames
  and every stop in a frame. The runner saves raw samples, hashes, per-run
  and pooled statistics under `target/bench/runs`. Times are ns, ratios
  compare total frame time for ordinary workers or total GC time for timer
  workers. Percentiles use nearest rank with
  at least 20 observations in the corresponding upper tail. macOS peak
  RSS includes installation, actor setup and worker buffers.
- `gc-stats` writes one `GC` row per successful transaction after
  reading the clock. `minor` and `full` identify ordinary young and fresh
  full collections. During an incremental cycle, `start` includes the first
  old slice, `mark` resumes old work, `remark` is a closing Minor,
  `drain` finishes residual work synchronously and `finish` commits
  Major liveness. `sweep` reclaims a slice of frozen storage and
  `drain_sweep` completes it before a forced retry or explicit trace.
  Aborted traces provide no transaction sample.
  The fields are kind, transaction duration, heap root preparation and scan, edge traversal, weak processing
  including finalizers, sweep, bytes before and after, root slots, edge slots,
  slots visited in previously promoted parents, page backing bytes, pages
  and individual blocks processed, logged parents, card bytes examined,
  dirty cards scanned, card bytes cleared and post-stop parent log capacity
  in slots. The root count includes live external leases yielded by the
  scan. It excludes vacant positions examined between them. The root
  time includes that work. Old-parent counts require a separate
  `gc-stats,jit-dump` build. `GC_POLL` measures the entire rooted
  stop, including VM liveness preparation and contiguous transactions.
  JIT pending frames are published before this poll. That work and the
  bank refresh on return remain in ordinary elapsed time. The three fields
  are duration excluding diagnostic output, local liveness preparation
  time and transaction count. The runner uses these durations once per frame.
  Every stop with Major work counts as `major_pause`. Explicit collections
  include any preceding sweep drain in the same pause. Separate
  transaction rows retain trace and sweep timings.
  `GC_PACE` gives committed bytes past the wakeup, work quanta,
  credit before clamping, latest charge and next wakeup. The catch-up
  distribution samples polls receiving more than one quantum. These are
  already in the frame total. `GC_RELEASES` counts released owners per
  physical sweep transaction. `peak_charge_at_stop` samples only the
  pre-stop value. The last allocation may follow the final stop.
  `GC_END` gives each actor's charge just before teardown, after validation.
  The intrusive `GC_DETAIL` row records peak single-queue and suspended
  worklist lengths, then ns in dirty scans, weak processing, Native
  finalization, release of retired code and Futures, and literal pruning.
  The last three counts give detached Native registrations, code leases
  and Futures. A detached lease may still have another owner.
  Dirty scanning is included in the ordinary trace duration.
  The extra census `GC_SURVIVORS` row counts
  all survivors (including old objects retained by a Minor), fresh survivors
  and allocations since the previous committed collection. Use
  that build only for work counts. `KAGARI_JIT_METRICS=1` adds allocation
  counts including direct JIT slots. `JIT_SPACE` samples charged and
  attached storage after every commit and reclamation step. `JIT_RELEASE`
  in the census build counts calls to the allocator to free managed
  blocks during the invocation, their total and maximum elapsed ns and
  the size in bytes of the slowest call. Those clocks include system
  stalls and can perturb small releases. Repeat official AWFY with the same
  precompiled KBC and the [existing pair runner](tools/awfy_pair.py).
  See the [collector comparison](../docs/plans/native-workloads.md#w6-generational-and-incremental-gc)
  for inputs, conditions, phase boundaries and known limitations.

## Standard library

```sh
uv run python scripts/bench.py check stdlib --group collections --only hashmap_hit
uv run python scripts/bench.py run stdlib --group collections
uv run python scripts/bench.py run stdlib --group collections -- --reverse
uv run python scripts/bench.py run stdlib --group native_pilot
uv run python scripts/bench.py check stdlib --group vec
uv run python scripts/bench.py check stdlib --group hash
```

`collections` defaults to the full [script collection experiment](examples/script_collections/main.rs).
Alternate normal and reversed order in sequential processes. Its CSV reports
ns per complete invocation, not per lookup. `--only` selects one case and
omits the extra Lua and Rust controls. `native_pilot` compares Native provider
boundaries. The SDK `vec` and `hash` checks use 64 elements and discard timing.
Standalone runtime and stdlib probes save `metadata.json` and `stdout.log`
under `target/bench/runs/`; they do not produce paired gate reports.

### Paired storage measurements

Use [storage_pair.py](tools/storage_pair.py) with frozen timing executables
built as in [storage baseline](#storage-baseline). It runs the storage and
collection examples below, including `product_access` and `domain_values`.
All accept `--reverse` to reverse backend and workload order; dependent steps
(e.g. build before query, Product reads before changing-seed writes) stay in
order. `domain_values` also accepts `--spatial` together with `--reverse`.
Every `batch` row ends in `calls,wall_ns,cpu_ns` after cancellation and the
workload key. Thread CPU time is optional (empty when unavailable) and is
only diagnostic. Wall time covers the complete batch.

```sh
uv run python benchmarks/tools/storage_pair.py storage_baseline --bb --off B/off.exe --on B/on.exe --out target/bench/storage-bb
uv run python benchmarks/tools/storage_pair.py storage_baseline --off A/off.exe B/off.exe --on A/on.exe B/on.exe --out target/bench/storage-ab
```

Use a new directory per run. `--off` and `--on` select cancellation policies;
supply at least one and use both for acceptance. For spatial measurements use
`domain_values --spatial` with the corresponding executables. The driver saves
`metadata.json` (machine, binary hashes and process schedule), each process's
raw CSV and stderr, and `summary.csv` with per-round ratios. Exit codes: 0 for
all timing limits met, 1 for an over-limit ratio, 2 for invalid data, arguments
or execution failure. A timing pass alone is not acceptance.

Apply these gates in order, comparing only matched conditions:

1. **Correctness and protocol.** Check source and stripped results against the
   workload oracle and confirm backend selection. Match inputs, harness,
   toolchain, machine, profile, features, build parallelism, cache state,
   warmups, batch sizes and GC policy across arms; vary only the change under
   test. Separate build, load and warm execution. The operator builds and
   freezes binaries, pins processes and records these conditions and system
   load. The driver checks the workload population, paired order, cancellation,
   call counts and eleven samples per key.
2. **Deterministic work.** In separate diagnostic builds require exact parity
   on negative controls for replays, Native calls, allocations, charged bytes
   and GC counts. Explain intended target changes independently. A faster wall
   time cannot excuse extra work on a control.
3. **Timing.** First run same-binary B/B. Then run A/B serially for seven
   rounds, alternating A→B with B→A and off→on with on→off. Reverse workload
   order in rounds 3, 4 and 7. For each key and policy divide B's median batch
   wall time by A's within each round. Require the median of those seven ratios
   to be ≤1.05, without rounding or dropping samples. Do not divide historical
   medians. If work and hot machine code are identical and address drift alone
   is demonstrated, document that attribution separately; the driver never
   changes the raw verdict.

### Domain values

Run `cargo run --locked -p kagari-bench --example domain_values --features jit-dump`
with and without `,kagari/cancellation`. `work` rows give cancellation,
backend, workload, iterations, replays, Native calls, allocation count,
charged bytes and collections. The [loops](examples/domain_values/operations.kgr)
exercise the real local `kagari-linalg` dependency: three- and four-component
addition, Hamilton products and compositions of translation matrices. They
are different operations, not interchangeable timing controls. The example
mounts the manifest and sources in a virtual package graph. Only the stripped
root plus companion are loaded. Exclude compilation, loading, three warmups
and idle collection. For isolated timing use `--release` without `jit-dump`;
retain all eleven batches of 64 calls, following the paired process and
negative-control rules below.

For the [spatial consumer](examples/domain_values/cells.kgr), append
`-- --spatial`. Use the same builds and process protocol, with one call per
batch. Measure 4,096-point construction separately from 241 queries on the
last completed index. Reset and collect before building; collect before each
query batch. Warm up each operation three times. `build_columns` and
`build_grid` include index publication but not input creation or verification.
`scan`, `columns` and `grid` all materialize and consume fresh result vectors.
Check a query-weighted sum of point IDs against independent Rust enumeration;
only the grid promises row-major order. Compare VM and eager JIT at spacings
1, 1,000,000 and zero. The last label field is spacing, not iterations.

### Tree fanout

Build [tree_fanout](examples/tree_fanout/main.rs) in separate snapshots with
`B` set to 4, 6, 12 or 24 in `btree.kgr`. Regenerate and check the standard
images before each build. Use the [storage baseline](#storage-baseline)
feature combinations and seven rounds, rotating arms and reversing order.
The [fixture](tests/fixtures/tree-fanout.kgr) permutes 1,024 even keys with
strides 313 (insert) and 157 (erase, hits and odd-key misses). Compare 128
eight-record ranges with a full traversal. Check direct and stripped inputs;
time only stripped calls after three warmups, excluding setup and idle GC.
Each `batch` gives cancellation, backend, case, size, calls (one), wall
nanoseconds and optional thread CPU nanoseconds. Take the median of eleven. Separate `jit-dump` runs report
`work` and bisect the insert-then-erase heap limit on fresh actors. `quota`
gives cancellation, backend, failing and passing KiB, then GC count at the
passing limit. Verify both endpoints, not just an estimated live size.

### Vec sort

Build [vec_sort](examples/vec_sort/main.rs) with the four feature combinations
and seven-round paired protocol in [storage baseline](#storage-baseline).
Use identical [inputs](tests/fixtures/vec-sort.kgr) and harness on each arm.
Measure `sort`, explicit `sort_by` and identity `sort_by_key` on sorted,
reversed and duplicate `i32` inputs. VM and eager JIT check source and
stripped results against Rust's full sorted sequence. Only stripped calls
are sampled after three warmups. Each call sorts a distinct vector;
construction, idle GC and verification stay outside the window. Lengths
2/8/16/17/256 use 512/128/64/64/4 calls per VM batch and 2048/512/256/256/16
per JIT batch. After `kind,cancellation,backend,operation,length,shape`,
`batch` reports count, wall ns and optional thread CPU ns, `time` reports the
rounded median ns per call across eleven batches, and `entries` reports
interpreted and JIT entries on the first warmup. Separate `jit-dump` runs
report one `work` call (replays, other helpers, general Native calls,
allocations, charged bytes, collections, copied bytes, Native leaf calls).

### Hash layout

Build [hash_layout](examples/hash_layout/main.rs) and its [fixture](tests/fixtures/hash-layout.kgr)
with the four [storage baseline](#storage-baseline) feature combinations.
Freeze each arm separately. Run B/B, then seven serial rotating rounds with
matched cancellation order and `--reverse` on rounds 3, 4 and 7. Compare
reference and value rows with either dense indices or control bytes.

VM and eager JIT check direct and stripped calls against Rust oracles. Only
stripped calls are sampled after three checked warmups. Each case has a fresh
actor; each table call has its own slot. Setup, idle GC and key-indexed snapshots
stay outside samples. Inserts include growth. Lookups use `n` hits then `n`
misses (custom hashes `7` vs `7 + 128 * id`). Tombstones probe then refill the
deleted even keys. Singleton cycles start with 12,288 entries reserved. Scans
sum identical pairs without assuming order (192 vs 6,144 reserved). `array` is
the non-table control. CSV uses the [sort](#vec-sort) metrics with keys
`cancellation,backend,case,n` and identical batch sizes across arms.

### Collection startup and Product access

Use [collection_start](examples/collection_start/main.rs) with the [hash layout](#hash-layout)
protocol for `from_entries`, `HashSet.from` and first growth. Hold constructor
input fixed while varying distinct keys. Include zero, one, growth boundaries,
192 elements and already-reserved storage. Use `hash_layout` separately for
bucket mixing against dense indices, and for H2 mixing against control bytes.

Build [product_access](examples/product_access/main.rs) with the same features.
Compare each 1,000-access invocation to zero accesses using `jit-dump`, not
wall time, to distinguish normal JIT from forced general entries. Validate
source and stripped layouts, backend and every field. Ordinary Release builds
also report stripped `batch` rows (calls, total wall ns and optional thread
CPU ns). Take eleven batches of 1,024 calls for narrow normal JIT and 32 otherwise;
use seven serial processes per policy. Read checks and the final readback of
each changing-seed write batch are outside the timer. Keep natural GC across
batches; do not insert idle collection between probes.

### Sequence reserve

Build with `cargo build --locked --release -p kagari-bench --example sequence_reserve`
and use `storage_pair.py sequence_reserve` with the same feature combinations
and pairing rules as [storage baseline](#storage-baseline). The [fixture](../crates/kagari/tests/fixtures/measurements/sequence-reserve.kgr)
repeatedly reserves one element in both a Vec and a VecDeque before pushing at
opposite ends. `copied(n)` sums the live length at each capacity change **per
container**, not the combined total. Both capacity equality and all contents
are checked inside the call. Check `n - 1` for 1,024 and 4,096 elements on
direct and stripped inputs. Time only stripped calls: three warmups then eleven
batches of 2 VM or 32 eager JIT calls, reusing the actor with natural GC. The
key is `backend,copied,n`; diagnostic builds report one warm `work` call with
the [sort](#vec-sort) counters.

### Storage baseline

Build [storage_baseline](examples/storage_baseline/main.rs) with
`cargo build --locked --release -p kagari-bench --example storage_baseline`.
Freeze the executable under `target/` before rebuilding with each of
`--features kagari/cancellation`, `--features jit-dump` and
`--features jit-dump,kagari/cancellation`. Keep the diagnostic pair out of
wall-clock comparisons. Run each timing binary in seven serial processes on
one logical CPU, alternating cancellation order and passing `--reverse` on
rounds 3, 4 and 7. For changes, alternate frozen and candidate binaries within
rounds and compare within-pair ratios, not historical medians. Run the full
same-binary B/B matrix before adopting a timing baseline. Use identical batch
sizes on both arms, including when rebuilding historical controls. Record
system load during the run; affinity alone does not reserve a physical core.

The example checks direct preparation and stripped export against Rust sums,
Product layouts and backend entries. Each case uses a fresh actor. Only the
stripped path supplies warm measurements (three warmups including the entry
check, eleven fixed batches). The batch size depends only on backend and
workload, not elapsed time, Host state or cancellation. It targets 5–10 ms
on the reference machine. Reuse the actor across batches, including normal
GC, and check every result outside the timer. `export_ns` includes session setup, checking
and encoding; `load_ns` includes decoding, layout checks and linking, not
provider installation. Both are separate from warm timing. After the common
`cancellation,backend,host,case` columns, `entries` reports interpreted and
JIT counts. `batch` reports calls, wall ns and thread CPU ns (empty if
unavailable) in sample order. Thread accounting can be coarse; inspect totals
across batches, never discard individual samples or substitute CPU time for
wall time. `time` reports the median batch wall ns divided by calls, rounded
to the nearest ns. `work` reports retention visits (`removed`
when the walk no longer exists), Runtime call replays, other effects,
general Native invocations, allocations, charged
bytes and collections on one warm call. See [collection evidence](../docs/performance/collections.md).

### Vec compaction

Build [vec_compaction](examples/vec_compaction/main.rs) instead of `storage_baseline`
with the same feature pairs and `--reverse` protocol above. Use identical harness
and fixture files on the original, lazy-scratch and zero-scratch revisions.
`retain` and `dedup` reject none (`all`), only the second item (`one`) or three
in four (`dense`) of 65,536 elements. `build,control` measures construction alone.
Both source and stripped VM/eager JIT runs check length and every element against
Rust. Only stripped calls are sampled: after three warmups, eleven fixed batches
(2 VM or 8 JIT calls) or one `jit-dump` call. Fresh vectors for compaction, idle
GC and result checks are outside each window. Rows use
`cancellation,backend,operation,shape`; `work` starts with replays (no Host column).

## Frontend

```sh
uv run python scripts/bench.py check frontend --group ast
uv run python scripts/bench.py run frontend --group hir -- --workload plain --size 96 --mode timing
uv run python scripts/bench.py check frontend --group lsp
uv run python scripts/bench.py run frontend --group lsp -- --files 500
```

`frontend` defaults to `hir`. Pass driver options after `--`. HIR checks
default to all families at size 96; pass `--workload plain` for a focused check. The LSP check drives a real stdio session with
36 files and one sample; its latency is not timing evidence. HIR and LSP use
`target/bench/runs/` by default. AST timing retains its own frozen executable
and metadata under `target/ast-baseline/`. Frontend drivers own their comparison
formats; do not pass them to the interpreter `gates` command. See the
[frontend benchmark guide](frontend.md) for AST, HIR and LSP workloads and controls.

## Report format

For matched, embedding, micro and runtime controls, open `report.md` in the
printed `target/bench/runs/<run>/` directory. `results.json` retains metadata,
checksums, samples and summaries alongside raw CSV and logs. `--all-native`
also writes per-suite reports. A `check` uses one sample without warmup by
default; ordinary unpaired timing uses two sequential fresh processes, three
warmups and eleven samples per route per process.

Execution excludes compilation, verification, linking and native preparation.
Host entry, return conversion and normal GC remain inside execution. Results
are checked outside the timer. Setup is diagnostic, not a cold-start study.

| Where to look | Ratio | Interpretation |
| --- | --- | --- |
| `report.md` interpreter comparison | Lua/VM | Higher favors Kagari. |
| `results.json` → `lua_comparison` | VM/Lua | Lower favors Kagari. Only candidate processes contribute. |
| `vm_comparison` and `gates` | Candidate/baseline VM | Lower favors the change. Only this comparison gates timing. |

For Lua comparisons, normalize samples by batch size and divide the two engine
medians within each process. JSON reports the median of those VM/Lua ratios;
Markdown inverts it and its range. Absolute times are independent medians of
process medians (µs per invocation in Markdown, ns in JSON). Dividing the two
displayed times need not reproduce the ratio. JIT and AOT do not enter it.

## Before/after workflow

1. **Before editing**, choose the workloads, pair count and any stricter targets.
   Freeze the old runtime with the same harness, fixtures, lockfile, toolchain,
   build settings and machine you will use for the candidate.
2. **After editing**, run against the named freeze. The driver re-executes the
   saved binary alongside the candidate; it does not compare against old times.
3. **Validate** the paired run's `results.json`, not the frozen report. Replace
   `RUN` below with the directory printed by `run`.

```sh
uv run python scripts/bench.py freeze --name before --suite matched
# After the change:
uv run python scripts/bench.py run matched --baseline before --runs 7
uv run python scripts/bench.py gates target/bench/runs/RUN/results.json
```

`freeze` defaults to `matched` and one process. It saves the executable and
`<binary>.<suite>.json` under `target/bench/baselines/NAME/`. A name can hold
another matrix for the identical binary; existing reports are not overwritten.
Use a new name for a different build. For an externally stored freeze, use
`--baseline-executable PATH` instead of `--baseline NAME`; `--baseline-report`
overrides companion report discovery.

Pair `matched` original, forms or cost, `embedding` forms or entry, `micro`,
or `runtime` controls. Repeat the group on both commands. A full original
freeze covers `--only calls` or any other single original case; a micro freeze
covers any subset of its cases. Freezes and pairs use interpreter execution,
not JIT or AOT. Changed harness inputs require a new freeze on the **old**
runtime. The driver checks binary and workload hashes; the checker validates
configuration, rows, pair identities, sample counts, sizes, batches and checksums.

### Gates and uncertainty

- Use seven sequential pairs by default. Baseline goes first in odd-numbered
  pairs, candidate first in even ones. Workload and engine order reverses every
  two pairs. `gates` requires at least seven ordinary pairs, three warmups and
  eleven checked samples per route. Do not extend a report or select favorable
  reruns. Record conflicting results and investigate noise separately.
- For each workload and phase, divide the candidate process median by its
  paired baseline median. **The median of those ratios** is the sole timing
  estimator. Report the min–max pair range; it is not a confidence interval.
- The default maximum is **1.05** for Kagari execution and lifecycle phases.
  For a predeclared 10% reduction in `calls`, append `--target calls=0.90` to
  `gates`. Repeat `--target` for other execution or retirement rows. Setup and
  Lua timings are diagnostics. `--output PATH` saves the detailed decision;
  exit codes are 0 for pass, 1 for failed or inconclusive gates, 2 for invalid
  evidence. Passing timing gates does not establish memory, correctness or CI
  acceptance.
- Keep launcher conditions fixed. For very short cases such as `entry`, check
  identical images against each other if paths change. A historical [A/A
  control](../docs/performance/interpreter.md#entry-timing-control-for-p1-and-later-comparisons)
  measured 1.222 with different path lengths and 1.000 with equal-length names
  in one directory. Do not discard a failure on that assumption alone.

## Profiling

```sh
uv run python scripts/bench.py profile matched arrays maps
uv run python scripts/bench.py profile embedding --group forms byte_state host_callback
uv run python scripts/bench.py profile micro --group dynamic
uv run python scripts/bench.py profile micro --only result_chain
```

Profile originals, source forms, entry or micro cases separately from timing.
Pass workload names as separate arguments or one name with `--only`. The
sampler runs one warmed interpreter workload per process and saves metadata
and observations under `target/bench/profiles/`.

- **macOS:** `/usr/bin/sample` captures five seconds of all-thread stacks in a
  ten-second execution window using the release worker. These are wall-clock
  samples, not exclusive CPU costs.
- **x64 Windows:** use 64-bit Python. The default `profiling` build inherits
  release optimization with full debug information. Supply `--executable PATH`
  and `--pdb PATH` together to sample a saved pair. DbgHelp resolves sampled
  instruction pointers; optional `llvm-symbolizer` on `PATH` can recover
  missing inline contexts for verified addresses.

To inspect an AWFY JIT case on macOS, use
`uv run python scripts/bench.py profile awfy --only richards --jit`.
This builds with `jit-dump`, checks the full input under observation,
then starts a fresh actor in the same image. The normal three warmups
precede the ten-second sampling window. Check the frame counts and
`stderr.log` for interpreted work. Discard diagnostic timings.

`jit-leaves.csv` gives exclusive sample counts by compiler ID and byte
offset on the execution thread. Each child contributes to its own
frame. The `outside` row includes Runtime, native libraries, alignment
gaps and unresolved addresses. Divide by the sum of all rows for a share
of that thread's samples. Use the [machine dumps](#inspect-jit-code) to
identify the corresponding operation. Samples on a branch can reflect
nearby stalls. Confirm cost changes separately with uninstrumented pairs.

In Windows `samples.json`, `symbols`, `source_lines` and `inline_leaves` are
**overlapping views** of the same samples. Do not sum them. Unverified nearest
symbols count toward `unresolved_fraction`; `missing_source_fraction` also
includes missing lines. `addresses[].inline_frames` lists inline contexts from
innermost outward, not a runtime stack. A source line's share is not its
independent cost.

## Historical measurements

These results describe the recorded revisions and estimators only. They are
not current scores or inputs to `gates`. See also the [performance archive](../docs/performance-baseline.md).

### Post-IP13 micro-op baseline

**Historical, not an IP13 speedup.** Runtime `7bc90dfa086249c33de3378efca8e7062bcb2ece`
plus the benchmark change, Windows 11 build 26300, i9-12900K (24 logical CPUs),
Rust 1.100.0 x86-64 MSVC, workspace release opt-level 3, default Cargo
parallelism and existing build cache. Vendored PUC Lua 5.4.9 (`lua-src`
551.0.2, `mlua` 0.12.2); Kagari JIT off. Seven fresh sequential single-threaded
processes, alternating order, no forced affinity, three warmups and eleven
samples each. Times are medians of process medians in µs per entry. VM/Lua
is the median **within-process** ratio. Twenty-six cases exceeded 1.3× in
every process, a screening threshold rather than a significance test.

| Case | VM µs | Lua µs | VM/Lua | Compact instructions/entry |
| --- | ---: | ---: | ---: | ---: |
| `result_chain` | 42006.2 | 2432.4 | 17.21× | 2,975,177 |
| `option_chain` | 13435.6 | 2389.5 | 5.66× | 2,475,157 |
| `closure_captured_cell` | 4745.9 | 1097.0 | 4.33× | 800,063 |
| `string_concat` | 14533.4 | 3392.2 | 4.31× | 1,250,090 |
| `closure_stateless` | 3602.8 | 863.5 | 4.14× | 600,047 |
| `closure_captured_read` | 3727.8 | 971.1 | 3.84× | 600,050 |
| `array_ref_rw_host` | 2295.6 | 605.8 | 3.79× | 650,084 |
| `array_ref_rw` | 2095.0 | 600.2 | 3.48× | 650,084 |
| `interface_poly` | 4398.0 | 1313.4 | 3.43× | 950,081 |
| `array_i32_rw` | 1881.7 | 612.4 | 3.06× | 550,057 |
| `call_multi_arg_ref` | 3659.2 | 1212.9 | 3.02× | 850,081 |
| `enum_match` | 4384.9 | 1569.0 | 2.80× | 1,375,102 |
| `struct_field_rw` | 2836.1 | 1011.6 | 2.77× | 750,069 |
| `tail_recursion` | 36.0 | 14.2 | 2.54× | 10,016 |
| `switch_dispatch` | 2517.1 | 1037.9 | 2.43× | 943,808 |
| `struct_field_flat_rw` | 2286.4 | 968.6 | 2.40× | 650,059 |
| `alloc_struct_reuse_control` | 2806.9 | 1195.0 | 2.36× | 750,057 |
| `string_eq_same_ref` | 1502.4 | 680.9 | 2.22× | 450,045 |
| `float_f64_loop` | 871.4 | 416.8 | 2.09× | 250,027 |
| `call_one_arg_ref` | 1990.4 | 958.5 | 2.06× | 450,041 |
| `string_eq_different_length` | 1249.2 | 627.8 | 1.98× | 350,039 |
| `call_multi_arg_scalar` | 2112.5 | 1088.9 | 1.94× | 750,055 |
| `nested_loop` | 476.6 | 264.7 | 1.81× | 178,250 |
| `string_eq_equal_distinct` | 1511.0 | 981.8 | 1.57× | 450,056 |
| `call_one_arg_scalar` | 1222.0 | 829.2 | 1.48× | 350,031 |
| `string_eq_equal_length` | 1311.6 | 887.4 | 1.47× | 350,039 |
| `enum_construct_match` | 5972.1 | 6833.7 | 0.87× | 1,475,102 |
| `alloc_short_lived_struct` | 3686.6 | 5036.3 | 0.73× | 750,054 |
| `alloc_short_lived_enum` | 4374.1 | 6203.5 | 0.71× | 1,050,072 |

Entries performed 50,003 operations except `nested_loop` (50,032 inner
iterations) and `tail_recursion` (1,000 calls; 11,016 instructions observed,
10,016 reconstructed). Four extra arguments added 17.69 ns/call for scalars
and 33.70 ns for references despite eight extra instructions in both cases.
An installed but unused Host schema added 3.95 ns/reference swap with identical
counts. Immutable capture added 3.04 ns/call over stateless closures and a
mutable cell another 20.32 ns. Lua status/value pairs omit Kagari error origins;
propagation gaps and faster fresh-object cases do not isolate GC costs.

### Interpreter diagnosis (BP02), 2026-10-03

**Historical Windows sampling.** On an i9-12900K, Windows 11 build 26300,
Rust/Cargo 1.99.0 MSVC, optimized release with debug symbols, default Cargo
parallelism and a warm build cache, six sequential ten-second interpreter
windows yielded 25,491 instruction-pointer samples after three warm calls each.
Frame access/checks accounted for 17.06–23.21% and instruction fetch/clone for
8.53–12.56%. Arithmetic executed 750,014 observed Kagari instructions versus
250,007 Lua hook events. Scalar and call workloads saw no GC cycles; `maps`
allocated 2,001 managed objects and collected five times per call on that
runtime. These were not Rust allocation counts. See [profiling](#profiling)
for current sampling coverage and attribution limits.
