# Native runtime workloads on Windows

**Scope on 2026-12-16.** This work starts from `e804b5469` on
`codex/na05-runtime-workloads`. The [native plan](native-execution-architecture-design.md)
owns shared phases, semantics and acceptance. Record Windows progress here.
The following split keeps two machines from changing the same optimizer.

| Owner | Work and handoff |
| --- | --- |
| Main branch (other machine) | Continue [NA05-A through E](native-execution-architecture-design.md#na05-shared-optimization-and-interpreter-acceptance) and NA06 in their existing order. This includes tiered publication, Host eligibility, enum execution, MIR reachability, loop proofs, closure selection, shared effects, guarded VM inlining, diagnostics and LLVM integration. |
| Windows, independent | Start with W1, then W2 and W3. Own feature isolation, workload baselines, integer range source lowering within the agreed semantics, and heap reuse experiments. Keep probes under ignored `target/`. Do not change official workloads. |
| Windows, coordinated | Collect W4 and W5 controls now. Integrate only after the relevant NA05-C facts land and ownership of the affected files is agreed. W6 is a later NA07 study. None of these blocks ongoing NA06 delivery. |

Before each checkpoint fetch main, compare changes since the common base and
record the tested revision and input hashes. If the other machine has changed
a shared owner, reuse its implementation and rerun the affected control.
Record the reproducer and required fact here for the owner of shared
MIR passes, Compact projection, call planning, Exec ABI, backend lowering or
publication. Avoid a second implementation. Recheck the combined product
under [NA05-E](native-execution-architecture-design.md#na05-e-workload-and-regression-acceptance).
Neither branch can close a shared phase in isolation.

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

## W2. Remove integer iteration overhead at the source

Keep the six existing Native range representations and [Script cursors](../library/core/core/ops.kgr).
Revisit moving ranges to KGR with the separate
[value struct decision](implementation-roadmap.md#deferred-value-structs)
after NA09. Ordinary structs retain identity even with all fields declared
`val`. The [repeat rule](spec/value-semantics.md#repeat-arrays-and-bulk-replacement)
now permits shared objects. Eligibility for repetition cannot prove value
semantics. Leave explicit `.iter()`, `.next()`, custom iterators and
collection traversal on their normal routes.

**Decision, 2026-12-16.** Use the shared [fixed infrastructure proof](native-execution-architecture-design.md#fixed-infrastructure-across-updates).
The [iteration protocol](spec/builtins.md#iteration-protocols) still defines
behavior. A counted loop is an optimization of the official implementation.
It introduces no special reload rule for `for`.

[ResolvedIteration](../crates/kagari-sema/src/typeck/table.rs) identifies
interfaces only. Before [source lowering](../crates/kagari-compiler/src/source/lower/stmt.rs)
removes calls, prove the canonical integer range, exact Core iteration
chain and the semantics of its comparison and successor. Preserve the
proof through stripped artifact admission. A fixed but unknown library
implementation cannot justify a unit step. If proof is available only at
link time, keep the protocol calls in KBC and coordinate specialization
with NA05-C. Continue W3 independently while admission work is pending.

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

After C, build on [NA05 scalar replacement](native-execution-architecture-design.md#na05-scalar-replacement-after-expansion)
and extend the [existing analysis](../crates/kagari-codegen/src/compact/objects.rs)
only if matched evidence supports it. Evaluate small private scalar arguments
across surviving direct calls, then a single materialization point dominating
all escaping uses after pure guards. Prove freshness, stability through
aliases, selected targets and all uses. A callee that performs no writes
can still observe another alias's mutation. Retain the original object on
unproven paths, including observable changes to allocation failure order,
stack admission, roots, Host exposure or reload selection. Test an identity
comparison, a writing callback and failure after committed effects.

Share proofs between JIT and LLVM. Leave expansion budgets and physical
calling conventions to each backend. Compare surviving calls, allocations,
reserve traffic, code size and execution time separately. Avoid general
loop-carried virtual object reconstruction unless new evidence requires it.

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
