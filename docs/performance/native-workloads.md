# Native workload evidence

Use these results to select discriminating controls for the [workload plan](../native-runtime-workloads-plan.md).
Only the Windows **wrapping** comparison below uses the current arithmetic
for [scoring](../native-execution-architecture-design.md#scorecard). All results
are historical, not measurements of the documentation revision. Keep the
working-set, GC and actual-route controls even where a local target passed.

## Windows AWFY and the redesign decision

**Scope, 2026-12-26.** Assess the RS v2 proposal for a register ABI,
broader inlining and a copying nursery against the
[arithmetic-matched scorecard](../native-execution-architecture-design.md#scorecard).
Keep W6 and the current ABI as controls. Compare complete execution
paths against the [same work model](../native-runtime-workloads-plan.md#whole-invocation-awfy-work-model)
before selecting an ABI, inlining or collector migration. No new roadmap
phase starts here.

**Windows baseline under the new scorecard, 2026-12-26.** Use `9f9559c18`
with unrelated Sema and editor edits on Windows 11 x64 (26300),
i9-12900K, Rust 1.101.0 MSVC, Cranelift 0.139.1 and Zulu 17.0.7+7 with
`-Xss16m`. Reuse the same worker from
`cargo build --release --locked -p kagari-bench --bin kagari-bench -p kagari-cli --bin kg`
with default features and parallelism, fat LTO and a partially warm Cargo
cache (273 s, SHA-256 prefix `92699b2ad2d9`). The official input list and
ports are unchanged. Compile the 14 inputs serially once per policy,
2.12 s off and 2.18 s on. All checked hashes matched the previous worker
run and every wrapping artifact differed from its checked counterpart.
Reuse cached Java classes (setup 0.31 s, digest prefix `d67eef0ef382`).

**Primary timing.** Use the [full comparison](../../benchmarks/suites/awfy/README.md#hotspot-acceptance)
with four rounds, 30 warmups and 11 unbatched observations. Run fresh
[driver processes](../../benchmarks/tools/awfy.py#L218) serially with normal
GC, eager JIT, default cancellation settings and no affinity. Alternate
the first engine by case and round. Time warm execution only. Exclude
setup, compilation, linking, JIT preparation and route probes. K denotes
wrapping Kagari, J default HotSpot. All 112 processes passed the result
checks and all 56 Kagari probes were full-native. System-wide utilization
from CPU time deltas over worker lifetimes had a median of 17.2%
(range 9.8–38.5%, from Windows `GetSystemTimes`). The machine was
shared. These observations do not establish an isolated CPU cost.

**Independent control.** A preceding window overlapped Rust compilation.
We designated the entire second window as the primary run before it
started. The first used the same products and sampling, adding C
(checked) with the same worker. On even zero-based case indices use KJC, CJK, CKJ,
JKC. Reverse each order on odd indices. All 168 processes passed and all
112 Kagari probes were full-native.

Times are median process medians in ms. The first five numeric columns
come from the primary run. Divide K by J for group scoring. Use the
median of within-round ratios and its range for the strict case gate.
The final two columns are paired medians from the control, with the
range for C/K. No control samples enter the primary score.

| Case | K ms | J ms | K/J | Paired K/J (range) | Pairs ≥2× | Control K/J | Control C/K (range) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Sieve | 28.538 | 20.679 | 1.380 | 1.364 (1.292–1.446) | 0/4 | 1.380 | 0.871 (0.810–0.911) |
| Mandelbrot | 31.886 | 39.447 | 0.808 | 0.812 (0.765–0.821) | 0/4 | 0.858 | 0.980 (0.902–0.998) |
| NBody | 14.936 | 9.958 | 1.500 | 1.507 (1.427–1.552) | 0/4 | 1.512 | 1.001 (0.914–1.090) |
| Queens | 21.048 | 14.488 | 1.453 | 1.490 (1.180–1.737) | 0/4 | 1.562 | 0.983 (0.972–1.189) |
| Permute | 18.965 | 13.139 | 1.443 | 1.446 (1.398–1.466) | 0/4 | 1.356 | 0.973 (0.955–1.306) |
| List | 25.803 | 15.675 | 1.646 | 1.643 (1.244–1.671) | 0/4 | 1.590 | 0.855 (0.839–0.893) |
| Towers | 21.635 | 15.875 | 1.363 | 1.368 (1.092–1.489) | 0/4 | 1.307 | 0.969 (0.795–1.085) |
| Bounce | 17.474 | 10.062 | 1.737 | 1.696 (1.343–1.794) | 0/4 | 1.436 | 0.942 (0.893–0.976) |
| Storage | 142.935 | 37.600 | 3.801 | 3.803 (3.548–4.176) | 4/4 | 4.105 | 1.020 (0.990–1.032) |
| JSON | 136.075 | 48.891 | 2.783 | 2.786 (2.592–2.964) | 4/4 | 2.937 | 1.078 (0.942–1.306) |
| Richards | 39.695 | 50.765 | 0.782 | 0.777 (0.764–0.787) | 0/4 | 0.800 | 1.005 (0.936–1.044) |
| DeltaBlue | 27.995 | 10.468 | 2.674 | 2.689 (2.429–2.894) | 4/4 | 2.873 | 1.229 (1.053–1.660) |
| CD | 58.996 | 23.373 | 2.524 | 2.535 (2.418–2.592) | 4/4 | 2.884 | 0.818 (0.571–0.942) |
| Havlak | 175.637 | 27.469 | 6.394 | 6.124 (5.216–8.521) | 4/4 | 6.219 | 0.960 (0.839–1.226) |

**Verdict.** The primary wrapping score is **1.834× overall, 1.551×
micro and 2.481× macro**. All three exceed NA07 and the suite misses
NA09. The median paired case ratio is 1.575×. Havlak is worst at 6.124×.
The same five cases miss in every round. Dropping each round in turn
gives overall scores of 1.804× to 1.870× with the same five misses.
This measures sensitivity to the observed rounds, not a confidence
interval. The 112 primary workers took 203.85 s including warmup and
setup inside each process. The 168 control workers took 442.61 s.

In the control window the wrapping score was 1.805× overall, 1.532×
micro and 2.425× macro. The overall score ranged from 1.754× to 1.848×
when omitting any one round, with the same five misses. The checked
build with the same control Java denominators gave 1.767× overall.
The geometric mean of within-case paired C/K medians was 0.973×.
These are different statistics. The direction varies by case. The
control does not justify a uniform time credit for removing overflow
traps. The earlier 1.864× checked Windows screen used different processes
and load. Do not treat the difference as a speedup. Keep the
[Mac](#post-gc-integration) and source variants outside this baseline.

Even granting Storage and Havlak parity with Java while holding the
other twelve ratios fixed leaves **1.460× overall**. The proposed 1.13×
projection now agrees on the arithmetic setting. Its assumed costs and
cross-platform inputs still need independent evidence. Use the
[joint constraints](#storage-controls).

### Storage call placement on Windows

This earlier checked control uses the same Release worker and [Storage](../../benchmarks/suites/awfy/micro/storage.kgr)
with Random and `main` calling `run(1000)`. Compile all six controls with
`kg compile --single-file --strip-debug --overflow-checks on`. Source
compilation took 0.10–2.18 s per process, excluded from timing. In the
recursive function, substitute the child body zero, one or two times
using fresh locals. Evaluate the next depth once and keep the increment,
leaf draw, fresh arrays and ordered stores. Independently, either call
the builder at depth seven or build the root in `benchmark` and call
the builder at depth six for its four children. Each run checks 5,461
visits per tree. In separate VM counts with `run(1)` and
`kagari-bench --overflow-checks=on awfy count full 0 0 0 false storage 0 FILE`,
all six executed 4,096 reference repeats, 1,365 parent array constructions
and 5,460 reference stores. Builder calls below include the initial calls from
`benchmark`. Subtract 4,096 draws plus one call each to `run`, `benchmark`,
`Random::new` and `verify_result` from each one-tree `CallDirect` count.
These are source and bytecode counts. Native call survival, register
pressure and collection timing can all differ.

Pin to logical CPU 6, reuse the KBCs and run
`kagari-bench --overflow-checks=on awfy jit full 3 5 0 true storage 0 FILE`.
Use six rounds in table order indexed from zero, adding offsets
`0, 1, -1, 2, -2, 3` to the round modulo six. All 36 probes were
full-native. Compare process medians within each round against row zero.

| Levels per builder call | Root in benchmark | Builder calls/tree | Median ms | Paired change % (range) |
| ---: | :---: | ---: | ---: | ---: |
| 1 | No | 5,461 | 147.606 | baseline |
| 1 | Yes | 5,460 | 148.396 | +0.76 (−4.05 to +2.82) |
| 2 | No | 4,369 | 143.418 | −3.41 (−5.65 to +0.36) |
| 2 | Yes | 1,092 | 134.019 | −8.90 (−13.58 to −7.60) |
| 3 | No | 4,161 | 141.475 | −4.34 (−7.28 to −3.06) |
| 3 | Yes | 260 | 129.089 | −12.50 (−17.67 to −8.65) |

At three levels per call, starting at the root still calls the builder
for all 4,096 leaves. Moving the root out leaves 4 + 256 calls and
executes the leaf inside its parent. That version made about 95% fewer
builder calls than the original and took about 13% less time. A fixed
expansion depth alone cannot promise either saving. Keep these edits out of AWFY.
The unedited CLI and suite artifacts differed in bytes. Four alternating
pairs under the pinned settings gave 145.66 vs 146.90 ms, CLI change
−0.76% (−3.06 to +1.32%). Keep both separate from the unpinned screen.

## Publication table counterexample

These pre-W6 probes used full AWFY on Windows 11 x64, Core i9-12900K, Rust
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

Keep persistent publication storage. Sampling attributed 23.9% of JSON and
11.4% of Havlak to persistent vector lookup symbols. Optimized generic code
can share symbols across callers. Flattening Native slots alone changed JSON
time by −6.0%. Flattening both Native slots and address rows changed JSON by
−13.9% and Havlak by −8.3%. JSON made zero closure reservations. Independent
build layout can change elapsed time even where the tested path is unused.


No general table migration was accepted. Match workers, change a single
reader and repeat on independent layouts. Recheck patch and retention costs
under [JB3](../native-runtime-workloads-plan.md#jb3-retain-publication-tables).
The same older campaign saw 1,642,073 matching bindings in 1,642,393 Havlak
closure requests, but only 66 of 1,200 in CD. Do not carry that CD miss
rate forward to W6.

### Call placement and escape counterexamples

Use the same pre-W6 Windows source and diagnostic controls as for the
[table trials](#publication-table-counterexample). Keep these rewrites out
of the score. They distinguish three reasons for a surviving call.

* **JI1, dispatch.** In [DeltaBlue](../../benchmarks/suites/awfy/macro/deltablue.kgr),
  `Constraint::variables` calls the same `action` at five sites. Two arms
  at each of words 3, 13, 29 and 32 exhausted eight predictions. Word 35
  (`action(offset)`) had two framed candidates, neither eligible for the
  indirect leaf path. Moving just the last or just the first call into a
  forwarding function removed all 12,000 warm closure helpers at unchanged
  780,388 allocations (−14.5% and −14.3%). Compare the [W6 implementation](#ji1-repeated-receivers)
  separately; the edits are not measurements of that implementation.
* **JI2, final uses.** In [CD](../../benchmarks/suites/awfy/macro/cd.kgr) four
  diagonal intermediates cross a `StaticRoot` read and eight arguments
  can escape into recursion. Skip only the live-across-Runtime test for
  zero reference fields. Both builds initially expanded 12 coordinates;
  first rejections fell from 12 to eight. After rollback the four results
  at 73, 89, 105 and 121 fed physical factories. Neither build retained
  any coordinate expansion: both ran 6,497,067 direct calls and allocated
  3,282,842 objects. Count the final graph, not a speculative round.
* **JI4, residual calls.** Manually expanding seven Havlak traversals gave
  −23.0%; −30.9% also skipped empty representative paths. DeltaBlue's
  −29.0% combined three traversals with variable registration. Expanding
  `Plan.execute` alone gave +2.6%. These edits also change dispatch and
  allocation. Classify [actual rejection reasons](../native-runtime-workloads-plan.md#ji4-closure-construction-at-the-first-use)
  before changing recovery.

### Java controls and attribution

These earlier Windows controls explain why the work is split. In two
fresh processes per option, use the same full input, JVM and stack as the baseline,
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

## Post-GC comparisons

The following checked arm64 controls run from `2489889bc` to the integrated
`dda6749e2` tree on 2026-12-26. Intermediate comparisons include only the
changes named for each pair. Do not add the deltas.

Start at `2489889bc`, Apple M1 Max, 10 CPUs, 32 GiB, macOS 26.6.2
arm64, Rust 1.100.0. Use `cargo build --release --locked -p kagari-bench --bin kagari-bench`
with workspace fat LTO, default features and parallelism, warm Cargo and
file caches. Finish builds before timing. Run fresh serial processes
with no affinity, identical checked full KBC from the baseline, ordinary
GC and eager JIT. Verify each sample and the separate full-native frame
probe. Run `kagari-bench --overflow-checks=on awfy jit full 3 7 0 true CASE 0 FILE`.
Measure execution after three warmups, excluding preparation, compilation
and the probe. Report median paired changes of process medians and
observed ranges. Alternate pair order. For three builds rotate all six
orders. Peak RSS includes setup. For work counts separately add
`--features jit-dump`, set `KAGARI_JIT_METRICS=1`, use one sample after
three warmups and inspect relocated code with `KAGARI_JIT_DUMP`.
Use counts to identify removed work. They do not price it.

### JB1 and W3

A temporary counter split the last warmed reservation
by current selection, registration and result. Havlak found 1,642,341
same-image bindings in 1,642,393 attempts, DeltaBlue 408,070 in 408,082,
CD 1,164 in 1,200. The older CD miss rate did not carry over to W6.

First carry the constructor's existing tag in the spare bits of the
64-bit callback request and resolve the owner only on an absent binding
in a private control. Then drop that encoding and use the existing
actor row guard and bitmap. Six triples, one-minute load 35.1–68.2
after concurrent builds, peak RSS 51.30 / 52.25 / 52.70 MiB.

| Case | Baseline → bitmap ms | Lookup only Δ % | Bitmap Δ % (range) | Bitmap vs lookup Δ % |
| --- | ---: | ---: | ---: | ---: |
| Havlak | 188.18 → 169.15 | −7.81 | −10.55 (−11.48 to −9.13) | −3.34 |
| DeltaBlue | 34.39 → 28.97 | −10.80 | −15.75 (−20.16 to −15.14) | −6.25 |
| CD | 58.55 → 58.35 | −.22 | −.14 (−1.19 to +.04) | +.01 |
| Richards | 43.33 → 42.83 | −.89 | −1.12 (−1.73 to −.41) | −.14 |

Havlak's closure reservation callbacks fell to 42,433 and DeltaBlue's
to 10,977. New weak registrations stayed at 51 and 12. Remaining
callbacks include word refills, which still use the complete request.
The heap charged exactly the same 262,977,960 and 25,299,464 bytes
and attached 22,834 and 3,136 pages respectively on both sides.
The bitmap removes transfers, leaving page demand unchanged. Keep
the existing bounded actor-local reuse policy and revisit surviving
page traffic after eliminating temporary values. On arm64 the hit
checks the row extent and image, mask and checked ceiling before
committing the bit and charge. It reaches the header stores without
a call. Diagnostic native bytes grew 163,752 → 165,880 and
139,180 → 140,520. Recheck layout effects on unrelated programs.

### JI1: repeated receivers

The eight predictions are shared by receiver SSA ID, not by capture value.

Six pairs, load 14.8–17.2, peak RSS 52.42 / 51.52 MiB. DeltaBlue
28.94 → 23.22 ms, −20.03% (−28.45 to −17.36). Controls were
Havlak +.50% (−4.09 to +1.87), CD −.84% (−2.77 to +.92) and
Richards −.20% (−2.83 to −.004). Native bytes 140,520 → 140,112,
unchanged for Havlak and CD. DeltaBlue had two more arm64 direct
call sites and one fewer indirect instruction. Warm closure helpers
12,000 → 0, Runtime entries 12,001 → 1, private calls
2,064,627 → 2,076,627 and published frames 30,229 → 6,375.
All 780,388 allocations, charged bytes and pages matched.

Expansion disabled (`KAGARI_JIT_NO_INLINE=1`) also removed exactly 12,000
helpers. Both workers allocated 780,528 objects. Havlak kept 37 legitimate
misses. Ten diagnostic pairs with `KAGARI_JIT_PLAN_TIMES=1`, one cold sample,
showed median backend preparation through finalization 68.23 → 70.15 ms,
excluding projection.

### JB2 scalar calls

Follow the [closed call contract](../native-execution-architecture-design.md#general-native-calls).
Only the installed, audited operation
can select a local process target. Keep the direct scalar path
independent of aggregate transport. The existing [NI01 driver](../../benchmarks/examples/intrinsics/measure.rs)
now runs the VM and JIT here and includes reloadable AOT on Windows.
Build `cargo build --release --locked -p kagari-bench --example intrinsics`
and run `target/release/examples/intrinsics 65536`. Use the same
permutation for asin with `(z - 256) / 256.0`, preserving a finite sum.
The earlier sin scale is outside the domain for 503 of 512 inputs.

Eight alternating pairs, two warmups, eleven timed iterations per
process, 65,536 calls per iteration, clocked after loading. Same
33,817-byte package recipe. Median ns per call including loop, load
31.0–62.4. Peak RSS 49.00 / 48.38 MiB. Median export 102.59 / 99.90 ms,
VM load 2.43 / 2.39 ms, eager JIT load 44.76 / 43.78 ms.

| Operation | JIT ns | Paired Δ % (range) | VM ns | Paired Δ % (range) |
| --- | ---: | ---: | ---: | ---: |
| asin | 100.50 → 5.19 | −94.85 (−94.92 to −94.75) | 65.87 → 40.52 | −38.47 (−39.17 to −37.93) |
| asin via wrapper | 205.91 → 5.19 | −97.49 (−97.51 to −97.43) | 117.70 → 90.84 | −22.93 (−24.30 to −9.11) |
| sin | 4.65 → 4.61 | −.22 (−2.76 to +.86) | 37.52 → 36.92 | −1.61 (−3.68 to +.24) |
| generic powi | 89.88 → 89.84 | +.19 (−1.22 to +1.18) | 54.94 → 55.94 | +1.30 (−1.24 to +2.96) |

A first build regressed powi at 32,768 calls by 3.18% JIT and 6.75% VM
in eight pairs. The arm64 thunk now called `Parameters::decode` out of
line and needed 128 stack bytes instead of 48. Consume scalar arguments
in source order through the existing checked reader. That removes the
intermediate Result tuple and restores the 48-byte frame. Repeating the
same scale gave +.38% / +.97% with ranges crossing zero.
Six AWFY pairs after JI1 gave CD +.21%, Richards +.19% and JSON −.03%.
These calls do not explain JSON's managed traffic.

### JB2 managed calls

Before selection, JSON made 3,558,000 leaf attempts; 2,607,300 slices
were shared one-byte hits. An ASCII cursor rewrite also changed comparisons
and script calls. It does not predict a slice-only gain.

After the scalar change, JSON took 159.94 → 140.37 ms for the slice
change alone, −12.31% (−13.21 to −11.82). Havlak, without slices,
gave −.62% (−2.89 to +1.60). Six pairs, load 6.13–7.62 and peak
RSS 52.58 / 51.95 MiB. Two disposable controls explain the result.

- Keep the callback signature and windows, replacing the lookup and
  dispatch by the known operation. Six pairs gave 160.00 → 148.72 ms
  (−7.04%, −8.03 to −5.46). This includes the dispatch change.
- Rotate all six orders of that control, an operand-only callback and
  the final inline slice. Medians were 149.06 / 146.04 / 140.03 ms.
  The second step removed staging (−2.02%), the third removed the
  transition (−4.30%). The separate comparisons are not additive.

With the inline slice in both builds, moving ordering to the same
text path gave 141.41 → 137.61 ms, −2.86% (−4.05 to +.73),
eight pairs, load 22.66–28.37, peak RSS 29.48 / 29.98 MiB.
The old ordinary Native fallback compared the whole input between
entry and return. It now shares Runtime's cancellable byte batches.
An instrumented invocation removed 2,848,100 slice callbacks and
449,200 comparison callbacks. Exactly 240,800 slices, zero comparisons
and 1,054 Buffer misses still enter ordinary Native execution. The new
code uses libc for byte ordering. JSON retained 1,606,100 allocations,
40,936,000 charged bytes and 241,854 Runtime Native calls.
Emitted code after both text changes was 163,364 bytes vs 161,196
after JI1. The comparison operands grew InstalledOp from 24 to 32 bytes
inside an unchanged 104-byte instruction and 296-byte JitBody.

Outside timing, compare the 25,820-byte RAP document and two small
documents using ordered pairs and raw number strings from Python's JSON
decoder against a temporary traversal of the Kagari parse tree. VM and
eager JIT agreed on 601 keys, 1,355 string values and 715 numbers, with
five malformed positions checked separately against the prior parser.
For `[1,]` the parser reports the attempted value at byte 3.
The official fixture and scoring remain unchanged.

**JB2 Buffer and JI3.** A second pointer in JitVmCtx (now 256
bytes) admits the fixed-width constructor. This changes the callback
operands and removes the slot dispatch, without moving the operation
out of the allocator. In Havlak, 2,009,480 constructors now pass only
the invocation, physical kind and count. 9,567 replay. The 180,644
managed moves keep the slot. Emitted code shrank 165,880 → 164,840
bytes with the same 936 indirect call instructions. The 6,515,946
objects, 262,977,960 charged bytes, 22,834 page events and 9,567
ordinary Native transfers are unchanged. Corresponding constructor
attempts / misses were 173,700 / 1,054 in JSON, 211,398 / 3,311 in CD
and 108,247 / 594 in DeltaBlue. Unit operations now return a commit
status instead of a second copy of the receiver.

Six pairs against the ordering build gave Havlak −5.08% (−6.73 to
−1.25), CD −1.94% (−2.64 to −1.71), JSON −.05%, DeltaBlue −1.70% and
Storage +3.67% (+3.12 to +6.94). Load 14.78–19.89, peak RSS 51.80 /
53.53 MiB. Storage uses no Buffer. Its generated image remained 7,436
bytes and its recursive body had just two changed context offsets.
The repeat helper's instructions matched modulo addresses and trailing
padding. This result reproduced. Attribution to layout remains uncertain.

[JI3 controls](#storage-controls)
isolated the change to dynamic construction. A 32-byte inverse class
table derived from existing strides removed a chain of comparisons
but added a dependent read. In six rotations it cost +12.29% in the
repeat control and +11.09% in Storage (+8.03 to +11.36) relative to
the Buffer build. Havlak +2.88%. Removed the table and its test.
Keep the seven heap classes. Reuse the inclusive limit in the running
banks for all noncollecting reservations, including Rust callbacks.
Only a rooted transfer refreshes credit. A failed log append revokes it.

Six further rotations, full JIT, load 5.91–8.91. Times are ms per
invocation. The last column compares the final change against Buffer
alone. Peak whole-worker RSS 53.16 / 52.08 / 53.34 MiB.

| Workload | Before Buffer | Buffer | Shared limit | Paired Δ % (range) |
| --- | ---: | ---: | ---: | ---: |
| Repeat alone | 49.60 | 55.21 | 47.77 | −13.46 (−13.99 to −13.16) |
| Matched recursion | 29.52 | 29.55 | 29.52 | −.09 (−1.46 to +.12) |
| Storage | 108.26 | 112.39 | 106.65 | −4.83 (−5.45 to −3.80) |
| Havlak | 167.78 | 159.05 | 157.01 | −1.72 (−2.79 to +5.61) |

Combined, Storage was −1.23% (−2.25 to +.39) and Havlak −5.84%
(−8.07 to −1.41). The repeat helper still does full-width admission,
checked charging, reservation, initialization and panic recovery.

A private wide-clear control combined adjacent zero stores. [Go 1.23
arm64](https://github.com/golang/go/blob/go1.23.0/src/runtime/memclr_arm64.s#L40-L76)
can use wider clearing for a known writable range. Our short tail must
preserve the live input prefix and avoid an external call. Six pairs
against shared credit gave +.61% for repeat, −.12% for Storage and
+3.51% (+2.98 to +3.89) on matched recursion. Discarded the extra path.

### Integer carriers

**Integer carriers, 2026-12-26.** The [implementation](../value-layout-design.md#connect-the-existing-producers)
reuses the prepared signature, VM layout and JIT call slot. Deleted the
captured checked and overflowing thunks, private pair builder and duplicate
per-operation destinations. Reuse the existing ordinary reference conversion
for a managed output and keep Buffer transfers separate. No new group ABI.

Use the [post-GC protocol](#post-gc-comparisons) after JI3, with
`cargo build --locked --release -p kagari-bench --example intrinsics`
and `target/release/examples/intrinsics 65536`. The [additional controls](../../benchmarks/examples/intrinsics/scalar.kgr#L674)
run on both builds, with the Rust oracle outside timing. Eight alternating
process pairs, two warmups and eleven samples. Medians include the loop
(ns per iteration), load 2.93–3.86, peak RSS 53.52 / 49.20 MiB. Export
103.50 / 102.97 ms, VM load 2.51 / 2.48 ms, eager JIT load 45.63 / 45.82 ms.

| Case | JIT ns | Paired Δ % (range) | VM ns | Paired Δ % (range) |
| --- | ---: | ---: | ---: | ---: |
| i32 checked, unwrap_or | 106.82 → 1.14 | −98.93 (−98.94 to −98.89) | 123.74 → 89.62 | −27.60 (−28.38 to −25.89) |
| i32 direct match | 105.83 → 1.14 | −98.92 (−98.95 to −98.89) | 71.76 → 40.40 | −43.82 (−44.53 to −42.93) |
| u64 checked, unwrap_or | 389.64 → 1.22 | −99.69 (−99.69 to −99.68) | 238.59 → 186.16 | −22.01 (−22.20 to −20.26) |
| u64 direct match | 109.90 → 1.15 | −98.95 (−98.97 to −98.92) | 189.97 → 138.15 | −27.19 (−27.72 to −26.83) |
| u64 overflow pair | 155.10 → 1.22 | −99.21 (−99.24 to −99.19) | 234.56 → 137.52 | −41.40 (−41.69 to −41.13) |

Separate six-pair comparisons identify the costs.

1. Component placement alone reduced the wide unwrap from 391.72 to
   149.93 ns. Unpacking a managed result slowed the wide match by
   30.66% and the pair by 21.65%. A provider without direct components
   can still incur this conversion. Keep it available for general replay.
2. Returning exact words removed packaging. A diagnostic run of 2,048
   iterations formerly allocated 1,536 wide Some objects (24,576 B),
   2,048 pairs (65,536 B) and zero narrow boxes in both engines. All
   five cases now allocate zero. Before instruction selection the JIT
   still crossed 2,048 provider boundaries. Wide match cost 110.85 ns.
3. Emitting the checked operation removed all of those transitions.
   Forwarding narrow components removed the remaining two packing
   shifts at a direct match (200 → 168 B, 1.37 → 1.14 ns). An unchanged
   expression moved −7.23% in this pair. Attribute only the removed work.
   Before the series, the narrow and wide matches took 356 / 384 B
   with 11 stores each. Now 168 / 188 B, two stores and no stack
   access in either. With `--features jit-dump` and
   `KAGARI_JIT_NO_INLINE=1`, both unwraps still enter a private Script
   call 2,048 times. Only the actual narrow call retains a pack.

### Guarded factories

CD used the W5 residual call with a shared decision on recursive siblings.

On the [same Mac](#post-gc-comparisons) after NI08, eight alternating
pairs, load 7.15–10.43, CD took 56.684 → 52.138 ms, paired −8.30%
(−8.68 to −7.17%). Havlak −1.69% (−6.36 to +3.04%) is inconclusive.
Maximum process RSS for both cases was 51.81 → 51.52 MiB. Separate
diagnostic builds showed these changes for the last warmed CD call.

| Work in one CD call or image | Before | After |
| --- | ---: | ---: |
| Managed objects | 3,282,842 | 2,511,834 |
| Charged bytes | 116,058,464 | 91,386,208 |
| Collections | 62 | 50 |
| Traced edges | 643,694 | 481,234 |
| Peak retained heap bytes | 3,640,784 | 3,390,704 |
| Private calls | 6,497,067 | 6,322,800 |
| Frame publications | 43,561 | 37,863 |
| Generated bytes | 185,368 | 184,980 |

Eight final edges share the leaf. Counted direct / indirect arm64 call
instructions changed from 247 / 1,237 to 256 / 1,237. In eight separate
cold pairs with `KAGARI_JIT_PLAN_TIMES=1`, median total JIT time was
85.73 → 85.41 ms, including 0.081 → 0.091 ms of call planning.

**Counterexample.** Additional pure work can execute twice on acceptance.
For a control outside the suite, start from
[`jit-keys`](../../benchmarks/tests/fixtures/jit-keys.kgr), insert 8, 16,
24 or 32 false rejections (`key.y > origin.y + k.0`, k starting at 2)
before the x test. Add one to both coordinate offsets before conversion
to accept every candidate. Check 50,003 iterations using
[`jit-calls`](../../benchmarks/README.md), six warmups, eleven samples and
four alternating process pairs per variant. Unbounded sharing regressed
the last two all-accept controls by 53.11% and 64.55%. Discard it.
Charging a complete decision against the existing expansion budget
restored both controls (−0.51% and −0.15%).

**Accepted calls.** First call `inside(origin, origin)` and move
publication to a separate function. At 12, 16, 20
and 23 additional comparisons the decision fits, but a second copy
does not. Sharing it saved 4.15–24.42% when one in four keys passed.
At full acceptance the same four changes cost 28.05%, 33.78%, 38.91%
and 42.91%. Requiring the remaining consumer to exceed the budget
restored these controls but failed when 128 updates in the publication
function made its body large. With 16 comparisons and full acceptance,
the loss was 6.97% with the updates and 33.59% with the updates behind
an untaken branch. Discard the residual size test.

**Recursion.** Continue after publication by offering a fresh key with
the same x and decrementing y. Keep both original acceptance rates.
With 5,003 outer calls and a step of one, at most three keys publish per
chain. Sharing the recursive decision saved 0.57–2.51%. With a step of
1/8, up to 17 keys publish. Almost every call now repeats the decision,
costing 18.74–20.02%. With two children (second x one larger), 1,503
outer calls and steps of one and 1/2, sharing saved 4.93–8.70%.

Keep sharing only across siblings.
An ordinary call or a block with a single recursive edge cannot use
this shortcut. On the final build, four alternating pairs per input
against the build before JI2 and JI4, the four large publications and
four chains kept identical emitted sizes and changed −0.22 to +0.13%.
The four trees saved 3.69–7.54% and added 232–304 bytes. One-minute
load 35.80–60.29 after the builds. Repeating pure work on acceptance
remains possible. The
[SDK control](../../crates/kagari/tests/compact_jit/materialization.rs)
checks both refusals, then replaces the leaf so a previously rejected
child escapes. Also check aliases across collection, frame denial, trap
location and subsequent actor reuse.

### Closure first use

Six Havlak and three DeltaBlue traversals could place a closure on the
nonempty arm. See [JI4](../native-runtime-workloads-plan.md#ji4-closure-construction-at-the-first-use)
for the competing refusal causes.

* **Isolation.** Use `jit-calls` for 50,003 applications of a counted
  loop taking a closure which adds the 1-based index to a captured sum.
  An untaken negative-index arm allocates a two-element array. Verify
  the sum at lengths zero, alternating zero/one, and one. After six
  warmups, eleven samples, six alternating pairs, load 10.97–14.63,
  the elapsed times were 150.29 → 31.39 µs (−79.10%), 240.85 → 197.62
  (−18.00%) and 365.12 → 372.77 (+2.07%, range +1.67 to +3.19%).
  Generated bytes rose from 4,480 to 4,528. Always entering the call
  can cost more.
* **Integration.** After the first JI2 guard, eight fresh pairs, load
  6.18–10.97, Havlak +0.01% (−3.50 to +2.51%), DeltaBlue +0.55%
  (−7.04 to +6.92%) and CD +0.43% (−0.99 to +1.78%). No clear
  throughput gain here. Peak process RSS across the three was
  53.47 → 51.33 MiB. Havlak code grew from 164,840 to 165,380 bytes.
  Eight diagnostic cold pairs gave 63.37 → 63.82 ms total JIT time.
  DeltaBlue did not save allocations on this input.
* **GC work.** A single warmed Havlak call happened to collect more
  after the change (69 → 70). In the same diagnostic process per
  version, keep the last 24 invocations after three warmups (`full 26 1
  0 true`, exclude the independent route probe). Mean collections fell
  69.63 → 66.00 and traced slots 8.24 → 7.96 million. The saving of
  392,424 objects and 9,418,176 bytes per call was exact. Peak retained
  storage fell from 27,476,872 to 25,771,032 bytes. Count work separately
  from time. Leave the collection policy unchanged.

### Field stores after W6

Use the [existing post-write contract](../spec/codegen-backend.md#managed-reference-stores).
[OpenJDK 21u C2](https://github.com/openjdk/jdk21u/blob/master/src/hotspot/share/gc/g1/c2/g1BarrierSetC2.cpp#L342-L357)
can omit the post barrier on a known null. A deletion barrier such as
[Go 1.24's](https://github.com/golang/go/blob/go1.24.0/src/runtime/mbarrier.go#L20-L44)
would still need the old edge. Kagari rescans parents for new edges.
Reuse the existing scalar SSA projections for a fieldless enum and
checked immediate results. Keep the actual field store. Omit only the
post barrier for this proven non-reference. Unknown inputs, reference
joins and array cards keep the ordinary checks.

With both workers on W6 after JI4, ten alternating pairs at load
11.54–16.11, Towers fell 27.132 → 26.154 ms (−3.29%, −4.77 to −3.00%).
List −0.08% and DeltaBlue −0.43% both crossed zero. Peak RSS across
the three was 47.61 → 46.64 MiB. On arm64, the constant field store
lost a flag load and branch. The next pointer store to that very field
kept both. Total Towers code fell 13,928 → 13,800 bytes and indirect
calls from 69 to 65. Allocation stayed at 9,002 objects and 288,048
bytes per invocation with three collections per 24 warmed calls on
each side. In an isolated build, omitting the barrier on the joined
reference as well made the [stress test](../../crates/kagari/tests/compact_jit/fields.rs)
fail at the [independent observer](../../crates/kagari-runtime/src/heap/verify.rs)
with a missing old-to-young record.

## Post-GC integration

**Full checked AWFY, 2026-12-26.** Use the [Mac protocol](#post-gc-comparisons)
with three Release executables. G0 is the original synchronous collector
at `d104d5099`, W6 is `2489889bc` with generational and incremental GC,
and Integrated is `dda6749e2` with the changes above on W6. Reuse
the two previously built control workers. Verify their hashes and the
identical KBC inputs. Run all six orders of the three processes,
reversing order on alternate cases. All 252 workers passed the result
and full-native probes. Load 4.95–35.80, falling after builds. Times
are median process medians in ms, changes are paired median elapsed
ratios with their observed range. Comparisons to G0 include all changes
since G0, including the heap and other runtime work.

| Case | G0 | W6 | Integrated | Δ vs W6 % (range) | Δ vs G0 % (range) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Sieve | 29.531 | 29.422 | 29.396 | −0.05 (−0.90 to +1.63) | +0.05 (−0.95 to +1.27) |
| Mandelbrot | 39.223 | 39.345 | 39.207 | +0.01 (−1.76 to +0.42) | −0.06 (−1.35 to +0.73) |
| NBody | 20.793 | 20.812 | 20.748 | −0.09 (−3.13 to +0.43) | −0.03 (−2.79 to +0.56) |
| Queens | 23.153 | 23.271 | 23.147 | −0.49 (−2.55 to +0.29) | +0.01 (−1.78 to +0.81) |
| Permute | 19.715 | 19.768 | 19.806 | +0.43 (−0.36 to +0.62) | +0.55 (−2.25 to +1.12) |
| List | 26.146 | 25.738 | 25.733 | −0.02 (−0.75 to +0.75) | −1.66 (−2.37 to −1.18) |
| Towers | 25.546 | 26.609 | 25.981 | −2.41 (−3.06 to +0.57) | +1.69 (−0.75 to +4.38) |
| Bounce | 21.634 | 21.247 | 21.263 | −0.12 (−2.42 to +1.05) | −1.86 (−4.42 to −0.97) |
| Storage | 118.374 | 107.446 | 107.223 | −0.38 (−3.36 to +1.39) | −9.66 (−11.41 to −7.80) |
| JSON | 163.266 | 161.042 | 138.324 | −14.24 (−14.71 to −13.74) | −15.40 (−15.81 to −14.80) |
| Richards | 48.751 | 42.747 | 42.449 | −0.36 (−1.27 to +0.13) | −12.75 (−13.13 to −12.28) |
| DeltaBlue | 32.012 | 33.929 | 22.767 | −33.10 (−33.59 to −31.68) | −28.90 (−29.55 to −28.65) |
| CD | 67.132 | 57.500 | 52.034 | −9.55 (−9.93 to −8.70) | −22.41 (−24.12 to −22.19) |
| Havlak | 161.378 | 185.942 | 156.230 | −15.38 (−17.72 to −14.61) | −2.87 (−4.53 to −1.32) |

The geometric mean of the 14 paired ratios fell 5.95% against W6
and 7.18% against G0. Against W6, the nine micro cases fell 0.35%
and the five macro cases fell 15.24%. The maximum whole-worker RSS, including setup,
was 38.06 / 51.02 / 51.77 MiB in table order. The bench executable
grew 41,040 bytes over W6. On this target, JitVmCtx grew from 240
to 256 bytes. JitInstruction stayed at 104 bytes and JitBody at 296.
Keep small changes that cross zero open.

A separate Towers repeat (18 triples, load 5.13–5.67) gave 25.482 /
26.609 / 25.837 ms. All 18 runs improved against W6 (−2.80%, −5.26
to −0.44%). A residual +1.38% against G0 varied from −1.66 to +3.64%.

Separate diagnostic runs on W6 and the combined changes, 24 invocations
after three warmups, distinguish the mechanisms. DeltaBlue published
28,527 → 4,745 frames per call with unchanged object count and 8.58
collections. Havlak saved 392,424 allocations. CD fell from 3,282,842
to 2,511,577 objects, 116,058,464 to 91,382,096 charged bytes and
62.08 to 48.92 collections. Peak retained heap bytes fell from
27,476,872 to 25,771,032 for Havlak but rose from 3,724,000 to
3,825,104 for CD. Retained bytes and allocation volume can move in
different directions. Storage still allocated 5,462,001 objects and
346,432,016 bytes on this input. Keep collection scheduling unchanged.

**Cold preparation.** In separate diagnostic builds, six new process
pairs with `KAGARI_JIT_PLAN_TIMES=1`, load 3.32–3.69, give the total
JIT times below. Count bytes in the relocated arm64 functions with
dumping enabled separately. Havlak added 1,540 bytes and 0.83 ms of
preparation. Median call planning there was 66.5 → 67.2 µs.

| Case | W6 → Integrated JIT ms | Paired Δ % (range) | W6 → Integrated code bytes |
| --- | ---: | ---: | ---: |
| Storage | 3.34 → 3.35 | −0.25 (−7.91 to +5.07) | 7,436 → 7,436 |
| Towers | 5.76 → 5.63 | −2.20 (−4.63 to +0.41) | 13,928 → 13,800 |
| JSON | 56.43 → 56.42 | +0.23 (−2.61 to +7.06) | 161,196 → 162,708 |
| CD | 85.10 → 85.86 | +0.26 (−1.81 to +2.58) | 185,356 → 185,088 |
| DeltaBlue | 67.22 → 68.48 | +1.62 (−2.04 to +5.99) | 139,180 → 138,880 |
| Havlak | 63.14 → 63.97 | +1.31 (+0.65 to +3.54) | 163,752 → 165,292 |

**Warmed HotSpot comparison on the same Mac.** Use Zulu OpenJDK
17.0.7+7 with `-Xss16m` and the same Release worker as above.
Run `uv run python scripts/bench.py run awfy --full --engines jit,java-jit --overflow-checks on --runs 6 --warmups 30 --samples 11`.
Alternate the two processes by case and round. KBC compilation took
0.92 s in four processes with a cold artifact cache. All 14 hashes
matched the three-way comparison. Setup took 1.61 s in total, excluded
from the samples. All JIT routes were full-native. Load was 3.57 during
the last round, without continuous sampling. Times in ms.

| Case | JIT | HotSpot | Ratio of medians | Paired median (range) |
| --- | ---: | ---: | ---: | ---: |
| Sieve | 29.359 | 31.133 | 0.943 | 0.943 (0.933–0.977) |
| Mandelbrot | 39.101 | 38.285 | 1.021 | 1.021 (1.016–1.036) |
| NBody | 20.729 | 15.055 | 1.377 | 1.378 (1.375–1.390) |
| Queens | 23.124 | 11.253 | 2.055 | 2.066 (2.037–2.080) |
| Permute | 19.793 | 17.445 | 1.135 | 1.134 (1.117–1.141) |
| List | 25.736 | 17.489 | 1.472 | 1.472 (1.468–1.477) |
| Towers | 25.809 | 17.551 | 1.471 | 1.471 (1.467–1.478) |
| Bounce | 21.195 | 10.956 | 1.935 | 1.938 (1.860–2.055) |
| Storage | 106.870 | 18.375 | 5.816 | 5.836 (5.714–5.989) |
| JSON | 137.838 | 55.854 | 2.468 | 2.467 (2.453–2.519) |
| Richards | 42.373 | 73.416 | 0.577 | 0.577 (0.573–0.580) |
| DeltaBlue | 22.744 | 10.649 | 2.136 | 2.140 (1.970–2.330) |
| CD | 52.043 | 25.786 | 2.018 | 2.016 (1.974–2.055) |
| Havlak | 153.925 | 31.097 | 4.950 | 4.985 (4.603–5.690) |

As a checked control only, the [scorecard](../native-execution-architecture-design.md#scorecard)
geometric means are 1.616× micro, 1.979× macro and 1.738× overall.
Numerically all three exceed NA07 (1.30× / 1.80× / 1.30×). NA09 remains open.
Six cases miss the independent per-case target. CD, DeltaBlue and
Bounce had individual pairs on both sides of 2×.

**VM screen.** Use the same W6 and integrated workers, four alternating
pairs, one warmup and three checked samples per process. Load 3.22–5.13,
peak RSS 56.59 → 55.94 MiB. Paired times fell on NBody (−0.72%,
−1.17 to −0.22%), Storage (−4.11%, −4.70 to −3.36%), Towers (−5.38%,
−6.60 to −4.92%) and DeltaBlue (−1.46%, −3.51 to −0.41%). An earlier
four-pair screen before the last two JIT changes gave JSON −0.74%
(−1.01 to −0.62%) and Havlak −3.93% (−4.49 to −3.28%) against W6.
Do not attribute small shifts to individual VM paths.

### Execution outside AWFY

Compare the W6 tree to the combined changes. Use the
[same build settings](#post-gc-comparisons) for the `embedding_jit` and
`game_tick` examples, six balanced process pairs and no diagnostic
counters. These controls cover active and retained code, Host handles
and frame work. They do not isolate individual optimizations.

- **Reload.** Use `--reload`, reversing the order inside alternate pairs
  and balancing process order. Check the separate `--check` run. With
  eleven samples per kernel, load 3.29–4.40, the fixed and live loops
  changed −0.20% and +0.16%. Before replacement, closure entry and loop
  times changed +0.73% and −0.25%. After replacement, these changes
  were +0.48% and −2.28% for the old closure and +0.45% and −7.12%
  for the new one. Current loops after a patch took about 2.60 instead
  of 2.91 µs (−9.76 to −10.59%). Across 14 edit cycles per process,
  preparation went from 337 to 327 µs (−3.88%, −8.23 to +4.38%)
  and publication from 6.03 to 5.95 µs (−3.13%, −16.76 to +21.44%).
  First-call and patch timings varied too much to infer an improvement.
- **Frames.** Follow the [game tick oracle](../../benchmarks/tools/game_tick.py)
  with seed 271, one and eight actors, 128 players per actor. Check VM,
  fixed, live JIT, issued and Host routes over 64 ticks against Python.
  Check the four timed paths against Rust through tick 24,577, including
  final state. After the first tick and 16,384 warmups, measure 8,192
  ticks per process. Load 3.58–4.14. For one actor the live JIT P99
  was 1.208 → 1.209 µs with −0.57% throughput. For eight, P99 went
  8.729 → 9.313 µs (+4.78%) and throughput fell 5.17% (−8.57 to
  −1.09%). The fixed, issued and Host routes changed −0.05%, +0.61%
  and +1.79% in throughput at eight actors. All three ranges cross zero.
  In 24 further balanced triples at eight actors (load 5.67–6.79), the
  live JIT paired throughput change against W6 was +0.01% (−10.11 to
  +8.75%, 12 slower) and P99 was +1.14% (−8.77 to +102.86%, 13 slower).
  One process reached 17.67 µs P99. Against the intermediate build
  before the recursive restriction and field barrier change, throughput
  was −3.93% (19 slower). This loop has neither recursion nor optional
  reference stores. Keep the variation visible when comparing builds.

## Individual AWFY diagnoses

On `dda6749e2`, the 14 [warmed comparisons](#post-gc-integration)
have a median paired ratio of 1.705× across cases, from 0.577×
(Richards) to 5.836× (Storage). Five cases exceeded 2× in at least
five of the six pairs. CD straddled the threshold. Bounce crossed it
once. The other seven never did. Include Mandelbrot as a compute control.

| Case | Paired median | Pairs ≥2× | Worker samples, ordinary / mapped | GC %, ordinary / mapped | Generated code %, mapped |
| --- | ---: | ---: | ---: | ---: | ---: |
| Storage | 5.836× | 6/6 | 4,011 / 4,015 | 17.95 / 15.04 | 31.73 |
| Havlak | 4.985× | 6/6 | 3,853 / 3,831 | 30.83 / 32.39 | 43.23 |
| JSON | 2.467× | 6/6 | 4,045 / 3,994 | 4.08 / 4.68 | 29.02 |
| DeltaBlue | 2.140× | 5/6 | 4,076 / 3,968 | 23.06 / 24.22 | 66.56 |
| Queens | 2.066× | 6/6 | 4,098 / 4,088 | 0.02 / 0.15 | 83.46 |
| CD | 2.016× | 3/6 | 4,105 / 4,069 | 4.95 / 4.40 | 78.86 |
| Bounce | 1.938× | 1/6 | 4,095 / 4,063 | 0.32 / 0.34 | 97.69 |
| Mandelbrot | 1.021× | 0/6 | 4,094 / 4,052 | 0 / 0 | 99.98 |

**Attribution.** Use the [same Mac and release settings](#post-gc-comparisons)
and Cranelift 0.139.1. Run `kagari-bench --overflow-checks=on awfy profile-jit CASE`
with the [macOS sampler](../../benchmarks/tools/macos.py) for five seconds
at 1 ms during the ten-second execution loop. Sample the ordinary binary
and a separate build with `--features kagari-codegen-cranelift/jit-dump`
and `KAGARI_JIT_DUMP` to map PCs through `perf.map` and projected body
IDs. Load at launch was 3.58–16.74. Count each worker sample once.
Identify generated code by the leaf PC. Group Runtime stacks by
collection or sweep, allocation helpers, frame publication or return,
then remaining Native calls. These shares locate work within Kagari.
They cannot measure how much of the gap to Java that work explains.
At fixed Java times, Storage and Havlak would need 65.7% and 59.9%
less elapsed time respectively just to reach 2×. Collection alone
accounts for a much smaller share in both profiles.

**Controls.** Count operations in a separate warmed invocation with
the JIT metrics above and temporary helper counters. Time the ordinary
worker without probes. Compile temporary variants and their unchanged
controls with `kg compile --single-file --strip-debug --overflow-checks on`.
Check results and full-native execution. Use six alternating pairs
or all six orders for triples, three warmups and seven samples per
process (load 2.87–3.56, Storage 13.46–15.33, overflow policy
5.03–5.38). For matched Java splits and JVM flag controls use four
alternating pairs, 30 warmups and 11 samples (load 3.19–5.03 and
8.31–13.46 respectively). Report median paired changes and ranges.
Keep these experiments out of the score. Splits can change lifetimes,
inlining and collection timing. Their times cannot be added.

1. **Storage — array construction and recursive calls.** The
   [JI3 controls](#storage-controls)
   took 111.14 ms for full construction, 48.93 ms for isolated repeats
   and 29.36 ms for recursion with preallocated arrays. The [matched
   controls below](#storage-controls) separate which
   arrays are fresh, where recursion survives and how often the
   collector sees the graph under construction.

2. **Havlak — costs within each traversal.** Keep the graph and 1,500
   dummy iterations fixed. With 1, 25 and 50 discarded recognition
   passes, JIT took 15.98, 82.10 and 153.49 ms against 3.99, 18.41 and
   33.07 ms on Java. Each additional pass allocates 112,166 objects.
   At 50 passes there are 6,123,522 allocations, 2,009,480 Buffer
   attempts and 8,049,610 traced slots. Java vectors start with null
   storage. Giving the path, pool and work vectors a shared empty
   backing until first growth removed 986,811 allocations and saved
   5.60% (3.90–7.32%). Check temporary vector growth, union-find
   traffic and retained edges separately. Any shared implementation
   must preserve observable identity and heap limits.

3. **JSON — string slices and caller state.** Of 241,854 Native calls,
   240,800 take the [slice fallback](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/text.rs).
   There are 583,102 frame publications. Publication and return account
   for 36.0 / 36.2% of samples, remaining Native calls 24.5 / 25.4%.
   Slice a 16-byte ASCII string 50,003 times at offsets `i & 7`, checking
   the length sum. Widths 1, 2 and 8 took 0.20, 11.60 and 11.51 ms.
   With four extra recursive callers checking length on return they
   took 0.83, 28.41 and 28.30 ms. Width one avoided allocation and
   publication. Both wider inputs allocated 50,003 strings and went
   from 50,003 to 250,015 publications. Preventing Java inlining of
   `JsonPureStringParser` methods `read`, `readChar` and `readDigit`
   cost 8.59% (5.37–9.11%). Isolate allocation from transfer and
   recovery before optimizing the copy itself.

4. **DeltaBlue — projection.** At size 12,000, chain alone was 1.454×
   (1.412–1.519) and projection 3.104× (3.032–3.127). Registering
   constraint endpoints in order without the `variables` callback
   removed 24,004 allocations and 84,008 private calls in projection
   and saved 10.06% (4.82–15.41%). The full case lost 36,006 allocations
   and 120,012 calls but elapsed time changed only −1.97% (−4.62 to
   +0.44%). Trace fan-out through scale and offset, and the live graph
   across the transition from chain to projection.

5. **Queens — generated recursive body.** `place_queen` took 82.9% of
   mapped samples. The accessors were already inlined. Expanding them
   in source and keeping the arrays in locals saved 8.57% (7.62–9.08%)
   with the same 40,005 allocations and 1,141,001 private calls.
   Adding only the locals after expansion changed time by −0.21%
   (−2.76 to +0.20%) even as unsigned branch sites fell from ten to
   eight. The three bodies occupied 2,516, 1,884 and 2,012 bytes in
   original, expanded and expanded-with-locals order. Disabling Java
   inlining of `Queens::placeQueen` cost 8.71% (7.81–10.45%). Compare
   joins, loads and trap paths after inlining before moving any checks.

6. **CD — temporary tree insertion result.** Generated `tree_insert`
   and `put` bodies took 15.3% and 11.0% of mapped samples, with
   `is_in_voxel` at 13.7%. Consuming the inserted node or replaced
   value directly inside `put` removed one private call and one
   `InsertResult` per insertion attempt. This saved 526,722 calls,
   526,722 objects and 8,427,552 charged bytes. Time fell from 52.01
   to 46.96 ms (−10.04%, −11.03 to −8.60%). Separate the result
   carrier from the call itself before changing either shared path.

7. **Bounce — control flow in the update loop.** The 7.5 million
   updates use two tests per axis. After the upper clamp the second
   test reloads the committed field at a join. Using `else if` for
   these disjoint cases kept values in registers. Time fell from
   21.22 to 17.28 ms (−18.48%, −20.60 to −16.22%) with unchanged
   153,000 objects and 153,001 private calls. Separate branch layout
   from redundant loads. A wrapping arithmetic control changed Bounce
   by −11.22% and Queens by −4.63%. Keep required overflow traps,
   effect order and cancellation in every candidate.

## Storage controls

Replay the [same random sequence](../../benchmarks/suites/awfy/som/random.kgr)
for 1,000 trees with 1,365 interior arrays of length four and 4,096 leaves
each. Reference storage is 223.040 MB plus 43.688 MB in headers. Rounding
each allocation to the [heap classes](../../crates/kagari-runtime/src/heap/page.rs)
adds 79.688 MB. With one Random per tree and one Storage object this equals
the measured 346,432,016 bytes. Padding counts toward pressure. Its byte
count says nothing about actual stores or elapsed time.

### Decision on W6

On arm64 the same 5,462,001 objects still cost 346,432,016 bytes.
19,205 of 4,096,000 repeat attempts require the collecting instruction.
Use two separate checked controls, generated outside the suite. Compile
both at full scale with the same Random helper and `run(1000)`.

- Each non-recursive batch resets Random, builds 4,096 repeated arrays
  and reads each length. Check the sum 22,420 and final seed 37,891.
  There are 4,097,000 allocations including Random, 280,912,000 bytes
  and 1,001 direct entries.
- For calls, preallocate one leaf per length and a four-element array
  per internal depth. Index them in place of the two allocations.
  Keep recursive stores, the final seed and 5,461 visits per tree.
  Two untaken exits at zero and negative depth respectively return
  a three-element array and call a four-reference helper. This matches
  the seven local roots and four outgoing roots of the original body.
  Both have two reference inputs, one scalar input, one outgoing scalar,
  a reference return and 5,463,001 direct entries. The extra tests and
  indexed reads, shared identities, retention and publication differ.
  This control has 1,019 allocations, 17,200 bytes and nine published
  frames vs 83,641. Neither control is a subtractable cost.

**Reproduction.** Use the [post-GC build](#post-gc-comparisons) at
`dda6749e2` and Zulu 17.0.7+7 with `-Xss16m`, default G1, compressed
references and warm artifacts. Alternate fresh processes, no affinity.
Run `kagari-bench --overflow-checks=on awfy jit full 30 11 0 true storage 0 FILE`
and `java -Xss16m -cp CLASSES AwfyRunner Storage 1000 30 11 0 0` on the
unchanged full inputs. Compare execution only. Six pairs (load 3.15–4.21)
gave 5.660× (4.636–5.787), consistent with the earlier 5.836× median.
For each process also run a fresh control with one sample after the
same 30 warmups. Reverse long and short order on alternate rounds.
Subtract the two `/usr/bin/time -l` instruction totals and divide by
ten. This estimates incremental process work including collector
threads. RSS includes startup and all memory outside the managed heap.

| Engine | Median ms (range) | Million instructions per run (range) | Peak process RSS MiB |
| --- | ---: | ---: | ---: |
| Kagari | 106.74 (106.18–107.83) | 1,364 (1,364–1,365) | 24.5 |
| HotSpot | 18.83 (18.55–22.93) | 366 (364–368) | 580.7 |

The same subtraction estimates 340 vs 61 million cycles per run
(330–358 vs 52–69). The instruction ratio is 3.73×. Differences in
cycles per instruction also matter. These counters cover the process
and cannot assign stalls to a specific instruction or thread.

**One leaf.** On a hit C2 advances a [thread-local allocation
pointer](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/macro.cpp#L1062-L1082),
emits the header and clears aligned words in place. The observed
[G1 barrier](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/g1/c2/g1BarrierSetC2.cpp#L410-L427)
still tests the child store. Kagari inlines the fixed parent reservation.
For a dynamic leaf it checks the [callback and Host state](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs)
then enters [Runtime](../../crates/kagari-runtime/src/vm/jit.rs)
4,096,000 times. The helper checks count and value, selects a class,
[charges within credit](../../crates/kagari-runtime/src/heap.rs),
consumes a bitmap bit, computes the slot address, writes the header,
[fills](../../crates/kagari-runtime/src/heap/storage/arrays.rs)
eight-byte slots with the immediate 1 and renews the heap pointer.
Only 19,205 repeats (0.47%) needed rooted replay. The helper itself
took 41.1 / 42.8% of worker samples, the mapped tree body 31.7%.

Counting successful paths in these dumps, weighted by the actual
length histogram, gives roughly 208 Kagari instructions per leaf
iteration against 68 in C2. Include loop, call, result and same-region
or young-parent store, exclude refill, frame recovery and collection.
Kagari contributes 44.5 instructions in the parent, 74 in the child
and 89 in the helper. The helper includes about 31 for entry, admission
and return, 9 for class selection, 22 for reservation and 27 for
header and fill. The C2 size check through initialization takes about
34. These are path estimates. Instruction counts do not price stalls
or establish a removable time budget.

**Separate allocation and tracing.** Keep the checked recursion,
child stores, seed and visit checks. Switch two fields to reuse one
leaf per length or one parent per depth in diagnostic copies. The
four generated recursive bodies matched byte for byte. Eight balanced
rotations, three warmups and seven samples, load 4.04–4.32. Count
and time GC separately using the [diagnostic worker](#post-gc-comparisons).
Use the final invocation for counts and the median of the last four
invocations for GC time. Reuse changes identity, lifetimes and barriers.

| Fresh arrays | Execution ms (range) | GC ms | Collections | Traced edge slots |
| --- | ---: | ---: | ---: | ---: |
| Both | 108.76 (108.34–109.23) | 18.69 | 186 | 4,879,978 |
| Parents only | 34.30 (34.17–34.79) | 0.81 | 36 | 195,861 |
| Leaves only | 83.81 (83.20–84.47) | 1.00 | 150 | 8,435 |
| Neither | 29.94 (29.88–30.72) | 0 | 0 | 0 |

On the original input the diagnostic worker measured 18.25 ms of GC
and 4,885,013 traced edge slots. In the controls, fresh leaves cost
an additional 53.70 ms with shared parents and
74.45 ms with fresh parents. The 20.66 ms interaction (19.84–21.68)
includes the cost of tracing partially built trees. The initial young
budget is 2 MiB. A separate G1 trace (`-Xlog:gc,gc+tlab=debug`) showed
29 young pauses across 41 runs, typically 304 to 4 MiB, averaging
0.39 ms of pause per run. A separate wrapping control on unchanged
Kagari source saved 3.52% (1.18–6.28%) without changing allocations.
Keep this historical control checked, separate from the wrapping score.

Giving Kagari the entire estimated HotSpot leaf path while holding the
signed remainder fixed still yields 792.608M instructions, 2.17× HotSpot.
This arithmetic is not a time forecast. A change can move collection to a
different parent and change both terms. The inverse table, switch over
explicit lists (+11.4%), constant repeats behind a switch (+27.3%) and
wide-clear control did not justify new policy. Keep the distinction between
individual and page-backed fill: an earlier pointer fill slowed the long VM
stream 12.51%. Retaining vector stores for individual allocations reduced
that delta to +0.19% (−0.34 to +5.00%).

**Page fill controls.** At `dda6749e2` use the [checked Mac protocol](#post-gc-comparisons).
Replace the flat stream with dynamic lengths. Shuffle equal repetitions
up to 1,024 entries for 0–15, 0–63 and the class cuts
`0/1/2/3/4/7/8/15/16/31/32/62/63/64/65/129`, then constant 12 and a short
long-array stream (four repetitions of `128/512/1024/2048`). Use one
Python `random.Random(155)` in that order. Check the length sum on every
one of 1,000 passes. Runtime tests must check initialized words separately.

In all six orders of original, pointer fill and pointer fill plus shared
empty Buffer reservation (14 cases and six controls, 360 processes), adding
the Buffer path to the pointer version changed Havlak −2.87% and CD −0.86%,
but Storage +3.09% and isolated repeat +16.48% (+10.04 to +19.84%). Neither
of the latter executes Buffer construction. Layout differs between builds.
Reject the extra path; these deltas cannot price the operation in isolation.

Final JIT results on load 4.54–14.22. Six alternating pairs per row,
240 processes, peak RSS 50.95/52.98 MiB. Times are medians of process
medians. Compute the median percentage and range from paired times
before rounding. This compares two Kagari workers, with no new
HotSpot measurement or claim about tail latency.

| Input | Original ms | Page fill ms | Paired change | Pair range |
| --- | ---: | ---: | ---: | ---: |
| Storage | 106.818 | 103.181 | -3.08% | -3.98 to -1.32% |
| Havlak | 154.357 | 156.094 | +1.12% | -1.25 to +13.97% |
| JSON | 138.059 | 138.389 | +0.14% | -4.15 to +3.43% |
| DeltaBlue | 22.710 | 22.759 | +0.37% | -1.28 to +8.39% |
| Queens | 23.111 | 22.994 | -0.48% | -3.27 to +0.06% |
| CD | 51.809 | 51.940 | -0.44% | -1.34 to +1.07% |
| Bounce | 21.513 | 21.628 | +0.90% | -3.85 to +3.02% |
| List | 25.577 | 25.662 | +0.35% | -0.15 to +1.77% |
| Towers | 25.828 | 25.845 | +0.20% | -0.27 to +0.97% |
| NBody | 20.772 | 20.752 | -0.04% | -0.73 to +1.16% |
| Permute | 19.829 | 19.855 | +0.16% | -1.06 to +1.50% |
| Mandelbrot | 39.037 | 39.130 | +0.07% | -0.34 to +1.35% |
| Sieve | 29.345 | 29.353 | -0.12% | -2.40 to +0.38% |
| Richards | 42.348 | 42.479 | +0.13% | -0.62 to +0.92% |
| Repeat only | 47.317 | 43.688 | -7.65% | -8.31 to -4.53% |
| Recursion only | 29.045 | 29.041 | -0.08% | -0.38 to +0.19% |
| 0–15 | 9.816 | 8.134 | -17.22% | -18.12 to -16.42% |
| 0–63 | 17.061 | 16.316 | -4.14% | -4.66 to -2.02% |
| Class cuts | 33.891 | 33.101 | -2.50% | -4.89 to -2.00% |
| Long | 4.244 | 4.262 | +0.32% | -2.30 to +3.57% |

The largest positive medians in AWFY were Havlak and Bounce. Recheck
those two and Storage in another six alternating pairs on load
3.71–4.59. Peak RSS was 50.91/50.53 MiB. Havlak changed +0.00%
(−0.91 to +3.83%), Bounce +0.38% (−1.49 to +4.21%) and Storage −3.43%
(−5.71 to −2.62%). The two runs agree on a modest Storage gain.
The larger isolated gains do not explain the remaining HotSpot gap.
Keep the next investigation on dynamic reservation and call work.

## Collector controls

G0 `d104d5099` was synchronous. G3 `45ddf472e` included young collection
and bounded page reuse. G6 `2489889bc` includes incremental old service.
The matched Sync control below is not G3. Compare these checks separately
from the later JB/JI integration.

**Method.** macOS 26.6.2 arm64, M1 Max, 10 logical CPUs, 32 GiB, Rust 1.100.0
(0ef1bc386), LLVM 23.1.5, Cranelift 0.139.1, workspace Release, locked
dependencies and default Cargo parallelism. Single-threaded driving, serial
fresh processes, warm files, no affinity, uncontrolled competing load.
Use [GC frames](../../benchmarks/README.md#gc-frames) and full AWFY with checked
arithmetic, cancellation off, ordinary unbounded heap, eager JIT unless
specified. Separate compilation, linking, actor setup and warmup. Use
ordinary workers for elapsed time and RSS, timer workers for pauses,
separate intrusive counts for survival and repeated visits. A root slot can
be null. In G0–G1 revisited edge slots count a parent scanned in the prior
cycle, regardless of changes to its children. G2 counts visits from an
old parent. It may have gone untouched through many Minors. G0–G2 clocks
start on heap entry after VM local liveness preparation. Keep maxima and
all emergency stops.

The [pressure inputs](../../benchmarks/suites/gc/pressure.kgr) add
large replacements, fanout and frequent mutation of old parents to
the existing measurement driver. For example, one frame overwrites
16,384 old edges with references into the resident graph after
allocating 16,384 separate short-lived objects.
An independent Host control rotates string leases on an otherwise idle
actor. Check final values and aliases outside timing. Keep pre-stop
charge separate from peak RSS and count allocations through shutdown.

**Comparison method.** Use the same machine, builds, cache state and inputs with G3's rooted poll clock. Additional pressure KBC hash prefix `eb4dfe6bd7267978`.
One pair uses two fresh processes on exactly the same checked KBC.
Alternate order. Use [GC frames](../../benchmarks/README.md#gc-frames)
without probes for elapsed time and peak RSS, and with `gc-stats`
for whole pauses. Include zero-work frames and every slow path.
P99 needs 2,000 observations and P99.9 needs 20,000. Pool equal
length runs by lane. Report median paired changes and ranges.
The census also enables `jit-dump` and supplies work counts only.
Run paired measurements serially under variable system load.
Finish validation builds and Miri before timing.

Compare G6 with three controls. Rebuild G0 with the G3 poll
boundary. Use G3 with the final measurement driver and pressure
source, leaving its Runtime unchanged. To isolate scheduling, a
third local control (Sync) uses the same G6 visitor, root slab, strings,
Minor interval and trigger constants, with synchronous Major. In
`start_due`, use a full trace when allocation volume including
the current young delta already meets the trigger. Otherwise run
Minor and use a full trace at the growth threshold. This retains
G3's ability to skip a redundant Minor on a known full stop.
Keep that comparison outside the deployed runtime. Sync applies
the same policy to Minor as G6. Below, arrows run from the specified
control to G6. A dash means no observations or too few for the
stated percentile. Load is the range of one-minute averages at
process starts, unless stated otherwise. Report elapsed changes in
percent, cumulative work per invocation and peak process RSS in MiB.

### G3 controls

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

Check whether increasing spare credit from 2 to 6 MiB resolves the
extra transfers. Six isolated pairs (load 20.1–10.4) reduced Havlak
attachments to 15,511, misses to 10,823 and published frames to
196,735. Elapsed .998 (.946–1.042). DeltaBlue .992, peak slack
4.25 → 5.60 MiB. Storage .968 even though page counts, misses and
peak slack all stayed identical. The timing difference alone does
not justify more retention. Keep the lower cap.

### Primary graph and mixed lifetimes

Run the original eager JIT graph with a 1,024-slot ring and
16,384 allocations per frame. Warm up for 2,048 frames at 150 MiB
and 256 at 8 MiB. Pair counts below apply separately to each
build type. Major means a whole rooted pause involving any
old work. One such pause can include a Minor and multiple steps.

| Input | Control | Pairs × frames | Load | Elapsed Δ % (range) | RSS MiB | Frame GC P99.9 / max, ms | G6 Major n / P99, ms |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 150 MiB | G0 | 4 × 310,000 | 2.5–3.5 | −38.45 (−38.67 to −37.44) | 338.48 → 187.30 | 17.907 / 52.906 → .155 / 1.430 | 71,736 / .161 |
| 150 MiB | G3 | 10 × 540,000 | 1.5–4.2 | −2.22 (−2.55 to −2.10) | 193.78 → 194.38 | .021 / 47.981 → .157 / 29.399 | 313,110 / .164 |
| 150 MiB | Sync | 10 × 540,000 | 1.7–4.0 | +.24 (+.09 to +1.01) | 194.19 → 194.39 | .012 / 22.923 → .146 / 1.787 | 313,110 / .153 |
| 8 MiB | G0 | 4 × 25,000 | 2.5–3.1 | −33.48 (−33.93 to −32.40) | 33.03 → 30.91 | .861 / 1.333 → .136 / .162 | 5,600 / .137 |
| 8 MiB | G3 | 4 × 25,000 | 2.0–2.4 | −2.22 (−2.67 to −1.69) | 28.92 → 31.03 | 1.029 / 1.200 → .135 / .166 | 5,600 / .136 |
| 8 MiB | Sync | 4 × 25,000 | 2.9–3.2 | +.41 (−.86 to +.80) | 31.25 → 31.03 | .919 / 1.012 → .135 / .174 | 5,600 / .136 |

| 150 MiB, ms | Release seconds | Frame P99.9 / max | GC total Δ % | Frame GC P99 | Major n / P99 / max | Isolated Minor n / P99 / max |
| --- | --- | --- | --- | --- | --- | --- |
| G0 | 25.910 → 15.947 | 18.214 / 30.035 → .203 / 2.533 | −72.54 (−72.75 to −72.41) | 0 → .1311 | 2,064 / 18.743 / 52.906 → 71,736 / .161 / 1.430 | — → 145,912 / .0147 / .2744 |
| G3 | 28.191 → 27.563 | .077 / 21.621 → .190 / .395 | −13.59 (−14.26 to −9.61) | .0140 → .1312 | 2,240 / 19.952 / 47.981 → 313,110 / .164 / 29.399 | 672,760 / .0170 / 4.0225 → 635,330 / .0163 / 1.3687 |
| Sync | 27.750 → 27.826 | .077 / 18.714 → .202 / 13.162 | −1.59 (−1.97 to −1.36) | .0107 → .1270 | 2,240 / 17.531 / 22.923 → 313,110 / .153 / .326 | 672,760 / .0113 / .4601 → 635,330 / .0120 / 1.7869 |

**8 MiB.** G6 reduces frame GC P99 6.65× against G0.
Relative to both generational controls, more frequent old work
raises P99 and lowers P99.9.

| 8 MiB, ms | Frame GC P99 | P99 factor | Major n / P99 / max |
| --- | --- | --- | --- |
| G0 | .8467 → .1272 | 6.65 | 3,116 / .888 / 1.333 → 5,600 / .137 / .162 |
| G3 | .0106 → .1268 | .08 | 736 / — / 1.200 → 5,600 / .136 / .166 |
| Sync | .0086 → .1271 | .07 | 736 / — / 1.012 → 5,600 / .136 / .174 |

### AWFY and other execution paths

Use full checked inputs. For each case and control, verify the
program, KBC and worker hashes, every sample and the recorded path.
No fallback in the JIT samples. JIT used eight alternating process
pairs, three warmups and seven samples per worker at load 1.9–2.2
at batch boundaries. VM used four pairs with one warmup and three
samples, load 2.0–2.4. Show the median of process medians in ms
for the indicated pair and median paired elapsed changes in percent
with the full range against each control. These include all GC work.

| Eager JIT | Sync → G6 ms | G0 | G3 | Sync |
| --- | --- | --- | --- | --- |
| Richards | 42.29 → 42.30 | −12.23 (−16.17 to −12.11) | −.06 (−.22 to +.16) | −.03 (−.82 to +.21) |
| List | 25.42 → 25.39 | −2.08 (−2.31 to −1.25) | +.05 (−.74 to +.37) | −.13 (−.42 to +3.00) |
| DeltaBlue | 32.89 → 33.75 | +4.36 (+3.57 to +4.69) | +5.61 (+4.77 to +6.72) | +2.65 (+1.51 to +3.26) |
| Storage | 107.45 → 112.71 | −10.88 (−11.83 to −8.83) | +5.93 (+3.08 to +6.39) | +4.97 (+4.16 to +5.47) |
| CD | 57.01 → 57.51 | −13.54 (−16.04 to −10.83) | +.78 (−.55 to +1.26) | +.85 (+.69 to +3.65) |
| JSON | 164.56 → 165.82 | +1.64 (+1.32 to +2.77) | +2.37 (+1.97 to +2.74) | +.81 (−.36 to +1.70) |
| Havlak | 171.80 → 179.82 | +17.13 (+13.54 to +18.22) | +8.18 (+6.84 to +10.83) | +4.82 (+3.33 to +7.00) |

**Generated store isolation.** Both arms use the G6 visitor and
G0's synchronous full collection growth formula. Their initial
threshold and floor are 2 MiB. The original G0 used 256 KiB.
Remove only the two [emission sites](../../crates/kagari-codegen/src/compact/physical/access.rs)
in the private control. Young collection cannot run in either.
Build two independent sets, reversing build order, and check
four distinct worker hashes. Run each set twice, reversing
the initial process order the second time. Load at batch
boundaries 15.5–19.7 then 4.9–17.4.
Within every run alternate the process order per case. Use 12
pairs per set and order for the first three cases, six for the
last two. Use the same inputs, eager JIT, warmup and sampling
as above. Compare elapsed time with and without emitted barriers.
Report median paired percent changes and full pooled ranges.

| JIT elapsed Δ % | First A | First B | Reverse A | Reverse B | All pairs |
| --- | --- | --- | --- | --- | --- |
| Richards | −12.09 | −12.27 | −12.31 | −12.38 | −12.30 (−13.39 to −9.57) |
| List | −.04 | +.02 | −.26 | +.11 | +.01 (−2.79 to +1.80) |
| DeltaBlue | +2.17 | +1.82 | +1.91 | +1.64 | +1.91 (−1.14 to +9.64) |
| Towers | +4.14 | +4.25 | +4.20 | +4.09 | +4.15 (+.96 to +7.78) |
| Havlak | −.06 | −.03 | +.81 | +.89 | +.21 (−1.25 to +1.97) |

All four medians for each of Richards, List and DeltaBlue are
below 3%. The elapsed figures include changes in generated code
layout. A negative value alone cannot show that a barrier saves
work. [Towers](../../benchmarks/suites/awfy/micro/towers.kgr) has four
source-level reference updates per disk move and 8,191 moves per
iteration. Its increase reproduces with the barrier alone. On
Havlak the smaller barrier change leaves most of the regression
unexplained. The full-only control omits incremental retracing.

### Survival, mutation and fanout

Use the same 150 MiB graph, warmups and allocation rate. Grow
the surviving ring to 131,072 or 524,288 slots. In the mutation
control use a one-slot churn ring, then overwrite 16,384 old
parents per frame with references to existing graph nodes. The
fanout case has 6,553,600 wrappers over one child,
a 1,024-slot ring and no warmup.

| Input | Control | Pairs × frames | Load | Elapsed Δ % (range) | RSS MiB | Frame GC P99.9 / max, ms | G6 Major n / P99, ms |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 131,072 | G3 | 4 × 20,000 | 1.7–2.0 | +.40 (+.27 to +.85) | 342.27 → 290.05 | .564 / 32.689 → .648 / 3.982 | 11,736 / .640 |
| 131,072 | Sync | 4 × 20,000 | 1.6–1.9 | −3.03 (−3.39 to −2.59) | 260.98 → 289.98 | 18.486 / 24.557 → .647 / 4.255 | 11,736 / .640 |
| 524,288 | G3 | 4 × 20,000 | 1.9–2.2 | −5.91 (−6.06 to −5.24) | 356.78 → 369.05 | 25.225 / 33.253 → 1.559 / 1.829 | 25,900 / 1.533 |
| 524,288 | Sync | 4 × 20,000 | 2.0–2.5 | −11.91 (−12.08 to −11.47) | 273.44 → 369.09 | 21.730 / 22.620 → 1.556 / 1.791 | 25,900 / 1.532 |
| 65,536 parents | G3 | 4 × 25,000 | 1.8–4.7 | +.25 (+.07 to +.59) | 180.12 → 179.28 | .341 / 21.068 → .455 / .804 | 6,000 / .458 |
| 262,144 parents | G3 | 4 × 25,000 | 2.2–3.2 | +.89 (+.63 to +1.21) | 190.67 → 184.81 | .670 / 22.387 → .778 / .976 | 5,688 / .781 |
| 262,144 parents | Sync | 2 × 25,000 | 1.4–1.7 | −.21 (−.42 to +.01) | 185.75 → 184.89 | .532 / 19.026 → .778 / .820 | 2,844 / .781 |
| Fanout | G3 | 4 × 50,000 | 2.1–3.0 | −3.90 (−5.59 to −3.83) | 1260.14 → 185.61 | .017 / 54.624 → .223 / 2.973 | 20,792 / .222 |
| Fanout | Sync | 2 × 25,000 | 1.5–1.6 | −.12 (−.27 to +.02) | 184.80 → 185.83 | .014 / 50.174 → .216 / 2.985 | 5,356 / .216 |

On the widest ring G6 promotes survivors while still processing
the preceding cohort. Sync recorded 232 full stops, G6 completed
144 cycles. Peak pre-stop charge rose 248.11 → 337.85 MiB and
peak RSS rose 95.66 MiB.

With 262,144 parents, G3 and Sync have fewer than one full stop
per thousand frames. P99.9 hides 19.03–22.39 ms stalls. On fanout,
keeping a suspended tail reduces the worklist compared with G3.
Sync shares that saving.

### Limits, large replacements and external roots

No warmup. Use the same fanout program at two hard limits.
For replacements show retained MiB + MiB per new array, with
1,024 ring entries. An old array stays rooted while allocating its
replacement. Explicit limits in MiB.

| Input | Control | Pairs × frames | Load | Elapsed Δ % (range) | RSS MiB | Frame GC P99.9 / max, ms | G6 Major n / P99, ms |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Fanout 159 | G3 | 4 × 6,000 | 1.9–2.1 | +5.37 (+.81 to +8.17) | 307.75 → 183.67 | .039 / 55.109 → .411 / .526 | 2,828 / .230 |
| Fanout 159 | Sync | 4 × 6,000 | 1.9–2.9 | +6.54 (+6.28 to +6.70) | 182.86 → 183.69 | .030 / 50.455 → .402 / .557 | 2,828 / .217 |
| Fanout 159 | G3 | 4 × 50,000 | 1.8–2.5 | −3.99 (−5.18 to −3.72) | 1260.12 → 185.45 | .015 / 52.519 → .399 / .490 | 20,748 / .222 |
| Fanout 159 | Sync | 4 × 50,000 | 2.4–15.0 | −3.01 (−3.16 to −2.33) | 184.67 → 185.58 | .035 / 72.625 → .430 / 1.357 | 20,748 / .255 |
| Fanout 151 | Sync | 4 × 5,250 | 7.3–11.9 | +1.80 (+1.60 to +3.38) | 176.72 → 178.66 | 50.303 / 52.994 → 50.307 / 54.742 | 224 / — |
| 150 + 8 | G3 | 4 × 8,000 | 2.1–2.9 | −31.05 (−31.12 to −30.99) | 339.16 → 499.92 | 19.444 / 20.733 → 1.573 / 3.307 | 16,000 / 1.527 |
| 150 + 8 | Sync | 2 × 8,000 | 1.6–2.0 | −59.05 (−59.12 to −58.99) | 259.03 → 499.83 | — / 18.476 → — / 1.911 | 8,000 / 1.519 |
| 32 + 8 | G3 | 4 × 160 | 2.1–2.1 | −24.48 (−24.75 to −24.41) | 105.12 → 145.17 | — / 4.223 → — / 1.409 | 320 / — |
| 32 + 8 | G3 | 4 × 1,200 | 2.2–2.6 | −29.08 (−30.39 to −28.83) | 105.02 → 145.27 | — / 4.242 → — / 1.461 | 2,400 / 1.406 |
| 32 + 8 at 72 | G3 | 4 × 160 | 2.2–2.2 | −10.92 (−10.97 to −10.83) | 80.89 → 80.94 | — / 4.240 → — / 3.817 | 220 / — |
| 32 + 8 at 49 | G3 | 4 × 550 | 2.1–2.6 | −11.01 (−11.27 to −10.61) | 64.92 → 64.86 | — / 4.324 → — / 4.650 | 2,196 / 3.705 |
| 32 + 8 at 49 | Sync | 4 × 5,250 | 2.0–3.9 | 0.00 (−.18 to +.08) | 65.17 → 65.05 | 4.198 / 16.680 → 3.971 / 4.604 | 20,996 / 3.736 |
| 32 + 64 | G3 | 4 × 550 | 2.3–2.8 | −40.14 (−44.39 to −31.56) | 240.94 → 368.94 | — / 4.381 → — / 3.632 | 1,464 / — |
| 32 + 64 | Sync | 4 × 5,250 | 2.1–6.9 | −52.74 (−52.86 to −52.52) | 177.22 → 369.09 | 3.929 / 16.880 → 3.677 / 13.669 | 14,000 / 3.581 |

**Quota effects.** At 159 MiB on the wide graph, the short
run contains eight Sync full stops and 12 incremental finishes.
At 50k frames per worker the comparison covers 84 vs 76, with
no G6 full stop. Keep both runs. Setup and the first cycle can
change the sign of a short throughput comparison.

At 151 MiB, full traces rise from 208 to 212 over 21k frames.
That crosses 1%, lifting frame GC P99 from 2.097 to 49.640 ms.
P99.9 is near 50 ms on both sides. G6 completed no incremental
cycle during the measured interval. Old liveness often has to
be established before the next step fits. Even the longest
isolated G6 Minor lasted .051 ms. Total elapsed rose 1.80%
and measured GC time rose 1.96% (1.41–2.26).

The first 48 frames at 151 MiB expose a larger initial cost.
Three pairs without warmup, load 1.9. Sync → G6 median frame sum
4.35 → 53.26 ms, 12.26× (12.23–12.49), RSS 176.61 → 176.34 MiB.
Setup fell 154.22 → 125.29 ms. Including setup, median latency
rose 158.62 → 178.55 ms, excluding installation of 7.67 → 7.70 ms.
Maximum pause 2.071 → 50.732 ms. In all three timed pairs,
Sync completed three full collections in setup. Frame 3 needed
only a Minor over 525,394 edges. G6 left setup 100 marking steps
into its second cycle. After three more steps, the same request
hit the limit and required a fresh walk of 13,108,225 edges.
Preserve exact recovery. See the [quota trials](#controls-excluded-from-the-default)
for the cost of opening cycles early.

**Lease churn.** Call Host string creation directly. Select
the VM worker without running script. Rotate 128, 65,536 and
8,192 leases per frame in sets of 4,096, 524,288 and 32,768
respectively. The rapid case replaces 65,536 leases per frame
even in the 4,096-entry set. Quotas in MiB. The nine-byte case at a hard
limit allocates exact individual blocks, the eight-byte case
uses pages. Report short Sync runs separately.

| Input | Control | Pairs × frames | Load | Elapsed Δ % (range) | RSS MiB | Frame GC P99.9 / max, ms | G6 Major n / P99, ms |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 4,096 × 8 B | G3 | 4 × 50,000 | 2.4–2.6 | −29.93 (−30.24 to −29.41) | 21.77 → 16.42 | 0 / 1.832 → 0 / .068 | 20 / — |
| 4,096 × 8 B, rapid | G3 | 4 × 120 | 2.4–2.5 | −29.73 (−29.82 to −28.94) | 20.31 → 14.70 | — / 1.802 → — / .056 | 24 / — |
| 524,288 × 8 B | G3 | 4 × 5,250 | 1.8–3.4 | −29.11 (−30.70 to −28.28) | 140.78 → 103.56 | 15.192 / 17.856 → 2.089 / 2.710 | 13,740 / 1.780 |
| 524,288 × 8 B | Sync | 2 × 1,024 | 1.4–1.6 | −.24 (−.57 to +.09) | 97.19 → 101.31 | — / 3.489 → — / 1.995 | 1,324 / — |
| 8 B at 20 MiB | G3 | 4 × 190 | 2.1–2.8 | −27.58 (−28.77 to −26.58) | 137.78 → 92.95 | — / 12.742 → — / 3.204 | 64 / — |
| 9 B at 128 MiB | G3 | 4 × 5,250 | 1.3–2.4 | −6.67 (−7.43 to −4.96) | 153.02 → 191.78 | 15.697 / 16.643 → 5.299 / 5.592 | 1,017,144 / .116 |
| 9 B at 128 MiB | Sync | 2 × 1,024 | 1.5–1.7 | −1.61 (−2.19 to −1.02) | 153.02 → 190.64 | — / 19.838 → — / 5.564 | 97,434 / .116 |
| 32,768 × 128 B | G3 | 4 × 300 | 2.4–2.5 | −6.16 (−10.40 to −5.20) | 40.50 → 45.36 | — / 1.714 → — / 1.301 | 464 / — |
| 32,768 × 128 B | G3 | 4 × 5,250 | 15.3–20.1 | +.19 (−.26 to +1.48) | 40.86 → 45.58 | 1.816 / 2.024 → .607 / 1.197 | 8,392 / .461 |
| 32,768 × 128 B | Sync | 4 × 5,250 | 14.7–17.4 | +13.85 (+12.57 to +14.92) | 45.81 → 45.61 | .583 / .836 → .578 / 1.177 | 8,392 / .425 |

For 128-byte leases elapsed +13.85% corresponds to throughput −12.17%,
not −13.85%. An independent repeat gave −11.56%. Compare page detachments
after an all-surviving Minor, whole-cycle timing and external root turnover.
Neither a lower percentile nor a shorter run removes the miss.

### Controls excluded from the default

The performance tradeoffs below use separate release, timing and
diagnostic runs against the corresponding change in isolation.
The pressure experiments preserve every limit, failed request and
synchronous stop.

- **Opening and closing.** [G1 Concurrent Start](https://docs.oracle.com/en/java/javase/21/gctuning/garbage-first-g1-garbage-collector1.html)
  can prepare marking in a young collection. Opening before promotion
  made Kagari retain targets of dirty white parents in the opening
  trace. Havlak visits fell only 8.78M → 8.68M and misses rose
  12,014 → 14,353. Four pairs gave Storage −3.14%, DeltaBlue +1.93%,
  Havlak +.44%. [V8 can defer completion](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/heap/incremental-marking.cc#L621-L669)
  to a task. Waiting for Kagari's next young interval saved 1.01%
  on Havlak in six pairs, but closing visits rose 348k → 775k,
  peak charge 23.92 → 29.15 MiB. At 524,288 slots, three pairs
  × 20k frames gave +2.36% elapsed. Open after Minor, close as soon
  as discovery drains.
- **Quota-specific scheduling.** [Go's heap goal](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgcpacer.go#L851-L869)
  can respond to a memory limit. Capping growth and allocation
  between steps by remaining headroom at 151 MiB cut emergency full
  traces 212 → 4 over four pairs × 5,250 frames but needed 640
  incremental cycles. Frame GC P99.9 fell 50.36 → 3.77 ms at 2.965×
  elapsed (2.937–2.973, load 3.4–5.4). Trying a Minor during Mark
  instead, with a step to ensure progress, saved 76.11% on the first
  48 frames. Over 21k frames it saved .89% (.21–1.22), full traces
  212 → 208, P99.9 50.42 → 50.87 ms, load 7.0–15.6. Neither merits
  a separate policy. Also reject predicting a failed Minor from the
  previous survival rate. A 158 MiB actor that retained 2 MiB then
  dropped 4 MiB had all 48 cheap recoveries replaced by full traces.
  Mean request time per worker, median of four pairs, .124 → 17.40 ms.
- **Circular handle ranges.** Like [Rust 1.100 VecDeque](https://github.com/rust-lang/rust/blob/1.100.0/library/alloc/src/collections/vec_deque/mod.rs),
  return two ranges after wraparound. Four pairs × 5,250 frames at
  524,288 leases of eight bytes cut visits per worker 583.66M → 465.86M
  and frame GC P99.9 2.021 → 1.863 ms. Max 2.166 → 4.274 ms.
  Elapsed −.33% (−.44 to +.05), RSS 103.80 → 103.73 MiB, load
  3.5–17.2. Keep the simple insertion and slab-growth invariant.
- **Extra spare pages.** [Go reuses swept spans](https://github.com/golang/go/blob/go1.24.0/src/runtime/mcentral.go#L74-L150)
  and [G1 sizes by live storage](https://github.com/openjdk/jdk21u/blob/master/src/hotspot/share/gc/g1/g1HeapSizingPolicy.cpp#L204-L243).
  At 32,768 leases of 128 bytes with 8,192 replacements, a spare for
  each untouched full page in its class cut detachments 2,862,451 →
  2,435,462. Four pairs × 5,250 frames gave −.85% elapsed (−2.64 to
  +.04), still +10.44% against matched. At 150 MiB with 524,288 ring
  entries, four pairs × 20k frames saved 6.85% (6.08–7.93), but
  P99.9 / max rose 1.544 / 1.743 → 1.590 / 2.614 ms. Keep a single
  spare allowance. [V8 orders sweep work](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/heap/sweeper.cc#L592-L611)
  by live bytes. A cheaper early swap still cost +7.69% (+4.57 to
  +11.29) against matched for the 128-byte case, four pairs × 2,048.
  Avoid an extra swap or search on every frozen owner.
- **Bursts.** [Go](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgcmark.go#L449-L473)
  has concurrent workers. [V8](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/heap/base/incremental-marking-schedule.cc#L77-L107)
  also uses time in its progress estimate and allows [an oversized
  young object](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/heap/large-spaces.cc#L327-L346).
  Here a 64 MiB replacement covers 256 ordinary steps. Test 32 / 150
  MiB retained × 8 / 64 MiB replacements. Four pairs × 550 frames,
  no warmup, load 5.7–19.8 in the first trials. Report P99 only. At 150 + 64, eight extra steps at
  most cut P99 10.645 → 1.222 ms but RSS grew 683 → 2,603 MiB.
  Adding one step per 16 further quanta gave 1.705 ms at 1,963 MiB.
  Combining this with a deferral of one oversized promotion gave
  2.291 ms at 1,067 MiB, or 3.766 ms at 875 MiB carrying unpaid
  work. The last two trials cost +8.76% (+6.14 to +10.35) and
  +11.20% (+9.64 to +14.01) elapsed on 32 + 8. Keep the uncapped
  proportional rule and one-survival promotion.

## Offline models

**Not production results.** These experiments constrain the [candidate](../jit-and-nursery-architecture-redesign.md).
C denotes the proposed walkable native segment, H default HotSpot.
T used a moving young space, one survival,
remembered parents and direct-old placement of large arrays. N substituted
nonmoving pages without real hole reuse. F and FN used full traversal with
moving and nonmoving storage respectively. P changed only initial placement.
Full traversal supplies a reachability oracle, not a production policy.

**What actually ran.** T is an offline executable model of a subset of C.
One generator consumes the release `kg inspect` listings of the same 14
validated artifacts as the [Windows baseline](#windows-awfy-and-the-redesign-decision).
Use reachable operations, ordinary native calls, local reference and
scalar variables, switch dispatch for closures, direct primitive
implementations, immediate or transparent simple options, allocated
tuples and closures. Read the case size from volatile memory on every
entry. A discarded constant-input build could fold away Mandelbrot.
Run the original main and require result 1 and an empty root chain.

T is specialized to these inputs. Unsupported paths abort. It has no
VM transfer, general escape pass, production stack or quota enforcement,
Host reentry, cancellation, reload, failure recovery or incremental old
collector. There is no charge for generating the code in the warm score.
These exclusions can lower costs. Explicit writable root lists, different
code generation and synchronous old scans can raise them. T establishes
neither a bound on C nor a replacement Kagari score.

**Reproduction assumptions.** Visit direct sites depth first in Compact
order. Limit expansion to 240 operations per root, 64 per callee and five
levels, with at most three occurrences of the root and one of any other
target per path. Compute transitive collection effects and backward liveness
after expansion. Publish addresses of live references before allocation
misses and live outputs excluding the result around residual collecting
calls. T charges an 8 B header and 8 B rounding, 8 B fields and references,
1 B byte and bool elements and 4 B i32 elements. Requests above 8 KiB go
directly to old storage. Use grants up to 64 KiB, Eden and old debt each
32 MiB. Record each dirty parent once per minor. Trace from roots and dirty
parents, copy survivors to old storage, repair references and reclaim wholly
dead old chunks at the debt threshold. Carry state across all 41 calls.
These are model settings, not recommended production limits.

**Independent timing check.** Same shared Windows 11 x64 26300,
i9-12900K, cached wrapping artifacts and Java classes as above. Generate
C++17 offline with MinGW GCC 8.3.0 x86_64, four build jobs,
`-O3 -march=haswell -ffp-contract=off -fwrapv -fno-strict-aliasing -Wl,--stack,33554432`.
Use Zulu 17.0.7+7, `-Xss16m`, default G1 and the unmodified Java worker.
Setup and compilation are outside timing. Run fresh processes serially,
30 warmups and 11 single invocations, four rounds alternating order
by case and round. No diagnostic counters or GC logs in timed runs.

**Failed prediction.** Fit each case using the other 13 cases only. In
separate instrumented builds, divide total time over calls 31–41 by work
for each stage: covered non-collector instruction visits for the remainder,
fields plus discovered young objects for tracing, discovered objects for
copy, fields for repair and old visits for old service. Use mean instruction
visits and each call's heap counts. Sum predicted times and take the median.
The four-round T/H screen measured 1.323× overall, 1.178× micro and 1.630×
macro against a predicted 1.450× overall. Median absolute relative error
was 34.8%, reaching 90.2% on Towers. Mandelbrot took 36.94 ms versus 12.12
predicted. Reject this model for acceptance or extrapolation to C. Keep
this screen separate from the rotations below.

W changed Eden and old debt together from 32 to 256 MiB, with the same
64 KiB grants and direct cutoff. It neither isolates Eden nor holds peak
memory constant. W is not the production W6 collector.
On the same eleven measured calls, compare remembered retention with a
fresh walk from all roots. At 87 Storage stops over that window, 234,987
arrays came from young roots but 474,847 were retained including remembered
parents. A dead promoted parent can retain newer children. A live one can
be their sole owner. Never drop a barrier on this evidence.

**Change only the initial placement rule.** Run a separate all-case
counting build P with T's remembered parents, repair and old service.
Admit a reference array above 8 KiB to Eden when it fits the 32 MiB
capacity. A large request takes a slow grant at least as large as
itself. Keep other direct allocations unchanged. Surviving arrays
still move and become old at the first stop. Verify the same logical
opcode counts, allocated objects and bytes on all 154 calls.

| Case | Redirected objects / call | Redirected MB / call | T → P copy MB / call | T → P fields M / call | T → P young stops | T → P major stops |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Havlak | 828 | 28.222 | 92.643 → 16.489 | 7.732 → 1.092 | 65 → 74 | 32 → 6 |
| DeltaBlue | 76 | 4.581 | 6.417 → 3.153 | 0.971 → 0.254 | 6 → 8 | 3 → 1 |

The other 12 cases redirect no requests and match every T counter.
P moves the cutoffs and some arrays still promote, so the independent
parent partition is not a prediction of bytes saved. Havlak does less
discovery work in P than F even while copying more. P has no timed
result. This experiment tests movable payloads. It does not establish
a stable-address implementation, peak reservation safety or latency.

**Work and time on the same inputs.** For each of the 154 calls per
configuration, match per-opcode counts, direct and closure events, object
count and requested bytes against T. Within each traversal pair also
match stop counts, fields visited, survivor counts, old trigger debt,
major counts and old edges. Actual bytes moved are zero in N and FN.
This checks the effect of changing placement at matched traversal.
Retain each variant's own sequence of stops. Reuse the previous
leave-one-case-out coefficients to predict F, keeping T's mean count of
covered non-collector instructions as a
proxy for the body and using F's own heap work. This deliberately misses
changed barrier code and old-field locality. No transfer of copy prices
to page retention.

Use the same compiler, flags, machine, cached inputs and Java worker as
T. Build four at a time. Time one process at a time after diagnostic
runs. Two new rounds of 30+11 per configuration and H rotate the order
T/N/F/FN/H by case and reverse it on the second round. The 140 timed
workers contribute 1,540 measured calls. Values are ms and ratios of
each side’s median across the two process medians. Use raw within-round ratios
for the strict case check. Timing excludes diagnostic traversals.

| Case | T | N | F | FN | H | Est. F | T/H | N/H | F/H | FN/H |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Sieve | 49.65 | 42.77 | 54.67 | 45.60 | 24.99 | 76.03 | 1.99 | 1.71 | 2.19 | 1.82 |
| Mandelbrot | 33.37 | 36.66 | 38.74 | 39.37 | 40.72 | 12.12 | 0.82 | 0.90 | 0.95 | 0.97 |
| NBody | 19.03 | 15.71 | 13.71 | 17.04 | 12.80 | 18.50 | 1.49 | 1.23 | 1.07 | 1.33 |
| Queens | 31.84 | 33.45 | 26.42 | 24.78 | 17.10 | 34.56 | 1.86 | 1.96 | 1.55 | 1.45 |
| Permute | 21.22 | 20.42 | 18.09 | 16.96 | 14.16 | 41.08 | 1.50 | 1.44 | 1.28 | 1.20 |
| List | 22.70 | 13.02 | 17.87 | 15.64 | 26.46 | 29.10 | 0.86 | 0.49 | 0.68 | 0.59 |
| Towers | 17.23 | 12.04 | 9.68 | 9.39 | 18.57 | 38.41 | 0.93 | 0.65 | 0.52 | 0.51 |
| Bounce | 26.03 | 35.06 | 29.96 | 25.86 | 15.74 | 32.92 | 1.65 | 2.23 | 1.90 | 1.64 |
| Storage | 50.30 | 50.78 | 43.61 | 46.64 | 46.24 | 44.24 | 1.09 | 1.10 | 0.94 | 1.01 |
| JSON | 37.93 | 36.74 | 35.96 | 39.38 | 63.78 | 33.05 | 0.59 | 0.58 | 0.56 | 0.62 |
| Richards | 39.21 | 36.33 | 32.08 | 31.03 | 50.42 | 54.81 | 0.78 | 0.72 | 0.64 | 0.62 |
| DeltaBlue | 34.15 | 26.55 | 17.42 | 17.18 | 10.23 | 19.50 | 3.34 | 2.59 | 1.70 | 1.68 |
| CD | 39.85 | 43.27 | 37.30 | 43.56 | 35.13 | 40.24 | 1.13 | 1.23 | 1.06 | 1.24 |
| Havlak | 211.71 | 151.62 | 82.09 | 91.94 | 34.64 | 81.59 | 6.11 | 4.38 | 2.37 | 2.65 |

Across the whole suite T/N/F/FN score **1.393 / 1.256 / 1.109 /
1.109**. Round totals for F are 1.160 and 1.078, and for FN 1.178
and 1.046. There is no stable winner between those two. T here is
a fresh control. Do not splice the earlier 1.323 into these ratios.
The F estimate is 1.391 with 32.9% median absolute relative error.
The close estimate for Havlak alone cannot validate the prices.

Havlak T → F takes 172.59 → 85.55 and 250.83 → 78.63 ms. Holding
the traversal at T and changing only placement to N gives 148.35
and 154.89 ms. With full traversal, changing placement to FN gives
80.04 and 103.85 ms. The direction of the placement result changes
between rounds. The traversal bundle includes the change in barrier
code and old debt. It has the larger observed effect here. DeltaBlue
T → F is 32.03 → 17.10 and 36.26 → 17.75 ms. Neither F nor FN
clears the full scorecard. The median paired Havlak ratios are 2.456
and 2.672. Sieve also fails for F at 2.207. It has essentially no
copy work. Even Mandelbrot, with no managed allocation, varies across
builds and rounds. Do not interpret small deltas as heap effects.

**Space and old work.** Check charged data pages against a 512 MiB ceiling
in each counting build. For moving heaps include Eden and old
chunks during promotion. For nonmoving heaps include currently assigned
pages and direct old chunks. The backing pool in N and FN reserves
512 MiB of address space and may retain recycled pages. This measure
excludes free pages, metadata, worklists, allocator overhead and native
stack. It cannot establish equal committed memory or peak RSS.

| Peak charged MiB through call 41 | T | N | F | FN |
| --- | ---: | ---: | ---: | ---: |
| Storage | 64.50 | 68.50 | 64.12 | 73.62 |
| JSON | 59.56 | 105.06 | 46.25 | 71.38 |
| DeltaBlue | 79.39 | 77.45 | 76.45 | 73.96 |
| CD | 50.56 | 109.88 | 43.56 | 84.25 |
| Havlak | 89.05 | 95.61 | 77.53 | 98.16 |

For the five substantial-copy cases F/FN were 1.179/1.280 versus 1.109/1.109
on all fourteen. G1 destination volume for Havlak changed from 0.630 to
11.292 MB as the collection window changed; only 2.41 MB went to old
storage at 32 MiB. Changing Java heap options changes the denominator.
T's direct-old arrays are **not** a W6 saving: individual placement and age
are independent there. Recompute with installed packed widths, real slot
reuse, incremental old work and a large persistent graph. Price spills,
barriers, forwarding, repair, promotion reserve, RSS and pauses independently.
No prototype clears the production gates.
