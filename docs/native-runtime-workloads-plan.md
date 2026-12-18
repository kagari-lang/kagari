# Native runtime workloads on Windows

**Single-machine execution, 2026-12-17.** Follow the [native plan](native-execution-architecture-design.md#na05-execution-order)
on the integrated tree. This document retains the Windows experiments
from `e804b5469` onward. Reproduce relevant controls locally. Record
the revision, platform and input hashes. Keep Windows-specific results
pending until verified on that target. No second machine or branch is
required to begin shared work.

| Study | Next action in the shared sequence |
| --- | --- |
| W1 | Reuse the build isolation and route checks. Refresh affected baselines on the measured product. |
| W2 | [Route B](#w2-route-b-integration) completed the direct-call migration. VM and JIT keep the installed proof, including displaced polls. W4 owns the cancellation cost review. |
| W3 | Retain the existing heap decisions. Isolate Buffer wrappers at VL1. Repeat page and reservation measurements after VL3 and VL4. |
| W4 | Compare cancellation on and off after the surviving-call and shared-effect controls. Keep required polls. |
| W5 | Use the same escape and identity proofs as VL3. Keep one implementation in the existing shared optimizer. |
| W6 | Evaluate young collection in NA07 only after remeasuring surviving work. |

Keep probes under ignored `target/` and official workloads unchanged.
Run [NA05-E](native-execution-architecture-design.md#na05-e-workload-and-regression-acceptance)
at each affected checkpoint. Apply [NA06](native-execution-architecture-design.md#na06-llvm-integration)
to affected LLVM consumers within existing coverage.

## Evidence and decisions

Treat each mechanism as a hypothesis. Locate the first extra operation from
typed lowering through verified Compact, native SSA and generated code.
Compare the surviving work with a legal hand-CLIF control where applicable.
Apply the [stability checks](native-execution-architecture-design.md#na05-optimization-stability)
to a positive case, a counterexample and an independent workload. Record work
counts, unobserved timings, variation, code size, preparation and memory costs.
Remove prototypes with isolated wins or disproportionate complexity.

**Historical controls only.** At `5b6a5236d` on Windows 11 x64, i9-12900K,
Rust 1.100.0 and Cranelift 0.137.1, the Release workers used default Cargo
parallelism, source, jit and stdlib, checked arithmetic, eager fixed-image
JIT, ordinary GC and cancellation off. One driver ran fresh processes
serially with warm file caches and no affinity. Full-size source controls
used two warmups and five samples in each of four pairs ordered AB, BA, BA,
AB. Times are medians of process
medians in ms. Ratios are paired B/A medians and ranges. These rewrites
preserved the tested result. They also changed other work and GC timing.

| Case | Diagnostic change | A → B ms | B/A and range | Separate work counters |
| --- | --- | --- | --- | --- |
| DeltaBlue | Replace five large integer ranges in `chain_test` and `projection_test` with counted loops | 45.38 → 31.85 | 0.702 (0.670–0.736) | Interface calls 60,162 → 158, Runtime to JIT entries 72,261 → 12,251 |
| CD | Pass coordinates through recursion and construct the key only after the voxel test | 76.58 → 62.19 | 0.809 (0.794–0.821) | Objects 3,337,070 → 2,093,639, reserve calls 1,866,131 → 304,857 |
| Havlak | Skip empty predecessor work and defer the work list | 174.56 → 154.39 | 0.877 (0.868–1.029) | Objects 6,515,947 → 5,338,675. One pair regressed. This includes algorithmic savings. |

| Original case | Charged MB | Java MB, default / EA off | Collections | Separate GC probe ms |
| --- | ---: | ---: | ---: | ---: |
| Richards | 0.18 | 0.12 / 0.12 | 1 | — |
| DeltaBlue | 27.22 | 11.76 / 16.95 | 16 | 8.84 |
| CD | 117.78 | 78.50 / 103.77 | 665 | 10.20 |
| Havlak | 264.92 | 154.16 / 195.64 | 61 | 53.91 |
| Storage, old literal leaves | 346.43 | 213.67 / 239.88 | 1,000 | 27.68 |

Use the [untimed native counters](../benchmarks/suites/awfy/README.md#native-transfers-and-managed-storage)
separately. GC durations average two warmups and three samples in an
instrumented build. Never subtract them from other runs. Java used Zulu
17.0.7+7, `-Xss16m`, 30 warmups and seven main-thread `ThreadMXBean`
allocation deltas with and without `-XX:-DoEscapeAnalysis`. Disabling
compressed references separately raised Storage to 319.18 MB. Charged slots
and Java allocation bytes measure different things. Neither measures RSS.
Richards handled 6.58M direct children with 20 Runtime entries. Its separate
live-image time ratio of 0.874 against Java describes that workload only.

## W1. Isolate products and refresh the baseline

Keep [Web cancellation](spec/execution.md#opt-in-execution-cancellation)
under [IP15](interpreter-performance-plan.md#ip15--allocation-driven-gc-and-opt-in-cancellation-in-progress)
as a separate checkpoint. Verify all four graphs against the default-off
manifest. Harden [the checker](../scripts/check_features.py)
against missing packages masquerading as disabled features. Check actual
Runtime, Exec and Std flags, SDK forwarding with source, and absence of
frontend dependencies without source. Exercise both products with and
without cancellation and recheck Worker stop/reset.

Rebuild the [current Storage workload](../benchmarks/suites/awfy/micro/storage.kgr).
`777a453cf` replaced ten literal arms by a dynamic reference repeat and
changed the allocation path. Recompile matched artifacts, then reuse identical
verified inputs for runtime-only pairs. Save worker hashes and resolved
features. Separate build, linking, native preparation and warm execution.
Use the [paired protocol](../benchmarks/suites/awfy/README.md#paired-runtime-changes)
for diagnosis. Reproduce the official workload scale with

```sh
cargo build --locked --release -p kagari-bench --bin kagari-bench
uv run python scripts/bench.py run awfy --full --engines jit,java-jit --runs 2 --warmups 30 --samples 11 --overflow-checks on
```

Report fixed and live installations separately. Verify the live route for
[acceptance](native-execution-architecture-design.md#scorecard). Keep all 14
official cases and ordinary shared structs, including CD's vectors. Separate
manual rewrites, value types and hand-written controls from every score.

**Local result, 2026-12-16, `f905f8a65` with checker changes.** Main was
still `e804b5469`. The negative checker cases exposed missing packages
passing as disabled. The checker now requires Runtime, Exec and Std in
all four resolved graphs and the SDK in both source graphs. The three
Python tests, four real wasm32 graphs and four `kagari-web --lib` runs
passed (11 source and 8 artifact tests in each cancellation mode).
Both default-off WASM products built with wasm-bindgen 0.2.129. The
infinite-loop Worker stop/reset case passed in Chrome 158. This exercises
Worker replacement. Same-Worker preemption was outside this check.

**Checked full AWFY.** Same Windows machine, toolchain, Release features
and scheduling as the historical controls. Use the command above for each
route. The live diagnostic changes only the benchmark's installation to
`program.into_shared()` before creating both the observed and timed actors,
with no publication. Use a separately built worker and its own cache key.
Both routes returned the oracle and reported full native frames in all 14
cases. The table gives warm JIT / Java elapsed time, using the median of
two process medians per engine, then an equal-weight geometric mean.
The two Java runs were independent. Their drift rules out inferring the
reload tax by dividing these columns.

| Workload | Fixed | Live |
| --- | ---: | ---: |
| All 14 | 2.109× | 1.993× |
| 9 micro | 1.705× | 1.718× |
| 5 macro | 3.093× | 2.604× |
| Storage | 3.115× | 3.438× |
| DeltaBlue | 4.474× | 3.847× |
| CD | 3.157× | 2.680× |
| Havlak | 8.023× | 5.710× |
| Richards | 0.965× | 0.906× |

Four compile workers, zero KBC cache hits per route, 1.43 / 2.13 s to
precompile all cases. The final incremental worker builds took 30.74 s
fixed and 79 s live with different cache states. Warm samples exclude
building the workers, KBC, linking and native preparation. Discarded stale
local Release outputs after a removed E0216 repeat diagnostic and a
provider mismatch. Rebuilt the affected dependencies and compared every
new KBC byte for byte.
Both routes had identical inputs and artifacts. SHA-256 identifiers follow.

| Input | SHA-256 |
| --- | --- |
| Full workload | `29e63c772087b83bba61ebdd33123cb6ae22daf48850a10b8e81512994d38855` |
| Fixed worker | `f64b6171b99a2dfd1e17397ec6cc4b41f5d7f526b811d41600563ddc5c604c37` |
| Live worker | `08d7dc582533e45b244ceae4740871c1dea3ce4d43308c88d56d6fcb0322f1ff` |
| Concatenated lowercase KBC hashes sorted by case name, no separator | `4fb7dc10ab8eafd86534f4c1089de032a31ddb840e90efb2046f1918112cc15a` |
| Storage KBC | `636326d9cc97ea5c2e6b2ce9f9a656ed54db5818d6fd228644f24cdadff12e94` |

### Three-way Windows controls

On 2026-12-17 at `4274b113b` with the [Go ports and local driver](../benchmarks/suites/awfy/go/README.md),
repeat W1 on Windows 11 x64 (i9-12900K, 24 logical CPUs, 64 GiB).
Use Rust 1.100.0, Cranelift 0.137.1, default Release build parallelism,
source, jit and stdlib, fixed-image eager JIT, checked arithmetic,
cancellation off and ordinary GC. Go 1.25.5 windows/amd64 v1 used
`go build -trimpath`, default GC and scheduler. Zulu HotSpot 17.0.7+7
used `-Xss16m` and default compilation. Go and Java allow signed integer
overflow. These are local Go adaptations of the pinned Java sources.
Keep this comparison separate from the official Lua-relative score,
live publication tests and NA07 acceptance.

```powershell
cargo build --release --locked -p kagari-bench --bin kagari-bench
uv run python benchmarks/tools/go_awfy.py --check --java target/release/kagari-bench.exe
uv run python benchmarks/tools/go_awfy.py --java target/release/kagari-bench.exe
```

Three serial rounds rotated engine order by case and round without
affinity or thermal control. Each fresh process ran 30 warmups then
11 verified full-size samples. All 42 separate JIT probes saw only JIT
frames. The incremental Release build took 13.57 s, the warm Go build
0.51 s. Java classes and all 14 KBCs were cached for timing. The worker
phase took 287.07 s including startup, probes and warmups. Times below
exclude preparation and warmup. They are medians of process medians
in ms. Ratios are medians of **within-round** elapsed ratios with their
ranges, so dividing the displayed times can give a different value.

| Case | Go | Java | JIT | JIT / Go | JIT / Java |
| --- | ---: | ---: | ---: | ---: | ---: |
| Sieve | 21.22 | 20.48 | 30.41 | 1.433 (1.429–1.441) | 1.485 (1.471–1.494) |
| Mandelbrot | 28.53 | 38.69 | 32.15 | 1.127 (1.122–1.150) | 0.836 (0.827–0.841) |
| NBody | 9.52 | 9.67 | 15.47 | 1.625 (1.608–1.647) | 1.599 (1.599–1.607) |
| Queens | 9.52 | 12.09 | 20.61 | 2.168 (2.131–2.175) | 1.712 (1.680–1.763) |
| Permute | 16.78 | 12.82 | 20.30 | 1.188 (1.177–1.219) | 1.541 (1.530–1.595) |
| List | 19.83 | 15.29 | 26.42 | 1.332 (1.286–1.372) | 1.728 (1.691–1.735) |
| Towers | 10.51 | 14.47 | 27.51 | 2.632 (2.617–2.732) | 1.901 (1.887–1.992) |
| Bounce | 21.14 | 9.77 | 20.03 | 0.944 (0.905–0.952) | 2.050 (1.985–2.074) |
| Storage | 272.89 | 31.99 | 108.66 | 0.392 (0.378–0.500) | 3.362 (3.341–3.397) |
| Json | 18.51 | 45.81 | 119.38 | 6.549 (6.446–6.763) | 2.611 (2.606–2.710) |
| Richards | 37.15 | 50.40 | 43.63 | 1.173 (1.143–1.184) | 0.866 (0.857–0.878) |
| DeltaBlue | 8.17 | 9.92 | 42.22 | 5.207 (4.939–5.238) | 4.257 (3.984–4.290) |
| CD | 55.03 | 22.57 | 73.09 | 1.315 (1.291–1.333) | 3.238 (3.025–3.326) |
| Havlak | 72.90 | 26.16 | 164.46 | 2.269 (2.181–2.275) | 6.311 (5.710–6.339) |

| Geometric mean | JIT / Go | JIT / Java |
| --- | ---: | ---: |
| 9 micro | 1.273× | 1.700× |
| 5 macro | 2.602× | 2.876× |
| All 14 | 1.643× | 2.051× |

JSON and DeltaBlue show the largest gaps against Go. Both also trail
Java in every round. Start with the one-character substring path and
the existing W2 constraint propagation controls. Go can share string
storage. Count copies and calls before attributing the JSON gap to
code generation. Havlak has the largest Java gap. CD is closer to Go
than Java even with pointer-based vectors. Neither comparison alone
isolates allocation, inlining or collection costs.

**Independent checks.** The Go RAP tree matched a separate
`encoding/json` decode using `UseNumber` after mapping the tree to
ordinary Go arrays and objects. The Go collision counts matched
the Java simulator in all 200 individual frames. A separate Go build
counted 1,500 small and 51 full Havlak recognitions. Each discarded
graph contained 1,602 loops. These diagnostics stayed out of timing.

**Storage layout sensitivity.** With the same Go binary, alternate
`worker.exe storage 1000 2 5` and `worker.exe storage-refs 1000 2 5`
in four AB/BA pairs. The pointer layout took 202.74 ms against 218.71 ms,
a paired ratio of 0.930 (0.915–1.291). One pair reversed. Separate
`0 0` checks measured about 364 vs 683 MB allocated and 10.92 vs
5.46 million allocations. Smaller slots also add slice descriptors.
These results do not establish a stable speedup or a collector ranking.
Keep both this experiment and the following sensitivity check out of
the 14-case score. Excluding Storage alone moves JIT / Go to 1.835.

Local checks covered the complete three-way comparison, Go-only macro
selection, both alternate Storage modes, Go vet, structure, workspace
formatting and Clippy. Cross-platform replication and the full workspace
test matrix remain outside this local run.

The KBC digest aggregate matches W1 above. SHA-256 identifiers for
this run follow. The Go input aggregate hashes the concatenation of
lowercase source file digests sorted by filename, with no separator.
The Java key covers the vendored sources, harness and tool settings.

| Input | SHA-256 |
| --- | --- |
| Fixed worker | `596a0300e936e2f8bbc8aa22bcf687326ffc71208593f555e2dc616a19a7e901` |
| Go worker | `0d5fdfad0978be3fbd51545da48c35d98d2b4a6804b90423de81ea25d6f46907` |
| Go source aggregate | `24f716c680e8292f44439ef8430669849b3b3ca254b1d59154e43264bcfc862d` |
| RAP document | `8f84f5fdc609a6d7179089249212a39588030852719d951db2d178820b70a7d8` |
| Java cache key | `d67eef0ef38244373f59866609bcc2ad786656ffcbe422aaab33f2d5433b38eb` |

## W2. Remove integer iteration overhead at the source

Keep the six existing Native range representations and [Script cursors](../library/core/core/ops.kgr).
Revisit moving ranges to KGR with the separate
[value struct decision](implementation-roadmap.md#deferred-value-structs)
after NA09. Ordinary structs retain identity even with all fields declared
`val`. The [repeat rule](spec/value-semantics.md#repeat-arrays-and-bulk-replacement)
now permits shared objects. Eligibility for repetition cannot prove value
semantics. Leave observable iterator objects, custom iterators and collection
traversal on their normal routes.

**Decision, 2026-12-16.** Use the shared [fixed infrastructure proof](native-execution-architecture-design.md#fixed-infrastructure-across-updates).
The [iteration protocol](spec/builtins.md#iteration-protocols) still defines
behavior. A counted loop is an optimization of the official implementation.
It introduces no special reload rule for `for`.

[ResolvedIteration](../crates/kagari-sema/src/typeck/table.rs) identifies
the two applied protocols, cursor and item. [Source lowering](../crates/kagari-compiler/src/source/lower/stmt.rs)
retains the calls. A fixed but unknown library implementation cannot justify
a unit step. The installation proof below applies to the linked program
including a stripped artifact.

For eligible loops over the eight primitive integers evaluate bounds once
in order, handle zero trips and descending bounds, and finish inclusive
`MAX` without an extra increment. Check `continue`, `break`, early return,
cleanup, cancellation, retained callers after reload and endpoint faults.
Compare direct syntax and a reused range with independent traversals.
Inspect MIR, stripped Compact, VM counts and native output for eliminated
cursor, tuple and interface work. Reuse B/C proofs for general loops.

**W2 experiment and handoff, 2026-12-16.** Qualifying on the receiver alone
would silently run the wrong body if a replacement changed
`RangeStep::successor` to add two. [Replay](../crates/kagari/src/engine/source/inputs.rs)
rejects foundation edits. [ReloadFacts](../crates/kagari-runtime/src/code/reload.rs)
captures declaration contracts and exports. Ordinary [source records](../crates/kagari-exec/src/updates.rs)
omit body tokens. The [source manifest](../crates/kagari-exec/src/source/manifest.rs)
does not authenticate executable bodies. The missing fact belongs to
installation and NA05-C. Keep shipping the protocol until the shared proof
covers the actual methods and dependencies, including `cmp`, bounds,
`range_cursor`, `next` and `successor`, across retained and new applications.
If the fact arrives only after binding, specialize the bound loop there.
Do not add a second implementation in source or change this language rule.

In an isolated compiler at the W1 revision, use the exact bundled Core.
For a directly constructed bounded integer range with matching item type,
lower both expressions once, pass the index to the loop header, branch on
`<` or `<=`, bind the pattern and target `continue` at the step. At a closed
end exit on equality before adding one. Leave reused values on the protocol.
Compile the unchanged full DeltaBlue via `awfy compile full 1 1 0 false deltablue 0 FILE`.
Compare both KBCs using the same worker, `awfy count`, then `awfy jit full 2 5 0 false deltablue 0 FILE`.
Record separate `jit-dump` diagnostics with `KAGARI_JIT_METRICS=1`,
`KAGARI_JIT_DUMP` and one sample. This prototype has no production authority.

| Checked DeltaBlue | Official | Counted experiment |
| --- | ---: | ---: |
| KBC bytes | 37,447 | 33,249 |
| VM instructions | 97,229,568 | 95,027,062 |
| Interface calls / tuples built | 60,162 / 60,160 | 0 / 0 |
| Range construction / bound reads | 20 / 40 | 0 / 0 |
| Outer JIT entries / managed objects | 72,261 / 840,748 | 12,080 / 780,528 |
| Finalized diagnostic machine bytes including adapters | 186,591 | 159,920 |

The first four pairs used the W3 protocol and yielded 49.74 → 30.87 ms
(B/A 0.609, 0.498–0.726). A separate repeat gave 49.43 → 33.79 ms
(0.678, 0.622–0.868). Prefer the repeat for attribution because other
local probe preparation overlapped the start of the first series.
On the repeat, median verification took 20.10 → 13.75 ms, remaining
linking 3.76 → 2.87 ms and projection, specialization and eager JIT
preparation 116.50 → 103.79 ms. These are fixed-image diagnostics only.
The counted KBC SHA-256 is
`c43c1411035f3b45fac8efd71e115b85ed36b32ebedb68d9636ed8170f599620`.

Eleven projected bodies mentioned the cursor or step machinery before,
zero after. The main difference is the number of transitions and objects,
despite just 2.3% fewer VM instructions. Other costs remain, including
108,247 Buffer creations. The [stripped round-trip test](../crates/kagari/tests/compact_composition/language.rs)
now runs the [range fixture](../crates/kagari/tests/fixtures/language/array_operations/ordinary/range_values_iterate_lazily_and_preserve_integer_width.kgr).
The old unbounded loop failed with E0304 as required. It now checks
`RangeFrom` bounds. The closed loop records both endpoint effects and the
body in order and continues at `u8::MAX`. The isolated VM and actual JIT
also passed direct closed maxima for all eight widths, empty and reversed
bounds, early return, break and two traversals of one range. When both
endpoints faulted, the left division by zero won. A valid left endpoint
exposed the right array bounds fault in both engines. Cancellation, trap
cleanup and retained callers remain production gates.

**Bound integer loops, 2026-12-17.** The source compiler knows the
interface and item type, but only the
[installer](native-execution-architecture-design.md#fixed-infrastructure-across-updates)
can compare the selected executable chain against trusted evidence.
Keep the ordinary calls in MIR and Compact. At binding, share a transient
[plan](../crates/kagari-bytecode/src/verify/iteration.rs) across the
source and stripped VM and native SSA. In `val span = -2..limit`,
store both evaluated endpoints once. Each traversal initializes a
separate cursor. Test the original lower bound against the limit. A
nonempty exclusive range ends at limit minus one, an empty range never
subtracts, and a closed range uses its exact upper bound. The first
successful pull takes a zero step. Subsequent pulls advance only after
yielding an item strictly below the last. A closed maximum is never
incremented. Rust [1.100.0 RangeInclusive](https://github.com/rust-lang/rust/blob/0ef1bc386059596dada8fb65b50425aab2ea637a/library/core/src/iter/range.rs#L1475-L1501)
also checks progress and separates the last item. Kagari must prove
the selected Script bodies and preserve independent alias-visible cursors.

Trace actual definitions and reads using the verifier's
[operand effects](../crates/kagari-bytecode/src/verify/iteration/lifetimes.rs).
A first implementation grouped by physical slot. Inserting an untaken
`if n < 0 && maybe(n) == Some(n) { return n; }` between two traversals
raised executed instructions from 1,050,092 to 6,050,506 by sharing a
temporary Option. Joining only definitions reaching a common use produces
1,050,093. Each live incoming slot visits an edge at most once. Scratch
for predecessor traversal is shared across slots. Unknown uses, watched
references and incompatible incoming paths preserve their connected
protocol. Capacity exhaustion leaves that component boxed. No body-wide
candidate limit. The [zero-heap regression](../crates/kagari/tests/compact_composition/fixed_library.rs)
includes this cold use, real execution of its other arm, single-exit
loops without backedges, an empty exclusive MIN, a closed u64 maximum,
endpoint fault order, checked user overflow and recovery.

Keep the original PCs and CFG for VM and roots. Clear eliminated managed
effects before liveness. Place two scalar words per private range and
four per cursor before the outgoing window, sharing homes across disjoint
lifetimes. Relocate scalar bases including hidden prefixes. Native SSA
uses its usual scalar homes and [arithmetic proofs](../crates/kagari-codegen/src/compact/guards.rs).
In the first native graph each step depended on the preceding comparison
and still checked overflow. Removing redundant checks reduced the three
traversals from about 232 to 194 µs. Deferring the step to the successful
pull removed the dependency and yielded 93 µs. This matched header-tested
hand CLIF. [LLVM 20.1.8](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Utils/LoopRotationUtils.cpp)
duplicates limited headers and repairs SSA. The earlier Kagari MIR pass
cannot rotate an effectful next call. After binding, [native projection](../crates/kagari-bytecode/src/native/jit/iteration.rs)
copies only the pure test on the latch before SSA naming. It preserves
zero trips, the boolean on both arms and the backedge PC. The three
checked accumulator operations still have distinct failures.

**Measurement.** Parent `800efc520`, M1 Max arm64, macOS 26.6.2,
rustc 1.100.0, Cranelift 0.137.1, locked Release, default Cargo
parallelism, warm files, fresh serial workers, ordinary GC, checked
arithmetic and cancellation off. Use `kagari-bench` with
`jit-call-controls`. Compare identical stripped input with
`KAGARI_NO_COUNTED_RANGES=1` and unset, four pairs AB BA BA AB.
Run `awfy BACKEND full W S 10 false deltablue 0 FILE` with W/S 3/7
for JIT and 1/3 for VM. Divide each time by BATCH. Use count and
separate one-invocation `jit-dump` builds for work. No official source
changes. DeltaBlue full KBC SHA-256
`98bcc84dc2a3de289c66758054acd9f4a31abe9d3a0a25eafd7effd2dd5f1ad9`.

| Workload | VM instructions | JIT objects | VM ms | JIT ms |
| --- | ---: | ---: | ---: | ---: |
| Three traversals | 6,050,505 → 1,050,092 | 150,018 → 0 | 26.94 → 1.27 | 21.795 → 0.066 |
| Alternating controllers | 3,439,638 → 1,739,479 | 50,011 → 4 | 14.19 → 5.13 | 8.053 → 0.213 |
| Full DeltaBlue | 97,193,565 → 95,171,654 | 840,775 → 780,555 | 399.61 → 393.00 | 33.387 → 24.761 |

For the first control add and then subtract every i32 in the same
`1..=n`, then add each in `0..n`. Use `jit-calls FILE run 50003 1250125003`.
The [game control](native-execution-architecture-design.md#na05-c-p0-native-call-protocol)
uses `for i in 0..n` for the same 50,003 player ticks, checksum 572371.
Each main checks its result and returns 1. The game retains all 50,003
tick calls and only those interface calls. DeltaBlue retires all 60,162
interface calls, 60,160 tuples, 20 ranges and 40 bound reads. JIT outer
entries fall from 168,470 to 108,296. The VM time intervals overlap on
DeltaBlue. No VM speedup claim there.

Across none, speed and speed_and_size, header/latch screens of
[raw_cranelift](../benchmarks/examples/raw_cranelift/kernels.rs) with
`--ranges` took 93/63, 109/66 and 109/66 µs. Freeze none with
`--latch`. Keep the same i32 work, checked accumulator exits and no
protocol allocation. The raw control lacks actor and source metadata.
Four fresh comparisons with 11 warm batched samples per process gave
63.39 µs raw and 65.03 µs linked, paired ratios 0.989–1.052. With both
`KAGARI_JIT_NO_SUMMARY=1` and `KAGARI_JIT_NO_REGIONS=1`, 66.23 µs,
1.042–1.060. The game took 210 µs with either setting.

Three-traversal verified input stayed 10,725 bytes. Verification was
6.85 → 6.79 ms, link including eager JIT 8.15 → 7.17 ms, native bytes
14,580 → 11,528 and peak RSS 45.86 → 45.50 MiB. Game native bytes
12,740 → 11,724. Witnesses increase embedded Core from 78,431 to
93,896 bytes. In four fresh alternations against the parent, whole
process startup plus `jit-calls compile` for an empty main was
416 → 433 ms and 69.17 → 71.32 MiB, three traversals 439 → 449 ms
and 70.62 → 72.70 MiB. This includes source setup and has overlapping
time ranges. Keep the one verified supplier. Track cold cost in NA07
before adding more witness families. Reusing an admitted chain does
not duplicate it per caller.

**Checks.** VM and actual Cranelift runs of all eight primitive widths
at closed MAX, exclusive MIN and descending bounds used no protocol
allocation. The authored language suite, fixed-library update cases,
polled replay and cancellation cleanup, six shared guard and sixteen
projection tests, linked Buffer and publication history, source-free
provider round trip, warm installation, image checks and offline LLVM
Buffer IR passed. ARM64 output retains three overflow exits and compares
the last item at each latch. Structure, formatting, workspace Clippy
and diff checks passed after updating the test-only numeric builders.

**Limits.** This recognizes private protocol uses. It also accepts
an explicit `while val Some(i) = iter.next()` when verification sees
the same private loop. Standalone calls, escaped iterators, collection
and custom cursors remain ordinary. Async bodies and offline AOT retain
the original protocol. A polling VM or JIT installation preserves the
displaced call polls. Separate platform and CI acceptance stays open.

### W2 Route B integration

**Direct pulls installed, 2026-12-18.** The bundled [Core client](../crates/kagari/src/engine/bundled_image/compact.rs)
calls both range forms of each integer type. Its executed calls identify
16 openers sharing eight pulls. The [installer](../crates/kagari-runtime/src/code/fixed/ranges.rs)
checks both trait contracts, matches normalized declaration identities
within Core ops and compares both bodies, layouts and executed dependencies
including the step. A placed, inherited default need not have a local
named declaration. It cannot witness either root. The retained selection
checks the pair across publication. There is no slot search or interface
construction requirement.

For `for n in 1..5`, each call stages one local reference. The
[verified planner](../crates/kagari-bytecode/src/verify/iteration.rs)
requires a clean entry, an exact one-argument window including its base,
a direct target and a reference result. A scalar-only pending write
also makes the entry dirty. The pull result must reach the successful
test and payload on the expected CFG edges. Require all connected opens
and pulls to agree on the certified target. A second function with the
same signature may consume two items. It keeps the original calls, as
does a cursor visible through an erased alias. Failure of correspondence,
dependency or lifetime proofs always leaves real protocol execution.

[Stripped controls](../crates/kagari/tests/compact_composition/fixed_library.rs)
passed on VM and actual Cranelift with and without cancellation. Replacing
the pull to stop immediately gives 0. Replacing the successor to add
two gives 24 after adding ten to each of 1 and 3. Both edits were also
rejected against a retained selection. The old closure used the new
ordinary helper and kept its old accumulator. The cold branch, endpoint
fault order, overflow and explicit pull loop passed. A temporary zero-heap
sweep with cancellation checked each integer width at closed MAX,
exclusive MIN, equal and descending bounds. The image test keeps the
complete width and shared-target oracle. Runtime range tests covered
provider-free execution, narrow faults and malformed shape and authority.

**Route B execution check, 2026-12-18.** Use the locked, checked
[producer comparison](native-execution-architecture-design.md#na05-c-concrete-iterator-types-through-adapters)
on Apple arm64. Compile each script once per producer. Toggle
`KAGARI_NO_COUNTED_RANGES` and independently `KAGARI_JIT_NO_INLINE`
in fresh diagnostic processes. Counts below use the final unobserved
call with metrics, after the separate backend check. Original VM
instruction observations include displaced PCs.

- Both `for x in 0..n` and an explicit private `while val Some(x)`
  give 499,500 for 1,000 inputs. VM and JIT use zero heap objects
  with W2. The unexpanded JIT enters only the 96-byte loop for the
  first script. Bypassing W2 leaves 2 objects / 64 bytes and 2,005
  private calls with expansion off, against 3 / 80 and 2,005 at R4.
  Two traversals of `1..=n` on either side of a cold negative branch,
  followed by `0..n`, give 1,250,125,003 at 50,003. The installed
  path also allocates nothing. Bypass drops from 8 to 5 objects.
- Store a range iterator as an applied Iterator in a static, pull once
  and finish through the alias. Another pull through the original
  observes None. Both switches leave 1,002 logical interface calls,
  one conversion and four objects. Selection of a single known target
  in native code can remove helper traffic without admitting a counted
  loop. See also the [inclusive u64 control](value-layout-design.md#vl4-full-width-fields-and-managed-returns-2026-12-17).
- In the alternating game control with 50,003 ticks, the original VM
  count falls from 100,007 interface calls to exactly 50,003. The JIT
  keeps all 50,003 ticks, with four objects and no interface helper.
  Disabling expansion retains 50,003 helpers, as on R4. Bypassing W2
  adds two objects in both engines. All modes return 572,371.
- On unchanged full DeltaBlue (12,000), both installed revisions
  allocate 780,528 objects on VM and 780,415 on JIT (780,555 without
  expansion). Neither JIT mode uses a range or interface helper.
  Ordinary protocol execution adds 40 allocations and 1,280 bytes,
  including 20 range constructions and 40 bound reads. R4 added
  another 20 interface objects. The 60,016 closure helper calls remain
  in either case. Unrelated callback costs stay with the shared call
  work. No collection-specific matcher was added.

Rechecked the post-review `c7f388bdc` worker against the paired
acceptance products. The private, reused, escaping and game controls
matched the earlier candidate bytes. Each of the six DeltaBlue
configurations reproduced its own allocation, call and helper counts.
The escaping cursor still allocated four objects and 96 bytes with
either switch setting on the VM and both JIT configurations.

This closes the Route B migration of W2. Keep the installed proof until
the general path meets the same semantics and work. Offline AOT and
async bodies keep their protocol. Platform, W4 and integrated acceptance
remain separate.

## W3. Reduce allocation and page churn

**Preserve identity.** Two calls to `Buffer::new(0u64)` for `Buffer<i32>`
produce distinct objects. In the VM and actual JIT probe, `a === b` was
false, `a === alias_of_a` true and two `to_array(0)` results distinct.
[Identity](spec/value-semantics.md#identity-requires-statically-known-object-operands)
and [fresh array copies](spec/builtins.md#backing-storage-and-guards)
rule out a public singleton per element kind. Compare lazy private storage
with proven elimination of unobserved allocations. Check first growth,
aliasing, vacant reads, bounds, quota failures and GC. Measure container
and backing allocations separately in [Vec](../library/std/std/collections/sequence/vec.kgr)
and [Havlak](../benchmarks/suites/awfy/macro/havlak.kgr).
[HashTable](../library/std/std/collections/hash.kgr) starts with eight slots.
Keep changes to official SomVector outside acceptance.

**Pacing and reuse.** [Actor classes](../crates/kagari-runtime/src/heap/page.rs)
already keep some empty pages backed by live demand. The seven-page pool
belongs to an [Engine](../crates/kagari-runtime/src/api/engine.rs).
Measure contention across actors sharing an Engine before changing locking.
Use the [existing allocation study](native-execution-architecture-design.md#deferred-review-of-shared-small-allocations)
for the HotSpot TLAB comparison. Keep Kagari's slot and lifetime rules.

Historical Storage sensitivity at `5b6a5236d`, same machine and profiles as
above, separate instrumented Release workers, three pairs AB, BA, AB with
two warmups and five samples each. Vary only the indicated minimum GC
threshold or page cap within a row. Keep the hard heap limit fixed.

| Controlled change | A → B ms | Median paired B/A and range | Approximate fresh 4 KiB requests per invocation |
| --- | ---: | --- | --- |
| 256 KiB → 8 MiB at 7 pages | 178.87 → 291.97 | 1.718 (1.478–2.038) | — |
| 7 → 128 pages at 256 KiB | 117.06 → 111.31 | 0.934 (0.892–1.000) | 36,010 → 19 |
| 7 → 2,304 pages at 8 MiB | 228.57 → 100.85 | 0.441 (0.386–0.463) | 86,476 → 281 |

Count fresh blocks at pool misses in a separate log between the observed
and timed actors' final collections, divided by five invocations. These
are allocator requests. Do not infer OS faults or compare across rows.
The 0.441 ratio applies only at 8 MiB. At seven pages the threshold
increase also gave CD 1.309, DeltaBlue 0.766 and Havlak 0.902 (0.830–1.222).
No single larger constant is justified.

Repeat on the new baseline. Compare existing spares with bounded actor
reuse and Engine spillover. Measure actual backing and retained bytes,
pressure, allocator traffic, pauses, throughput and tick p99 for one actor,
many actors, small quotas and idle recovery. Require explicit ownership,
aggregate memory bounds, release on shrink or teardown and safe reentry.
Keep the simpler policy if the benefit disappears.

**Reservation handoff.** Separate expanded constructors, bitmap misses,
dynamic repeats and actual collections. [Cranelift](../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs)
deliberately shares the helper for expanded constructors after the
[Bounce regression](native-execution-architecture-design.md#na04-consuming-the-linked-bitmap).
Compare code placement and the shared leaf at identical source. Feed
remaining costs to the [existing allocation review](native-execution-architecture-design.md#deferred-review-of-shared-small-allocations).
A contiguous per-class cursor is conditional on residual cost and must
satisfy the [reservation contract](native-execution-architecture-design.md#allocation-on-the-existing-heap).

**W3 controls at the W1 revision.** Reuse the identical official KBC for
each runtime-only pair. Use one isolated Release worker, same features and
machine as W1, two warmups and five unobserved samples per fresh process
ordered AB, BA, BA, AB. Time `awfy jit full 2 5 0 false CASE 0 FILE`.
All warm timings exclude verification, linking, native preparation and
the observed actor. Worker SHA-256
`18faa00f73b6ae21845aaea8f2ee6f8207cf90c7808358b8766f35420e9bb623`.
Run a separate instrumented worker with `jit-dump`, two warmups, one
unbatched invocation and the W2 metric settings. Compare three policies.

- A keeps the seven-page Engine pool and the ordinary 256 KiB floor.
- Pool changes only the shared cap to 128 pages (512 KiB per Engine).
- Credit starts the existing sweep with 128 KiB of extra credit only on
  unlimited actors whose pre-sweep charge reached half the floor. A class
  still needs a live page of demand and a previously full page. An unused
  spare drops on the next sweep. The extra credit can multiply by the
  number of idle actors. This is a reservation cost outside live charge.

Count fresh blocks at pool misses between the last two invocation-final
collections. The interval may straddle an invocation boundary. Peak backing
covers attached pages and individual objects sampled after collections,
excluding the Engine pool and unsampled between-collection peaks.
GC times below are single diagnostic observations in ms, sensitive to
instrumentation and scheduling.

| Case | Fresh blocks A / Pool / Credit | Peak KiB A / Pool / Credit | GC ms A / Pool / Credit |
| --- | ---: | ---: | ---: |
| Storage | 35,999 / 0 / 3,999 | 372 / 372 / 500 | 31.8 / 29.9 / 28.4 |
| CD | 7,854 / 0 / 5,971 | 377 / 377 / 457 | 10.8 / 12.2 / 10.8 |
| DeltaBlue | 3,928 / 3,288 / 3,815 | 6,888 / 6,888 / 6,896 | 9.3 / 7.9 / 9.3 |
| Havlak | 15,153 / 10,214 / 12,845 | 11,544 / 11,544 / 11,708 | 49.6 / 52.2 / 85.2 |

**Paired times.** Median within-pair elapsed B/A with range. Each
column has its own interleaved A. Values below one favor the change.

| Full workload | Pool / A | Credit / A |
| --- | ---: | ---: |
| Storage | 1.005 (0.994–1.042) | 1.100 (0.913–1.247) |
| CD | 1.006 (0.915–1.240) | 0.867 (0.734–1.271) |
| DeltaBlue | 0.972 (0.871–1.284) | 1.351 (1.144–1.456) |
| Havlak | 0.893 (0.728–0.976) | 1.049 (0.854–1.371) |

At seven pages the 8 MiB floor changed Storage
from 113.53 to 270.00 ms, 2.302 (2.011–2.621).
At that floor, raising the cap from 7 to 2,304 pages changed it
from 257.81 to 112.21 ms, 0.441 (0.379–0.604).
The larger floor cut the final diagnostic invocation to 41 collections
but raised fresh requests to 84,952 with seven pages. The large pool
reached 2,079 pages (8.12 MiB) during the process.

**Sharing one Engine.** Use Storage dev (30 trees), one runtime per
thread, ten warmups per actor and a barrier before 150 ticks per actor.
Use elapsed wall time of the slowest thread divided by total ticks for
inverse throughput. Use nearest-rank p99 across individual ticks within
each process, then the median across processes. A finite 512 KiB heap
excludes Credit. These short runs sample tail risk only.

| Actors and change | Ticks/s A → B | Inverse throughput B/A | Tick p99 ms A → B |
| --- | ---: | ---: | ---: |
| 1 Pool | 274 → 275 | 1.011 (0.860–1.138) | 7.14 → 9.45 |
| 1 Credit | 269 → 285 | 0.943 (0.918–0.974) | 9.40 → 7.37 |
| 8 Pool | 1,456 → 1,447 | 1.009 (0.941–1.097) | 6.83 → 6.95 |
| 8 Credit | 1,491 → 1,651 | 0.908 (0.865–0.936) | 6.91 → 6.10 |
| 1 Pool, finite quota | 215 → 235 | 0.902 (0.885–0.942) | 9.32 → 9.53 |

A separate diagnostic used six warmups and one tick per actor. A
nonblocking lock probe before each real acquire or release saw a busy
pool on 16,469 / 147,009 attempts for eight actors under A, 22,077 /
147,009 with Pool and 793 / 38,559 with Credit. This perturbs contention
and cannot measure blocked time. All three single-actor runs saw zero.

**Where the work survives.** Storage still allocates 5,462,001 objects
and charges 346,432,016 bytes. Count 4,096,000 dynamic repeat attempts
at the noncollecting leaf, 36,999 `ArrayRepeatRef` helper sites and 8,000
`MakeArrayRef` helper sites executed in the measured invocation. There
are 47,000 reserve calls, 8,000 misses and 1,000 collections. These counters
overlap. Credit leaves the repeat count unchanged, reduces reserve misses
to zero and still collects 1,000 times. Bounce separately has 7,010
reserve calls and 1,826 misses with no repeats. Keep the existing shared
constructor helper. Code placement and the comparison with inline reservation
at identical source remain with the shared allocation review.

**Value layout handoff.** [VL1](value-layout-design.md#vl1-direct-managed-payloads)
owns the direct Buffer proof. Reuse the private backing control below
to isolate wrapper costs from extra calls. Coordinate changes to shared
layout and dispatch owners with main. Keep the official Havlak input intact.

**Private backing experiment.** Count successful noncollecting Buffer
creation and ordinary Buffer constructor calls separately from enclosing
objects. With 100,000 fresh `Vec<i32>` objects and one push via an alias
on every tenth vector, VM and JIT agreed on the total length. The JIT
sample counted 310,000 objects including 110,000 Buffers (100,000 empty).
Vec also allocates its write guard. The official Havlak port uses SomVector
and reached 2,009,480 Buffer creations, including 1,272,329 empty ones.

In a separate source control only, represent SomVector storage as
`Option<Buffer<T>>`, use `None` in `new`, preserve explicit capacity and
allocate at first growth. VM and JIT smoke checks covered aliases, growth
past capacity, clear and reuse. The full JIT oracle passed. Empty Buffer
creations disappeared but total objects fell only from 6,515,947 to
5,975,657. Direct children rose from 8,928,529 to 11,596,989 and reserve
calls from 1,709,221 to 2,975,492. Warm time rose from 191.11 to 220.70 ms,
paired B/A 1.117 (0.989–1.216). This measures the whole optional-storage
rewrite, including its new calls and wrappers. It does not establish the
cost of eliminating an unobservable allocation in the compiler.

**VL1 replay, 2026-12-17.** Reconstructed the private control above
on `33c6cd88d`. Use helpers to get capacity (zero on None) and require
backing for access. Copy only existing storage on growth, replace the
Buffer on clear only when present, and preserve explicit capacity. Keep
the official helper order, full `run(1500)` and checksum for both inputs.
Both VM and JIT passed the alias, growth, remove, clear and reuse smoke
control. Build each stripped input once under the same filename. Use the
[VL1 setup](value-layout-design.md#vl1-direct-managed-payloads) with
`awfy jit full 3 7 0 false havlak 0 FILE`, full native, and one separate
unbatched sample for counters. Compare the compiler change at fixed input.

| Input | Four process medians before → after, ms | Paired median (range) | Objects before → after |
| --- | --- | --- | --- |
| Private backing | 174.33 / 173.55 / 167.44 / 174.14 → 147.99 / 150.88 / 145.53 / 144.21 | 0.859 (0.828–0.869) | 5,975,657 → 5,243,618 |
| Unchanged eager | 153.24 / 151.47 / 150.49 / 152.34 → 157.19 / 150.62 / 149.73 / 151.69 | 0.995 (0.994–1.026) | 6,515,947 → 6,515,947 |

Private backing saved exactly 732,039 16-byte wrappers, taking charges
from 256,276,008 to 244,563,384 bytes. Median process peak RSS fell from
64.85 to 63.61 MiB. Traced objects fell from 5,345,059 to 4,343,189,
but sweeps rose from 64 to 65 and VM roots visited from 3,945 to 5,104.
Direct transfers also fell from 11,596,989 to 11,174,904 with ordinary
expansion, still above eager's 8,928,529. The timing includes that change.
Keep the official program and production storage policy unchanged.

**Decision.** Retain the existing floor, pool, actor credit and eager
storage. Pool helped Havlak but did not reduce transfers between actors
and the pool. Credit improved concurrent short ticks but regressed all
four DeltaBlue pairs and increased retained backing. Extra pages can
remain attached to idle actors until another sweep or teardown. Avoid a
new lock design or per-actor budget on this evidence. Revisit private
temporary elimination with escape and identity proofs. Require unchanged
failure behavior, cleanup, quota and reentry coverage before shipping
any replacement. No production heap or benchmark changes were made.

**Local verification.** The stripped language export test passed with the
updated fixture. Eight focused Runtime tests passed on the shipping heap
covering idle page return, quota and pacing, scoped edges, vacant slots,
bounds and mutation. These tests do not certify the experimental policies.
The feature tests, formatting, structure check, workspace Clippy and diff
check passed. Full workspace and cross-platform acceptance remain with CI.
Repeat after integration with the shared optimizer.

## W4. Separate cancellation from collection and dispatch

An earlier workspace build enabled cancellation through feature unification
and timed DeltaBlue near 1,070 ms. Exclude it from attribution. Repeat W1's
package build with only `--features kagari/cancellation` added, save both
workers, confirm resolved Exec features and use the same KBC. Measure polls,
private calls, Runtime transfers, frame publication and root traffic. The
default-off Java comparison cannot benefit from an opt-in-only fix.

Coordinate with [NA05-C](native-execution-architecture-design.md#na05-c-shared-call-effects-and-binding).
Trace [effects](../crates/kagari-codegen/src/compact/effects.rs),
[frame planning](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs),
[direct calls](../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs)
and [Runtime admission](../crates/kagari-runtime/src/vm/jit.rs) together.
A successful token check cannot collect or reenter. Distinguish a possible
cancellation exit from normal-path publication needs. Restore private
bindings and stack credit only when the required polls and recovery survive.
Compare the existing helper against an atomic flag load with a stable
[token lifetime](../crates/kagari-base/src/cancellation.rs) per invocation.
Do not cache an uninitialized token as permanently clear.

Check recursion without loops, inlining, self-tail replacement, taken
backedges, Host reentry and retained code. Preserve the original fault PC,
published roots, committed writes, sticky cancellation, cleanup and actor
reuse. Verify default-off machine code and matching AOT policy independently.

## W5. Materialize escaping keys once

In [CD](../benchmarks/suites/awfy/macro/cd.kgr), a rejected voxel needs only
coordinates. A successful insertion into `seen` can retain the key before
`put_into_map` uses it again. The object escapes on one path. Preserve one
identity on that path. Requiring no escape on any path misses this case.

### W5. Guarded direct arguments, 2026-12-17

On `1d0dc8d6d`, CD expands the twelve coordinate factories in
`recurse`. Eight results flow straight into recursive calls. Their SSA
definitions are distinct even though the allocator reuses home 6.
The [whole-expansion proof](native-execution-architecture-design.md#na05-scalar-replacement-after-expansion)
correctly declines a real escaping use. The first operation in the child
is a total predicate. Its outcome is available before any consumer work
requires an identity. Enlarging the region cannot inline the recursion.

Graal 24.1.2 [tracks virtual state in the graph](https://github.com/oracle/graal/blob/graal-24.1.2/compiler/src/jdk.graal.compiler/src/jdk/graal/compiler/virtual/phases/ea/PartialEscapeClosure.java#L511-L535)
and [commits before a fixed use](https://github.com/oracle/graal/blob/graal-24.1.2/compiler/src/jdk.graal.compiler/src/jdk/graal/compiler/virtual/phases/ea/PartialEscapeBlockState.java#L185-L226).
Kagari has no deoptimization snapshots. P0-4 replaced the earlier
adjacent-pair proof, specialized predicate ABI and Cranelift placement
paths with [partial inlining](../crates/kagari-codegen/src/compact/graph/inline/prefix.rs)
and [allocation sinking](../crates/kagari-codegen/src/compact/graph/escape/sink.rs).
A verified producer can expose a private object through SSA copies.
A total prefix of the consumer can read the virtual fields and select
a returning path. The graph checks that the residual call dominates
all escaping uses. An allocation can move only across instructions
that cannot write, throw, collect, call an unknown target or repeat it.

On rejection the evaluated inputs suffice. Run the bypass polls before
committing the result. The other arm keeps the original producer and
consumer with standard admission and exact failure coordinates. A
reservation miss needs only the original allocation path. No completed
effect can replay. The [contract](spec/jit.md) preserves the physical
fallback, ordinary call selection and cancellation. The same mechanism
handles multiple positions without extending a
target signature. A shared object, an unproved layout or a possibly
observable predicate keeps the ordinary call. P0-4 evidence is in the
[active plan](native-execution-architecture-design.md#na05-p0-mid-end-ssa-and-specialization-consolidation).
The following measurements describe the earlier implementation.

**Evidence.** Apple M1 Max, arm64 macOS 26.6.2, Rust 1.100.0,
Cranelift 0.137.1. Release `kagari-bench` with `jit-call-controls`,
Cargo defaults, checked arithmetic, single serial worker, same stripped
KBC, warmed file cache and default GC unless noted. Four fresh pairs
AB BA BA AB against `1d0dc8d6d`. Process medians of 11 warmed
[jit-calls](../benchmarks/README.md) samples in µs or seven full AWFY
samples in ms (`awfy jit full 3 7 10 false CASE 0 FILE`). Off disables
summaries and regions. No compilation or counters inside timing.

| Path | Before | After | Paired median and range |
| --- | --- | --- | --- |
| keys -50003 | 454.38/454.49/454.29/454.03 | 116.55/116.58/116.48/116.67 | .257 (.256–.257) |
| keys 50003 | 503.20/504.81/503.44/503.64 | 236.48/235.80/235.74/236.14 | .469 (.467–.470) |
| Same, 4096 B heap | 517.57/519.13/518.11/534.13 | 245.37/245.37/252.84/245.54 | .473 (.460–.488) |
| Same, off, default heap | 507.06/510.50/509.13/509.30 | 506.94/507.84/510.40/507.44 | .998 (.995–1.003) |
| CD 250 | 66.62/66.40/66.55/66.58 | 57.84/57.92/59.69/57.77 | .870 (.868–.897) |
| Richards 100 | 49.18/48.88/48.95/49.17 | 48.90/49.07/48.91/49.20 | 1.000 (.995–1.004) |

Separate `jit-dump` workers with `KAGARI_JIT_METRICS=1` saw 50,006→3
objects on rejection, zero reservations and 50,003 physical predicate
calls. [Raw CLIF](../benchmarks/examples/raw_cranelift/keys.rs)
`speed --keys --latch` won the bidirectional three-level, two-loop
screen. It retains the checked negation, two f64 shifts, real predicate,
short circuit and failure status. It stops on acceptance, with a host
origin and no initial allocation. Four more pairs took
103.70/100.92/100.93/100.81 vs 116.57/116.75/116.56/116.64 µs,
1.156 (1.124–1.157). AArch64 still reloads the capacity test, mask and
two biases from the stack around BL. On mixed input the formerly expanded
predicate becomes a call. Private calls rise 50,003→62,503 but objects
fall 62,506→25,003 (three initial, 12,500 keys and 12,500 receipts).
Reservations fall 50,701→13,051 and factory replays 409→177. Off retains
150,009 private calls, 62,506 objects and no Runtime call bridge.

CD's eight pairs remove 771,008 objects and 24,672,256 charged bytes.
Reservations fall 1,929,703→1,157,247, misses 11,188→9,156, private
entries 5,373,059→4,602,695 and outer entries 5,311→3,784. Collections
fall 664→524, traced objects 865,972→682,789 and edge slots
4,545,550→3,559,636. Peak retained rises 386,064→402,448 B despite
the final 295,952→283,664 B. Collection timing changes live sets.
Diagnostic code totals 180,176→180,916 B including the recursive body
11,028→11,760 B. CD planning took 213→221 µs and JIT 102.40→103.44 ms
with `KAGARI_JIT_PLAN_TIMES=1`, process peak RSS 54.18→54.81 MiB.
Positive keys used 4,220→4,364 native bytes (3,584 both off), KBC
verification .394→.392 ms, link including JIT 3.236→3.325 ms, JIT
3.050→3.149 ms and RSS 45.48→45.43 MiB. Source compilation is unchanged.

The [SDK tests](../crates/kagari/tests/compact_jit/fields.rs) verify
identity and alias writes under GC, callback mutation exactly once,
failure after the first publication at the array PC, ordinary observation
and denied admission at the consumer PC. A static initializer trapped
before the intended shallow call in the first probe. The independent
two-position fixture now checks that boundary directly. Passed locally
with JIT, counted and cancellation samples, seven Cranelift origin and
bank controls, 118 stripped work routes, fixture format, structure,
Rust format, workspace and diagnostic Clippy and diff checks. Broader
matrices remain CI work. Keep this single materialization rule for the
proved interval. W5 does not cover the four nonadjacent diagonal
intermediates or general loop-carried virtual state. Revisit only with
evidence for a broader proof.

## W6. Evaluate young collections in NA07

Remeasure after W3 and W5. Historical Havlak traced 4.56M objects and
scanned 15.26M slots. Measure survival and repeated old-graph scans under
[sustained server load](native-execution-architecture-design.md#sustained-server-run)
before prototyping a nonmoving young collection. A study can conclude
that the current collector should stay.

First inventory every path that can create an old-to-young edge. Cover VM,
JIT and AOT field and array stores, [bulk copies and shifts](../crates/kagari-runtime/src/heap/arrays.rs),
Buffer moves, initialization in reused slots, promotion, Native-owned edges
and root publication. [Large objects](../crates/kagari-runtime/src/heap/storage.rs)
have individual allocations. Only page-owned objects support page masking.
Handle large reference arrays separately and exclude immortal storage.
Specify when dirty metadata survives a young collection and when reuse,
rollback or full sweeping clears it.

Compare reachability with full tracing across forced collections, including
survivors referenced solely from an old large array after bulk copy. Check
weak references, finalization and failed marking. Weigh barrier cost on
Richards, List and DeltaBlue against Havlak scans, pause tails and memory.
Defer compressed references and collector replacement pending measured need.
