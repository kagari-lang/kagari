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
| W6 | **Active first.** Implement [G0–G6](#w6-generational-and-incremental-gc) before resuming W3, W5 and independent call or value optimizations. |

Keep probes under ignored `target/` and official workloads unchanged.
Run [NA05-E](native-execution-architecture-design.md#na05-e-workload-and-regression-acceptance)
at each affected checkpoint. Apply [NA06](native-execution-architecture-design.md#na06-llvm-integration)
to affected LLVM consumers within existing coverage.

## JIT performance priorities

The intermediate target for each case is a warmed JIT / HotSpot time
ratio below 2.0 on unchanged full AWFY. Report the median of paired ratios
here. The [final scorecard](native-execution-architecture-design.md#scorecard)
uses ratios of median process medians and keeps its group requirements.
Both engines ran with ordinary GC on Windows. The last column comes from
a separate Kagari collector timer over seven invocations per actor, four
fresh processes, CPU 6. Keep that diagnostic separate from paired ratios.

| Workload | JIT ms | HotSpot ms | Paired ratio | Kagari collection share |
| --- | ---: | ---: | ---: | ---: |
| Havlak | 178.654 | 25.620 | 6.973× | 25.1% |
| JSON | 164.506 | 44.194 | 3.723× | 3.9% |
| Storage | 115.302 | 32.465 | 3.552× | 28.3% |
| DeltaBlue | 36.578 | 10.349 | 3.547× | 13.4% |
| CD | 67.329 | 22.334 | 3.015× | 14.1% |

Before attributing the gap to one operation, divide the required time
saving by the number of eligible events. Using the displayed medians,
JSON needs about 76.1 ms to reach twice Java's time. Short slices alone
would need to save 29.2 ns on each of 2,607,300 hits. Havlak would need
77.6 ns per same-image binding hit and Storage 12.3 ns per dynamic repeat
if each change had to close its gap alone. These are break-even estimates
with all other work held fixed. Measure the actual change independently.

Apply the [execution cost model](native-execution-architecture-design.md#jit-execution-cost-model)
within [NA05](native-execution-architecture-design.md#na05-execution-order).
JB and JI label evidence in two reviews. This table owns their disposition.
P0 here means investigate the surviving cost first. Keep the roadmap
dependencies for production changes, including VL work and NA07.

| Decision | Owner and smallest change | Evidence required to proceed |
| --- | --- | --- |
| P0 · JB2, scalar selection | [General Native calls](native-execution-architecture-design.md#general-native-calls). Generalize NI07 on the same binding path. First compare an ordinary scalar callback with an existing direct call. | Require reusable lowering, a measured gain on a new operation and no unexplained regression on the old path. No bulk migration by declaration count. |
| P0 · JB2, managed selection | [Installed operations](jit-boundary-and-publication-tables-design.md#jb2-preserve-installed-native-operations). Remove repeated lookup on measured families before testing reduced operands and inline short slices separately. | Keep the callback ABI fixed for the lookup control where possible. Report combined effects explicitly. This work proceeds independently of scalar coverage. |
| P0 · Keep JB1 and merge allocation work with JI3 | [Shared closure binding](jit-boundary-and-publication-tables-design.md#jb1-reuse-an-existing-shared-closure-binding). Test the actor binding before taking a new lease. Share the heap reservation path for eligible small objects. | First remove redundant resolutions on proven hits. Only inline if the remaining helper cost is material. Count weak registration and refill separately. |
| P0 · Keep JI1 and merge framed JI3 work | [Physical calls](jit-inlining-escape-and-call-abi-design.md#ji1-keep-closure-dispatch-independent-of-expansion-budget). Keep a usable call when expansion is declined. Separate dispatch misses from frame preparation. | Eliminate the budget-induced fallback without changing legitimate misses. Inspect the surviving ABI with expansion disabled. |
| P0 · Split JI3 measurement across those two owners | [Storage](jit-inlining-escape-and-call-abi-design.md#ji3-separate-array-construction-from-recursive-call-costs). Measure a dynamic repeat without recursion and recursion without allocation, then both together. | Attribute changes in allocation, root traffic and elapsed time independently. Retain stack, Host, heap and overflow admission. |
| Step 24 · NI08 with VL3 and JI2 | [One value across Native and Script](value-layout-design.md#one-value-across-native-and-script). Keep JB2 selection independent of the result carrier. | [Compare surviving packaging, calls and allocation separately](#ni08-value-flow-and-deletion-gates). Keep Steps 25–26 for stored results and GC. |
| P1 · Merge JI2 and JI4 diagnosis with W5 and NI03 | [Final consumer](jit-inlining-escape-and-call-abi-design.md#ji2-follow-temporary-objects-through-the-final-graph) and [residual calls](jit-inlining-escape-and-call-abi-design.md#ji4-determine-which-nested-calls-need-recoverable-state). Preserve legal partial expansion. | A committed reduction in physical work after retry. Classify remaining failures before expanding recovery scope. |
| Drop from implementation | Blanket JB3 migration, arbitrary budget increases, blind extra escape passes, blanket guard removal, a separate framed dispatch system and benchmark-sized allocation policies. | Reopen only a specific measured problem at its existing owner. General virtual frames require a separate recovery decision. |

Exercise a positive case, a counterexample and an unrelated workload.
Inspect the final machine code. Select controls by risk under NA05-E.
For a call change vary substitution, cold branches and publication.
For an ownership change cover bounded heaps, collection and saved
closures through a real dependency edit. Sample VM, stripped input and
affected LLVM consumers. Compare all 14 cases at integration. Record cold
preparation, code size, patch cost and regressions. Recount surviving work
after each accepted change. Drop extra machinery without an isolated gain.

### JB2 implementation and deletion gates

1. **Establish the controls first.** Extend the [NI01 driver](../benchmarks/examples/intrinsics/measure.rs#L150)
   with `asin` alongside `sin`, directly and through a script wrapper.
   Hold KBC, values, provider, call count and cancellation mode fixed
   within each pair. For asin use the [existing permutation](../benchmarks/examples/intrinsics/scalar.kgr#L439)
   with `x = (z - 256) / 256.0` in floating arithmetic. The sin scale would
   put 503 of 512 inputs outside the asin domain. Check a finite checksum,
   test domain errors separately and inspect the resulting code. Compare
   each function with itself across builds.
   The [historical sin result](native-execution-architecture-design.md#ni07-scalar-math)
   sizes the opportunity only. Retain `powi` as a real generic control
   while testing, including its special parity semantics.
2. **Replace the math exception in one change.** Use one sealed definition
   per function and one signature-driven lowering. Migrate sin, cos and
   tan at both widths and add asin. A binary `atan2` demonstrates that
   the call emitter does not assume one operand. A Core utility such as
   `is_finite` checks a distinct result type and the offline filter.
   Add further signatures only with a real consumer. Before migrating
   `powi`, `powf`, `log` or `lerp`, preserve the [policy bodies](../crates/kagari-stdlib/src/math.rs#L10)
   exactly once under the closed definition and replace the generic
   benchmark control. Leave them in Std until a measured need justifies
   that move. Keep the result independent of the first input. Do not
   require all Native results to be scalars. NI08 owns aggregate consumers.
3. **Measure the managed path separately.** Apply the [JB2 experiments](jit-boundary-and-publication-tables-design.md#jb2-preserve-installed-native-operations)
   to JSON slice and comparison. Count residual slots and staging on
   hits and misses. Repeat on Havlak for Buffer operations before
   specializing another family. Do not delay these measurements to
   migrate the rest of the scalar library.

| Disposition | Scope |
| --- | --- |
| Delete with the last scalar consumer | [UnaryMath and hand-written wrappers](../crates/kagari-exec/src/numeric_exec/method.rs#L104), `CompactBinding::unary_math`, `NumericMethod::Math`, its width-specific signature, [VM arms](../crates/kagari-runtime/src/vm/native/numeric.rs#L12) and [backend case](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/numeric.rs#L37). Drop the erased callback allocation for each migrated registration. |
| Merge into existing owners | Use the same exact adapter, prepared call, scalar transfer, intrinsic destination, effect and poll machinery. One provider binding supplies source and stripped deployments. For managed helpers share Runtime algorithms and recover through the original site. |
| Keep | Ordinary `IntoOperation` and `Bound` for arbitrary Rust code, typed results and captures. Keep valid intrinsics, host and heap checks, scalar result admission, activation and stack checks, cancellation, panic capture and checked replay. Keep the slot callback while it has real users. |
| Avoid | Public purity flags, matching on names or addresses, a second operation registry, new persistent metadata, one backend case per function, and a universal helper with optional banks and an effect switch. |

**Acceptance.** Strengthen the [existing math scenario](../crates/kagari/tests/compact_composition/entry_values.rs#L40).
Verify source and stripped results independently of the generated adapters,
including signed zero, infinities, NaN policy, argument order and both widths.
Require exact bits where specified. For extended math use independent
reference points with [justified width-specific tolerances](spec/value-semantics.md#precision-and-implementation-references)
outside timing. A same-machine bit comparison is only diagnostic there.
At first use of a new carrier cover its true boundaries, malformed VM words,
extension and exact high bits. Test a mismatched import, an ordinary
same-signature provider with observable state or a panic, general and
optimized entries, retained code and a real patch. Check cleanup and
cancellation before call and before observable return where applicable.
Test Core-only builds without Std, optional Std, VM, installed JIT and
offline consumers. Confirm the offline product runs in another process.
Check the supported target ABI on Windows x64, SysV x64 and Arm64 in CI.

Use 65,536 dynamic calls per NI01 batch. On eligible direct sites require
zero generic provider bridges, zero slot lookups in generated code and no
bank staging for the scalar call itself. Count actual C calls separately.
Require unchanged ordinary fallback counts on negative controls and
no accidental loss of the JIT entry. Use the [paired protocol](#jit-measurement-protocol)
for uninstrumented timings. Report ns per iteration, variation, caller
spills, generated bytes, stripped binary size, build and first-entry cost.
Use [CD](../benchmarks/suites/awfy/macro/cd.kgr#L642) to check existing
sin and cos calls, plus a workload with no affected calls. If the common
route loses to the previous typed call, inspect ABI conversion, spills and code layout
before adding exceptions. Reject unprofitable machinery and keep the
existing path. A microbenchmark win alone cannot close the AWFY gap.

### NI08 value flow and deletion gates

Use the [unified design](value-layout-design.md#one-value-across-native-and-script)
under [Steps 24–26](implementation-roadmap.md#value-layout-and-allocation).
These are checkpoints in the existing order. The scalar JB2 work needs
no aggregate ABI implementation to proceed.

1. **Establish the actual costs.** Refresh [checked_lib, checked_fn and
   checked_expr](../benchmarks/examples/intrinsics/scalar.kgr#L591)
   and add matched wide Option and overflowing pair controls. The
   [historical 79.69 vs 0.83 ns](native-execution-architecture-design.md#matched-vm-jit-and-reloadable-aot-probes)
   compares whole iterations with different work. It cannot price an
   allocation or predict a speedup. Separate binding and arithmetic,
   encoding and projection, wrapper allocation and surviving calls.
2. **Prove complete returns.** Reuse the [interface tuple scenario](../crates/kagari-runtime/src/vm/tests/interfaces/native.rs#L667)
   as a boundary control. Force banked general replay with scalar inputs
   and a logical reference result. Check the complete group with adjacent
   canaries even for a flag-only consumer. Cover both ordinal orders,
   Some(0), None, full-width high bits and an incompatible or managed
   recipient. Keep scalar snapshots as a separate scalar-return control.
   Check the old destination on failure and the new one on success under
   forced collection, cancellation, traps, retained calls and failed
   adoption. Exercise VM, source-free JIT, real non-inlined calls and
   affected offline consumers.
   An optional grouped home may never be required for valid execution.
3. **Remove packaging in the shared graph.** Start with checked and
   overflowing integer addition. Consume the same computation as a tag,
   a payload and both fields. Include an unknown join, a loop-carried
   result and conditional storage. Include a direct match with no Script
   call, inlining disabled and with or without an unrelated constructor.
   All must exercise component forwarding. Preserve eager fallback effects,
   short-circuit callbacks, failure conversion and PC. Test signed and
   unsigned boundaries, both program policies and invalid division before
   widening coverage. Compare the general provider, installed operation
   with a real call and final optimized consumer on identical input.
4. **Separate identity and storage.** Run the [CD retry](jit-inlining-escape-and-call-abi-design.md#ji2-follow-temporary-objects-through-the-final-graph),
   iterator, real-call and [value struct controls](value-layout-design.md#compact-layout-and-replacement-acceptance).
   Exercise a rooted alternative with forced GC and another alias,
   nested None versus vacancy, a shared object retained twice, a
   bounded actor and a committed edit followed by failure. Feed only
   surviving storage and allocation into VL4 and NA07.

| Decision | Gate |
| --- | --- |
| Remove | Retire the checked and overflowing `Bound` branch of [integer registration](../crates/kagari-runtime/src/native/bundled/numeric.rs#L29) only after all its methods work on general and optimized paths. Remove `NativeCtx::scalar_pair` with its last Rust caller. Remove only redundant wrapper construction, re-decoding, copies and root traffic on proved paths. |
| Merge | Share the sealed contract, existing group assignment and reply commit, codegen arithmetic, final-use analysis and physical handoff. Use existing scalar-result and Option codecs for actual managed recipients. Keep Buffer element transfers distinct from ordinary result placement. |
| Keep | `NativeOutput` conversions still serve ordinary providers. Keep independent VM and backend oracles, public entry validation, group completeness, Host ownership, precise roots, polls, allocation admission and fallback. |
| Defer | No widening of every slot, new object model, register-return ABI, general recovery map, extra graph pass or growth in per-site metadata without evidence. Implement the optional Rust group output only after isolating a costly surviving call with no equivalent instruction lowering. |

For a fully consumed installed addition require no provider bridge, no
wrapper allocation and no redundant pack/unpack in final code. For a
real component call require a surviving call and no heap object solely
for transport. Check the complete original result on escaping paths.
Use the [paired protocol](#jit-measurement-protocol) with the NI01 batch
size. Record final calls, materializations, allocations, bytes, stores,
spills, elapsed time, compilation, peak memory, generated size and patch
cost. Recount after expansion retry. Keep negative and unrelated controls.
Reject a local win with unresolved cross-path regressions.

### Java controls and attribution

The numbers below explain why the work is split. In two fresh processes
per option, use the same full input, JVM and stack as the baseline,
30 warmups and seven single samples. Reverse option order for the second
round. Read [thread allocation](https://docs.oracle.com/en/java/javase/17/docs/api/jdk.management/com/sun/management/ThreadMXBean.html)
outside the timed batch. Compare the default with `-XX:-DoEscapeAnalysis`,
`-XX:-UseCompressedOops` and, in a separate rotation, one or more
`-XX:CompileCommand=dontinline,Class::method` directives. Run
`-XX:+UnlockDiagnosticVMOptions -XX:+LogCompilation` separately to identify
C2 inlining and static elimination decisions.

| Full case | Kagari heap charge MB | Java allocated MB | Targeted Java inlining disabled | Paired time increase |
| --- | ---: | ---: | --- | ---: |
| Havlak | 262.9 | 154.2–160.9 | `som.Vector` and `som.Set` `forEach` | 9.4–20.3% |
| JSON | 40.9 | 151.3 | `JsonPureStringParser` `read`, `readChar`, `readDigit` | 1.2–4.3% |
| Storage | 346.4 | 213.7 | `Storage.buildTreeDepth` | 30.7–34.0% |
| DeltaBlue | 25.3 | 12.6 | `som.Vector.forEach` | 16.2–32.0% |
| CD | 116.0 | 78.5 | Both vector classes' `plus` and `minus` | 6.5–8.2% |

Decimal MB. Kagari charges physical script heap strides, excluding Rust
metadata. Java estimates bytes allocated on the invoking thread. Neither
is retained memory. Default MB are from the first rotation. The time ranges
are relative to the paired controls in the inlining rotation. Options can
change several compiler decisions. C2 elimination records in `findSet`
and `recurse` describe static sites. Port differences also
matter. Java registers scale constraints directly and leaves an empty
Vector's storage null. Kagari uses a callback and constructs an empty Buffer.

Turning off Java escape analysis left JSON at 151.3 MB and Havlak at
29.1–31.2 ms. Disabling compressed references raised Storage to 319.2 MB
at 33.3–34.1 ms. Blocking recursive inlining reduced Storage allocation
to 207.1 MB yet increased elapsed time. Neither allocation volume nor
one compiler feature predicts the gap. Measure Kagari's actual paths.

### JIT measurement protocol

The two reviews use full AWFY on Windows 11 x64, Core i9-12900K, Rust
1.100.1 MSVC, Cranelift 0.139.1, default Cargo parallelism, eager JIT,
checked integers and ordinary GC. The working tree included the array and
pending-frame changes over `eb632e59c`. The count audit used `7b13bf7ef`
with the same Runtime edits. Use warm files, fresh serial workers, identical
cached KBC for backend comparisons and the suite oracle. Other system load
was uncontrolled. Exclude compilation and setup from execution timings.

- For diagnostic counts build `cargo build --profile profiling --locked -p kagari-bench --features jit-dump`.
  Set `KAGARI_JIT_METRICS=1` and run `kagari-bench --overflow-checks=on awfy jit full 3 1 0 true CASE 0 FILE`.
  Read the last invocation after three warmups. Temporary counters split
  `native_leaf` by invoker and successful shared length, `reserve_closure`
  by selection and slot success, and `repeat_ref` at entry. Stock metrics
  provide totals. Sample execution separately for ten seconds after warmup.
- For source controls compile both variants with the same checked CLI
  settings. Use Release workers pinned to logical CPU 6, four alternating
  pairs, three warmups and five samples. Use four warmups and seven samples
  for the flat-table controls on original KBC. Report the median paired
  change of process medians. These experiments overlap and cannot be added.
- For scores use uninstrumented Release and Zulu OpenJDK 17.0.7+7 with
  `-Xss16m`. Run `uv run python scripts/bench.py run awfy --full --engines jit,java-jit --overflow-checks on --runs 2 --warmups 30 --samples 11`.
  Report paired elapsed-time ratios, spread and any regressions separately
  from counters, code size, preparation and memory. Repeat unstable results
  with independent builds and alternating order.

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
After NA09, revisit moving ranges to KGR using the
[VL5 results](value-layout-design.md#vl5-explicit-value-structs).
Ordinary structs retain identity even with all fields declared `val`. The [repeat rule](spec/value-semantics.md#repeat-arrays-and-bulk-replacement)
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
Trace [operation effects](../crates/kagari-codegen/src/compact/guards.rs),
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

### Step 28. JIT performance stability

**Integration measured.** Apply [NA05 stability](native-execution-architecture-design.md#na05-optimization-stability)
to calls that survive optimization. A cold branch can require a frame.
That requirement alone does not justify a Runtime transfer on every call.
A missed expansion leaves a callable body. Only an operation that actually
needs a service should enter it when its state can be published safely.
This extends [CV04](continuous-verification-design.md#metamorphic-jit-checks-cv04)
and includes [P0](#p0-check-literal-ownership-at-the-load).

Use the final residual call as the common decision point. Each existing
owner answers one question. Avoid a second plan or classification table
in the implementation.

| Owner | Decision | On a miss |
| --- | --- | --- |
| Final SSA and its guards | Which facts still hold here? | Drop only the unproved fact. |
| Expander | Can this region safely replace the call within budget? | Schedule the original call with evaluated arguments. |
| Physical schedule | Does the selected target have a bounded private route? | Preserve a checked call at this site. |
| Runtime and generated guards | Is this invocation authorized and does it fit now? | Use the original bridge before starting the child. |
| Executing operation | Does this path actually need Runtime? | Publish at the original PC and finish once. |

A cold operation can still change liveness, code size and required stack
bounds. Demand stability of independent work under equal preconditions.
Identical machine code or timing across edits is not a contract.

#### Surviving-call experiment

The existing [matrix](../fuzz/src/jit_cliff.rs) checks cold code in the
kernel and helper guards that can fold. A dynamic guard inside a surviving
callee exposes a different boundary. The
[fixture](../fuzz/tests/fixtures/jit_cliff/cold_call.kgr) calls
`step(i, k, cold, "bounds")` in a loop. Vary only the final panic operand
between `msg` and `"bounds"`. Independently omit the skipped loop inside
`step` by using `x` directly. Both variants pass the same text argument.

Counts use N = 256 in the diagnostic worker. Times are warm µs per
invocation at N = 2,048. Runtime entries include the outer invocation.

| Error operand and callee | First Runtime | Warm Runtime / private / helper | Release | Diagnostic | Diagnostic without expansion |
| --- | ---: | ---: | ---: | ---: | ---: |
| Argument, straight line | 257 | 1 / 0 / 0 | 2.79 | 3.88 | 6.03 |
| Literal, straight line | 257 | 1 / 0 / 0 | 2.99 | 4.17 | 627.45 |
| Argument, skipped loop | 257 | 1 / 256 / 0 | 4.90 | 7.47 | 7.48 |
| Literal, skipped loop | 257 | 257 / 0 / 256 | 403.55 | 630.10 | 631.45 |

Changing only the error operand made the skipped-loop case 82.36×
slower in the ordinary release worker (median paired ratio). Even with
identical parameters the callee needs its own table for one variant.
Changing only expansion eligibility can expose the same issue without
the loop. A local constant in a skipped branch must impose no recurring
call bridge on an otherwise eligible edge.

At `9e89ab638`, Windows x64 i9-12900K (24 logical), rustc 1.100.1 MSVC,
Cranelift 0.137.5, workspace release, default jobs, warm dependencies,
ambient load uncontrolled. Build the [verification driver](../fuzz/examples/verify.rs)
with `cargo build --locked --release -p kagari-syntax-fuzz --no-default-features --features verification --example verify`.
Run `verify cliff 3 1 13` (162 pairs, 2,202 JIT invocations) and
`verify cliff-scan --save target/head.json` (54 widths). Both passed.
The additional isolated probe uses the same compiler and Runtime with
`-p kagari-codegen-cranelift` and `kagari-codegen-cranelift/jit-call-controls`
added. Checked arithmetic, eager JIT, cancellation and diagnostics compiled
in, GC stress inactive, stack 512 KiB and heap 8 MiB.

For counts, use `measure_invocation` with backend observation on calls
one through three, repeat on two fresh actors for each N of 16, 64, 256.
The table shows N = 256, k = 3 and cold false. Every row had zero VM
entries and allocations on that path. Check the sum independently and
compare the taken panic message with the VM at N = 2. For timing turn
observation off, reuse each actor and binding, N = 2,048. Warm once,
reverse case order each batch, discard the first of 16 batches of 24
calls and take the median of three process medians per mode. Toggle
`KAGARI_JIT_NO_INLINE=1` between processes. Skipped-loop process medians
spanned 7.46–7.49 and 621.87–631.24 µs with expansion enabled.
This switch removes both full and partial expansion. It cannot isolate
the value of prefix expansion. With 31 additional source shapes including
wrapper calls, writes and cold allocation, a zero growth budget reproduced
the disabled-expansion work logs exactly on those inputs.

For ordinary timing link against `cargo build --locked --release -p kagari --lib --no-default-features --features source,jit`.
Use the same Core source session, checked preparation, eager
`with_jit(core_engine(...))`, required JIT entry and typed call, without
cancellation, diagnostic counting or stress features. Same batch protocol,
five processes alternating the initial order. Skipped-loop medians ranged
4.896–4.913 and 399.71–453.93 µs. Exclude compilation, link and initialization.
Source SHA-256 prefixes in table order (UTF-8, measured CRLF files)
are `321b4cddf2de`, `dc8211c13038`, `bdb16e39f915`, `4c2619d376b3`.
The sketch above is reformatted. Only the cold-code comparison was timed
here. Cross-module and publication controls remain acceptance work.

#### Five decisions from the audit

1. **Effects and frame planning.** The [scheduler](../crates/kagari-codegen/src/compact/physical/call.rs)
   needs only the Runtime distinction. Classify each final operation
   before any arm filtering. A capturing direct call, even to a leaf,
   and a dispatch with zero usable arms both retain a possible miss.
   `StageRoot` and `BindArrayLength` still require a frame without a
   transfer PC. Defer only an ordinary call without captures and with
   a present target. Keep Local and Store distinct for transformations.
2. **Expansion.** In `821cabf11` a ninth candidate exposed a
   [missing guarded closure call](native-execution-architecture-design.md#na05-optimization-stability).
   Before P0 the straight-line case hid the literal miss until expansion
   was disabled. Keep [full and partial expansion](../crates/kagari-codegen/src/compact/graph/inline.rs)
   optional. On failure preserve the last checked graph and let the
   surviving call use its normal schedule. Keep `3f24fc5cb`'s shared
   [prefix demand](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs).
   Depth 4 → 5 measured 0 → N private entries, with one outer entry.
   That is an extra machine call. Raising the inline limit would hide it.
3. **Facts.** In an isolated copy bypass only the
   [constant producer read](../crates/kagari-codegen/src/compact/guards/transfer.rs)
   from `95c488f0b`. Seed 13, array/Buffer nested guard, fails with
   17/65/257 first entries. Restore the read and all 54 pairs pass.
   Reuse definitions within the same SSA revision. Keep joins, path
   refinements, alias invalidation and selected targets conditional.
   [General lowering](../crates/kagari-codegen-cranelift/src/jit/compact.rs)
   may select an original body and a default summary. Reuse a guard only
   for an identical body, binding and proof scope. Never copy current-only
   proofs into a retained entry to save analysis.
4. **Admission.** The paired loop calls require one frame, 2 or 3
   reference slots and 4 scalar slots. [Entry](../crates/kagari-runtime/src/vm/jit.rs)
   supplies 0/1/3 for these three resources. The first bridge renews
   storage with 1/3/12 available, yet [call lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs)
   still uses the original credit. Both variants pay N bridges on first
   use. On the next invocation both fit. Only the literal variant still
   misses the owner check. The deferred-adds scan also changed from 1
   to 17/65/257 first entries and returned to 1 warm. Keep the original
   capacity check before a potentially faulting commit.
5. **Slow paths.** `d64de1fb2` kept formatting and Future construction
   native via local effects. `1d8182a60` narrowed table lifetimes while
   the older `df89f2fe6` entry guard remained. P0 removed that guard. Keep exact body, live roots, original PC, no replay and the
   [execution contract](spec/jit.md). A non-publishable operation or
   unsupported entry keeps its safe route. A poll, allocation, reentry
   or GC obligation cannot be discarded because a path measured cold.

#### Implementation order and gates

* **Expose the decision (implemented for the controlled direct edge).**
  [CV04-D](continuous-verification-design.md#metamorphic-jit-checks-cv04)
  uses the existing scan and invocation counters. Follow
  [LLVM 18.1.8 remarks](https://releases.llvm.org/18.1.8/docs/Remarks.html)
  in reporting the decision at its owner and
  [OpenJDK 21+35 C2](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/opto/bytecodeInfo.cpp#L170-L183)
  in keeping inline refusals separate from execution. Kagari also needs
  the original word, active entry and Actor-specific credit. Revisit the
  relevant implementation and differing invariants at each later step.

  In diagnostic builds [Cranelift](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
  records committed expansion and residual route. [Runtime](../crates/kagari-runtime/src/jit_metrics.rs)
  matches the outer bridge and reconstructs its first failing guard
  from unchanged entry inputs. If the capacity trial changes credit,
  observe it at the actual check or omit that diagnosis. See the
  [diagnostic limits](spec/jit.md). No new machine callbacks, optimizer
  policy, executable fields or release logging.

  On the host and build above, verification now includes Cranelift call
  controls. Run `verify cliff-scan --save target/base.json` then
  `verify cliff-scan --baseline target/base.json --save target/next.json`
  with fresh paths. A child disables expansion. The scan pairs the sole
  `kernel` to `step` edge
  by construction. At body 11, word 9, target 10 in this build, both
  skipped-loop variants first miss on frames at all three sizes. Warm
  argument calls have one Runtime entry and N private entries. The
  literal adds N Runtime entries and N helpers, with zero private entries
  due to the owner guard. Straight-line partial expansion hides this
  difference. Disabling expansion reproduces it without the loop.
  These counts exclude compilation. The release timings above predate
  this instrumentation.

  Two scans agreed on 112 case keys and 2,016 series, including all
  1,872 prior series unchanged. Substituting the warm argument helper
  and Runtime counts and sites for the literal in a temporary baseline
  correctly failed at N = 16. First and warm panics matched the VM
  including location, with distinct texts and both signs of k in the
  focused test. Local graph, capacity, cliff, controls and seed 13–15
  checks covered decline reasons, guard priority, native faults and
  unchanged flat-work assertions. CI owns full suites and platform coverage.

  Red-team review narrowed attribution to unambiguous current calls and
  kept child diagnostics visible. For example, at helper depth 5 to 6
  both outer sites are reserved even though private work changes inside.
  Keep nested attribution open in CV04-D. P0 now checks one warm entry,
  N private entries, zero helpers and zero VM entries for the unexpanded
  pair. The capacity gate below also checks first-use work.
* **Simplify scheduling (implemented).** Removed the image-wide effect
  summaries, propagation queue and second instruction walk. Reuse final
  SSA guards in [Cranelift](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs),
  [LLVM](../crates/kagari-codegen-llvm/src/function.rs) and the
  [guard test](../crates/kagari/tests/compact_jit/fields.rs). General
  Cranelift entries and unsupported heap layouts keep empty guards.
  The scheduler records one reverse edge per pending site of locally
  eligible parents. A leaf discharges one count per edge. If A calls B
  twice, B releases both counts. If B needs Runtime or belongs to a
  cycle, neither count is released and A keeps its frame. The final
  stack check still charges the maximum simultaneous child path.

  [LLVM 18.1.8](https://github.com/llvm/llvm-project/blob/llvmorg-18.1.8/llvm/lib/CodeGen/MachineScheduler.cpp#L639-L672)
  releases predecessors after the last required successor. Its nodes
  are machine instructions. Kagari already had the same ordering for
  calls, with unresolved nodes conservatively framed.
  [Go 1.24.0](https://github.com/golang/go/blob/go1.24.0/src/cmd/link/internal/ld/stackcheck.go#L133-L153)
  treats a recursive unsplit path as unbounded. Kagari can retain
  checked calls and admit them individually. No separate cycle pass.

  **Measurement against `29ed755e4`.** Same Windows host, release
  verification build, default jobs and warmed dependencies as above.
  Temporarily run both schedulers on each final graph in `verify cliff-scan`.
  Time construction and drop only, including the old summary Arc traffic.
  Use five old/new/new/old groups per graph, repeating each leg
  `clamp(384 / max(1, slots), 2, 64)` times. Sum per-graph median costs
  for 124 schedules. Three scans under ambient load gave 418–422 µs
  before and 220–221 µs after (medians 422 and 221 µs, down 47.7%).
  This excludes graph construction, backend setup including Cranelift's
  guard references, emission and execution.

  A temporary thread-local System allocator counter around schedule
  construction measured peak live requested bytes **including output**.
  In a 4,096-body chain with two calls to each next body, peak fell from
  1,707,808 to 1,281,920 bytes (24.9%). Live output fell from 1,146,720
  to 1,081,184 bytes. This excludes the graph and allocator overhead.
  Review merged Cranelift plan initialization with its body walk and
  released pending lists per caller. Holding them all had cost another
  131,008 peak bytes. Cycle, terminal barrier, every-body barrier,
  missing target, capture prefix and empty dispatch controls agreed.

  The scan, `verify cliff 3 1 13` and focused JIT and LLVM cases matched
  on 379 schedules including repeats, 2,059 handoffs and 3,951 selected
  edges. Compare order, frame, guards, installed flags, literal owner,
  physical inputs, PC, target, reservation and debit. Feeding each
  schedule to the same backend gave identical per-entry stack bounds
  and code sizes across 10,164 JIT entries. Machine bytes were not
  compared. The selected sets and LLVM IR matched byte for byte
  for whole stripped `mixed-calls`, `reserved-prefix` and `checked-ranges`
  fixtures. LLVM linking was not exercised. The old scheduler and
  probes were removed after comparison.

  The clean build preserved all 2,016 work series. Local release tests
  covered 19 Compact JIT cases with `jit-entry-counts,aot-build,cancellation`
  including recursive cutoffs, traps, reload, tiered batches and closures,
  three Cranelift ABI and stack cases, and the stripped Cranelift AOT
  cross-module control. Full workspace and platform tests remain in CI.
* **[Literal ownership](#p0-check-literal-ownership-at-the-load) (implemented).**
  Require zero literal-caused call transfers,
  no per-read helper growth in one frame, VM parity on the taken path
  and the lifecycle controls below. A first-call frame miss remains
  separately attributable.
* **Capacity renewal (implemented).** Limit updates to an ordinary
  successful [banked call](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs)
  returning to the same outer physical frame. Runtime must prove frozen
  active authority, original invocation depth, frame identity and absence
  of sticky reentry failure. A published child resets pending depth. A
  rebound entry can have valid-looking zero credit. Neither grants authority.
  Scalar callbacks can have opaque state, so never assume banks there.
  Only consume an update on the successful `call_with_banks` edge.
  Use current outgoing bases and remaining physical capacity, with
  the same checked bounds and 15-bit lanes. Keep the original machine
  debit. Consume a successful result once, using the same SSA credit for
  `FrameFits` and the residual call. Keep the old credit on no result.
  No credit from generic refresh, P0 effects, completion, poll, restart
  or failure. No eager reservation. Require at most one capacity miss
  on an eligible fixed loop edge once room suffices. Exercise a published child
  reading a literal then calling a grandchild, rebound entry, reentry
  failure, moving banks, cancellation, fault order and tight limits.
  See [measured boundaries](#na05--renew-capacity-after-a-banked-loop-call).
* **Integration (verified locally).** See [publication measurements](#na05--integration-across-publication).
  Follow the [consolidated review](architecture-review-consolidated.md#systematic-jit-engineering-guardrails-preventing-performance-cliffs)
  on cold edits, cross-module placement, unrelated reload and target
  replacement. Hold admission resources and binding eligibility fixed
  when claiming route equivalence. Test the required bridge separately.
  Block unexpected work scaling on each side, keep noisy timing off CI.
  Measure release JSON, CD, a scalar loop and a retained application
  tick, cold compilation, code bytes, memory and adoption cost. Require
  application benefit to justify new state or unsafe code. Apply the
  review's 5–10% guideline to complex proposals. Prefer a measured
  deletion with unchanged behavior when it removes duplicate work.

#### Review reconciliation

Adopt distinct failure causes from the
[middle/backend review](architecture-audit/middle-backend-red-team.md).
The inline environment controls are diagnostic feature gates. [A10.4](architecture-audit/a10.md)
correctly separates compile support, selected bindings and live resources.
Keep them with their owners. [A10.3](architecture-audit/a10.md) identifies
a real offline proof gap. Handle it at the existing AOT boundary.
Cranelift already runs a [selective e-graph pass](../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs).
A global optimization switch cannot repair a rejected call. Keep current
and general implementations where assumptions differ. Defer changes to
pending publication, prefix removal, callback caches and indirect tables
until an isolated comparison covers their consumers.

OpenJDK 21+35 separates [inline policy](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/opto/bytecodeInfo.cpp#L170-L183)
from [cold exits](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/opto/parse2.cpp#L232-L263).
Go 1.24 [outlines slow initialization](https://github.com/golang/go/blob/go1.24.0/src/sync/once.go#L63-L76).
Use the existing checked effect and residual call in Kagari. JVM state
reconstruction and source-level outlining by users are unnecessary.

### P0. Check literal ownership at the load

**Step 28, stage 3.** The [JIT contract](spec/jit.md) checks the
executing definition at the load. Keep [call selection](spec/module-activation.md#live-installations-and-call-selection)
and [execution](spec/execution.md) authoritative. No portable instruction,
constant encoding, GC algorithm or new compilation unit is needed.

#### Evidence and scope

At `9e89ab638`, [linking](../crates/kagari-runtime/src/code/constants.rs)
reindexes constants per definition. [Physical planning](../crates/kagari-codegen/src/compact/physical/call.rs)
reduces any literal in a body to an entry requirement.
[Call lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs)
then compares it with the outer invocation's table. A loop calling a
different definition with a cold panic message repeatedly crosses Runtime
even if the panic never executes. Both bodies can be fully native.

| AWFY | JIT ms | Shared-table probe ms | Java ms in paired campaigns | Runtime CallDirect transfers | Executed literal loads |
| --- | ---: | ---: | ---: | ---: | ---: |
| JSON | 1309.702 | 172.194 | 44.541 / 44.561 | 4,380,100 → 0 | 11,380,707 |
| CD | 404.357 | 70.378 | 22.185 / 22.390 | 1,044,871 → 0 | 0 |

Windows x64 i9-12900K, 24 logical CPUs, default Cargo jobs, rustc 1.100.1
MSVC, release, Cranelift 0.137.5, Zulu 17.0.7+7 with `-Xss16m`, background
load uncontrolled. Use `uv run python scripts/bench.py run awfy --full --only json,cd --engines jit,java-jit --overflow-checks on --runs 2 --warmups 30 --samples 11`.
Compare process medians by their median, same checked KBC, eager JIT,
default GC, cancellation off, warm execution only. The isolated control
forced one shared linked table per module without changing the program.
KBC SHA-256 prefixes were `f928f18f855db5d4` and `6fcd7ae62750f48b`
for JSON and CD respectively.
Count helper transfers separately with `jit-dump` and `KAGARI_JIT_METRICS=1`.
The shared-table probe only isolates the cause. See stage 3 below for
the independent per-definition implementation.

In a separate VM count run of the control, aggregate both string-load
widths by body and original PC over one full invocation (JSON parameter
100, CD 250) and join to the KBC constants. JSON read the empty string
1,678,700 times and one ASCII byte 9,701,700 times. Only 307 reads
fell outside this set. CD executed none of its five sites. These are
dynamic bytecode counts. Measure machine paths independently before
attributing a JIT speedup.

#### Lifetime proof

* A definition lease pins its immutable rows and backing while executing.
  The linked string pool interns weakly. A raw slot in an actor may outlive
  the definition, even after a single return or field store.
* [Actor attachment](../crates/kagari-runtime/src/heap/strings.rs) takes
  strong leaf references before exposure, keeps weak table keys against
  address reuse and accounts for growth outside the managed quota. Sweep
  revisits attached live tables because native frames may load again after
  GC. After table retirement only traced leaves need survive. Preserve this
  contract, its fallible reservation and idle adoption pacing.
* The existing [short backing](../crates/kagari-runtime/src/heap/storage.rs)
  lives for the process. Only construction from that storage proves this
  lifetime. Ordinary leased strings also carry `GC_IMMORTAL`. Neither the
  header flag, byte length alone, a row number nor an image generation
  authorizes exposing a pointer.

For comparison, OpenJDK 17+35 resolves a
[string at use](https://github.com/openjdk/jdk/blob/jdk-17%2B35/src/hotspot/share/oops/constantPool.cpp#L1124-L1136)
and visits [compiled references](https://github.com/openjdk/jdk/blob/jdk-17%2B35/src/hotspot/share/code/nmethod.cpp#L1719-L1746)
with the collector. Reuse the separation between resolving a constant
and making a reference safe for collection. Kagari already resolves text
at link and attaches external immutable storage to independent actor heaps.
It needs neither JVM intern semantics nor a compiled-code root scanner.
[CPython 3.13.0](https://github.com/python/cpython/blob/v3.13.0/Objects/unicodeobject.c#L1777-L1793)
reuses static single-character Latin-1 objects. Kagari reuses only the
existing empty and single-byte UTF-8 storage. Even a single non-ASCII
Unicode scalar needs ordinary backing.

#### Decision and migration

1. **Classify once at link.** Non-mounted definitions reuse the existing
   [short storage](../crates/kagari-runtime/src/heap/storage.rs) for empty
   and single ASCII bytes, including NUL and DEL. A short row holds a
   static reference and needs no lease. Preserve the 16-byte row on
   64-bit targets, ordinary slot offset, scalar rows and slice quotas.
2. **Project the prepared row.** [Runtime](../crates/kagari-runtime/src/code/compiled.rs)
   uses the exact prepared instruction, with the original PC and root
   destination. Only a static reference can supply a process address
   to in-memory JIT code. The standalone object emitter rejects this
   input. KBC and offline code keep module rows. No separate index,
   short pointer table or new invocation parameter is required.
   Each ordinary load instead carries its local row, with one owner
   on the body. A literal cannot move into another physical frame.
3. **Delete the callee literal requirement** from physical planning,
   target metadata, private admission and the [compiler contract](../crates/kagari-codegen/src/compact.rs).
   Keep `NativeEffect::Runtime` even for short loads. Frame exposure
   still excludes reserved and unframed paths and prevents inlining or
   prefix substitution from losing the original frame and PC. Use
   the single defining owner for ordinary loads during lowering. Preserve
   current binding, capacity, depth, stack, cancellation and recovery
   requirements. Entry still attaches the outer table once, including
   its cold rows, so matched reads and self recursion stay direct.
4. **Use one local pointer per frame needing ordinary rows.** In
   [Cranelift](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs)
   a short load reads the static reference and writes the root. For
   ordinary loads initialize a frame-local SSA variable to
   `ctx.constants` when `ctx.constant_owner` matches, otherwise null.
   This compares once per frame without another instruction walk. A
   non-null value permits the usual direct row load and root store. Null takes the original effect at that PC. It writes the
   destination itself. Capture the attached base on success for later
   loads in this frame. Skipping the load in a private child requires
   no additional attachment or helper.
   Unsupported layouts use the effect throughout.
5. **Share one Runtime read** between [VM dispatch](../crates/kagari-runtime/src/vm/dispatch.rs)
   and the [native effect](../crates/kagari-runtime/src/vm/jit/effect.rs).
   Publish pending frames oldest first and root live inputs via the
   existing helper protocol.
   Resolve the executing lease, PC and row. For an ordinary row attach
   its table to this actor before returning the slot. A short row needs
   no attachment. Root the result and resume once. Neither read collects.
   A private child's registration can fail at the actual read after
   prior effects. Specify that failure PC and preserve completed writes,
   terminal unwind and cleanup. Never retry a started call.
6. **Return the borrowed base with the successful ordinary effect.**
   Place one transient output at the end of the stable
   `JitBanks` prefix, before optional diagnostic counters. Clear it on renewal and
   populate it only after successful registration, root write and bank
   refresh, from the same executing definition. The literal effect can
   capture the base in a local inside the existing helper and publish
   it on successful return without changing the callback signature.
   Consume it immediately on that success edge. A missing output grants
   no direct access.
   The copied pointer addresses immutable boxed rows pinned by the
   executing definition. It may cross GC, child calls and reentry until
   frame exit. All actor bank and heap projections still expire at a
   stateful transfer. Never reread a previous result from the shared
   banks, carry it to a replacement frame or mutate the outer context.
   Both unsafe contracts require the executing definition to pin the
   rows. Generated code uses field offsets from the shared layout.
   Preserve existing production offsets. Rebuild native objects including those
   with diagnostic offsets. Keep mounted module indexing, LLVM effects and AOT
   admission intact.

#### Red-team constraints

* **Repeated reads.** A calls B once and B reads `"hello"` in a loop
  N times. Today one call bridge makes B the outer owner. Checking only
  the outer owner at every load would turn one transfer into N. The
  frame-local base bounds the new path to one ordinary literal effect
  for that frame on supported JIT layouts. Nested calls cannot overwrite
  the caller's local value. A single shared last-table hint lacks this
  property. The local value is neither a GC root nor a new lease.
* **Publication.** [Pending publication](../crates/kagari-runtime/src/vm/jit/direct.rs)
  reconstructs only current direct and eligible same-image closure
  calls. A literal-free wrapper cannot lend A's table to B. A private B
  may read its own text even when A has a different string at the same
  row. Keep retained and rebound callers, cross-batch edges, helpers and
  AOT within [existing admission](../crates/kagari-runtime/src/vm/jit.rs).
  Retained closures, Futures, admitted frames and queued invocations
  keep their selected leases. Ordinary inner calls select the adopted
  implementation, helpers the defining lease. Use the call bridge where
  required. No new cross-image pending frames. Embedded owner keys are
  valid only for code bound to the exact live definition.
* **Escaped leaves.** Actor A stores B's long string in an array. After
  a patch another actor's retained closure can still pin the old table.
  Sweep may keep all attached leaves until the last strong table owner
  retires. Then collect and check that only the escaped leaf remains.
  Drop the array and collect again to verify reclamation. Shared static
  addresses never bypass actor handle validation or Native traced-field
  write restrictions.

**Rejected shortcuts.** Removing the guard alone permits wrong rows and
dangling actor slots. A module or [JIT batch](../crates/kagari-runtime/src/compact/jit/tier.rs)
is a poor ownership unit. Compilation batches can group unrelated bodies
or separate caller and callee. Attaching the whole group charges each
actor for unused leaves and repeat sweep work. It also couples reclamation
to unrelated retained code. Avoid a second literal pool, a per-actor
image bitmap, a panic recognizer or a new tier policy.

#### Stage 3 validation

Compared with `41bb424d7` on the Windows host above. Same toolchain,
checked KBC and default parallelism. Build `kagari-bench` with
`cargo build --locked --release -p kagari-bench --bin kagari-bench`.
Use separate processes and the same files for both binaries with
`kagari-bench awfy jit full 5 9 0 false <case> 0 <case>.kbc`.
The process probes the first invocation before warmup. Report the median
of each pair of process medians in ABBA order. Ambient load varied, so
keep timing separate from the deterministic work comparison.

| AWFY | Warm ms before → after | Speedup | Warm CallDirect helpers | LoadString helpers |
| --- | ---: | ---: | ---: | ---: |
| JSON (100) | 1,319.30 → 176.73 | 7.46× | 4,380,100 → 0 | 0 → 100 |
| CD (250) | 409.75 → 71.27 | 5.75× | 1,044,871 → 0 | 0 → 0 |

Two final processes with 30 warmups and 11 samples under heavier load
gave 195.58–206.38 ms and 77.62–79.21 ms. With both counts set to zero,
process launch through first verified execution took 1,661 → 332 ms
and 679 → 275 ms. Sieve took 82 → 84 ms. This includes linking,
compilation and execution and cannot isolate compiler latency.

Rebuild separately with `--features jit-dump`, set `KAGARI_JIT_METRICS=1`
and point `KAGARI_JIT_DUMP` at a fresh directory. Both workloads remained
fully native. Private entries rose from 2,394,301 to 6,774,401 for JSON
and from 5,452,196 to 6,497,067 for CD. First invocation capacity misses
(1,116 and 668 call helpers) predate capacity renewal. Summed diagnostic
function extents changed from 259,616 to 262,549 bytes and 319,398 to
319,253 bytes respectively. Eager peak retained heap backing stayed at
278,444 and 422,928 bytes. These figures exclude external literal storage.

Temporary counters at the generated loads and actor attachment/sweep
found 11,380,400 static loads, 200 direct table reads and 100 first reads
through Runtime per warm JSON invocation. The cold probe registered two
tables with nine leaves. No further registrations occurred. The 200
collections visited 1,800 leaf entries. CD performed no literal reads or
registrations and visited no literal leaves in 655 collections. Removing
the short pointer table reduced diagnostic JSON text from 270,118 to
262,549 bytes. Comparing the owner at every long read had also made the
mixed recursive loop slower. Keep the one comparison in the prologue.

Other JIT controls used the reverse order with four warmups and 13
samples. Time changed by +0.4% on Sieve, +0.6% on Richards, +0.2% on
NBody, −4.2% on Queens, +2.8% on DeltaBlue and −0.4% on List. DeltaBlue's
two new medians were 39.58 and 37.99 ms against 37.72 and 37.75 ms.
Small differences remain uncertain under contention. VM (one warmup,
three samples, ABBA) took 1,335 → 1,204 ms on JSON and 2,105 → 2,134 ms
on CD. These controls cannot exclude small regressions.

[Recursive read control](../fuzz/tests/fixtures/jit_cliff/literal_loop.kgr)
requires three private entries and three ordinary first-use effects at
both 16 and 256 iterations. For timing, run the same kernel at 100,000
iterations with depth two and check the sum. Separately repeat 100,000
calls at length one and depth zero. Alternate with a sibling comparing
a different long string, then force each iteration's two-string array
to escape via a static to exercise collection. The collecting run saw
36 GCs and the same 300,004 literal effects as the sibling control.
Time dropped from 20.76 to 13.97 ms for repeated calls, 59.97 to
42.38 ms with siblings and 71.16 to 50.95 ms with collection.

Two independent red-team reviews led to stronger checks for the actual
expansion choice, child failure through completion and reclamation of
an unescaped sibling after table retirement. A temporary first-registration
failure injected before the reserve in a separate private child reported
`AllocationFailure` at the exact load (word 4). One Runtime entry, three
native entries including the wrapper, zero VM frames. The prior static
write happened once and the same actor succeeded on retry. No production
failure switch. Retained closure and tiered patch probes sampled adoption
inside `adopt_captured` at 0.2–32.3 µs with 0–36 attached leaf bytes.
These are small-fixture observations, not a latency comparison.

Scoped release tests cover both projection widths, Runtime roots and
reentry, native calls, panic after mutation, closure selection, cancellation,
tiered publication, stripped cross-module and Core AOT. The verification
example's `cliff 3 1 13` passed 162 pairs and 2,202 JIT runs.
`cliff-scan` changed only nine of 2,016 work series with identical sources
and configuration. The three unexpanded cold-literal cases replace N
warm helpers and N+1 Runtime entries with N private calls and a single
Runtime entry. Full backend, platform and workspace suites remain in CI.

#### Stage 3 follow-up · Repeated ordinary literals

A private frame pays for first use once, yet each ordinary read tests
the borrowed base. Before P0 a Runtime bridge had already selected the
callee's table. The recursive control regressed from 3.74 to 4.40 ms
for one comparison and 5.02 to 5.59 ms for two. Here “long” means an
ordinary table literal such as `"long text"` (nine bytes). No timed
iteration needs a multi-batch scan.

**Isolating the costs.** Disassemble the diagnostic private `read`
body at `6494b1751`. Replay its taken steady path in an isolated x64
assembly harness with a ready table, identical pointers and index 2
through 3,000,001. Assert the sum and trap on other exits. Preserve
the emitted register assignment apart from the named substitutions.
Replacing instructions with same-width NOPs left all medians within
4.35–4.39 ms (60 samples). Then close the gaps and relocate branches.
Interleave variants at eight loop alignments spaced eight bytes apart
and take the median of their medians (five warmups, 22 samples each).

| Steady-path replay, ms | Base guard | Guard removed |
| --- | ---: | ---: |
| Original P0 placement | 4.377 | 4.059 |
| Replace six additional stack accesses with six register moves | 4.370 | 4.077 |
| Also drop five redundant moves | 3.727 | 3.434 |

The six accesses are three base loads, a pending depth save and reload,
and a redundant index store. In the last row keep the base in a register,
copy it once per iteration and test that copy directly. The other
rows keep the original two test operands. Removing the test and jump
and closing the gap saved 7% on the original path. Substituting registers
alone barely moved timing. Eliminating redundant instructions with the
guard intact saved 15%. A wider trial also removed a limit save and
index reload already present before P0 (4.388 → 3.435 ms, 3.426 ms
without the guard). Its 22% saving overlaps the guard result and
includes older costs. These are local counterfactuals. Instruction count
and layout matter. We cannot infer branch mispredictions, allocator
compile time or additive shares of the regression.

A guarded first iteration following
[LLVM's loop rotation constraints](https://llvm.org/docs/LoopTerminology.html#rotated-loops)
restored one comparison to 3.74 ms but left two at 5.6 ms. An explicit
stack slot also failed to help both. Discard both experiments.

**Decision.** Follow the identity-first order of
[OpenJDK 21+35 String.equals](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/java.base/share/classes/java/lang/String.java).
Kagari already has two rooted immutable UTF-8 strings. It needs no
Java class or coder checks. Branch on identity, then length mismatch,
passing constant results to the join. This removes eager loads of both
headers and construction of a combined predicate on identity hits.
Before P0, at P0 and now the measured path takes 39, 45 and 37
instructions per iteration, including 7, 13 and 13 stack accesses
and eight jumps in each case. Distinct equal-length
strings still compare bytes and retain long-operation polls. No changes
to attachment, null recovery, GC, reload selection or loop admission.

**Warm JIT results.** Same Windows release setup and checked inputs as
above. Compare against `6494b1751` in both ABBA and BAAB process order,
five warmups and 21 samples (nine for JSON and CD). Use the median of
the four process medians. The mixed case uses the fixture above. For
one comparison keep the first test and recursion, replace the second
condition with `i < 0`, and use one million iterations per frame at
depth two with `cold = false`. For two keep only `key == "other text"`
as the second condition. Check the sum in each case. Repeat with a
temporary single executable selecting old or new lowering at compile
time within the JIT to control for differences between linked binaries.

| Case | Separate builds, ms | Same executable, ms |
| --- | ---: | ---: |
| One comparison | 4.380 → 3.172 | 4.401 → 3.129 |
| Two comparisons | 5.571 → 4.246 | 5.592 → 4.230 |
| Mixed | 0.934 → 0.753 | 0.943 → 0.749 |
| JSON | 174.05 → 172.06 | 173.82 → 173.61 |
| CD | 70.14 → 72.27 | 70.65 → 70.48 |
| DeltaBlue | 37.71 → 38.40 | 37.83 → 37.53 |

CD took 3.0% longer in separate builds. All 330 diagnostic body
sizes matched. Only address bytes differed in six bodies. The slowdown
did not reproduce within one executable. Its cause remains unresolved.
Warm JSON and CD still have zero CallDirect helpers, 100 and zero
LoadString helpers and 6,774,401 and 6,497,067 private entries.
The recursive body still transfers three times, plus one in the wrapper.
The collecting sibling control kept 36 collections and 300,004 loads
through Runtime (50.90 → 50.85 ms).

One ABBA control with unequal lengths took 4.39 → 3.76 ms, equal length
with a differing last byte 13.41 → 13.15 ms and short literals 9.80 →
8.21 ms. Sieve, Richards, NBody, Queens and List changed by less than
1% in the sampled orders. Small differences are uncertain under load.

Two red-team reviews found no blocking issues. The native text test
covers a shared handle and two separately rooted equal strings beyond
one poll batch. Disassembly checks skipped loads independently.
Scoped release tests also cover effect recovery, collection, retained
closures, tiered reload and Core AOT. The same verification commands
as above passed all 162 pairs and 2,202 runs. All 2,016 work series,
sources, sites and configuration match P0. Full matrices remain in CI.

**NA05 baseline.** The guarded base also costs work outside equality.
Replacing the first condition by `"long text".len() > 1u64`,
`!"long text".is_empty()` or `key.starts_with("long text")` gave
2.51 / 2.49 / 9.82 ms before P0, 2.77 / 2.79 / 11.45 ms at P0 and
2.76 / 2.77 / 11.28 ms after short-circuiting equality (one process
each, four warmups, 19 samples). Retain these controls. Do not assume
an attached table on a skipped path or after a missing callback result.

#### NA05 · Loop register pressure and recovery edges

A cold capacity check inside a loop can change the register assignment
at every iteration even when the loop never calls Runtime. Count the
instructions on the taken path. Helper totals and code size alone miss
this effect.

**Backend boundary.** Cranelift 0.137.5 used cold blocks for layout but
its [VCode](https://github.com/bytecodealliance/wasmtime/blob/94edd127436184ea11bcbb0173830481ef2b9813/cranelift/codegen/src/machinst/vcode.rs)
left the allocator's cold-block query at its default of false.
[Cranelift 0.139.1](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/cranelift/codegen/src/machinst/vcode.rs#L1686-L1688)
forwards the classification to the same regalloc2 0.15.4.
[Ion](https://github.com/bytecodealliance/regalloc2/blob/1d49a549294b242255e3fac949d410b1612f72a2/src/ion/process.rs)
can split live ranges at cold conflicts. Keep register allocation there.
The new memory flag API preserves the original load permissions. Only
`PostCall` tags provide return PCs. Keep final machine stack bounds,
inline probes and the independent offset check.

**Controlled experiment.** Use one temporary 0.139.1 release binary
with two independent compile-time choices during JIT lowering. Return
false from VCode's allocator query while retaining cold layout, or
forward the actual bit. Independently propagate the parent's cold bit
through nested guards and callback continuations, or keep the old
marking. Run each combination in forward and reverse order on identical
checked KBC (four warmups, 13 samples). No experiment flags ship.

| Loop, ms | Old marks, bit off | Old marks, bit on | Inherited, bit off | Inherited, bit on |
| --- | ---: | ---: | ---: | ---: |
| Length | 2.50 | 2.26 | 2.82 | 2.41 |
| Two comparisons | 3.75 | 5.01 | 3.77 | 3.48 |
| Mixed | 0.74 | 0.69 | 0.70 | 0.65 |
| Richards | 41.39 | 37.41 | 41.54 | 37.01 |

In the two-comparison loop the first predicate hits identity and the
second fails on length. Follow non-recursive iterations in the emitted
x64 core with counters off. With the bit on, inheritance alone reduces
52 instructions to 40 and 14 stack accesses to four. Mixed hot and
cold paths need accurate boundaries. Propagation alone also regressed
Permute from 20.5 to 31.1 ms in a separate seven-sample screen.

**Ownership and deletions.**

- A checked local call already selected a framed core. Only unframed
  cores export leaves. On capacity failure replay the original evaluated
  call through Runtime at the same word, without generating a second
  directory lookup. Keep leaf selection for calls without a local
  route, including retained general entries. A started call never
  replays. This cut took Permute to 17.6 ms in isolation.
- A local guard, bank exposure or callback continuation inherits the
  parent path. Allocate a shared join before entering a cold arm. Keep
  actual faults, publication and cancellation edges cold. These hints
  grant no authority and never suppress admission or root renewal.
- The pending depth belongs to the private physical frame. Store one
  native word at ingress, clear it on publication or tail restart and
  read it only at consumers. This replaces a mutable SSA variable that
  crossed recovery joins and backedges. It contains no pointer and
  never replaces the collector's root map or the shared bank used for
  handoff. Account for the slot in the final machine frame as usual.
- Follow [Wasmtime 52's Wasm translator](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/crates/cranelift/src/translate/code_translator.rs#L345-L353)
  and seal local blocks once their last incoming edge exists. Cranelift
  can resolve equal inputs before creating temporary block parameters.
  Source blocks wait for all switch, loop and self-restart edges.
  Early sealing alone on 0.137.5 barely moved timing. On the combined
  candidate it took Bounce from 21.1 to 16.4 ms. Neither loop cloning
  nor an extra graph pass is necessary.

**Final timing.** Compare release `kagari-bench` at `96cd1c9e2` and
the combined change on the same Windows x64 i9-12900K host (24 logical
processors, rustc 1.100.1 MSVC, default Cargo jobs). Reuse checked KBC
from `awfy compile full 0 0 0 false <case> 0 <case>.kbc` in fresh
processes. Run `awfy jit full <warmups> <samples> 0 false <case> 0 <case>.kbc`
in BAAB order (B is the new build). Use the median of process medians.
Five warmups and 21 samples, except JSON/CD (5/9) and Havlak (2/5).
All probes reported full native execution. These times exclude
compilation and the initial probe.

| Workload | Before → after, ms |
| --- | ---: |
| One / two comparisons | 3.167 → 2.498 / 4.227 → 3.266 |
| Mixed / short | 0.750 → 0.590 / 8.171 → 7.365 |
| Length / empty | 2.760 → 1.716 / 2.782 → 1.706 |
| Unequal lengths / last byte | 3.754 → 3.122 / 13.117 → 12.371 |
| Prefix | 11.559 → 10.853 |
| Repeated calls / siblings / collection | 13.72 → 13.82 / 38.25 → 38.12 / 50.16 → 55.37 |
| JSON / CD | 171.30 → 169.97 / 71.34 → 68.48 |
| Permute / Storage / Bounce | 22.90 → 18.16 / 138.10 → 138.37 / 18.51 → 16.51 |
| Sieve / Richards / Havlak | 24.32 → 21.49 / 40.27 → 37.62 / 196.48 → 186.91 |
| Queens / DeltaBlue / List | 20.96 → 20.36 / 39.18 → 37.58 / 27.34 → 26.68 |
| Mandelbrot / NBody / Towers | 31.50 → 31.68 / 14.74 → 14.92 / 19.43 → 19.72 |

Geometric mean elapsed time across 14 AWFY cases fell 4.85%.
Storage, Mandelbrot, NBody and Towers rose 0.19%, 0.57%, 1.24% and
1.49%. An earlier ABBA run before moving the return join's creation
to the parent gave −4.49% overall. Small differences remain uncertain
under load. In two additional ABBA rounds Mandelbrot, NBody and Towers
changed by −0.19%, +0.50% and +0.40%. The collection control had one
60.10 ms process. The same repeat protocol gave 50.22 → 50.00 ms.
Prefix remains slower than the earlier 9.82 ms pre-P0 single-process
observation.

With zero warmups and samples, measure wall time through process exit
including KBC loading, compilation and one checked invocation (three
ABBA rounds, warm file cache). Sieve took 73.9 → 70.6 ms, Permute
75.1 → 70.4 ms, CD 240.2 → 228.6 ms and JSON 299.4 → 293.2 ms.
This does not isolate compilation cost.

**Machine evidence.** In separate `jit-dump` builds, disassemble the
`KAGARI_JIT_DUMP` function bytes with `objdump -D -b binary -mi386:x86-64 -Mintel`.
Follow a steady iteration after the recursive call. Length dropped
from 34 to 21 instructions and 11 to four stack accesses. One long
comparison dropped from 37 to 29 instructions and 13 to nine stack
accesses. Jump counts stayed at seven and eight. These counts include
explicit slots as well as allocator traffic. Total emitted function
bytes fell from 262,461 to 242,643 for JSON and 319,253 to 298,626
for CD. With `KAGARI_JIT_METRICS=1`, both still had zero CallDirect
helpers. Private entries remained 6,774,401 / 6,497,067 and LoadString
helpers 100 / zero. Collection kept 300,004 LoadString helpers.

**Remaining sensitivity.** Change Bounce's initializer count from
96 to 104, regenerate the expected bounce totals independently using
the same random stream and wall reflections, and run 1,500 iterations.
After a four-warmup, 11-sample screen, two ABBA rounds (5/21) gave
+2.51%, +2.64%, −11.57%, +1.26% for 97, 98, 100 and 104 balls.
Across 97 and 100 the emitted inner loop from header through backedge
has 79 → 76 instructions and no stack reference in either build.
Holding the loop bound at 97 while varying the number of constructors
still gave +9.98% at 97 and −24.70% at 100 in one ABBA round.

Isolate placement in one temporary release executable. Overallocate
each new text chunk and shift its usable start by 0 through 56 bytes
in aligned eight-byte steps. Preserve the original usable capacity
and change no lowering. Run forward and reverse (4/13). For fixed
bound and count 97, the zero and +16 offsets took 20.30 and 13.92 ms.
In corresponding diagnostic dumps the same 342 bytes ran at all
eight placements (function 5, offsets 0x2a3f through 0x2b94).
With the original dynamic bound, +8 took 20.39 → 15.87 ms at 97
but 16.31 → 20.75 ms at 100. Placement alone can swamp the effect
of fewer instructions. This does not identify a specific hardware
counter or explain every regression. Compare placement distributions
before changing layout at the backend.

**Validation.** Two independent reviews found no blocking issue.
Create both ordinary and shared child-return blocks in the parent
before entering publication, so a future change cannot accidentally
mark a normal return cold. Reran the affected checks after this change.
Release tests covered 30 compact backend cases, 24 selected SDK JIT
cases (including cancellation, stack pressure, collection, reload and
synchronous reentry), two AOT cases and seven cliff checks. Six debug
cases exercised block sealing with assertions enabled.
`verify cliff 3 1 13` passed 162 pairs and 2,202 JIT runs. With
`verify cliff-scan --save`, all 112 sources, 224 sites, 2,016 work
records and configuration matched the previous baseline. Workspace
Clippy, formatting, structure and diff checks passed. Other platforms,
the full workspace test suite and exhaustive matrices remain in CI.

#### NA05 · x64 loop placement

**Why placement matters.** Extract the Bounce step loop into
`advance(balls: [Ball])`. Immediately before it put a function reached
only for a negative run count. Vary that function from one to twelve
checked statements `x = x * (q + 2) + (q + 5)` with increasing constants
starting at q = 0. Use the same 100 balls, 1,500 runs and 1,331 oracle
in every case. No invocation visits the edited function. All 24
counter-free dumps contain identical 792-byte `advance` code. In the
old packer the inner target at offset 43 lands at byte 3, 11, 19 or
27 within a 32-byte region. The new packer places it at byte 3 for
all twelve edits. No branch or instruction was removed in that loop.

**Design.** [HotSpot 21](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/opto/block.cpp#L72-L101)
distinguishes method entries from loop heads and considers backedge
frequency. [Go 1.24](https://github.com/golang/go/blob/go1.24.0/src/cmd/compile/internal/ssagen/ssa.go#L6008-L6043)
can bound padding for PGO-hot x86 loop heads. Kagari lacks execution
profiles here. Use the [x64 ISA preference](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/cranelift/codegen/src/isa/x64/inst/mod.rs)
of 32 bytes as a placement hint. [JITModule](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/cranelift/jit/src/backend.rs)
enforces the required function and symbol alignments. Cranelift 0.139.1
does not expose independent loop padding through CLIF.

- While lowering verified latches, choose one header per definition,
  the latest in projected order. This favors inner headers for ordered
  nests but makes no claim about hotness across sibling loops. Tag the
  unlabelled instruction prefix after optimization. Reserve a source
  label after the fault labels and exclude it from fault ranges.
  The first surviving span approximates the header. Tags can disappear
  or move during lowering. Missing hints leave normal packing intact.
- Compile once. For marked definitions pass the complete original
  bytes, alignment and relocations to `define_function_bytes`. Preserve
  verification, constant-pool rejection and final frame checks.
  The serial linker lends one offset to the image's text provider
  during the definition and clears it on return. No invocation reads it.
  Kagari uses its own ranges and explicit traps. This path does not
  register Wasmtime exception tables.
- Move the whole function so the required alignment unit containing
  the offset starts at the preferred boundary. Use at most 31 extra
  bytes if they fit the current allocation. Exact fits keep mandatory
  alignment. Large direct mappings, AArch64 and AOT retain ordinary placement.
  All code, return and fault offsets stay relative to the true entry.
  No instruction patching, fork, new cache or runtime option.

**Controls.** In one temporary x64 emitter vary minimum function
alignment and, independently, pad hot backward targets before binding
their labels. Use identical checked inputs and forward/reverse order.
Forcing 32-byte entries left a four-edit screen at 21.37–21.69 ms
versus 14.54–21.71 ms. Padding loop blocks to 32 bytes reduced the
96–104 geometric mean by 15% but slowed the 100 case and List.
An IR sequence point alone took one long comparison from 2.54 to
2.81 ms. Capping extra packing at half the preferred alignment helped
the differing-tail case but left one slow neighbor at 21.69 ms
and slowed a fast one by 23%. Keep the stable placement rule.
These experiments do not isolate branch prediction from instruction
fetch or decoding.

**Release results.** Compare `ffe3a57c9` and the new linker with the
same machine, Cargo defaults, release worker, checked KBC and timing
command above, ABBA process order. Use 5/21 warmups/samples except
JSON, CD and Storage (5/9), Havlak (2/5) and the two variant sets
(4/13). Use medians of process medians. All probes ran fully native.

| Control | Before → after, ms | Elapsed change |
| --- | ---: | ---: |
| 12 unrelated edits, geometric mean | 18.69 → 17.66 | −5.52% |
| 12 edits, fastest to slowest | 14.45–22.01 → 16.71–18.42 | Spread 52.34% → 10.19% |
| 96–104 balls, geometric mean | 19.12 → 17.41 | −8.96% |
| 97 / 99 / 100 balls | 20.81 → 14.16 / 16.68 → 18.08 / 16.41 → 14.76 | −32.0% / +8.4% / −10.1% |
| List / Bounce | 26.78 → 22.01 / 16.46 → 14.90 | −17.8% / −9.5% |
| Richards / Sieve | 37.92 → 35.64 / 21.08 → 19.98 | −6.0% / −5.2% |
| JSON / CD | 172.37 → 169.56 / 68.74 → 68.87 | −1.63% / +0.18% |
| Long identity / differing last byte | 2.478 → 2.489 / 12.04 → 13.92 | +0.43% / +15.61% |
| Length / prefix | 1.734 → 1.657 / 10.37 → 11.06 | −4.45% / +6.60% |

The geometric mean of elapsed time across 14 AWFY cases fell 3.42%.
Permute (+0.40%) and CD rose slightly. The 12 focused string, call
and GC controls had a 1.24% higher geometric mean. Reverse order confirmed
the differing-tail (+13.1%) and prefix (+6.2%) losses and a slowdown
on a previously favorable neighbor (+17.2%). Changing
the ball count also changes work and loop bytes. Its spread went
from 36.05% to 37.73%. Placement cannot guarantee a per-input win.

With the same zero-sample process protocol as above, Sieve took
72.87 → 70.29 ms, Permute 69.16 → 69.19 ms, CD 226.24 → 226.18 ms
and JSON 293.34 → 293.03 ms. Across 21 paired counter-free dumps
all function lengths matched. Summing the high-water offsets in
64 KiB address groups grew by 672 bytes for JSON and 631 for CD.
One five-statement neighbor gained a group. Its 24 bytes of padding
pushed the following definition past an 8 KiB chunk, implying one
extra 16 KiB request. This is not an RSS measurement.

**Validation.** The two independent reviews found no blocking issues.
Check mandatory alignment and exact tail reuse when padding cannot fit.
Run the fused loop through a real image and verify that all fault
paths still identify the checked step. The selected release suites
cover native origins and allocation (31), SDK JIT including reload,
cancellation and collection (27), AOT (2) and cliff controls (7).
Use separate [counter-free dumps](../benchmarks/README.md#inspect-jit-code)
to check addresses. Counting private calls can shift downstream loops.
The final review changes preserved all 1,370 function lengths and
entry offsets modulo 64 in the 21 dumps. `verify cliff 3 1 13` passed
162 pairs and 2,202 JIT runs. The counter-free layout checks are
independent of `verify cliff-scan`, whose configuration, 112 sources,
224 sites and 2,016 work records matched the baseline. Workspace and
dump-feature Clippy, formatting, structure and diff checks passed.
The placement study covers Windows x64 only. Other platforms and the
full test suite remain in CI.

#### NA05 · Keep short equality in the loop

The placement loss above involved **the same operations at new addresses**.
The differing-tail loop compares `"long text"` with `"long texu"`.
The prefix case uses `key.starts_with("long text")`. Both call the
noncollecting host `memcmp` three million times. In counter-free dumps,
the calls stay at offsets 299 and 262 while the entries move from
0 to 24 and 8 to 48 modulo 64. No extra Runtime dispatch or allocation
is needed to explain a change. Moving the old code in eight-byte steps
alone varied both times. This does not identify a specific CPU event.

Keep one linker rule. In the inline comparison experiment, turning off
loop placement raised List from 23.0 to 27.6 ms. Skipping the hint
on fresh chunks raised the 97-ball case from 15.3 to 23.0 ms.
[HotSpot 21](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/opto/block.cpp#L72-L101)
can use backedge profiles. Kagari has no such evidence to choose
different padding for particular operations.

Use the bounded head and tail loads of
[LLVM libc 20.1](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.0/libc/src/string/memory_utils/x86_64/inline_memcmp.h#L58-L80)
and the equality-only reduction of
[.NET 9](https://github.com/dotnet/runtime/blob/v9.0.0/src/libraries/System.Private.CoreLib/src/System/SpanHelpers.Byte.cs#L683-L765).
The caller establishes equal readable byte counts by checking lengths
or fitting the pattern before subtracting a suffix offset. A single
unsigned test on `size - 8` admits 8 through 16 bytes. The first
and last eight bytes can overlap. Neither load assumes alignment,
reads outside the range or retains an interior pointer across a call.
Only equality needs the XOR/OR reduction. Ordering stays separate.
Keep the existing identity shortcut and long equality poll boundary.

Keep the existing single-byte shortcut local to equality. In a matched
screen, extending it to affixes helped a one-byte prefix but slowed
4/17/64-byte prefixes from 11.54/11.85/12.38 to 12.61/13.67/14.12 ms.
With just the word test those three took 10.97/11.27/12.05 ms.
Emit the general call in a cold block as a layout hint. A temporary
host-only head/tail helper retained call overhead and took 10.12 ms
for the differing tail and 7.99 ms for the prefix. In an inline
control, moving just the general call out of line improved the identity
case from 2.87 to 1.99 ms. Leave polling with its existing equality owner.
No extra linker flags, size profiles, ABI fields or per-literal rules.

**Measurement.** Same Windows x64 release worker and checked KBC
protocol as above. Compare the placement change alone against placement
plus shared equality in ABBA order, pinning the worker to logical CPU 4
to reduce migration. Keep default build parallelism. Use the same
sample counts as above and 4/13 for additional text probes. Vary the
case using three million comparisons of equal-length inputs differing
in the last byte, or append/prepend one byte to a matching pattern.
Check the result and full native entry in every process. Other host
work was active. Use cold process wall time separately.

| Workload | Before → after, ms | Elapsed change |
| --- | ---: | ---: |
| Nine bytes, unequal last byte | 14.624 → 6.006 | −58.9% |
| Nine bytes, full prefix | 12.069 → 3.257 | −73.0% |
| Same reference / different lengths | 2.548 → 1.949 / 3.191 → 2.701 | −23.5% / −15.3% |
| Short / two comparisons | 7.435 → 6.812 / 3.494 → 3.490 | −8.4% / −0.1% |
| JSON / CD | 177.225 → 178.243 / 72.432 → 70.601 | +0.6% / −2.5% |
| List / Bounce | 23.313 → 22.671 / 15.131 → 14.606 | −2.8% / −3.5% |
| Havlak / Permute | 205.299 → 203.827 / 18.971 → 18.930 | −0.7% / −0.2% |
| 14 AWFY, geometric mean | 39.102 → 38.669 | −1.1% |
| 12 focused controls, geometric mean | 5.892 → 4.731 | −19.7% |
| Nine-byte pattern, longer input, prefix / suffix | 11.545 → 3.343 / 15.410 → 3.595 | −71.0% / −76.7% |
| One-byte pattern, prefix / suffix | 9.029 → 9.774 / 8.613 → 9.474 | +8.3% / +10.0% |

**Trade-off.** Layout alone cannot remove the call. Favor single-byte
equality by placing the wider poll check out of line. In a
three-way screen this cost 5.40 versus 3.72 ms for a nine-byte mismatch.
The alternative raised JSON from 166.79 to 170.88 ms and from 170.50
to 187.07 ms in two paired rounds. Favoring single-byte equality
gave 167.03 and 173.38 ms. The scalar path also matters outside JSON.

Across 8/9/12/15/16-byte mismatches the geometric mean fell 65.9%.
Across 1/2/4/7/17/32/64/256-byte mismatches it rose 3.9%. A two-byte
mismatch rose 5.7% and 256 bytes rose 6.6%. Outside the inline widths
the extra range check and changed block layout can cost time.
The same zero-sample process protocol gave Sieve 66.51 → 67.60,
Permute 68.16 → 67.21, JSON 292.66 → 294.71 and CD 226.35 → 223.89 ms.

Force the start of the aligned unit containing the selected header
to each multiple of eight modulo 64 in a temporary packer. Repeat in
reverse (4/11 per process). The final differing-tail loop took
5.32–5.78 ms, prefix 3.17–3.29 ms, longer-input prefix 3.18–3.34 ms
and suffix 3.44–3.72 ms. Disabling the hint alone gave 5.46, 3.17,
3.09 and 3.56 ms respectively. This comparison no longer depends on
finding one favorable entry address.

The two x64 loops read four words using two MOVs and two XORs
with memory operands followed by OR and a zero test. The wider equality
path jumps out to the poll limit check and back, with register
moves that the prefix path avoids. The measured cost includes them.
The two hot definitions each grew by 80 bytes. JSON grew from
242,396 to 247,855 bytes of code across 270 definitions, 15 of which
changed length. All 13 other AWFY cases and all twelve unrelated
edits retained their definition sizes and entry offsets modulo 64.
With only `jit-call-controls,kagari-codegen-cranelift/jit-dump`
and `KAGARI_JIT_PLAN_TIMES=1` (no dump, six processes per build),
median total JIT times for the mismatch, prefix, JSON, CD and List
were 4.18 → 4.15, 38.29 → 39.35, 72.64 → 73.99, 104.90 → 104.67
and 7.21 → 7.14 ms respectively. These are separate from execution.

**Reverse order.** In BAAB order the differing tail took 14.02 → 5.46 ms
and prefix 10.98 → 3.09 ms. JSON went from 164.97 to 163.66 ms and CD
from 66.51 to 65.94 ms. The initial increases on Mandelbrot (+3.5%),
length (+3.9%) and empty (+14.4%) shrank to 0.3% or less. The hot
length and empty definitions retained size and placement modulo 64.
The two-byte mismatch and one-byte prefix and suffix still rose by
4.0%, 3.6% and 9.9%. Treat small differences under load cautiously.

**Validation.** Two independent reviews found no blocker. Strengthen
the existing native comparison test with Rust equality and affix
oracles at the word boundaries, an unaligned UTF-8 suffix and a
difference after NUL in the overlap. XORing the two differences
instead of ORing them would lose that mismatch. The long pattern
also exercises the existing [finite work rule](spec/execution.md).
The same selected release suites as above passed (31 backend, 27 SDK
JIT, 2 AOT and 7 cliff tests). The extra overlap case passed on rerun.
The AOT sample covers linkage and reload, not a second text matrix.
`verify cliff 3 1 13` passed 162 pairs and 2,202 native runs.
The `cliff-scan` configuration, 112 sources, 224 sites and 2,016 work
records matched placement alone. Workspace and dump-feature Clippy,
formatting, structure and diff checks passed. Timing covers Windows x64.
Other platforms and full workspace tests remain in CI.

#### NA05 · Renew capacity after a banked loop call

The first call can grow the frame, reference and scalar banks. The
old lowering reloaded their addresses on return but still subtracted
each subsequent demand from the entry budget. For example, 0/1/3
spare frames/refs/scalars became 1/3/12 on return. The same demand
of 1/3/4 then missed on every iteration until the next invocation.

[Lua 5.4.7](https://github.com/lua/lua/blob/v5.4.7/ldo.c#L168-L178)
repairs stack-relative positions after growth and
[restores the caller base](https://github.com/lua/lua/blob/v5.4.7/lvm.c#L1017-L1021).
[Go 1.24](https://github.com/golang/go/blob/go1.24.0/src/runtime/stack.go#L810-L886)
updates the stack guard and walks frames when copying a goroutine
stack. Reuse their rule that the storage owner reestablishes usable
bounds. Kagari moves Scratch independently of the native stack.

* [Runtime](../crates/kagari-runtime/src/vm/jit.rs) remembers the
  original active depth, body and machine credit for one invocation.
  A banked call cannot restart the caller. Only a successful return to
  that same active frame without sticky reentry failure can supply
  updated Scratch headroom. Use the same outgoing bases, bounds and
  lane saturation as entry. A published recursive child can match
  both the body and zero pending depth, but cannot match physical
  depth. A retained or rebound entry has no authority to renew.
* [Lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs)
  reads that one result only on normal banked return. Inactive leaves
  the local SSA value unchanged. Prefix and residual use the same
  scheduled admission. Effects, polls, scalar callbacks and completion
  never read a previous result. No new reservation, retry or cache.
* [Scheduling](../crates/kagari-codegen/src/compact/physical/call.rs)
  records existing natural-loop membership and whether a function has
  any checked private calls. A banked caller needs one mutable budget
  only if a loop calls a checked target with no further checked edges.
  All such targets in that caller can then use the same value, including
  straight-line calls. Reserved calls already fit. Nested checked calls
  keep entry credit. Missing loop information, insufficient room and
  deeper chains can still cause repeated bridges.

**Why both restrictions matter.** Admitting a child before its own
chain fits moves the miss into a private frame that cannot renew.
Tracing the unrestricted trial showed Havlak growing from 3,340
to 1,513,464 Runtime entries (178 to 743 ms first use) and CD from
1,046 to 79,174 (67 to 90 ms). Gating only on the child still
changed generated code in unrelated loops. Long equality went from
1.87 to 2.18 ms and a 97-ball Bounce variant from 13.87 to 17.94 ms
in reverse order. Avoid generating the update for callers without
a qualifying loop edge.

**Measurement.** Windows x64, i9-12900K, rustc 1.100.1 MSVC,
`cargo build --locked --release -p kagari-bench`, default features
and jobs, warm build cache, other machine load. Compare `cf4dfeef0`
with renewal in ABBA order twice on logical CPU 6. Run
`kagari-bench awfy jit full 0 N 0 false CASE 0 FILE.kbc` on the
same checked products. N is 4 for JSON, CD, Storage and Havlak,
9 otherwise. The separate native check supplies Runtime entry counts.
Report the median first sample on a fresh Actor and the median of
per-process medians of subsequent samples, in ms. Exclude compilation
and linking. For the [fixed loop](../fuzz/tests/fixtures/jit_cliff/cold_call.kgr)
use the Sieve return oracle, replacing main with
`kernel(40000, 3, false) - 800099999`. Compare the cold panic
literal with its argument form. Siblings and collection use the
literal-loop controls above.

| Workload | Runtime entries | First | Subsequent |
| --- | ---: | ---: | ---: |
| Fixed loop, literal | 40,002 → 3 | 7.867 → 0.092 | 0.098 → 0.090 |
| Fixed loop, argument | 40,002 → 3 | 7.668 → 0.092 | 0.086 → 0.082 |
| Siblings | 300,005 → 8 | 58.85 → 37.27 | 36.60 → 36.98 |
| Collection | 200,006 → 8 | 63.36 → 48.61 | 48.73 → 48.62 |
| Long equality | 5 → 5 | 2.19 → 1.86 | 1.85 → 1.85 |
| Bounce, 97 balls | 1,599 → 1,599 | 13.48 → 13.39 | 12.94 → 13.05 |
| JSON | 1,118 → 1,019 | 162.52 → 173.62 | 163.77 → 169.18 |
| CD | 1,046 → 1,046 | 68.57 → 70.46 | 65.89 → 66.50 |
| Havlak | 3,340 → 3,340 | 177.52 → 180.16 | 184.36 → 187.03 |
| 14 AWFY, geometric mean | — | 39.54 → 40.07 | 37.23 → 37.74 |

The fixed loop has two other entries (main and kernel). The improvement
is in repeated first-use misses. Across builds the AWFY means rose
1.35% and 1.37%. JSON, Storage and DeltaBlue rose 3.3%, 4.1% and
2.8% after first use. Four processes per build cannot establish small
timing changes. Use work counts for the regression gate.

**Control.** Replacing the lane check on the returned value with the
single ABI sentinel comparison was sufficient for correctness but did
not by itself explain JSON timing. To isolate generated code, use
one temporary worker that switches only `Plan.renews` off at compile
time or leaves it unchanged. Runtime headroom calculation, executable
layout and helper addresses relative to the image stay the same.
The 40,000-call first-use control switched from 40,002 to 3 entries
(9.66 to 0.096 ms, one ABBA). With 3 warmups and 9 timed samples,
three ABBAs on CPU 6 gave JSON 172.93 → 171.15 ms, CD 68.74 → 69.60
and DeltaBlue 37.52 → 38.09. Storage took 138.85 → 139.77 in two
ABBAs. The JSON loss did not reproduce in this control. The cross-build
difference remains unattributed and the smaller steady increases
remain visible. No timing guarantee or production switch.

**Validation.** `verify cliff-scan` kept 112 sources, 224 site records
and all warm counts unchanged. Only 34 of 2,016 work records changed.
All eight cold-call and six deferred-adds variants went from 16/64/256
helpers to 1/1/1. The fixed-edge gate checks the number of bridges,
Runtime entries and private entries. A stale partial prefix could still
run N−1 private calls even with just one bridge. Require zero such calls.
`verify cliff 3 1 13` passed 162 pairs and 2,202 native runs.

Two reviewers checked lifetime and scheduling. Freeze the original
frame before exporting the callback pointer. Derive eligibility while
already scheduling and declaring calls, with no extra pass over edges. The Runtime test publishes a
recursive child at a literal read and calls a grandchild. Despite zero
pending depth and the same body, only the outer call gets new credit.
The initial fixture used nonzero unused call bases and failed word
verification. Corrected both zero-argument bases to zero and reran it.
Selected release coverage passed (31 backend, 27 SDK JIT, 2 AOT,
2 Runtime and 7 cliff tests), including reload, reentry, GC, cancellation,
trap and depth limits. Nine debug controls, workspace and dump-feature
Clippy, structure, format and diff checks passed. Other platforms and
full suites remain in CI.

#### NA05 · Integration across publication

**Keep an expansion while its premises hold.** A saved closure kept
the same body and its inlined callee after an unrelated publication.
The frozen index still held both, but Runtime chose the general entry
solely because the frame retained its original lease. A loop of N
ordinary calls went back through Runtime N times. Even an eager JIT
can start an optional worker on publication. Rebinding needs eligible
independent exports, which an allocating helper need not provide.

Reuse the installed expansion only when the frozen view identifies
that exact caller, its dependencies remain valid, the private path
is allowed and the current stack bound fits. Cranelift opts in only
for ordinary expansions with no receiver inputs or final private calls.
Reservation and execution share the eligibility decision. The
original generation still owns the physical frame, captures and type
environment. Use the retained expansion's zero credit and no active
binding tables or frame lending. General entry, explicit public calls,
stack checks and dependency invalidation remain authoritative. No new
code copy, cache, invalidation pass or per-iteration guard.

[OpenJDK 25](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/prims/jvmtiRedefineClasses.cpp#L3764-L3783)
can invalidate dependent compiled code selectively with complete
[dependency information](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/code/codeCache.cpp#L1200-L1225).
[Erlang/OTP 27.3](https://github.com/erlang/otp/blob/OTP-27.3/system/doc/reference_manual/code_loading.md#L72-L91)
separates retained execution from fully qualified calls into current
code. Kagari uses a frozen activation and exact body identity, with
all ordinary calls following the adopted installation. It needs
neither a global safepoint nor Erlang's local call rule.

**Integration guard.** The [saved score loop](../crates/kagari/tests/fixtures/embedding/jit/retained-score.kgr)
captures bias 7 and calls an allocating helper in another module.
Run `cargo test --release -p kagari --features jit-entry-counts,aot-build,cancellation,stdlib --test compact_jit retained_loop_`.
Change a cold return in an unrelated function and then replace the
helper, publishing each definition separately. At N = 16/64/256,
check the sum and native routes. Public JIT entries stay at one before
publication and two after the unrelated edit (previously 18/66/258).
Force public entry independently after replacement to check the bridge.
No timing threshold in CI.

**Measurement.** Windows x64, i9-12900K, rustc 1.100.1 MSVC, default
Cargo parallelism, warm build cache, release benchmark dependencies,
eager JIT without diagnostic counters, other machine load. Compare
`f8e1ddf8f` and this change on logical CPU 6, three ABBA blocks,
six process medians per side. Temporary SDK drivers used the same
verified bytecode inputs and separate timing and observation calls.

Extend [game tick](../benchmarks/examples/game_tick/main.rs) with
a saved copy of the tick loop and an independent version function.
Replay 128 players from seed 271, checking Rust scores and final
player state per route. Measure eight unobserved batches of 512 ticks
after first entry. Times in µs, before → after this change.

| Publication | Saved loop | Ordinary tick | Public entries, saved / ordinary |
|---|---:|---:|---:|
| Original | 0.84 → 0.87 | 0.85 → 0.85 | 1 / 1 |
| Version only | 26.32 → 1.15 | 0.88 → 0.86 | 130 → 2 / 1 |
| Resolve +1 per player | 26.10 → 26.68 | 28.38 → 28.47 | 130 / 129 |
| Restore source as new code | 26.28 → 26.65 | 28.20 → 28.37 | 130 / 129 |

Version patch preparation took 458 → 460 µs, publication 25.0 → 25.3 µs,
first saved call including adoption 53 → 18 µs. For the real replacement
these were 751 → 745, 17.8 → 21.0 and 45 → 52 µs respectively. Separate
4,375-byte tick export and load medians were 63.64 → 62.31 ms and
8.15 → 8.43 ms. Do not infer adoption alone from a first call.

For JSON / CD / Mandelbrot, independent KBC verification took about
1.2 / 2.0 / 0.11 ms. Cold eager link including compilation took
76.60 → 78.64 / 107.28 → 107.45 / 4.99 → 5.12 ms. Native text stayed
246,959 / 299,208 / 5,641 bytes. The opt-in bit grows a release entry
80 → 88 bytes here. Median net thread allocations during link rose
856 / 1,144 / 32 bytes, peak net stayed near 4.13 / 4.46 / 0.45 MB.
These include releases of verified storage and exclude executable pages
and other threads. They do not measure process RSS.

**Placement and order control.** Move the score helper into the
same module or keep it separate, each with and without another
exported function containing a cold branch. Exercise that branch as
a control. All four variants had the same entry counts.
At N = 256 (500 calls per phase) the unrelated edit fell from
48.63–51.39 µs to 0.52–0.55 µs per call. Original calls took
0.23–0.26 µs and real replacements 50–53 µs.

**Red team findings.** In the initial reuse experiment only the
first program in a process ran at 0.54 µs after the unrelated edit.
The others took about 2.3 µs, even with repeated identical input.
Reversing order moved the advantage and separate processes removed it.
At the sample threshold the worker could still receive redundant jobs
for an already usable expansion. Check the frozen index before queue
admission and reset the countdown for later invalidation. This removed
the order effect in the four-program test above. Reuse the existing
worker when a dependency really changes.

Reusing a local closure expansion could also turn divide by zero into
InvalidEntry because a retained CallClosure trap cannot use the adopted
image's origin. Keep receiver expansions on the existing route and
verify both fault and location against public execution across edits.
The additional nested closure in the regression fixture exercises this
boundary separately from the timing input.

**Steady regression tracking.** On logical CPU 4 use the release
`kagari-bench awfy jit full 4 9 0 false CASE 0 FILE.kbc` worker with
warm bytecode files. Each column compares its own interleaved process
medians (four warmups, nine timed executions, time delta). Six processes
per side for the first two columns, four for the final integration build.
The matched worker changes only generation of the renewal path as
in the [capacity control](#na05--renew-capacity-after-a-banked-loop-call).

| Workload | Phase 4 vs `cf4dfeef0` | Renewal on vs off | Integration vs phase 4 | Integration public entries |
|---|---:|---:|---:|---:|
| JSON | +1.08% | +0.10% | +0.28% | 1,019 |
| Storage | +4.08% | +0.88% | −3.62% | 1,039 |
| DeltaBlue | +2.74% | −1.00% | +3.74% | 96,080 |
| CD | −1.03% | — | +1.70% | 1,046 |
| Mandelbrot | +0.43% | — | −0.95% | 1 |

The 40,000-call literal loop held at 3 entries and 90.3 µs with
and without the integration change. Public entries were unchanged
across all five AWFY rows as well. The matched worker does not explain
the full Storage or DeltaBlue differences. Comparing integration to
phase 4 on CPU 6 (six processes per side), DeltaBlue was flat
(36.58 → 36.57 ms) but CD rose 66.69 → 67.74 ms (+1.58%), consistent
with CPU 4 (70.12 → 71.31 ms). CD has no retained edit, so the new
expansion is never taken there. Unchanged text size and entry counts
do not rule out helper or layout costs. Track CD as a repeated
cross-build regression. Keep DeltaBlue open given the CPU split.

**Local acceptance.** The Runtime queue test crosses the sample
threshold twice without enqueuing and requires a retained request
after invalidating the dependency. Both reviewers rechecked the fixes.
Selected release tests passed (31 backend, 28 SDK JIT, 2 AOT, 7 Runtime,
7 cliff), plus both retained SDK tests without private entry counting
and two debug backend checks. This covers admission, reload, GC,
cancellation, trap attribution and reentry. `verify cliff-scan` matched
the phase 4 snapshot byte for byte. `verify cliff 3 1 13` passed
162 pairs and 2,202 native runs. Structure, formatting, workspace and
dump-feature Clippy and diff checks passed. Full suites and other
platforms remain in CI.

#### NA05 · Recover expansions after dependency replacement

**Cause.** In [game tick](../benchmarks/examples/game_tick/world.kgr),
`resolve` returns a three-field object. Expansion makes the object
temporary and lets scalar replacement remove it. Looking up a callable
unframed leaf first loses exactly this opportunity. The retained worker
also rejected the caller's array length primitive. The ordinary worker
skipped an already installed replacement from a different group. Both
loops paid one Runtime transition per player indefinitely.

**Choice.** Follow [.NET 9 tiered compilation](https://github.com/dotnet/runtime/blob/v9.0.0/docs/design/features/tiered-compilation.md#tiered-compilation-depends-on)
for running existing code while a hot version compiles. Follow
[HotSpot 25 installation](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/ci/ciEnv.cpp#L940-L977)
for checking dependencies before publishing. Kagari keeps an exact
caller and a frozen activation. It can discard a stale worker result
and leave the general entry running without patching an executing frame.

* **Delete** the worker's traversal of machine leaf pages. Keep those
  pages for actual direct transfers. A caller-local primitive stays
  on its exact frame.
* **Share** the retained loop's existing sample counter, bounded worker,
  slot demand, batch and reverse invalidation across saved and ordinary
  callers. Demand can keep a bounded independent callee projection at
  its definition. The slot records a weak target only for uniform
  transport. Check identity, installation and the combined work budget
  when selecting. No new instance of the optimizer or JIT entry field.
* **Keep** the exact dependency check at publication. A surviving
  private call still needs the independent leaf contract. A non-leaf
  input requires the final caller to have a certified expansion with
  no private transfers. Runtime retains the original frame, stack
  checks, fault origins and zero child credit.
* **Retry** a declined expansion after a semantic edit. An intermediate
  `resolve` that read the global player array correctly fell back,
  but a permanent skip also suppressed the next pure replacement.
  Reuse the projection's retry state with a weak installation owner
  and the native publication cutoff. At the sample threshold, skip
  the same or older generation without waiting for the worker. This
  covers cancellation, missing input and rejected output. A later
  edit or tiered installation may retry, including an unrelated one.
  Successful versions retain their precise invalidation edges.

**Failure controls.** Two reviewers traced the failed backend path
and tiered requests. The queue test finishes a cancelled job, then
samples across the threshold with an older frozen activation, an
equivalent snapshot after cleanup and a newer native generation.
Only the last can retry. The synthetic cold sampler initially called
the actor capture path, inflating two capture counts (257 vs 1 and
130 vs 2). Pass the existing activation view when present and sample
cold test inputs without manufacturing an activation. The original
count assertions remain unchanged.

**Application results.** Repeat the [integration protocol](#na05--integration-across-publication)
against `1c420303e`, same SDK drivers and checked inputs on logical
CPU 6. Exclude transition batches and report medians of batches 5–10
(512 ticks each), six fresh processes per side. The saved closure
keeps its selected body and both routes use the replacement's +128 total.

| 128 players, µs per tick | Saved before → after | Ordinary before → after |
|---|---:|---:|
| Original | 0.86 → 0.85 | 0.84 → 0.87 |
| Unrelated edit | 1.14 → 1.13 | 0.86 → 0.90 |
| Replace resolve | 26.75 → 1.19 | 28.25 → 0.87 |
| Restore as new code | 26.53 → 1.17 | 28.25 → 0.86 |

After replacement public entries fell from 130 to 2 and 129 to 1.
The first saved call including adoption still took 53 → 58 µs.
Prepare and publish took 768 → 749 and 20 → 19 µs respectively.
The extra stateful edit stayed on the public path with correct state
and the next pure edit recovered both expansions. For the four
same-module / cross-module score loops with and without unrelated code,
N = 256 after replacement fell from 51–53 µs to 0.56–0.58 µs and
258 public entries to 2.

Cold eager link for JSON / CD / Mandelbrot took 73.90 → 75.15 /
104.00 → 104.78 / 4.84 → 4.82 ms. Native bytes and the 88-byte
entry size were unchanged. Median net allocations on the linking
thread rose 6,581 / 1,360 / 16 bytes, including retained inputs and
allocation noise. Peak net stayed near 4.13 / 4.46 / 0.45 MB.
These numbers exclude worker compilation and executable mappings.

**Time to recovery.** With ten fresh processes, time 2,048 consecutive
calls after the first three probes. Stop the recovery clock on the
first call back at 2 / 1 entries. With process affinity to CPUs 4 and
6, the saved and ordinary loops recovered in a median 2.85 / 2.93 ms
(2.73–3.44 ms across both). Forcing execution and compilation to share
CPU 6 gave 18.62 / 3.00 ms, with a maximum of 50.78 ms. This measures
scheduler wait and execution alongside compilation. A tight stream
of calls can pay many bridges before the worker runs. No latency
bound is implied.

**Steady controls.** Repeat the phase 5 AWFY protocol on CPU 4,
four processes per build, interleaved, nine timed samples after four
warmups. Against phase 5, JSON changed −7.00%, Storage −2.37%,
DeltaBlue −2.16%, CD −0.54% and Mandelbrot −0.15%. The literal loop
stayed near 90 µs. All six public entry counts matched. These fixed
programs never rebind, so do not credit these build differences to
recovered inlining. Machine load varied.

**CD follow-up.** Run the phase 4, phase 5 and recovery binaries
on CPU 6 in all six permutations, one fresh process per position.
Medians were 66.76 / 68.27 / 67.46 ms with 1,046 public entries each.
Recovery is 1.19% faster than phase 5 by elapsed time, still 1.05%
slower than phase 4. The preceding comparison gave 66.54 / 67.65 /
66.83 ms. The final build also suppresses retries from older frozen
activations. That last guard is covered by the queue test and the
three-build CD run. The application and five-case measurements above
preceded that guard and never exercised an older rejected activation.
Keep the small CD difference open. The evidence does not isolate it
to an instruction or establish a regression in dispatch.

**Local acceptance.** After the review fixes, 16 Runtime and 28 SDK
JIT release tests passed, including deterministic queue cancellation,
stale publication, retained capture, effectful fallback, restoration,
fault location, GC and reentry. Repeat the integration test command
above with `retained_loop_`. The earlier run also passed both retained
cases without private counters, 2 AOT samples, 7 cliff tests and
`verify cliff 3 1 13` (162 pairs, 2,202 native executions).
`verify cliff-scan` matched the phase 5 snapshot byte for byte.
Structure, workspace Clippy, Rust and fixture formatting and diff checks
passed. Other platforms and full suites remain in CI.

#### NA05 · Restore active call graphs after a dependency edit

**Why one loop is insufficient.** In card-server, editing the damage
constant in `echo` detached 20 entries, including `bot` and its nested
table operations. The original plan had used both private transfers and
absorbed code. Exact-loop selection correctly refused nested callees.
The ordinary compiler excluded already installed definitions, so even
two unchanged neighbours could no longer see each other. A fresh actor
shared the same broken call paths. Unchanged text did not trigger this.

**Decision.** Reuse the affected callers identified by the reverse index,
as in [.NET's ReJITWithInliners](https://learn.microsoft.com/en-us/dotnet/core/unmanaged-api/profiling/icorprofilerinfo10-requestrejitwithinliners-method)
(.NET Core 3.0+). Check selected definitions again before installation, as in
[OpenJDK 25 ciEnv](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/ci/ciEnv.cpp#L940-L977).
Kagari owns immutable code batches. Actors continue with their frozen
view. No executing frame changes implementation.

- The next hot request can use a bounded list of invalidated addresses.
  It follows actual initial assumptions within the original group. An
  address from another group cannot become a local call, even if reused.
  The ordinary slot or Runtime still selects the current implementation.
- Publish only missing entries. Installed siblings can supply private
  compiler inputs. A private copy may use different optimizations, so
  include its actual dependencies up to the next published entry in
  the existing reverse index. Check borrowed identity and installation
  at publication. Only the new batch owns its copies.
- Keep exact-frame permissions separate. Classify eligible loops once
  from the original plan. A transient nested replacement cannot disable
  later independent expansion. Retain a bounded terminal input only
  when consumed. A declined recovery keeps the general entry and
  its projection. A cold group may still retry alone.
- The 128-entry / 8,192-unit publication budget remains. A coalesced
  job may spend up to 32,768 total work units including private inputs.
  Cutting the read-only suffix at 8,192 made the winch probe worse
  (372 to 508 entries). Its 27 destinations cost 7,203 and its 250
  private inputs cost 19,712. The arena used 22 + 320 and cost 19,009.
  Refuse a borrowed graph on work exhaustion. Keep the existing shared
  text/table budgets, cancellation and stale-worker checks.

**Controls.** On the card replay, regrouping only missing definitions
left 83,250 public entries per 1,024 ticks. Importing one level left
86,634 and separate deep groups left 18,996. Rebuilding their shared
closure once reached 4,096. These are Runtime entries, not counts of
interpreter execution or of inlined calls.

**Replay.** Windows x64, i9-12900K, Rust 1.100.1, Cranelift 0.139.1,
release JIT, default allocator and Cargo parallelism, serial processes on
logical CPUs 4 and 6. Use kagari-demos at `2896e9e`, local SDK and the
workspace Cranelift resolution. Run each deterministic replay twice,
apply the demo's change in memory, replay on the changed rule where
indicated and restore without relinking. Match outputs by rule and count
public JIT entries separately. The stock ThinLTO drivers on `180588c74`
left 166,758 / 16,006 / 18,017 entries after restoration on the first
three workloads, 372 on the winch probe and 13,051 / 57,988 in the
arena. Timing comparisons below are **within** the new build using
the same replay functions and SDK bindings in optimized drivers linked
against release libraries without ThinLTO.

Median of three process P50s in µs per tick. The first pass can overlap
publication. For the last three rows, apply both edits before sampling.
Compare the final column with the before-edit counts in parentheses.

| Replay | Before | First pass | Warm change | Warm restore | Restored entries (before) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Card, 16 tables × 1,024 ticks | 12.9 | 58.8 | 13.4 | 12.9 | 4,096 (4,096) |
| Forge, 4 players × 1,200 ticks | 2.8 | 5.9 | 2.9 | 3.1 | 7,201 (7,201) |
| Bot, 128 × 180 ticks | 79.3 | 166.1 | 82.3 | 78.8 | 362 (362) |
| Planck winch, 435 ticks, probe only for entries | 74.5 | 168.3 | — | 75.5 | 2 (2) |
| Arena 120, 360 ticks, probe at 391 | 527 | 643 | — | 614 | 1,007 (753) |
| Arena 360, same probe | 1,850 | 2,092 | — | 2,077 | 2,534 (1,939) |

Space card passes by 120 ms, winch by 300 ms, take the last three
of four. For Forge and bot allow 600 ms after editing and take the
last three of five restored passes spaced by 200 ms. Repeat the arena
pair after 700 ms. These delays exist only in the measurement. In four
extra card runs, the first fully recovered pass began 392–402 ms after
the first edited pass began, including replay, idle and scheduling time.
A fresh compilation measured 13.1 µs. No deadline is guaranteed.

**Before [closure recovery](#na05--dispatch-saved-closures-across-adoptions).** Arena 360 cost 12.3% more. At tick 391 all 595
extra entries were 573 calls from the behaviour tree into saved closures
and 22 from those closures into actions. Changing only the unit cap
180 → 181 → 180 reproduced the counts. The 120-unit split was 232 + 22.
This accounts for entry counts only. The closure image guard preserves
the selected implementation of the old callable. A reusable definition
alone does not grant active frame authority.

**Other paths.** Interleave the previous and new releases on identical
prebuilt KBC, checked AWFY JIT, CPU 6, four warmups and nine samples.
Median of four process medians in ms for JSON 168.44 → 166.99 and
Storage 137.42 → 138.39. Repeat the more variable cases with eight
processes each. DeltaBlue 36.73 → 36.39, Mandelbrot 31.70 → 31.73,
CD 66.89 → 67.19 (+0.45%). No entry count changed. Keep CD under
observation. Across four interleaved game-tick processes (128 players,
512 ticks, batches 5–10), saved/current after editing measured
1,173/893 → 1,182/873 ns, restored 1,163/861 → 1,162/869 ns.

Four warm-filesystem processes per build linking preverified JSON, CD
and Mandelbrot took 75.34/107.63/4.95 → 75.30/108.40/5.06 ms.
Native bytes were unchanged. Retaining inputs added 30,638/59,288/13,739
net live bytes on the linking thread. This excludes worker allocations
and executable mappings.

**Review and coverage.** Check single-root group refusal and retry on
a new cutoff, borrowed dependency cycles, stale publication and a
pure → nested → pure replacement. Cache the initial loop classification
once. The SDK guarded-write control had a stale physical count on prior
binaries too. Keep exact counts of two on the straight path and three
when calling the extra helper, with the existing effect and trap checks.
Release tests passed for `-p kagari-runtime --lib compact::jit` (16)
and `-p kagari --features jit-entry-counts,aot-build,cancellation,stdlib
--test compact_jit` (85). Full suites and other platforms remain in CI.

#### NA05 · Dispatch saved closures across adoptions

**Decision.** A behaviour tree saves its predicates before a change to
the arena rules. Their definitions, captures and current call targets
can all remain identical while the actor adopts a new publication.
Previously the dispatcher rejected the entire site on image mismatch.
At tick 391 with 360 units this cost 595 extra Runtime entries. The
pre-change trace separates 553 predicate calls, 20 action closures
and 22 inner calls (19 attacks, two buff updates and one pursuit).

[Erlang/OTP 29 code loading](https://www.erlang.org/doc/system/code_loading.html)
distinguishes local code from calls through the current module.
[JVMTI 25 redefinition](https://docs.oracle.com/en/java/javase/25/docs/specs/jvmti.html#RedefineClasses)
preserves active frames across replacement. Kagari keeps the exact
selection of an escaped closure even before invocation. Ordinary inner
calls follow the adopted binding. Neither module age nor bytecode
similarity supplies permission to execute under another selection.

Use the final private handoff's existing frame decision. A terminal
call borrows the live receiver's captures. It cannot allocate, publish
a frame or collect. It can store and trap. Local targets are pinned
by the caller's actual dependencies. Indirect leaves require a live
binding in the caller's group, the right signature and stack credit.
The tag belongs to one defining unit while a receiver or installed
target pins it. The fault site uses that unit's symbols and local
ordinal. No rewrite of a heap object or of a lease is needed.

A framed target can expose roots to GC, create children and allocate
objects with its execution epoch. Require the exact actor row and image
before transferring. The first framed candidate computes a shared tag.
On image mismatch it selects zero, which the scheduler excludes from
all predictions. Terminal arms and indirect leaves use the original
tag. A mixed site can thus read one actor row even when it eventually
takes a leaf. A miss enters Runtime with the original operands. The ordinary
resolver keeps the selected generation and the usual signature checks.
No new flag, cache or per-closure storage was introduced. See the
[ownership contract](architecture/runtime/reload.md) and
[private call requirements](spec/jit.md#runtime-abi-and-safepoints).

**Size control.** Invoke a function parameter with 1, 8 or 9 possible
closures taking an i32. Return either the argument plus a constant
or a struct containing that sum. Compile with `kg build --release
--overflow-checks on` and measure native bytes after linking the same
KBC. Duplicating the row lookup per matched arm added 336 bytes at
eight allocating targets and 208 bytes to CD. Sharing the comparison
but branching per candidate still added 64 bytes at eight. Sharing a
filtered tag changed the allocating series by 0 / −16 / −80 bytes and
the scalar series by −48 / −144 / −112. CD shrank by 96 bytes.

**Arena control.** Compare `0d7ad6200` and this change using the replay
and hardware above, the same optimized SDK driver on both builds, four
fresh processes per build alternating AB/BA. Reset scenario 4 with 60
or 180 units per team, discard 30 ticks, measure 360 and check each
snapshot against the unedited run. Apply frenzy and restore in memory,
then run both sizes in order and repeat after 700 ms. The table gives
medians of process P50s in µs, previous → new. Entries are public JIT
transfers and the probes recorded zero interpreted frames.

| Units | Before edit | First restored pass | Warm restored | Tick 391 entries | Mean entries per warm tick |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 120 | 520.5 → 521 | 631.5 → 570 | 601 → 534 | 1,007 → 797 | 995.7 → 788.1 |
| 360 | 1,841 → 1,840.5 | 2,051.5 → 1,882 | 2,079 → 1,874 | 2,534 → 1,981 | 2,911.8 → 2,292.7 |

Changing just the team cap 180 → 181 → 180 gave the same warm counts.
At 360 units this removes 553 of 595 excess entries on the probe and
86.1% of the excess across the measured window (before-edit mean
2,192.7). The remaining 42 at the probe match the action closures and
inner calls. Keep those frames. No measured saving justifies adding
a separate publication protocol for old generations. Warm execution
remains 1.8% above unedited at 360 and 2.5% at 120. First-pass P95
at 120 still reached 3.34 ms while the worker recovered. Unedited
360 P99 moved 2.37 → 2.40 ms over four runs with overlapping ranges.

**Other paths.** Eight interleaved warm-filesystem links per version
on preverified JSON / CD / Mandelbrot took 76.45 / 104.60 / 4.98 →
75.08 / 106.16 / 5.07 ms. Linking-thread peak net allocations differed
by at most 312 bytes. The timed replay excludes linking. Use the same
checked KBC and CPU 6 AWFY protocol as above.

Median of four process medians (ms) in separate release binaries
was JSON 161.80 → 162.18, DeltaBlue 35.86 → 36.23, Mandelbrot
31.17 → 31.51, CD 65.74 → 67.51 and Storage 132.96 → 136.62.
All public entry counts matched. The [host placement study](#na05--host-layout-across-independent-builds)
below investigates CD and Storage. To separate emitted dispatch from other binary
effects, temporarily select the previous whole-site guard or the
filtered tag at lowering time inside one benchmark executable. Count
dispatch sites during compilation. Interleave six processes per mode
on the same Storage and CD KBC, with no instrumentation in the timed
loop.
Storage emitted zero dispatch sites and took 135.77 → 136.57 ms.
CD emitted six and took 66.82 → 67.00 ms. This isolates the selection
change but does not explain the larger differences between binaries.
No alignment padding or benchmark-specific policy was added.

Across 16 paired game-tick processes, take the median of batches 5–10
per process. After editing the target, saved/current paths measured
1,168/875 → 1,166/900 ns. The direct path slowed 2.8% with identical
entry counts (512 in all 96 batches per build). After restoration the
same paths took 1,173/860 → 1,161/860 ns. Keep the direct-path timing
open. Four Forge pairs kept 7,201 entries, warm restored P50 3.15 →
3.05 µs. The edited pass varied widely (2.8–7.1 → 2.9–6.2 µs,
medians 3.15 → 4.45). A single replay each of card, bot and winch
matched the restored results and counts (4,096 / 362 / 2). These
samples check dispatch only.

**Review and acceptance.** Both reviewers checked the filtered-tag
path. The scheduler excludes zero from predictions and publication
excludes it from closure exports. The mixed dispatch test requires a
framed prediction to survive and an older unpredicted leaf to win.
The SDK checks the retained loop's entry count and original trap
location. A saved allocator uses a private call before publication
and the exact old generation after two edits and a forced collection.
The test rejects the new field handle on the resulting object.
Release samples passed for the 85 SDK Compact JIT tests, 15 Runtime
selection, reentry, tag reuse and reflection tests and the Cranelift
mixed-site test. Both SDK adoption cases also passed without private
entry counts. Structure, Rust and fixture formatting, workspace Clippy
and diff checks passed. Full suites and other platforms remain in CI.

#### NA05 · Host layout across independent builds

**Diagnosis.** Compare `0d7ad6200` with `eb632e59c`. A Storage leaf
builds `[Tree::Empty; n]` with dynamic n. There are 4,096,000 such
leaves per full run and no closure sites. Relink the two release
workers with MSVC `/MAP`. Each reproduced its saved executable's
entire `.text` byte for byte. Changing closure lowering shifted 10,017
Runtime symbols by 112 bytes, including array construction, marking
and private frame publication. The other 1,410 matched Runtime symbols
did not move.

To isolate the host, insert 16, 32, 48, 64 or 144 unused bytes in the
benchmark crate's text with temporary `global_asm!` and verify the
actual symbol deltas in each map. The repeat, mark, collect, reserve
and publication routines moved as requested. Introducing the first
spacer also reordered 360 other matched Runtime symbols relative to
the unmodified link. Varying the spacer from 16 to 32 only shifted
or preserved matched Runtime addresses. Use the same lowering and
KBC. No padding ships. Windows x64, i9-12900K, logical CPU 6, Rust 1.100.1,
Cranelift 0.139.1, warm files, default Cargo parallelism and allocator,
`cargo build --locked --release -p kagari-bench --bin kagari-bench`.
Run serial fresh processes in forward and reverse order. Use
`--overflow-checks=on awfy jit full 4 9 0 true storage 0 <storage.kbc> cd 0 <cd.kbc>`.
Each value is the median of four process medians in ms. Exclude
compilation, linking, observation and warmup.

| Host | Previous | Current | +16 | +32 | +48 | +64 | +144 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Storage | 134.89 | 139.12 | 135.38 | 135.53 | 137.51 | 138.92 | 134.79 |
| CD | 67.92 | 67.44 | 67.24 | 66.46 | 66.94 | 68.20 | 66.37 |

Host layout alone reproduced the Storage difference. CD changed
sign across runs. Its original 2.7% loss cannot be attributed to
closure admission. Relinking the host does not isolate individual
instructions, predictor aliasing or cache events.

**Work removed.** Sample the benchmark worker thread separately
during execution and group PCs by link map. Of 9,285 current Storage
samples, 16.6% landed in `try_array`, 8.6% in `initialize` and 4.2%
in `repeat_ref`. The reference leaf passed a known kind and initializer
through an out-of-line generic layout and fill. Keep both visible to
Rust through the existing checked helpers, as in
[Rust 1.95's typed repeated fills](https://github.com/rust-lang/rust/blob/1.95.0/library/alloc/src/vec/spec_from_elem.rs).
Kagari still reserves an existing GC slot or returns to the collecting
effect. The x64 success path lost the width call, general layout
arithmetic and initializer dispatch. No second allocator or JIT
instruction is needed.

For CD, 6.5% of 8,659 samples hit shared persistent-vector lookup
code and 2.8% hit body resolution. Several instantiations share an
address, so the samples cannot all be assigned to publication.
When publishing n pending frames the Runtime discarded each resolved
body and looked it up again, including as the next caller. Keep the
borrow for this one walk. Root body lookups fall from 2n to one.
Each PC still selects the current ordinary target or checks the
rooted closure's active image, local body and native index. Unlike
[HotSpot 21 deoptimization](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/runtime/deoptimization.cpp#L516-L557),
this is a synchronous walk with a fixed image and preallocated frames.
No body borrow crosses the callback.

Before narrowing the array change, use a separate `jit-dump` worker
with `KAGARI_JIT_METRICS=1`, one warmup and one sample. Storage, CD
and JSON published 162,496 / 58,865 / 591,401 frames in 44,999 /
11,122 / 260,800 chains. The eliminated root lookups (twice the
frame count minus the chain count) are 279,993 / 106,608 / 922,002.
These are derived work counts. They do not measure time per lookup.

Before changing publication, a [Go 1.25.5 span division](https://github.com/golang/go/blob/go1.25.5/src/runtime/mbitmap.go#L1118-L1147)
experiment replaced division on each mark with a page multiplier.
Four pairs gave Storage 115.89 → 115.37 and CD 66.44 → 66.96 ms.
Drop the extra header field. Keep the existing marker.

Generating a 32-byte size-to-class table from the page geometry, as
in [Go 1.25.5](https://github.com/golang/go/blob/go1.25.5/src/internal/runtime/gc/mksizeclasses.go#L305-L333),
removed seven x64 class comparisons but added a dependent load. In
four rounds with publication reuse and cross-crate width inlining,
Storage rose from
109.96 to 115.42–125.03 ms across the four test positions. CD moved
from 65.53 to 64.44–66.15 ms. Keep the original class selection.

**Avoid a VM regression.** Making `ArrayKind::width` inline across
crates let the reference leaf fold its width, but also changed the
interpreter's code. The main loop grew by 448 bytes, inlined the
scalar array store and stopped inlining ordinary target lookup.
In two forward/reverse rounds (CPU 6, one warmup, three samples,
CD VM only), all four placements lost time. The ranges of process
medians grouped by offset were 2,045–2,128 → 2,134–2,168 ms.
Removing the cross-crate hint restored the previous loop size and
both call decisions. It also took Storage JIT from 107.16 to
119.25 ms in a two-pair control. This isolates the scope of the
inlining change, without attributing the loss to any one instruction.

Keep the public width function unchanged. Use Rust's checked
[`Layout::array`](https://github.com/rust-lang/rust/blob/1.95.0/library/core/src/alloc/layout.rs)
for the actual `GcSlot` and `WideElement` tails. The existing slot
size invariant and wide width check still apply. Dynamically sized
scalar formats keep their checked multiplication. The 672-byte x64
reference leaf retained the folded layout while the interpreter
kept its original 36,576-byte span to the next symbol.

**Placement check.** Four forward/reverse pairs at each host shift
using three warmups and seven samples. Offsets are relative to each
build's own unshifted host. Zero comes from the 14-case run. The
three shifted pairs ran together in a separate Storage / CD sweep.

| Shift | Storage `eb632e59c` | Storage typed | CD `eb632e59c` | CD typed |
| ---: | ---: | ---: | ---: | ---: |
| 0 | 138.61 | 109.72 | 67.78 | 65.68 |
| 16 | 132.72 | 107.08 | 65.83 | 64.95 |
| 32 | 133.92 | 109.37 | 65.58 | 63.78 |
| 48 | 135.07 | 108.12 | 65.23 | 64.96 |

Both workloads improved at each position. Within the three shifted
pairs the Storage range was 2.36 → 2.29 ms and CD 0.59 → 1.18 ms.
The work reduction holds across these placements. Placement sensitivity
remains, especially for changes near 1%. Keep the controlled sweep
for such investigations. The workers' text sections measured
21,326,590 → 21,338,478 bytes (+0.056%). The final regular release
rebuild reproduced the measured text section byte for byte.

**Other paths.** Four alternating pairs on all 14 full AWFY KBCs,
3/7 as above. All returned the expected result with full native
coverage and unchanged public entry counts. Geometric mean time
fell 2.30%. Unshifted medians in ms were JSON 162.28 → 162.38,
DeltaBlue 36.98 → 35.60 and Havlak 183.41 → 176.12.
List and Towers changed by +0.19% and +0.05%. The largest increases
were NBody (+1.12%), Sieve (+0.57%) and Richards (+0.54%).
NBody was slower in all four pairs. Repeating these three alone at
all four positions (four pairs each, 4/9) gave unshifted changes of
−1.09%, +1.37% and +0.72%. Across positions NBody ranged from
−1.09% to −0.08%, Sieve −0.34% to +1.85% and Richards −0.68%
to +0.72%. Keep the small Sieve and Richards differences open.

Repeat the two primary workloads under the VM with the same KBC,
CPU 6, two alternating pairs and `awfy vm full 1 3 0 false`. Storage
took 1,070.58 → 980.08 ms and CD 2,068.71 → 2,025.58 ms.
The interpreter regression from the broader inline hint did not
recur. Two pairs cannot establish the size of a lasting gain.

**Acceptance.** Both independent reviewers found no blocker. One
checked publication lifetimes and the final array layout on 32- and
64-bit targets by inspection. The other recomputed the timing, entry
counts and symbol deltas. Existing release tests covered array layouts,
reservation failures, nested collection, tag reuse and parked generations
(15 Runtime tests) and the Compact JIT SDK (85 cases including
reentry, traps and reload). Structure, Rust formatting, workspace Clippy
and diff checks passed. Full workspace tests and other platforms remain
in CI.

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

## W6. Generational and incremental GC

The [collector design](gc-implementation-design.md#target-and-evidence)
owns the mutation inventory, lifetime and rollback rules and
[G0–G6 gates](gc-implementation-design.md#implementation-and-acceptance).
**Active first, 2026-12-24.** Start from `d59036968` with the existing
synchronous full collector. The [server workload](native-execution-architecture-design.md#sustained-server-run)
and AWFY supply controls. W3 and W5 can reuse these results later. Defer
independent Native call, value carrier and scalar replacement work.
Measure survival and dirty destinations before enabling young collections.
Evaluate incremental marking and sweep separately against synchronous
Major with the same Minor policy. Keep compressed references out of scope.

### G0. Full collection control

The [heap oracle](../crates/kagari-runtime/src/heap/verify.rs) replaces
root-address-only stress checks. With a root pointing to a parent and
one child, losing just the child used to pass the root check. A negative
control now exercises that loss. Like [Go 1.24.0 checkmark](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgc.go#L979-L992),
verify reachability separately while the actor is stopped. Gather current
roots after release processing, use independent physical edge decoding and
a visited set, record raw-key owners, code selections and escaped literals
without cloning leases. Recheck occupancy, all reachable addresses before
dereference, edges, root generations and charge. Require exact survivors on
fresh full traces. Runtime tests and scheduled stress share this check.
The provider still owns Native edge projection. External checks on script
results, resource drops and JIT publication cover omissions in the inputs
to the oracle. Do not run it in performance comparisons.

**Method.** macOS 26.6.2 arm64, M1 Max, 10 logical CPUs, 32 GiB, Rust 1.100.0
(0ef1bc386), LLVM 23.1.5, Cranelift 0.139.1, workspace Release, locked
dependencies and default Cargo parallelism. Single-threaded driving, serial
fresh processes, warm files, no affinity, uncontrolled competing load.
Use [GC frames](../benchmarks/README.md#gc-frames) and full AWFY with checked
arithmetic, cancellation off, ordinary unbounded heap, eager JIT unless
specified. Separate compilation, linking, actor setup and warmup. Use
ordinary workers for elapsed time and RSS, timer workers for pauses,
separate intrusive counts for survival and repeated visits. A root slot can
be null. In G0–G1 revisited edge slots count a parent scanned in the prior
cycle, regardless of changes to its children. G2 counts visits from an
old parent. It may have gone untouched through many Minors. G0–G2 clocks
start on heap entry after VM local liveness preparation. Keep maxima and
all emergency stops.
SHA-256 prefixes for the graph KBC and arena source are
`27d39b09ab564dd1` and `88e07ed259b894b3`. For checked full AWFY in
the order below they are `9c5c21cba4fe85d0`, `e0ac53582d1b8ae1`,
`b5888bfe3fecab87`, `08cbb7da99794d75`, `04f3ea166db0927b`,
`55b52a6fc7bd88d1` and `d843eddf189cf0dc`.

The mixed case retains 8 MiB plus a 1,024-slot ring. Each frame allocates
16,384 distinct leaves (256 KiB). Four workers × 25,000 frames after 256
warmups gave 3,116 stops and frame GC P99 **0.849 ms** (process range
0.846–0.850), P99.9 0.888 ms, max 3.111 ms. Keep this case for the 5×
gate. The same churn at 150 MiB (6,553,600 distinct leaves, 157,311,008
bytes retained in all) gave 2,064 full stops in 4 × 310,000 frames after
2,048 warmups. Stop P50/P95/P99/max **17.781 / 18.404 / 18.930 / 24.654 ms**.
Frame P99 was zero because fewer than 1% of frames collected. Frame P99.9
was 17.758 ms. Trace took 80.45% and sweep 19.54% of stop time. Peak charge at
a stop 314,622,016 bytes, timer process peak RSS 338.63 MiB. One-minute
load averages at launch ranged from 3.68 to 13.52 after builds. No other
project build ran during these samples. Remeasure with alternating pairs
at each decision. These observations cannot establish another target's
latency.

Full AWFY, three warmups and seven samples. Release is the median and
range of four fresh process medians in ms. The timer column uses a separate
seven-sample process. The share sums timed stops over measured execution,
including diagnostic output in the denominator. In particular many short
collections perturb this denominator. Use the separate one-sample census
after the same warmup for allocations and for fresh survivors divided by
new objects in completed collection intervals. No Richards collection
fell inside that census window. Only the timer sees its four stops.

| Case | Release ms (range) | Timer ms | Stops / share | Mean root slots | Objects / bytes per call | Fresh % | Revisited % |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Richards | 48.52 (48.51–48.64) | 49.33 | 4 / 0.01% | 15.0 | 3,600 / 176,000 | — | — |
| List | 26.22 (26.09–26.57) | 27.62 | 39 / 0.04% | 29.5 | 46,501 / 1,488,016 | 0.10 | 0 |
| DeltaBlue | 33.11 (32.92–33.20) | 34.47 | 70 / 13.92% | 48.3 | 780,388 / 25,289,936 | 27.61 | 60.95 |
| Storage | 126.63 (125.18–127.47) | 178.15 | 7,000 / 18.73% | 57.0 | 5,462,001 / 346,432,016 | 51.30 | 0 |
| CD | 67.46 (67.19–67.84) | 100.66 | 4,585 / 10.57% | 57.1 | 3,282,842 / 116,044,808 | 14.55 | 61.63 |
| JSON | 165.47 (164.83–166.33) | 184.00 | 1,400 / 3.94% | 85.0 | 1,606,100 / 40,934,400 | 36.44 | 16.45 |
| Havlak | 166.12 (160.02–170.38) | 169.10 | 446 / 26.64% | 51.6 | 6,515,946 / 262,915,728 | 24.69 | 76.76 |

With no fixed graph and rings of 1 / 1,024 / 8,192 / 65,536 entries,
fresh survival was 0.006 / 6.90 / 66.65 / 66.66% over 120 frames after 24
warmups. Stop P99 was 1.50 / 3.75 / 19.88 / 153.46 µs (12,003 / 13,242 /
15,996 / 2,001 stops, three workers × 4,000 frames after 256 warmups).
At 1 / 16 / 64 MiB plus the 1,024-entry ring the stop medians were
0.103 / 1.717 / 6.964 ms over 5,862 / 375 / 93 stops (three workers ×
8,000 frames after 512 warmups). Use the larger 150 MiB sample for tails.

**Other paths.** Four ordinary workers × 25,000 frames after 256 warmups
gave 1.92 / 2.06 s per worker at 8 / 150 MiB, peak process RSS
33.06 / 329.83 MiB. Median KBC install including JIT 5.18 / 5.21 ms,
graph setup 3.30 / 61.47 ms. The 150 MiB median frame (including all stops)
took about 53 µs for 16,384 allocations plus ring writes and loop
work. At zero resident MiB, one ring slot, the same churn took 1.30 s.
One-minute load ranged from 16 to 42 after builds. On a smaller 1 MiB
case, 4,096 allocations per frame and 1,024 retained, VM / tiered JIT
took 258.6 / 28.2 ms (three processes × 1,500 frames after 128 warmups).
At 65,536 old field writes per frame with 1 MiB of targets, four × 1,024
frames took 85.74–86.18 ms per worker with no collections.

The [service loop](../benchmarks/examples/game_tick/README.md) with
four actors, 128 players, 200,000 ticks and seed 271 matched Rust on all
scores and final states. Separate 64-tick probes verified JIT frames.
After 16,385 ticks, JIT / scoped Host tick P50 was 3.88 / 5.88 µs, P99
4.42 / 6.50 µs, max 121 / 63 µs. A separate arena drove four actors ×
1,024 players without / with reload every 2,000 measured frames.
After 512 warmups, four workers × 25,000 frames gave GC P99 34.96 /
35.17 µs (32,016 stops each). Median publication including compilation
was 291 µs and first adopted frame 67 µs across 48 reloads on ordinary
workers. Two longer runs of 500,000 frames each took 10.46 / 11.08 s in
actor calls with 0 / 249 updates. RSS sampled by ps every 250 ms was
33.4 / 34.0 MiB at first steady sample, 41.1 / 42.0 midway, 48.5 / 49.0
at peak. The sample vector writes 15.26 MiB across each run. No excess
growth visible at this resolution. These separate controls cover W6.
The combined multi-generation server and reloadable DLL campaign remains
with NA09.

**Review.** The independent safety and performance reviews found that
two join tests bypassed actor literal attachment and the previous timing
probe included the oracle. Reproduced both join failures, attached the
tables before publication and kept the half-chain check as untimed stress.
Require the stopped heap and no address reuse for post-trace inspection.
Compare the exact Arc selection, script admission and pending owners
without extending their lifetimes. Reset counts per attempt. An injected
mark failure and weak panic now leave exactly two roots and one edge in
the next successful sample. The Result failure test first rejected
`core::result` imports. Its partial foundation omitted `alloc::string`.
Use the shared core providers and linked entries throughout, with the
defining body's local index for the trap check. Keep all payload, failure
and release assertions.

Rechecked the full and mixed timers with setup excluded from the entry
counter. Against the initial 18.926 / 0.883 ms P99, the repeated results
above give 18.930 / 0.849 ms. The driver saves the exact arena source for
both workers and distinguishes total frame time from total GC time. Its
eager probes covered each input and two successive reloads without VM
fallback. Subsequent comparisons use the finalized workers including this
untimed probe mode. Both reviewers rechecked their respective fixes.

Local checks include heap, Native trace, arrays, Result, closure ownership
and JIT roots (57 tests plus the ignored half-chain run separately),
the verification driver's reload (4 seeds × 32), async/reentry (4 seeds)
and reload soak (40 revisions under 2 MiB) with 749 stress collections
in total. All passed. ARM64 macOS runs VM and Cranelift JIT. Windows
x64 DLL execution and broader workspace and platform matrices belong to CI.

Strict-provenance Miri on nightly 2026-10-22 targeting Linux x64 passed
the transitive-loss control, private string rollback and traced Native
replacement. The pinned toolchain warns about a pre-existing Sema trait
recursion depth. Fixture format, structure, Rust format, workspace and
diagnostic Clippy, local links and diff checks passed. G0 is complete.
G1 owns all store producers and layout, still with full collection only.

### G1. One post-store barrier

Keep synchronous full collection on both sides of the comparison. A store
to slot 0 and then slot 128 of one old array must publish two dirty cards
and just one parent. [Lua 5.4.9](https://www.lua.org/source/5.4/lgc.c.html#luaC_barrierback_)
revisits changed black parents. Here even a white old parent can be the
sole path to a young child. Follow the joint store responsibility of
[OpenJDK 21u](https://github.com/openjdk/jdk21u/blob/master/src/hotspot/share/gc/z/zBarrier.cpp#L241-L259)
without concurrent exchange or colored references. Like
[Go 1.24.0 typed moves](https://github.com/golang/go/blob/go1.24.0/src/runtime/mbarrier.go#L133-L162)
keep bulk movement and barrier inseparable. The stopped actor permits
recording the destination after a successful write. There is no concurrent
reader or pre-write shading requirement.

Share the ordinary and indexed store decision in physical lowering.
Emit card writes in line, with a cold C leaf on first parent registration.
The leaf must work for a retained body with no allocation privileges, even
inside pending private calls. A failed log cannot replay the write. Block
reservations through the next rooted full trace. Keep physical layout
checking and card initialization in the Runtime array owner. Use spare
page header space for the sweep projection and publish ages only at commit.

The audit found one independent assembly field store and the reference
case of array set. Exiting to Rust for both on every write cost 33.9%
on the 1 MiB VM graph. ARM64 now tests existing flags and, for a queued
large array, the destination card. Leave before the store on a required
Host check or metadata change. This keeps every log and card transition
in Rust for this backend. A Native leaf move can also fail to log. Renew
the raw heap projection after the borrow and revoke its inline ceiling
on failure, including under pending calls. The other bounds remain valid.
The [Native linker](../crates/kagari-runtime/src/native/binding/link.rs)
selects generated range moves only for nonzero root-free elements.
All managed copies, shifts, fills, swaps and Buffer moves use Runtime
destinations. Construction after reentry reuses the checked element
setter. Fresh, uninterrupted tail writes and removal of captures need
no barrier. Script results and captured cells use the field setter.
Traced Native replacement protects the displaced value before assignment
and records the owner under the same exclusive heap loan. Static and
parked roots stay with the root walk. Page ages exclude the uninitialized
string reservation. Full collection resets all survivor cards after log
failure, including those of parents missing from the log. Diagnostic
census uses precommit age and marks, removing G0's previous-address set.

**Generated code.** One clean-old bit makes first registration a byte
load and a bit branch after the field store. The other old state denotes
log membership. For arrays, reuse the checked length where available.
Masking the three low bits selects carded old arrays with one unsigned
comparison, separately from first registration. Do not suppress card
writes on a repeated parent. A separate Cranelift dump with ordinary
inline allocation and counters off, disassembled with LLVM 22.1.8 on
arm64, gives the following totals over generated functions. Count
indirect calls and SP-relative single-register load/store sites including
cold paths. These are static sites, not dynamic spill counts.

| Program | Code bytes G0 → G1 | Indirect calls | Stack accesses |
| --- | ---: | ---: | ---: |
| List | 13,504 → 13,504 | 78 → 78 | 138 → 138 |
| Richards | 27,696 → 31,460 | 142 → 194 | 287 → 312 |
| DeltaBlue | 131,288 → 135,212 | 748 → 806 | 1,870 → 1,909 |
| Field mutation | 576 → 660 | 2 → 3 | 3 → 8 |
| Ring churn | 708 → 792 | 3 → 4 | 9 → 11 |

Neither graph loop accesses the stack on its hot path. Field mutation
uses `str; ldrb; tbnz`. Ring churn also tests allocation shape and
stores the card byte on the large path. The callback uses the platform
C ABI. Native artifacts must be rebuilt. The portable program is unchanged.

**Barrier control.** Same G0 machine, flags, warmup and inputs, alternate
fresh process order on every pair. Time execution only. For
`links 1 65536 65536`, allocation pressure in setup forces
full promotion (five collections building the graph, three during the
extra allocation loop) before 1,024 frames without warmup.
Across ten pairs, median first-write cost was 1.351 → 3.579 ns
per store, then 1.299 → 1.270 ns on repeat frames. These include indexing
and reads. Independent counts found 65,536 registrations on frame zero,
none on frames 1–3 and no intervening GC. One checked AWFY census after
three warmups gave 0 / 0 / 93,850 / 6,000 / 64,022 / 1,200 / 49,161
registrations in G0 table order. Even without registrations the added
branches, call sites and layout can change speed.

Four pairs on the 8 MiB mix took 1.911 → 1.953 s per 25k frames on
average (+1.88% median paired, +1.67 to +3.47%). Median install was
5.26 → 5.32 ms and setup 3.37 → 3.43 ms, peak RSS 33.16 → 32.97 MiB.
Separate timers recorded 3,116 stops each and frame GC P99 0.857 →
0.873 ms, P99.9 0.886 → 0.886 ms, max 1.547 → 1.008 ms. Four pairs
with 1 MiB, 1,024 slots and 4,096 allocations (128 warmups, 1,500
frames) gave VM +1.43% (+1.32 to +1.55%) and tiered JIT +1.82%
(+1.70 to +2.75%).

Release deltas are median pair ratios with full observed ranges.
The first three use eight pairs, then six from a second build of each
tree in a separate directory. Remaining cases use six pairs. One-minute
load at batch boundaries ranged from 4.8 to 59.4. No builds overlapped.

| Full AWFY | G0 → G1 ms | Δ % (range) | Independent build Δ % (range) |
| --- | ---: | ---: | ---: |
| Richards | 49.14 → 43.03 | −12.49 (−12.74 to −11.04) | −12.75 (−13.00 to −10.13) |
| List | 26.43 → 26.46 | +0.02 (−0.94 to +0.52) | −0.51 (−2.92 to +0.06) |
| DeltaBlue | 33.07 → 34.06 | +3.02 (+2.68 to +3.81) | +2.82 (+2.16 to +6.08) |
| Storage | 126.09 → 137.19 | +9.17 (+5.44 to +12.34) | — |
| CD | 67.39 → 69.92 | +4.14 (+2.08 to +5.37) | — |
| JSON | 164.21 → 168.12 | +2.28 (+2.11 to +2.81) | — |
| Havlak | 158.40 → 175.49 | +9.91 (+5.92 to +13.42) | — |

The one-slot ring (256 warmups, 25k frames, six pairs per build)
regressed **9.80%** (8.71–10.72%) and **10.25%** (9.74–11.21%).
Peak RSS 16.56 → 16.73 MiB in the first build. Frame medians grew
51.792 → 56.917 µs. Four timer pairs at load 3.8–4.5 recorded 100,024
full stops per side. Mean GC per frame grew 1.407 → 1.522 µs, stop
P99 1.542 → 1.667 µs, max 186.584 → 29.500 µs. These separate builds
locate most of the loss outside the collector. The one-slot array never
needs cards, yet each store checks shape and membership. Testing LARGE
first still cost 11.05% in four pairs. Discard that change. G3 must
examine the combined inline charge, allocation and store loop, repeat the
synchronous barrier comparison on DeltaBlue and check log capacity and
RSS after dropping a heavily mutated graph. Neither gate is cleared here.

In four separate timer pairs, exclude sample zero to separate warmup
records. Over the remaining six invocations, median process mean sweep
in ms was 0.135 → 0.460 (DeltaBlue), 1.858 → 4.465 (Storage), 0.583 →
1.391 (CD) and 1.527 → 3.731 (Havlak). Storage visited the same 14.319M
slots in 1,000 collections. Havlak changed from 66 to 59.3 stops per
call. The G1 totals include age publication, card storage and resulting
schedule changes as well as the instructions on the store path.

**Review.** The independent safety review found that a failed post-store
append could make an impossible allocation run GC and fail with the wrong
error. Reproduced with 2,049 bytes on a 2,048-byte heap and a failing
mark stack. Reject the request first. The next admissible poll still
takes the required full path. Test two different cards in a single
generated block, also denying Host retention before either write.
The architecture review removed double card clearing after failed
logging. Full collection resets queued page flags through the log and
resets individual survivors in sweep. Dead large arrays need no reset.
Both changes were re-reviewed. The apparent second size-class scan for
card eligibility already compiled to size/alignment checks.

Local G1 coverage passed. The GC-stress Runtime selection covered 66
cases including failed log growth after leaf moves, page reservation,
overlap, array and Buffer boundaries, reentry, and ARM64 stop/retry.
The G0 verification workloads completed 749 collections. Three
strict-provenance Miri cases covered card ranges and rollback, holes
and traced Native mutation. Selected Compact JIT integration (30),
Cranelift bank/Buffer (2) and LLVM 22.1.8 offline checks (3) passed.
The latter link Windows x64 and run the checked IR on the local ABI.
The existing build fingerprint covers both producers and Runtime.
Native Windows execution, full workspace tests and exhaustive matrices
remain with CI. Structure, format, workspace and diagnostic Clippy,
links and diff checks passed. G2 may now reclaim young objects under
controlled activation.

### G2. Young collection and synchronous Major

Use the G1 ages and log. For a rooted old array with a write at slot 128,
visit its last card and the young graph from that card. Do not enqueue the
other old elements. Preserve a young chain even when only an unreachable
old parent points to it. Reclaim that floating graph on a fresh full trace.

[Lua 5.4.9 youngcollection](https://www.lua.org/source/5.4/lgc.c.html#youngcollection)
bounds nursery sweeping and keeps a separate finalizable list. Use old
boundaries within the existing individual and Native vectors. Lua can
relink objects, while Kagari must keep page addresses and generated slot
projections stable. Like [Go 1.24 span sweep](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgcsweep.go#L612-L645)
turn mark results into allocator state while storage is exclusively owned.
Union the old bitmap for a Minor and exclude the uninitialized string
reservation. Bound page work by the range around the allocation boundary,
including a sparse page from the instant its bitmap is exposed to JIT.

Before changing storage, a bounded partition model enumerated all ordered
boundaries through six owners. Check identities, membership and availability
against independent sets for allocation/advance (336), releasing a private
slot (798), retaining a partial or full page or removing it during Minor
(71,264 including private cases), and taking one frozen owner (546).
This checks the swaps only. The heap oracle and direct tests own the
physical and lifecycle evidence.

[Go 1.24 finalizers](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgcmark.go#L299-L312)
need their dependencies retained. Kagari detaches all affected Native
payloads first and never lends their edges to script during destruction.
Keep weak metadata alive until indices and storage agree. Use
[Rust 1.100 HashMap extraction](https://github.com/rust-lang/rust/blob/1.100.0/library/std/src/collections/hash/map.rs#L779-L823)
to detach values without invoking Drop in the middle of removal. Preflight
retirement capacity before the external weak callback. Drain after commit,
containing each unwind and preserving the first for propagation.

One weak table implementation owns both its map and its new-key list.
Keep key kind implicit in the table. A mixed vector needs a discriminant
and padding for each slot and has to dispatch a second time to remove it.
Per-table lists use one word per registration and permit a tight upper
bound on each retirement buffer, at the cost of two additional vector
headers when all three tables exist. The closure leaf's existing space
check covers the log. No post-publication logging failure is needed.
Use a temporary Runtime build feature `gc-generational` for G2 comparison.
Keep the synchronous full fallback and remove the rollout switch in G3
after acceptance.

The G2 trial uses 256 KiB from the last committed charge, derived at
safepoints including direct allocation. After each Minor, run a fresh
synchronous Major at old growth of max(last retained, 1 MiB) or total
allocation of max(4 × last retained, 2 MiB). This finite volume releases
an abandoned graph under continued zero survival. Hard pressure, explicit
requests, image literal pressure and missing dirty records go straight
to full collection. G3 owns calibration and default activation.



**G2 review.** Independent safety and architecture reviews identified
duplicate spare-page credit. After one full sweep, 8,208 bytes in the
16 B and 32 B classes covered two spare pages. A Minor with 4,128 new
live bytes in the 48 B class counted the same old active slots again.
The regression reproduced four spare pages (16,384 B) for 12,336 B
of live payload slots. Minor now credits only promotions. A private
reservation holds its page without contributing credit. Keep existing
holes ahead of spare pages. This preserves the bound without tracking a
separate balance. The case now passes. Four alternating pre/post pairs
at loads 11.8–17.6 gave mixed elapsed +0.96% (+0.01 to +1.19%) and
short churn +1.26% (−1.46 to +1.64%). No added reuse state.

Clear surviving shared binding marks during reverse removal. This deletes
the successful path's next whole-table reset and retains rollback cleanup.
Stop root enumeration at the slab's live count. A released high-water
suffix no longer needs a walk once all live handles have been seen.
The independent handle count still scans every entry. Compare exact
precommit ages, charges, owners, log order, flags and card contents on
abort. Check all retained queued parents after commit, even if no root
reaches them. Both reviewers checked the fixes.

The [card scenario](../crates/kagari/tests/fixtures/aot/root.kgr) uses
an 8,704-byte limit. A second wide allocation cannot fit. Reuse the
same actor and write new arrays at slots 63, 64 and 128 on three cards,
then allocate and read all results. Even retaining the partial first call,
the retry fits in 8,312 bytes. Check native entries and actual Minor commits
at every stress request. The SDK test dependency activates the G2 rollout
for Windows deployment tests too. Counting only scheduled opportunities
would let an all-full build pass. The intrusive object census now includes
retained old objects and separates card search, dirty cards and clearing.
For example, the mixed probe (24 warmups, 150 frames) scanned six roots,
one logged parent and 1,024 old-parent slots per Minor. Each examined and
cleared 16 card bytes. The final census retained 449,880 objects including
1,024 promotions from 16,384 allocations.

**Paired G1 → G2 after review.** Same G0 machine, toolchain, checked KBC,
warm cache, probes and alternating order. Four fresh processes per side
per mode, 25,000 JIT frames after 256 warmups (2,048 at 150 MiB).
Compare elapsed time without diagnostic instrumentation. Host one-minute
load ranged from 4.0 to 12.1. No project builds overlapped these runs.

| Workload | Median B/A (range) | Peak RSS MiB A → B | Frame P99 µs A → B |
| --- | --- | --- | --- |
| Short churn | 0.997 (0.990–1.003) | 16.70 → 16.81 | 60.625 → 60.292 |
| Mixed 8 MiB | 0.776 (0.774–0.781) | 33.06 → 27.19 | 922.833 → 60.291 |
| Retained 150 MiB | 0.734 (0.728–0.739) | 330.02 → 210.53 | 69.583 → 57.750 |
| VM 1 MiB, 1,500 frames after 128 | 0.978 (0.977–0.980) | 14.39 → 14.05 | 270.333 → 297.333 |
| Tiered, same | 0.836 (0.834–0.844) | 17.30 → 16.88 | 117.208 → 146.292 |

The 150 MiB install took 5.40 → 5.41 ms and setup 63.15 → 107.16 ms.
Separate timers saw 100,000 Minors with P50/P99/P99.9/max
6.292/6.667/8.916/44.917 µs.
Full stops fell from 164 to 40, median 17.676 → 19.649 ms,
max 19.393 → 22.167 ms. No Major tail estimate. Peak charge at
stops 300.24 → 187.89 MiB. For 100,000 mixed frames GC P99 was
871.084 → 7.375 µs, P99.9 923.041 → 1043.166 µs and max
1097.875 → 1178.333 µs. 776 full stops remain.

Before the spare fix a 150 MiB Minor reached 6.330 ms (6.327 in
sweep, 130 pages, 1,024 edges). Keep this outlier distinct from the
steady distribution. After the fix, setup allocated a 6,553,600-element
array and took a 6.12–6.17 ms Minor followed immediately by a full retrace. The next
400 Minors examined and cleared 40,960,000 card bytes each way for
102,400 dirty cards. G3 must investigate guaranteed duplicate traces,
the large clean search and churn relative to G0. Include VM preparation
and aggregate contiguous stops within each rooted poll in the next timer.

Local acceptance passed. Runtime selections covered 74 cases under
rollout and 72 under full control. The 100 × 4,096 chain alternated
three young stops and a full trace. The G0 verification runs completed
753 scheduled collections. Eight strict-provenance Miri cases passed
before credit and verifier fixes and six focused retries afterwards.
The selected 30 Compact JIT, two Cranelift, three LLVM example tests and
four deployment/route cases passed. LLVM 22.1.8 linked Windows images
locally. Real Cranelift and LLVM Windows DLL execution, workspace tests
and exhaustive matrices remain CI-only. Structure, fmt, workspace and
diagnostic Clippy, fixture formatting, changed links and diff checks
passed. Independent native payload projection still depends on the
provider, with a trace-unwind test through an unrooted old owner.

### G3. Pressure, write costs and activation

Four paired release processes (G0 vs G2, the same AWFY inputs and flags,
three warmups and seven samples, load 2.1–2.9 at batch boundaries) found
Richards −12.47%, List −1.36%, DeltaBlue +9.01%, Storage +76.15%,
CD −1.62%, JSON +6.04% and Havlak +17.30%. A separate census in Storage
found 1,321 Minors retaining 100% of 5,460,520 allocations in completed
intervals. A growing tree connects new limbs to older parents. Even a
dropped tree can retain a new limb until Major. Total reference visits
rose from 14.32 to 32.49 million and page acquisitions 42,999 → 76,624.
Three paired timer processes (mean of six calls after discarding the
first measured one, median across workers) saw 31.18 → 89.31 ms GC per
Storage call, 4.55 → 6.44 ms on DeltaBlue and 41.85 → 54.38 on Havlak.
Exclude timer output from all throughput claims.

[Lua 5.4.9](https://www.lua.org/source/5.4/lgc.c.html#stepgenfull)
detects major collections with poor yield during graph construction.
It can temporarily leave generational mode. Kagari can vary the interval
within one shared trace. Compare bounded young intervals, reuse existing
post-stop charges and identify unavoidable full triggers before visiting
the same graph twice. Keep hard admission independent.

The G1 arm64 loop pays a mask, compare and two branches on a repeated
store even for a small queued array. [OpenJDK 21u arm64 ZGC](https://github.com/openjdk/jdk21u/blob/master/src/hotspot/cpu/aarch64/gc/z/zBarrierSetAssembler_aarch64.cpp#L488-L503)
uses a single masked gate before recording or calling a leaf. Kagari
needs no pointer coloring or thread-local relocation state. Use the
unused combination of the two existing age bits for a queued carded
array. One bit says whether any recording is needed, the other whether
the parent is queued. First registration derives subsequent work from
the immutable layout. A queued ordinary object can bypass all recording.
A queued large array must still update its destination card.

On the same synchronous collector, compare the G3 emitter with only
[the access lowering](../crates/kagari-codegen/src/compact/physical/access.rs)
restored from G0 in an isolated source archive. All other barriers,
headers and code generation options match. Neither control can select
Minor. In six alternating release pairs, List +0.08% (−0.32 to +0.59),
Richards −12.36% (−14.63 to −9.56) and DeltaBlue +2.02% (+1.74 to
+2.94) separate generated store costs from the difference to G0.
Repeat against the selected emitter before rollout.

Avoid adding a second header projection. An experimental combined
length and flag load removed a load but left churn +9.77% against
G0 in four pairs. Outlining the nested path added a jump (+10.70%).
[OpenJDK 21u TLAB](https://github.com/openjdk/jdk21u/blob/master/src/hotspot/share/gc/shared/threadLocalAllocBuffer.inline.hpp#L35-L47)
compares remaining capacity before advancing a pointer. Testing an
equivalent non-wrapping remaining charge in five pairs left +10.60%.
Combining that with an entry guarantee tying a legal inline epoch to
reservation authorization left +9.36%. Keep both existing guards.
Load fell from 59.2 after the build to 21.2 during these trials. Use
later matched tests for acceptance.

The 256 KiB churn census shows 58–65 page attachments and the same
number of reservation misses per 16,384 allocations. With almost
nothing promoted, a full page of garbage is immediately detached and
the next allocation again requires a stateful transfer. V8 in Node
22.14.0 [keeps an empty young page](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/heap/minor-mark-sweep.cc#L775-L784)
unless the [space exceeds its target](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/heap/new-spaces.cc#L861-L869).
Test the mechanism inside the existing page partition. Kagari shares
pages across ages, so cap Minor reuse at the last young allocation
volume up to one budget. Subtract all untouched available pages,
including holes, across classes before retaining newly vacant pages.
Unspent old spares may exceed a smaller later allowance but then no
new spare is added. Full sweep resets the allowance to surviving small
slots. Never allocate extra pages for reuse or grow the shared pool.

[G1 in OpenJDK 21u](https://github.com/openjdk/jdk21u/blob/master/src/hotspot/share/gc/g1/g1RemSet.cpp#L521-L546)
skips clean card words before examining individual bytes. Use checked
slice comparisons on complete groups in the actor. There is no concurrent
card writer, no address alignment requirement and no need for another
index. Include sparse and dense card tables and a partial tail.

**Young budget comparison before page reuse.** Same G3 flags, release
and timer workers as G0, Cranelift JIT, overflow on. Three alternating
AWFY pairs per variant (3 + 7, identical KBC). Four alternating pairs
per graph, 8,000 frames per process after 256 warmups or 2,048 at
150 MiB, 16,384 allocations per frame. Each pair uses the 256 KiB
variant as A. Load 1.6–14.6. Ratios are medians of per-process B/A.

| KiB | Storage | CD | JSON | DeltaBlue | Havlak | 150 MiB execution (range) | Minor n / P99 / max µs | Peak RSS MiB |
| --- | ---: | ---: | ---: | ---: | ---: | --- | --- | ---: |
| 256 | 1 | 1 | 1 | 1 | 1 | 1 | 31,988 / 6.88 / 48.54 | 210.0 |
| 512 | .825 | 1.009 | .991 | .986 | 1.053 | .958 (.955–.960) | 15,988 / 9.50 / 50.00 | 190.8 |
| 1,024 | .649 | .968 | .966 | .961 | .991 | .946 (.923–.952) | 7,988 / 15.92 / 199.42 | 181.3 |
| 2,048 | .612 | .975 | .955 | .923 | .969 | .974 (.966–.977) | 3,988 / 25.38 / 176.54 | 177.4 |

At 1 MiB, time ratios for rings of 1 / 1,024 / 8,192 / 65,536 slots
were 1.010 / .966 / .726 / .892. At 2 MiB they were 1.009 / .949 /
.685 / .600, but the wide ring's peak charge rose from 5.5 to 10.5
MiB and peak RSS from 21.6 to 26.8 MiB. Storage Minor survival fell
from 100% at 256 KiB to 66.1%, 32.9% and 16.5% respectively. The
8 MiB mixed graph reached frame GC P99 9.46 / 12.83 / 21.71 µs with
the three larger budgets. Use 1 MiB for the page-reuse trial to bound
idle space and check the sensitivity to a further doubling. Twelve
150 MiB Major samples per side at each setting only support reporting
individual spikes, up to 21.62 ms among the larger settings.

**Isolation.** With the 1 MiB budget unchanged, four pairs × 25k,
256 warmups (load 9.9–18.1) found an elapsed ratio of .849
(.848–.852) for churn and .862 (.860–.871) for mixed when reusing
vacant pages. In the same mixed test with timers frame GC P99 fell
13.21 → 8.08 µs. The 120-frame census after 24 warmups saw 64.91 →
9.44 new attachments and reservation misses per churn frame. Peak
backing minus charge after a stop rose from .035 to 1.035 MiB.
Ordinary worker peak RSS stayed 17.6 MiB. Storage attachments fell
59,789 → 34,305, misses 11,838 → 6,700, peak slack .46 → 1.12 MiB.
Havlak attachments fell 14,469 → 12,899 at almost the same 5.99 MiB
peak slack. Separate fragment accounting uses `JIT_SPACE` backing
minus live bytes and the private reservation. This includes unoccupied
slots and page headers, distinct from process memory. Switching
allocation between two classes now tests the shared cap, reuse with
no charged survivors and release on the next full trace.

Compare 64-card clean-group skipping independently, four pairs × 2,400
frames, 256 warmups, load 7.4–9.9. On a 6,553,600-slot ring, search
102,400 card bytes and visit only the changed destinations. Minor
median fell 286.10 → 252.88 µs, P99 308.25 → 297.92 µs, max
393.83 → 338.88 µs (2,384 Minor-only stops per side). Frame time
ratio .964 (.955–1.000). With dense 8,192 and 1,024-slot rings it
was 1.000 (.997–1.003) and 1.003 (.946–1.005). Keep the skip without
changing the log or reset rule. The retry case now crosses a whole
clean group and reaches the only occupied slot on the final card.
Against G0 the two changes together gave a churn ratio of .942
(.933–.946, six pairs × 25k, load 18.1–24.4).

**Selection after reuse.** Four alternating pairs at 1 and 2 MiB
(load 3.6–16.8, warmups and sample counts above) changed the tradeoff.
At 2 MiB, relative to 1 MiB, Storage took .850 (.845–.855), JSON .989,
DeltaBlue .960, CD .958 and Havlak .979 (.972–1.012). Churn took
1.001 (.994–1.004) and mixed .989 (.982–.995). Mixed frame GC P99
rose 8.08 → 11.92 µs. The largest 2 MiB Minor was 2.319 ms, including
2.289 ms tracing 1,024 edges in 16 dirty cards. Wall clocks alone cannot
distinguish preemption. Keep it in the sample. In four pairs × 8k after
2,048 warmups the wide ring took .643 (.632–.654), frame GC P99
466 → 320 µs at a cost of 21.7 → 27.0 MiB peak RSS. The 150 MiB graph
took .954 (.944–.974), RSS 181.5 → 177.6 MiB and Minor-only stop P99
11.29 → 15.46 µs. Select **2 MiB**. Do not preallocate this space.
Remove the G2 rollout feature, the old full-only threshold hysteresis
and its test-only selector. Preserve forced and explicit full collection,
hard pressure at one byte over quota, and saturation at representation
bounds. The same floor on large projects is unrelated to executable
validity or a Host's hard limit.

**Drop control.** Run `gc jit drop 50000 0 150 1048576 16384` with
the graph KBC. Verify the million aliases before replacing all roots
on frame zero. In three 1 MiB diagnostic trials the first Minor
processed 1,048,577 parents including the ring. At frame 2,255 full
collection left 64 charged bytes and two attached pages, but the
parent buffer still had 2,097,152 slots (16 MiB). Ordinary peak RSS
214.2–215.0 MiB and final median of five 50 ms samples 207.8–208.5.
Separate `vmmap -summary -wide` snapshots at about 2 and 4 seconds
in a 185k run show 118 MiB resident in empty MALLOC_SMALL regions
and 58.1 MiB in empty MALLOC_LARGE. Report both process RSS and the
backing that the actor can actually release. Do not purge an embedding
process's allocator. Like [V8's empty slot-set release](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/heap/remembered-set.h#L204-L211),
free dead recording storage at its owner. Kagari drains a single
vector at commit. Release it without allocating when the capacity
in bytes exceeds the whole surviving charge. Never release a pending
entry on failed preparation.

**Fixed-interval control.** Use the G0 machine, profiles, workloads and
preparation. Rebuild G0 (`d104d5099`) with the same frame driver and
timer boundary. From G3 on, count local liveness preparation and
all transactions within one rooted poll as one pause. Subtract only
diagnostic output. [Pending JIT frames](../crates/kagari-runtime/src/vm/jit.rs)
are published before entering this poll. That work and bank refresh
on return remain in elapsed time. The runner rejects an inconsistent sum. Ordinary workers
contain no timer or census. Compare paired elapsed times including
all stops. Load averages are one minute.

In three alternating 50k-frame drop pairs with no warmup (load
17.8–25.9), G0 reclaimed the graph on frame 332, G3 on frame 2,283.
Both left 64 charged bytes and two pages then. G3 released the full
16 MiB parent buffer and ended with four slots after further mutation.
The first Minor in frame 3 cost 4.98–5.10 ms for the burst. Largest
stop 18.56 → 9.81 ms. The later reclamation is the finite volume
tradeoff. Ordinary peak RSS sampled at 50 ms was 383–398 → 215–218
MiB and median of the last five samples 382–383 → 209–211 MiB.
At four seconds in separate 185k runs, empty malloc regions retained
347.5 → 178.3 MiB resident, physical footprint 114.8 → 87.3 MiB.
Releasing owned space does not force an RSS drop.

In ten synchronous pairs at the selected floor, generated barrier
deltas were −12.33% (−13.43 to −9.69) on Richards, −0.13% (−2.20
to +0.31) on List and +1.73% (−2.38 to +12.86) on DeltaBlue. Four
further pairs gave +0.77% Storage, +0.73% CD, +0.31% JSON and +0.52%
Havlak. Load 4.3–12.6. The two controls have identical allocation
lowering. Disassembled JIT code sizes match the selected build with
emission enabled, including 31,460 / 13,504 / 135,176 bytes in the
three gate cases. The checked indexed churn body grew from 708 to
788 bytes without stack traffic in the hot loop.

The one-slot churn control, eight pairs × 25k after 256 warmups,
took .944 of G0 time (.933–.976), peak RSS 16.86 → 18.64 MiB.
Ordinary frame median / P99 moved from 50.71 / 54.63 to 45.79 / 61.54
µs. Mixed, four pairs with the same counts, took .674 (.670–.679),
peak RSS 33.06 → 27.12 MiB. Mixed GC frame P99 **850.71 → 12.50 µs**
(68×), P99.9 897.67 → 1,060.25 µs, max 1,332.08 → 1,303.88 µs.
11,764 Minor-only stops took 10.13 µs median and 13.04 µs P99.
736 synchronous Majors still reached 1,024.08 µs median. Load
2.5–4.3. Peak charge at a mixed stop fell from 16.05 to 10.28 MiB.
Ordinary mixed frame P99.9 rose 942.75 → 1,073.08 µs.

VM and tiered JIT on 1 MiB, 1,024 slots and 4,096 allocations
(four pairs × 1,500 after 128) took .959 (.957–.968) and .634
(.618–.640). Four-actor arena (four pairs × 25k after 512, 1,024
players each) took .848 (.835–.914) without reload and .855
(.854–.889) with a change every 2,000 frames. Load 2.2–2.7.
With reload, frame GC P99.9 rose 38.67 → 118.63 µs and max 133.21
→ 353.25 µs. Ordinary frame P99.9 rose 58.25 → 143.42 µs.
Peak RSS rose 34.62 → 42.95 MiB. At 48 changes,
the separate source reload median grew 297 → 494 µs while the
first actor frame fell 68 → 47 µs. Test denser changes separately.

The 65,536-parent old-store control (ten pairs, 1,024 frames, no
warmups, load 2.0) took .980 (.959–1.001). First-write frame median
cost 1.34 → 3.77 ns/store and the median of repeated-write medians
1.275 → 1.247 ns/store. For VM full AWFY (three pairs, one warmup,
three samples, load 2.0–2.4), relative times were 1.008 List, 1.002
Richards, .990 DeltaBlue and 1.001 Storage.

At 1 / 16 / 64 MiB retained and 1,024 ring slots (3 × 8k after
512, load 2.2–2.5), Minor-only n was 2,625 / 2,910 / 2,976 and P99
11.79 / 13.67 / 12.88 µs. Largest Major 0.18 / 3.01 / 9.89 ms.
Vary the ring alone across 1 / 1,024 / 8,192 / 65,536 slots. A
120-frame census after 24 warmups saw near zero / 0.78 / 6.25 /
50.00% Minor survival, with peak backing slack 2.04 / 2.04 / 1.97 /
1.29 MiB. At each width 3 × 4k after 256 (load 2.5) gave frame GC
P99 14.92 / 19.46 / 51.29 / 315.67 µs and maximum 46.88 / 23.33 /
61.87 / 490.79 µs.

Use G0's separate long runs, load 2.3–2.4. The 200k server run
matched Rust through JIT and Host. On the 183,615 timed ticks
P99.9 / max were 7.54 / 125.29 and 8.13 / 145.71 µs respectively.
500k arena frames with 0 / 249 reloads gave the G0 checksums,
P99.9 135.96 / 135.83 µs, max 2.08 / 2.02 ms. RSS at first,
middle and last samples 41.63 / 49.66 / 56.73 MiB and 42.02 /
50.03 / 57.13 MiB. These increases fit the 15.26 MiB output
vector. The four warmed actors use about 8 MiB more than G0.

Full JIT AWFY used eight alternating pairs for List, Richards and
DeltaBlue, six for the other cases, all with 3 + 7 calls, load
2.8–3.4 at batch boundaries. GC columns use three separate timer
pairs (first measured sample excluded as in G1, load 1.9–2.7).

| Case | G0 → G3 ms | Median Δ % (range) | GC transactions ms | Trace / sweep ms in G3 |
| --- | --- | --- | --- | --- |
| List | 25.92 → 25.37 | −2.00 (−2.46 to −1.19) | — | — |
| Richards | 48.20 → 42.63 | −11.62 (−14.78 to −9.70) | — | — |
| DeltaBlue | 32.45 → 32.20 | −0.85 (−1.11 to +0.11) | 4.54 → 3.66 | 3.10 / .55 |
| Storage | 126.64 → 107.90 | −14.91 (−15.69 to −12.31) | 29.13 → 13.77 | 11.09 / 2.62 |
| JSON | 163.61 → 163.91 | +0.22 (−0.09 to +0.39) | 6.92 → 5.11 | 1.31 / 3.79 |
| CD | 66.50 → 57.80 | −13.02 (−15.87 to −9.27) | 10.06 → 2.25 | 1.38 / .83 |
| Havlak | 161.16 → 178.63 | +11.03 (+4.49 to +15.43) | 41.34 → 41.39 | 34.76 / 6.53 |

Storage Minor survival fell to 16.49%. In Havlak, trace fell from
39.87 ms and sweep rose from 1.43 ms. A separate census saw 39.59%
Minor survival. On the same 6,515,946 allocations and 11,854,598
direct calls, attachments rose 12,814 → 16,959, reservation misses
7,885 → 10,636 and published frames 129,320 → 199,645. Peak backing
slack 6.01 → 6.73 MiB. Investigate non-collection costs separately.

**150 MiB gate.** Four pairs × 310k after 2,048 warmups, load
1.4–2.5. Execution ratio .637 (.633–.645), mean worker execution
25.53 → 16.28 s. Install 5.14 → 5.40 ms, setup 61.25 → 87.18 ms.
Peak RSS 338.50 → 186.61 MiB. Ordinary frame P99.9 dropped
18.048 → .081 ms, max 22.206 → 23.557 ms. Timer peak stop charge 300.05 →
156.81 MiB. Setup spent 29.14–29.93 → 54.39–54.68 ms in GC.
The G3 run visits the initial repeated array only once at that
allocation boundary but almost all of the next 100 MiB must survive
and publish age. Setup still includes a 16.99 ms full stop.
Steady-state pauses include VM root preparation, in ms.

| Stop | n | P50 | P95 | P99 | P99.9 | Max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| G0 full | 2,064 | 17.772 | 18.293 | 18.591 | — | 21.643 |
| G3 Minor only | 154,488 | .0122 | .0140 | **.0165** | .0268 | .1662 |
| G3 synchronous Major | 512 | 18.954 | 19.556 | — | — | 24.790 |

Frame GC P99.9 fell 17.744 → .0178 ms because fewer than one in
1,000 frames has Major work. Max **increased**. G3 full trace /
sweep medians are about 18.38 / .57 ms. Retest the Minor policy
below before using G3 as the synchronous control through G6.

At 4,796 changes per side (four pairs × 60k after 512, interval 50,
load 1.7–1.8) source reload P50 / P99 was 220 / 529 → 248 / 418 µs
and actor adoption frame P50 / P99 31 / 82 → 31 / 43 µs. The source
call runs outside actor GC. Report both cadences.

**Independent repeats and review.** Rebuild from separate archives.
Keep the same synchronous collector on both sides, first omitting the
two generated recording sites, then also omitting Rust recording in
an isolated control. In ten pairs, List +0.10%, Richards −12.34%,
DeltaBlue +2.27% (+0.27 to +3.79). Including Rust in eight pairs
gave −0.12%, −10.78% and +2.37% (−1.79 to +3.38). The gate uses
paired medians. Individual DeltaBlue runs still cross 3%. In six
integrated pairs against an independent G0, List −1.97%, Richards
−12.10%, DeltaBlue −1.53%, Storage −13.84%, JSON +0.28%, CD −13.29%,
Havlak +11.66% (+8.03 to +15.39). Load 42.8 after building to 5.4.
Three more dense reload pairs gave a .858 ratio, reload P99 491 →
546 µs and adoption P99 67 → 50 µs. The source cost varies between
builds. Keep it in the comparison.

Havlak's 66 → 125.5 collection polls per call include 13.33
Minor-then-Major stops. The preceding Minor transactions account
for 2.92 ms per call, including 2.37 ms tracing and .54 ms sweeping.
Sampling two dedicated workers for six seconds each at 1 ms also
found out-of-line layout work on the path to a page-only reservation.
[Go 1.24's small allocation paths](https://github.com/golang/go/blob/go1.24.0/src/runtime/malloc.go#L996-L1013)
distinguish the payload and [additional metadata](https://github.com/golang/go/blob/go1.24.0/src/runtime/malloc.go#L1376-L1385).
Kagari's existing-slot reservation cannot attach a carded block. Use
the checked typed payload there and extend the layout only for a
general allocation and its pressure estimate. The 63/64 boundary,
physical charges and card offset do not change. This removed an
out-of-line layout call in the Native leaf. The already inlined arm64
repeat leaf shrank from
792 to 728 bytes, though the shared Native leaf grew from 1,380
to 1,592 bytes. In six pairs against the independent G3 above,
Storage took .931 (.921–.953), DeltaBlue .992 (.957–1.055) and
Havlak .976 (.883–1.022). A separate six-pair experiment specializing
leaf renewal for the two allocation calls gave .939, .992 and .992
(load 13.1–6.9). Do not attribute the common Storage improvement
to a specific instruction. Keep one renewal rule for all leaves.
An accidental omission after a committing move could lose the next
rooted poll.

The safety review prompted a failure exactly at the allocation-volume
boundary. A growth-triggered Major can fail after committing a Minor.
A direct volume-triggered Major failure must leave the next interval
young and charged in full. Exercise both with the same Future. The
two reviews also identified imprecise timer and age descriptions.
Specify which liveness work falls inside the poll, enforce complete
diagnostic groups and account for the extra card bit after registration.

**High survival counterexample.** On the same 150 MiB graph enlarge
the ring to 131,072 slots. At 16,384 allocations per frame the
2 MiB young interval expires just before the oldest slot can die.
Four pairs × 10k after 2,048, load 29.1–42.1, took 1.915 times G0
(1.911–1.936), RSS 336.5 → 337.6 MiB. All 5,000 Minors, including
68 immediately followed by Major, reclaimed **zero** bytes. Each
processed 2,048 dirty cards. Minor-only P99 .535 ms. Frame GC P99.9
16.803 → 22.866 ms, max 18.036 → 31.587 ms. Age alone gives no
benefit when an entire cycle is promoted.

[V8 at Node 22.14.0](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/heap/heap.cc#L3559-L3577)
uses accumulated survival to grow a bounded young space. Kagari can
infer cumulative promotion exactly from its two committed charges
and compare with the existing allocation volume. No separate reserve,
timer or history. For factor k use k base intervals when the promoted
charge exceeds volume divided by k. Reset after each Major. Keep
growth, volume, hard limit and spare credit unchanged. A longer
interval can reduce premature promotion but increases the cost of
one stop when objects survive that interval too.

Test against the fixed interval above. Four pairs after 2,048 with
8k frames on the 150 MiB graph and 4,096 frames for two controls with
no extra retained graph. Median elapsed ratios for the three rings.

| Factor | 65,536 | 131,072 | 524,288 | RSS MiB, 131,072 | Frame P99 ms, 524,288 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 2 | 1.006 | .652 (.643–.655) | .992 | 339.8 | 2.74 |
| 3 | .876 | .579 (.574–.588) | 1.004 | 342.0 | 3.24 |
| 4 | .819 | .509 (.509–.515) | .955 | 343.8 | 3.78 |

Load 4.5–16.7. Three exploratory AWFY pairs per factor gave
1.045 / 1.023 / 1.034 for Storage, .991 / .986 / .975 for
DeltaBlue and 1.003 / .957 / .907 for Havlak. Do not select the
fastest setting without testing its tail. With **both** 150 MiB
retained and 524,288 slots (4 × 20k measured after 2,048, load
5.2–6.4), factor 3 had 3,292 Minor-only polls at P99 1.733 ms,
max 5.376 ms. Factor 4 had 2,472 at P99 2.227 ms, max 3.452 ms.
Peak RSS 356.8 / 363.0 MiB. Select **3**, rejecting 4 on the
additional survival control. The new exact-limit case fills the
remaining headroom below the extended interval, checks the first
overflowing byte, then drops survival back below one third.

On the middle ring, 4,000 young intervals keeping all allocated bytes
became 1,344 keeping 33.67%. Full collections fell from 52 to 20.
On the largest ring every interval still promoted every byte. The
6 and 8 MiB choices both spent 5.12 seconds in Minor across 80k
frames. Both choices visit and age these objects. G0 avoids that
work. The smaller cap partitions it into shorter pauses.

**Activation.** Apply the 2/6 MiB policy and typed page reservation.
The generated code sizes for the graph and all three gate cases match
the fixed-interval build.
The indexed loop is 788 bytes and still has no stack traffic before
its slow paths. In six G0 pairs, one-slot elapsed time was .941
(.900–.956) and peak RSS 16.88 → 18.62 MiB. Ordinary frame P99
55.79 → 63.63 µs and P99.9 73.92 → 71.58 µs. Load 11.6–13.1.

With 100k mixed frames in four pairs (load 3.3–4.1), elapsed .684
(.670–.713), peak RSS 32.97 → 28.73 MiB. Frame GC P99 **850.75 →
12.00 µs** (70.9×), P99.9 903.58 → 1,048.33 µs, max 2,291.17 →
1,904.25 µs. Ordinary frame P99.9 934.88 → 1,076.17 µs. The
synchronous Major still costs about 1 ms on this graph.

Six integrated AWFY pairs with the same calls as before, load
11.6–3.6 at the boundaries. All used the full native path.

| Case | G0 → activated G3 ms | Median Δ % (range) |
| --- | --- | --- |
| List | 25.93 → 25.43 | −1.88 (−2.42 to +1.49) |
| Richards | 48.21 → 42.32 | −12.16 (−14.76 to −11.30) |
| DeltaBlue | 32.49 → 31.94 | −1.70 (−3.07 to +7.47) |
| Storage | 126.29 → 107.06 | −15.16 (−16.06 to −14.66) |
| JSON | 164.04 → 162.85 | −0.78 (−1.15 to +2.32) |
| CD | 66.46 → 57.04 | −14.14 (−14.42 to −13.54) |
| Havlak | 158.31 → 166.44 | +5.58 (+0.41 to +8.00) |

Repeat the 150 MiB graph at 4 × 50k after 2,048, load 2.8–3.7.
Elapsed .640 (.635–.650), peak RSS 331.59 → 178.69 MiB, install
5.16 → 5.48 ms, setup 63.48 → 90.68 ms. Ordinary frame P99.9 17.566 →
.085 ms. Timer peak stop charge 300.05 → 156.81 MiB. Minor-only
n 24,920, P50 / P95 / **P99** / P99.9 / max in µs, 12.17 / 14.04 /
**16.79** / 23.29 / 101.75. Synchronous Major n 80, median 18.956 ms
and max 21.082 ms. Frame GC P99.9 17.475 → .018 ms. Intermediate
1 / 16 / 64 MiB gave 2,625 / 2,910 / 2,976 Minor-only pauses, P99
13.25 / 11.79 / 13.83 µs. On the four small survival controls frame
GC P99 was 14.75 / 19.62 / 51.58 / 356.12 µs. Load 2.7–3.0.

VM and tiered time ratios .961 and .627, RSS 14.4 → 19.6 and
17.2 → 22.3 MiB. Four-actor arena .862 without reload and .853
with reload. Load 3.2–4.0. With reload the frame GC P99.9 rose
36.96 → 105.00 µs, ordinary P99.9 63.25 → 140.42 µs. The source
reload median rose 275 → 467 µs (48 events). Adoption frame median
fell 68 → 44 µs. At load 2.6–2.7 the long controls matched the G0
checksums. Across 183,615 measured ticks the server P99.9 / max
in µs was 6.17 / 134.71 (JIT) and 9.21 / 1,110.13 (Host).
The two 500k-frame arenas gave 139.33 / 493.33 and 137.92 / 1,269.13
µs. First / middle / final RSS 41.55 / 49.63 / 56.66 MiB and
41.81 / 49.83 / 56.98 MiB. The 15.26 MiB output vector still
accounts for this growth at the sampling resolution.

With the same three separate timer pairs (load 2.1–2.7), GC transaction
ms per call were Storage 29.24 → 13.53, DeltaBlue 4.56 → 3.57, CD
10.09 → 2.17, JSON 7.00 → 5.19 and Havlak 46.09 → 31.92. Havlak
trace 44.35 → 26.06 and sweep 1.68 → 5.77. It now has 59.67 polls
including four double stops (preceding Minor 1.32 ms across the four)
and 7.79 million edge visits vs 14.99 million. Actual JIT elapsed
still regressed. A census measured 31.89% survival, 16,611 page
attachments, 11,553 reservation misses, 211,727 published frames and
9.29 MiB peak backing slack. A fast reservation miss requires a
stateful transfer but is not an allocation error. Timer output is
part of instrumented elapsed, so do not subtract this breakdown from
the ordinary release measurements.

Classify the two large survival controls separately from short-lived
churn. Four G0 pairs per width at 150 MiB, 20k after 2,048, load
1.9–2.2. At 131,072 slots elapsed 1.042 (1.040–1.057), RSS 337.0 →
342.2 MiB and ordinary frame P99 77.42 → 589.88 µs. The 3,316
Minor-only pauses had P99 .599 ms. Frame GC P99.9 fell 17.190 →
.598 ms, max rose 18.506 → 35.146 ms. At 524,288 slots elapsed
**1.874** (1.873–1.893), RSS 354.5 → 356.7 MiB, frame P99 .070 →
1.605 ms. The 3,292 Minor-only pauses had P99 1.702 ms, max 3.292 ms.
Frame GC P99.9 18.194 → 25.263 ms, max 25.659 → 33.150 ms.
A ring retaining 8 MiB outlives even the extended interval. Keep
this adverse control through G6. Cumulative survival also responds
slowly to phase changes. For example, after allocating and discarding
320 MiB, another 150 MiB promoted in full still accounts for only
32% of volume. The next Major resets both counts. Do not add another
allocation history to accelerate this transition.

The largest ring had 3,416 young transactions without any reclamation.
They visited 1,310,938,624 edges, spending 3.935 s tracing and
1.169 s sweeping out of 5.105 s. Both builds ran 124 full collections
(2.285 → 2.997 s). The 131,072-slot control had 44 empty-yield
transactions out of 3,360 and 33.63% of allocated bytes promoted.
Adoption still paces literal growth against the threshold, so the
extended interval can allow another 4 MiB before a literal-only poll.

Repeat the synchronous JIT isolation after changing the page-only path.
With twelve pairs and unchanged native coverage (load 2.0–6.5), the
medians were List +0.09% (−1.69 to +3.58), Richards −12.40% (−13.24
to −10.32), DeltaBlue +1.92% (+0.60 to +8.61). The four G3 gates
hold at the specified workloads. Keep the high-survival and Havlak
regressions visible.

Check whether increasing spare credit from 2 to 6 MiB resolves the
extra transfers. Six isolated pairs (load 20.1–10.4) reduced Havlak
attachments to 15,511, misses to 10,823 and published frames to
196,735. Elapsed .998 (.946–1.042). DeltaBlue .992, peak slack
4.25 → 5.60 MiB. Storage .968 even though page counts, misses and
peak slack all stayed identical. The timing difference alone does
not justify more retention. Keep the lower cap.

Repeat the million-parent drop three times on the activated build
(load 9.2–10.4). Reclamation on frame 2,363 left 64 bytes on two
pages. Parent capacity fell from 2,097,152 to four entries by the end.
Ordinary RSS peak 219.5–219.8 MiB and last-five median 213.0–213.3.
The largest transaction in each run took 6.94–7.77 ms.

**Review and validation.** Two independent reviewers and both focused
reviews found no remaining correctness blocker. Keep the callback
and pressure failure checks, account for complete rooted polls, keep
the first Minor's trace separate from its entire transaction, and
retain the phase-shift and lifetime limits above. Checked 74 Runtime
owner and integration cases, 12 additional cases including 100 ×
4,096 chain stress, cancellation and finite quota, then 144 stateful
reload, 482 asynchronous and 127 retention-soak collections. Five
strict-provenance Miri cases passed, with the existing Sema recursion
warning. Two LLVM, two Cranelift, 30 compact JIT and four package
and adoption cases passed locally. Structure, formatting, workspace
Clippy with warnings denied, diagnostic worker Clippy, local document
links and diff checks passed. Review covered the generated store
branches, handwritten imports, visibility, ownership and module sizes.
The full workspace test suite, deployment on Windows and exhaustive
backend and platform combinations remain CI work.

### G4. Interleaved old marking

The [G3](#g3-pressure-write-costs-and-activation) synchronous sweep
control is `45ddf472e`. Keep the same Minor interval and one recording
gate. A 150 MiB retained graph spends about 18 ms in the old trace
alone. Mark just old objects over several published allocation stops.
Use the existing page and block marks. Idle and Mark have different
meanings for a surviving mark. A Minor during Mark also discovers
old targets and leases, drains every young edge and preserves marks
on promoted objects. All dirty destinations are processed together
before any record is cleared. A step never drains the log separately.

[Go 1.24](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgcmark.go#L1312-L1331)
splits large objects for parallel tracing and [V8 in Node 22.14.0](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/heap/marking-visitor-inl.h#L385-L410)
publishes a fixed-array scan offset before requeuing the owner.
One stopped actor needs just one cursor. Reacquire the physical
tail by index, including an already cleared Future. Never keep a
payload borrow, vector position or young pointer between stops.
An arbitrary Rust tracer must run to completion.

[Lua 5.4.9](https://www.lua.org/source/5.4/lgc.c.html#atomic) remarks
mutable roots and revisits changed objects before weak processing.
Use a closing Minor to trace every current root and destination.
If the first step drains in the same stop as the starting Minor,
all objects are old, no mutator ran and the start already visited
the roots. There is no second dirty history to consume. On later
stops repeat closure after newly discovered work, then force a
counted drain to prevent divergence. Preserve every completed Minor.
[OpenJDK 21u G1](https://github.com/openjdk/jdk21u/blob/master/src/hotspot/share/gc/g1/g1ConcurrentMark.cpp#L1206-L1214)
resets marking state on stack overflow. [Lua's fullinc](https://www.lua.org/source/5.4/lgc.c.html#fullinc)
finishes pending work before a fresh full trace. Clear tentative
marks on abort, including binding and literal state. Explicit
collection, missing recording and hard pressure require fresh
liveness. Keep the G3 synchronous route as a temporary build
control until G6, and exercise incremental work in GC stress.

**Implementation.** The [transaction owner](../crates/kagari-runtime/src/heap/collection.rs)
shares one rollback guard, retirement and sweep. In the
[tracer](../crates/kagari-runtime/src/heap/collection/trace.rs) the
old stack persists, the young or fresh full stack drains locally.
Only the stack chosen for a first visit can grow. No new per-object
state, write check, root list or VM transfer. For example, a swap
from array slot 128 to an already scanned slot 1 can leave the
ordinary cursor looking at a vacancy. Minor or closing remark reads
both dirty cards and submits the old target before clearing either.
An unseen old owner can similarly retain a new child through Minor.

At each due poll allow one 16,384-slot slice. Reset the soft
wakeup to 128 KiB above current usage. A large allocation can cross
several quanta. G4 carries no debt for that overshoot. Use a unit
for an empty continuation, atomic Native callbacks and two closing
attempts at most. Drain residual work immediately below one quantum
of headroom. Stress uses one slot and also forces young collection.
Record mark-only transactions separately from storage commits.
An interrupted stop checks for precommit failure before any weak
detachment. Postcommit failures finish mandatory cleanup.

**G3 → G4.** Same [machine, workers and inputs](#g0-full-collection-control)
and G3 poll boundary. Rebuild the trial workers with
`--features kagari-runtime/gc-incremental` and use the same flags
on the timing and count builds. Warm incremental rebuilds took
20.0 and 19.3 s for release and timers. Four alternating fresh pairs,
`jit graph MiB ring 16384`, 256 warmups for 8 MiB or 2,048 for
150 MiB. Ordinary elapsed time ratios give median and range,
RSS gives the maximum process peak in MiB. Timers give pooled
whole-frame GC times in ms, including zero frames.

| MiB / ring | Frames per side | Load | Elapsed ratio | RSS | P99 | P99.9 | Max |
| --- | ---: | --- | --- | --- | --- | --- | --- |
| 8 / 1,024 | 100,000 | 15.9–23.1 | 1.018 (1.015–1.022) | 28.9 → 29.0 | .013 → .116 | 1.063 → .121 | 1.229 → .381 |
| 150 / 1,024 | 200,000 | 7.0–15.9 | 1.009 (1.003–1.014) | 178.7 → 179.6 | .014 → .121 | .020 → .143 | 21.139 → 1.358 |
| 150 / 131,072 | 80,000 | 3.9–5.0 | 1.010 (.994–1.032) | 342.2 → 392.4 | .533 → .590 | .577 → .754 | 29.482 → 9.034 |
| 150 / 524,288 | 80,000 | 2.7–3.7 | .995 (.971–1.004) | 356.9 → 511.2 | 1.562 → 1.847 | 25.166 → 2.407 | 31.824 → 12.100 |

At 150 MiB and 1,024 slots, 80 synchronous Major polls have
median 19.009 ms. Splitting the trace makes Major work frequent
enough to appear in P99.9. Across 30,476 polls containing Major
work, median / P99 / P99.9 / maximum are .052 / .076 / .559 /
1.304 ms. Only 76 synchronous finishes, median .535 ms and max
.953 ms. No independent P99 for those finishes. 23,024 Minor-only
polls give P99 .018 ms. Mean accumulated timer cost per process
increases .463 → .493 s while ordinary frame totals average
2.651 → 2.674 s. Installation medians 5.66 → 5.38 ms and setup
91.6 → 85.1 ms were excluded. At 8 MiB, another four 80k-frame
timer processes give 2,184 complete cycles, each 22 slices and one
closing check. Initial and closing root P99 are 3.21 and .42 µs,
including transaction preparation. Start, closing Minor and finish
P99 are 56.88, 14.79 and 44.96 µs. Whole-frame GC P99.9 is .120 ms.
None of the four graph inputs needed a forced drain.

**Remaining cost.** Separate extra time to finish a cycle from
work done per slice. At 131,072 slots, 36 cycles each span 50.875
MiB of allocation and promote 18 MiB during marking, including
already superseded entries. At 524,288 slots, all 53.875 MiB
allocated across 432 slices per cycle survive nine Minors. Marked
entries keep 207.98 MiB after synchronous sweep against 162.11
with G3. The next growth trigger uses that larger retained charge.
Thus peak pre-sweep charge rises 326.11 → 473.86 MiB. Median
synchronous sweep grows 3.86 → 6.78 ms, maximum 10.26 ms in G4.
P99 across 32,832 Major polls is 1.829 ms, P99.9 is 8.663 ms.
**The high survival frame gate fails.** G5 owns physical sweep.
G6 needs to control the allocation window and recheck promotion
cost and retention. Long indivisible visits or callbacks can still
exceed either pause goal.

**Independent checks.** Before weak detachment compare the proposed
marks with all reachable objects in scope. After commit compare storage,
edges and owners independently. Check both paths when an old-only step
fails, a closing trace fails with outstanding mutations, or a committed
Minor precedes retirement failure. The old volume test expected 512
bytes to remain after failure. A hard-limit failure still preserves all
512. Incremental start has already committed a Minor and correctly
leaves 288. The same witness checks both decisions and immediate retry.

80 selected heap, VM, lease, Result, Native and dispatch cases passed.
12 more cover cancellation, tasks, reentry and 100 half-chain rounds
with slices and Minor. Reload, async and soak replay completed
144 / 482 / 123 scheduled collections. Precise bank integration now
requires an actual Minor during Mark in the quota/card scenario.
Local controls passed 30 compact JIT, two CLIF, two LLVM and four
package/admission cases. Eleven focused strict-provenance Miri cases
passed on the G3 target with the existing Sema recursion warning.
Workspace Clippy, structural checks and formatting passed. Windows DLL
execution, exhaustive matrices and full workspace tests remain with CI.

Six fresh paired processes per full AWFY case with three warmups
and seven samples on both sides. One-minute load 25.2 at start,
6.7 at end. G4 elapsed change relative to G3 includes different
promotion and collection schedules. The barrier is unchanged.

| Eager JIT | G3 → G4 ms | Paired median % (range) |
| --- | ---: | ---: |
| List | 25.92 → 25.86 | −.27 (−.72 to +1.81) |
| Richards | 43.17 → 43.14 | −.07 (−.87 to +.12) |
| DeltaBlue | 32.53 → 33.99 | +4.46 (−.70 to +12.39) |
| Storage | 109.14 → 109.33 | +.10 (−.38 to +1.05) |
| JSON | 165.95 → 163.84 | −1.25 (−1.36 to −.81) |
| CD | 58.06 → 58.53 | +.90 (−.66 to +1.21) |
| Havlak | 169.07 → 176.90 | +4.59 (+4.27 to +6.00) |

The G3 churn control (six pairs) took .999× (.995–1.017) and
old links (ten pairs) 1.001× (.999–1.006). Four pairs each on
the 1 MiB VM and tiered graph gave .989× (.981–.997) and 1.021×
(1.017–1.026). Load 5.5–6.7. The six synchronous control tests
also passed with the feature off.

Three separate timer pairs (load 4.1–5.5), excluding the first
sample, median of six-invocation process means. Count one stop per
`GC_POLL`. Havlak grows 59.67 → 241 stops and 33.28 → 41.80 ms
per invocation. Young transactions including remark read 4.369 →
5.538 M slots. Of these, startup Minors read .283 → 1.197 M and
G4 closing checks .564 M. Full or old marking reads 3.419 → 3.145 M.
DeltaBlue grows 8 → 26.67 stops and 3.60 → 4.79 ms. Young and
closing reads grow .726 → .953 M, old reads fall .356 → .345 M.
Storage grows 165.17 → 177.17 stops and 13.77 → 18.06 ms.
CD and JSON finish all 40 and 15 cycles at start. The added
70k and 44k slots per invocation match the starting Minor. The
timer builds include per-transaction instrumentation in elapsed
time and cannot estimate application throughput.

**Red team.** An old continuation can lose its last root before
Minor and still read its tail later. Injecting a missed store there
escaped the original checker. This is a validation gap. No missed
production writer was found. The new negative control failed before
the repair. In stress builds, exhaust the independent strong walk
first, then check all retained old owners on Minor and all additional
floating survivors on incremental commit. Occupancy keys retain
pointer provenance. The Native case now injects unwind in the
production dirty scan during Mark and in the independent walk on
retry. A separate forced drain failure leaves the committed closing
promotion intact and its log consumed.

The performance review confirmed a real shift to young work. Each
Havlak timer process completed 61 cycles in six measured samples,
42 with one closing check, 19 with two and none with a forced drain.
The second closings cost about .057 ms per invocation. The largest
ring completed only 76 cycles against 124 with synchronous Major.
It retains 45.875 MiB of superseded leaves and does less old work
per run. Near-equal elapsed time does not imply equal work per
cycle. G6 must test large allocation overshoot and large non-leaf
fanout alongside ordinary churn. The original diagnostics attributed
threshold refresh to sweep even on pure marking steps (.004 ms per
Havlak invocation). Charge the entire mark-only step to discovery.
The grouped poll clock is unchanged.

Retested the revised diagnostics. In separate timer and census
workers, 154 mark-only rows each had zero weak and sweep cost.
All split clocks summed exactly, and every grouped poll covered
the transactions and local liveness work. Three new Havlak and
DeltaBlue timer pairs reproduced the edge and closing counts.
Four fresh 8 MiB mixed pairs under 23.9–35.2 load gave 1.015×
(1.002–1.022) ordinary elapsed, frame GC P99.9 1.061 → .123 ms.
The targeted safety review confirmed the lost-store witness,
production unwind ordering and post-closing allocation failure.
The performance recheck confirmed grouped stops, attribution and
work counts. Use this revised worker for the G5 control.

### G5. In-place sweep

The [G4](#g4-interleaved-old-marking) control is `826dfecd9`.
Keep the same mark and young policy. G4 resolves liveness before
a synchronous sweep that grows to 6.78 ms median on the highest
survival input. Separate the fixed decision and mandatory cleanup
from the cost of clearing and recycling physical owners.

[Go 1.24 mcentral](https://github.com/golang/go/blob/go1.24.0/src/runtime/mcentral.go#L20-L39)
keeps swept and unswept spans apart even when both contain holes.
[Go sweep](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgcsweep.go#L638-L641)
installs marks as the new allocation bits. A stopped actor can
partition the existing page and block vectors, eliminating a
second set of owners and concurrent generation checks. Freeze
the committed prefixes, revoke direct allocation, and immediately
sweep the private reservation page. At each slice take the last
unswept owner. Swap across partition boundaries while leaving the
payload address fixed. A dead block can precede a new young suffix.
Move the last old owner into the gap before removing the dead block
at the young boundary. Keep every new card and logged parent intact.

[Lua 5.4.9 sweepstep](https://www.lua.org/source/5.4/lgc.c.html#sweepstep)
bounds list traversal and adjusts the estimate by the sweep delta.
Kagari uses charged sizes, a separate physical release cap and the
actual charge removed. Decrease live charge, allocation baseline and
frozen Major charge together. A Minor can promote outside the
frozen range. This increases the baseline only. Before a hard
rejection finish committed sweep and retry against current roots
if still necessary. Explicit collection always uses fresh liveness.
A destructor panic commits mandatory cleanup before quarantine.

[Page allocation](../crates/kagari-runtime/src/heap/page.rs) needs only
one additional cut per class and the phase owns one unswept block count.
With a frozen prefix of length four and availability four, the active mask
must be empty even if an unswept page has holes. A fresh page can receive
an allocation immediately. A subsequent sweep step can move that owner
again when rotating the three boundaries. Publish active occupancy first,
then reselect the active word at the new boundary. A private writer can
roll back a full reservation into a second touched partial page. Keep
the occupancy publication even when a simpler case leaves the same
page active. No payload moves. No second owner array, relocation index
or per-object sweep state is needed. Return empty frozen owners at once.
Keep the existing spare credit for Minor and fresh synchronous traces.
The [sweeper](../crates/kagari-runtime/src/heap/collection/sweep.rs) uses
at most 1,024 physical owners and 512 releases per step. The earlier
limit ends that slice. Both limits are experiments for G6.

An independent permutation check through six pages covered 336 allocation
transitions, 798 private releases, 71,264 Minor classifications with
reservation choices, and 182 of each frozen outcome (partial, full,
empty). Enumerating block boundaries through 64 entries gave 45,760
retain and 45,760 remove transitions, including 43,680 removals with
a young suffix. The actual
[owner cases](../crates/kagari-runtime/src/heap/collection/tests/sweep.rs)
also compare charged bytes, addresses and contents across stops. The
first page test assumed insertion order survived allocation. Check the
multiset of released strides and every new payload instead. The full
oracle checks the Major decision before detaching anything. During Sweep
it counts all physical storage against quota, excludes detached owners
from future edge walks and compares frozen decisions on either side of
Minor and rollback. A slice may shrink the frozen set. It must preserve
the entire logical inventory, owner mapping, roots, edges, new log and
cards. The existing quota retry on the VM and both JIT policies now
requires young commits during both Mark and Sweep without a full trace.

**G4 → G5 paired evidence.** Same [G0 setup](#g0-full-collection-control),
saved incremental Release workers, single-threaded eager JIT and common
graph KBC. No probes for elapsed and RSS, `gc-stats` for pauses including
all transactions in a rooted stop. A standalone drain plus explicit full
trace counts once. No concurrent builds, one-minute load 3.7–14.3.
Four alternating process pairs per input and mode, 16,384 allocations
per frame. Run the 8 MiB case for 25k frames after 256 warmups. At
150 MiB use 50k frames for width 1,024 and 20k for each higher width,
all after 2,048 warmups. Median install/setup 5.3–5.5 / 2.9–85.7 ms
for ordinary workers. Elapsed ratios use sums of frame times.

| MiB / ring | Elapsed ratio (range) | Peak RSS MiB | Major pauses | Major P99 / max ms | GC per frame P99.9 / max ms |
| --- | --- | --- | --- | --- | --- |
| 8 / 1,024 | 1.017 (1.009–1.025) | 28.75 → 28.98 | 15,048 → 16,416 | .070 / 2.635 → .067 / .190 | .124 / 2.691 → .121 / .246 |
| 150 / 1,024 | 1.012 (1.009–1.017) | 179.44 → 179.66 | 30,476 → 32,680 | .084 / .798 → .075 / .166 | .139 / .969 → .135 / .224 |
| 150 / 131,072 | 1.016 (1.001–1.025) | 392.19 → 392.42 | 14,688 → 19,192 | .685 / 11.527 → .685 / 10.613 | .761 / 15.251 → .758 / 10.647 |
| 150 / 524,288 | .990 (.989–1.000) | 510.94 → 512.89 | 32,832 → 46,128 | 1.833 / 13.272 → 1.779 / 2.773 | 2.596 / 13.272 → 1.900 / 3.417 |

Major P99.9 at 150 MiB with width 1,024 fell .553 → .088 ms.
The highest survival ring fell 8.722 → 1.867 ms. These distributions
mix different frequencies of the various stops. Isolate sweep below.
Exclude the final cycle of each process from cumulative slice times
to avoid counting an incomplete reclamation as a faster cycle.
Charge after deducting all releases from the frozen amount matches
G4 throughout. Peak physical memory can still rise. For example,
at width 524,288 an additional 20 MiB had been promoted before
reclamation finished. The retained estimate was still 207.98 MiB.

| MiB / ring | G4 finish count / median ms | G5 finish median ms | G5 slices / P50 / P99 / max ms | G5 complete intervals / median sum of slices ms | Major charge MiB |
| --- | --- | --- | --- | --- | --- |
| 8 / 1,024 | 684 / .031 | .0003 | 1,368 / .023 / — / .190 | 680 / .043 | 8.04 |
| 150 / 1,024 | 76 / .527 | .0015 | 2,204 / .022 / .055 / .071 | 72 / .726 | 150.50 |
| 150 / 131,072 | 36 / 3.672 | .0017 | 4,504 / .037 / .128 / 10.613 | 32 / 4.706 | 169.10 |
| 150 / 524,288 | 76 / 6.826 | .0023 | 13,296 / .044 / .091 / .175 | 72 / 7.228 | 207.98 |

The high survival interval visits 110,925 owners in 174–175 steps.
Many stops hit the release cap after 512 pages (1.9375 MiB of
charged slots). At width 131,072 all four workers in each of two
builds hit a long release in step 71 at frame 5,289. The earlier
build took 6.31–7.13 ms, the later 7.23–10.61 ms. Under G4 the
same workload showed long Minor reclamation at frame 5,621.
An independent system load explanation cannot account for this
frame alignment alone.

**Other paths.** With the same small G3 controls, churn took 1.003×
(.999–1.013, six pairs), VM 1.019× (1.008–1.034) and tiered 1.011×
(.963–1.037), four pairs each. Load 3.2–4.1. In three alternating
50k-frame drop trials per side with 1,048,576 parents and no warmup,
post-stop charge crossed below 8 MiB at frame 2,499 in G4 and 2,528
in G5. Both ended at 80 charged bytes and 2,109,440 attached page
bytes, parent capacity 2,097,152 → 4. Sampled RSS peaked below 220 MiB
and the last five ordinary observations per process had medians
213.00–213.06 vs 154.86–155.14 MiB. This is allocator retention
outside the attached heap. The maximum single recorded transaction
fell 8.19 → 4.68 ms. Load 1.9–2.0.

Full AWFY, checked overflow, all eager native, six alternating
process pairs, three warmups and seven samples. Load 3.2 at start,
2.0 at end. Elapsed change from G4 by paired process medians.

| Workload | G4 → G5 ms | Median % (range) |
| --- | --- | --- |
| Richards | 42.44 → 42.34 | −.27 (−2.93 to .09) |
| List | 25.44 → 25.43 | −.03 (−.37 to 1.50) |
| DeltaBlue | 33.29 → 33.38 | +.69 (−8.70 to 10.10) |
| Storage | 107.52 → 110.97 | +3.30 (−.16 to 6.40) |
| CD | 57.52 → 57.31 | −.14 (−.57 to 2.35) |
| JSON | 161.12 → 163.26 | +1.49 (−.84 to 3.29) |
| Havlak | 177.55 → 178.24 | +.48 (−3.28 to 3.41) |

Three additional timer pairs, load 2.0–2.4, same sample exclusion
and poll grouping as G4. Storage rises 177.17 → 238.67 polls and
17.72 → 18.07 ms. JSON rises 19.50 → 114.17 polls and takes
5.63 → 5.61 ms. Havlak rises 241 → 296.33 polls, 41.67 → 40.86 ms.
Edge counts agree exactly at each tested workload, including DeltaBlue
and CD. Freezing can force additional allocation slow paths while
holes remain unavailable. In the separate one-invocation census after
three warmups, reservation misses rose 4,679 → 4,804 in Storage,
959 → 1,113 in JSON and 8,656 → 12,064 in Havlak. The GC clock alone
cannot explain the ordinary variation. Measure returning holes sooner
in G6 without charging allocator work to a different execution path.

**Diagnostics.** Counting only old blocks worked when every release
was a collection commit. A sweep slice can run after new allocation.
The old sampling point reported 8,435,088 bytes against 8,554,240
charged at the last sweep of frame 26 in a 300-frame mixed graph with
no warmup. Count attached individual blocks on publication and release
in the intrusive build. Sample `JIT_SPACE` on every physical step
without counting it as a fresh collection. Independent inventory
checks include new blocks in that build. The same run now agrees
at all 38 sampled frames including two with only slices. All checksums
agree. The pause parser also preserved the eight earlier mixed logs
and grouped or rejected five valid and five inconsistent synthetic
traces with standalone drains.

In three additional 5,500-frame intrusive runs (no warmup, load 18.9)
measure the interval around each managed block `dealloc` using
`gc-stats,jit-dump` with `KAGARI_JIT_METRICS=1`. Run `gc jit graph
5500 0 150 131072 16384` followed by the common graph KBC path.
Each run saw 223,097 such frees, 380 frames with samples and 148
with sweep alone. Final charge and commit counts agreed in all 1,140
sampled frames. At frame 5,289 each run spent **6.40–6.98 ms inside
one 4,096-byte free**. The other 1,023 frees in those two slices
together took about .032 ms. At 3,045 the slowest free took 3.39–3.78
ms. This isolates the allocator boundary, including any descheduling
inside it. The precise OS mechanism is unknown. Releasing fewer pages
per slice cannot bound a single free. Keep this maximum visible and
check allocator turnover under G6 pacing. The extra clocks only run
in the intrusive build.

**Local checks.** 87 owner and execution tests plus 12 selected
stress, resource and cancellation cases. Six synchronous controls and
67 diagnostic owner cases. In the fixed-seed reentry and reload runs,
147 + 482 + 124 collections, with 40 reload revisions. Two LLVM, two
Cranelift, 30 JIT and four package/actor checks passed. Nine strict
Miri cases across frozen boundaries, quota retry, writer rollback,
abort, Drop and shutdown. The pinned nightly still warns about Sema
recursion. A stronger test puts one reference in the unswept individual
owner. It consumes that dirty record while preserving its mark. This
added eight bytes to the first block only, invalidating an equal-size
assumption in the test. Measure the new young charge independently.
Reviewed imports, visibility, ownership and file sizes. Structure, fmt,
workspace and diagnostic Clippy and both diff checks passed. Full
workspace tests, Windows DLL execution and the exhaustive platform
and feature matrices remain CI work.

**Independent review and repairs.** Both reviewers identified a
pressure request that could count a sweep drain as a collection.
On the actual VM poll with one unreachable new leaf, a request for
exactly the size of frozen garbage gave requested / completed / Minor
counts 1 / 1 / 0. Run Minor on the published roots after a sufficient
drain under stress. The same test now gives 1 / 1 / 1 and zero
charge. Ordinary hard admission still returns immediately on exact
fit. The safety review combined an old destructor panic with a trace
unwind from the postcommit oracle. Before repair, the actor was
quarantined with unreclaimed storage and unable to poll again. Finish
mandatory reclamation before invoking that diagnostic callback.
A second safety pass reproduced a masked release error when a cold
Future had already panicked. Use the release drain's existing first
unwind handler for postcommit reinspection as well. The test requires
the third trace callback to run, and checks its unwind alone and
precedence of the earlier producer unwind when both fire. Require
the exact surviving charge, one drop per owner and rejection of new
allocation. Check a fully drained heap on quarantine.

Clarify weak key validity at liveness commit, charged storage,
priority of newly opened holes and space samples after pure sweep.
Require exactly 88 dead blocks to remain after a 512-release step
on 600 blocks. The architecture review found redundant promotion
tests and spare credit calculations on already old frozen pages.
Share the bitmap installation tail with Minor and full collection.
The original arm64 release loop called the general page sweep with
four possible promotion loops and four credit counts. The revised
loop loads the marks directly, installs old and occupied masks
and clears marks. Disassembly retains four counts for actual
released slots. It has no promotion loop or call to ordinary sweep.
Keep the same three boundary swaps for all partitions.

**Post-review verification.** With the same four paired inputs and
process counts as above, compare G5 before and after the repairs
(load 2.5–4.5). Ordinary elapsed ratios in table order were
1.003 (.988–1.013), .997 (.996–1.007), .997 (.983–1.009)
and 1.001 (.993–1.013). Peak RSS moved by less than .2 MiB.
Median sweep slice at 150 MiB / 1,024 fell 21.44 → 18.42 µs,
P99 57.88 → 54.17 µs. Corresponding frame GC P99.9 / maximum
in ms by row were .122 / .328, .135 / 1.805, .774 / 8.072 and
1.923 / 2.998 in the repaired build. The 131,072 case still had
an 8.047 ms sweep outlier and even its sweep P99 rose .118 → .152
ms despite a lower median. Do not infer a general tail improvement.
All four workloads retained the same counts of Major pauses and
slices before and after the repair. Across 680 / 72 / 32 / 72
complete intervals the median sums of sweep slices in ms were
.0423 → .0361, .6993 → .6052, 4.8856 → 4.0641 and 7.2819 → 6.6695.
Retained charges agree in each comparison. Every ordinary elapsed
range spans parity.

Six fresh AWFY pairs against G4 (same modes, load 2.1–2.5) gave
Storage +4.36% (+1.68 to +5.42), Havlak +2.16% (+1.62 to +6.20),
JSON +1.27% (+.36 to +4.99), CD −1.51%, DeltaBlue −.73%, Richards
−.21% and List −.005%. Keep reserve misses and extra safepoints in
the G6 comparison. The 5,500-frame diagnostic recheck reconciled
all 380 snapshots including 148 with only slices. It still showed
7.997 ms in one 4 KiB release at frame 5,289.

Both targeted reviews confirmed the repairs. The architecture
recheck also caught the last allocation after the final sampled
stop below. Reran the 88 owner tests, 12 extra checks (including
the ignored chain stress), stress programs, backend and admission
checks, targeted Miri and the four repository checks. All passed.
The final two unwind variants also passed under strict provenance.

**G6 activation blockers.** A further architecture counterexample
was reproduced through the Host API. In an unlimited actor, drop
the oldest root before each `root_string` once 524,288 roots are
held. Cycle through three distinct eight-byte strings and verify
each final root. In 190 batches of 65,536 allocations a steady 8 MiB
live set led to 917,501 → 10,878,948 frozen individual blocks
(14 → 166 MiB). The first 1,280 steps release just 6 MiB while
156.75 MiB are allocated between steps. The next decision has already
accumulated an order of magnitude more work. This is a bounded
work-count reproduction, with no timing inference.

Two more probes used the checked graph entry signatures and the
same KBC for each paired worker. Three alternating process pairs,
no warmup, load 2.35–2.52. Replace a rooted array of 1,048,576
u64 values once per frame for 160 frames with a 32 MiB retained
graph. The preceding array remains live at the allocation poll.
G3 vs G5 pre-stop peaks were 88.03 → 1,296.03 MiB. Each frame
then allocates one 8,388,616-byte array. Including that final
allocation gives 88.03 → 1,304.03 MiB peak charge. Ordinary peak
RSS was 104.70 → 1,325.53 MiB. G5 starts at frame 2 with 48.03 MiB,
then 85 more allocation polls promote 680 MiB before it closes.
G3 completes 27 Majors, G5 only one. Each superseded buffer
inflates the next growth trigger. With 150 MiB of distinct one-edge
wrappers referencing one shared node, 6k frames of ordinary churn
and a 1,024-wide ring, peak RSS was 309.44 → 283.30 MiB.
G5 pre-stop charge peaked at 158.37 MiB. Its old cursor visits the entire large
array before draining the queued children. G6 must bound both the
allocation window and wide worklist growth, with durable workloads
and a hard-limit control. Keep the ordinary default synchronous
until these cases and the performance gates have been checked.
