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
| W3 | Reuse the [reservation and Buffer controls](#post-gc-comparisons). Repeat page and reservation measurements after VL3 and VL4. |
| W4 | Compare cancellation on and off after the surviving-call and shared-effect controls. Keep required polls. |
| W5 | [Guarded factories](#ji2-and-w5-guarded-factories) and [first use](#ji4-closure-construction-at-the-first-use) share the VL3 escape and identity proofs. Keep remaining temporary values in the shared optimizer. |
| W6 | [G0–G6](#w6-generational-and-incremental-gc) passed local acceptance ahead of W3 and W5. Reuse the collector as the baseline below. Run the full matrix in CI. |

Keep probes under ignored `target/` and official workloads unchanged.
Run [NA05-E](native-execution-architecture-design.md#na05-e-workload-and-regression-acceptance)
at each affected checkpoint. Apply [NA06](native-execution-architecture-design.md#na06-llvm-integration)
to affected LLVM consumers within existing coverage.

## JIT performance priorities

**Next research step.** Follow the [measurement-host protocol](#research-protocol-for-the-next-machine)
before choosing a JIT or heap migration. No results from this study
have been accepted yet.

**Rechecked on the W6 collector, 2026-12-26.** The
[post-GC comparisons](#post-gc-comparisons) cover JB1 with W3, JI1,
JB2, JI3, NI08 with W5 and JI2, then JI4, in that order. See
[integration](#post-gc-integration) for the combined change on one
Mac. The [Windows screen and Storage controls](#windows-awfy-and-the-redesign-decision)
use W6 with the subsequent page fill change. The earlier Windows
baseline below predates W6. Use the [whole-invocation model](#whole-invocation-awfy-work-model)
to evaluate the [proposed native contract](#a-native-execution-contract-derived-from-observable-behavior)
and its [remaining costs](#what-would-remain-relative-to-hotspot).
Earlier isolated controls constrain the model but cannot supply additive savings.

For NA07 and NA09 use the [wrapping run](../benchmarks/suites/awfy/README.md#hotspot-acceptance)
against default HotSpot. Keep previous checked studies as mechanism and
regression controls. Each case must stay below 2.0× warmed JIT / HotSpot
time on unchanged full AWFY. Use the median of paired ratios for this independent check.
The [scorecard](native-execution-architecture-design.md#scorecard) uses
ratios of median process medians for the groups and suite. Target
1.30× overall now and 1.20× longer term. Follow the [individual
diagnoses](#individual-awfy-diagnoses) for current evidence on arm64.

**Earlier Windows baseline.** Both engines ran with ordinary GC. The
last column comes from a separate Kagari collector timer over seven
invocations per actor, four fresh processes, CPU 6. Keep that diagnostic
separate from paired ratios.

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

### Post-GC comparisons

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

**JB1 and W3.** The [closure review](jit-boundary-and-publication-tables-design.md#jb1-reuse-an-existing-shared-closure-binding)
still reproduced. A temporary counter split the last warmed reservation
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
139,180 → 140,520. Check layout effects on unrelated programs again
at integration.

Local checks covered nine Runtime cases (tag reuse, sweeps, capture
retention, cancellation and quota), two Cranelift reservation cases
(including a stale row and the last bitmap bit) and four real JIT
closure and tiering cases. Structure, format, workspace Clippy and
diff checks passed.

**JI1.** With JB1 on both sides, share the eight prediction slots by
[receiver SSA ID](jit-inlining-escape-and-call-abi-design.md#decision-on-the-w6-collector).
Six pairs, load 14.8–17.2, peak RSS 52.42 / 51.52 MiB. DeltaBlue
28.94 → 23.22 ms, −20.03% (−28.45 to −17.36). Controls were
Havlak +.50% (−4.09 to +1.87), CD −.84% (−2.77 to +.92) and
Richards −.20% (−2.83 to −.004). Native bytes 140,520 → 140,112,
unchanged for Havlak and CD. DeltaBlue had two more arm64 direct
call sites and one fewer indirect instruction. Warm closure helpers
12,000 → 0, Runtime entries 12,001 → 1, private calls
2,064,627 → 2,076,627 and published frames 30,229 → 6,375.
All 780,388 allocations, charged bytes and pages matched. Disabling
expansion with `KAGARI_JIT_NO_INLINE=1` still removed exactly 12,000
helpers and both runs allocated 780,528 objects. Havlak retained 37
closure misses. No permission changed for a retained selection.

Local checks covered 11 SDK JIT cases and four Runtime cases including
a repeated formal with an overflowing second input, fresh captures,
dynamic joins, reentry, Host retention, depth, cancellation, GC, late
publication and reload. Ten additional alternating diagnostic pairs
with `KAGARI_JIT_PLAN_TIMES=1` and one sample without warmup measured
backend preparation through finalization at 68.23 → 70.15 ms median
(67.63–76.16 / 68.40–74.83). This excludes bytecode projection.
Structure, format, workspace Clippy and diff checks passed.
See the [fixture](../crates/kagari/tests/fixtures/embedding/jit/forwarded-loop.kgr).

**JB2 scalar calls.** Follow the [closed call contract](native-execution-architecture-design.md#general-native-calls)
and its V8 Fast API precedent. Only the installed, audited operation
can select a local process target. Keep the direct scalar path
independent of aggregate transport. The existing [NI01 driver](../benchmarks/examples/intrinsics/measure.rs)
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

Local checks included malformed f32 and short scalar inputs, numerical
policies, source and stripped VM/JIT, a Core-only link, mismatched imports,
retained Native calls and reentry. Offline Core projection retained
is_finite as an import while lowering abs in the same function.
Run actual Windows DLL loading and cross-platform ABI coverage in CI.

The stripped arm64 intrinsics executable grew by 48 bytes
(16,090,336 → 16,090,384). A diagnostic 4,096-call run retained
4,096 ordinary bridges for powi and none for sin or asin. Both asin
entries use a single C call per iteration with a floating spill across
the call, without Native argument staging.

**JB2 managed calls.** The [installed operations](jit-boundary-and-publication-tables-design.md#installed-operations)
use the existing immutable literal table, byte comparison and heap.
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

[JI3 controls](jit-inlining-escape-and-call-abi-design.md#ji3-separate-array-construction-from-recursive-call-costs)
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
Local checks covered both cancellation modes for text, short and long
prefixes, replay under finite quotas, forced collection, retained code,
pending Guards, moves and dirty log failure. For shared credit, 25
Runtime cases and eight SDK cases covered quota and stress boundaries,
sweep, leases, traps, recursion and recovery. A first test build found
one unchanged call in the frozen-page test. Passing the same heap
limit there restored the test. Structure, format, Clippy and diff passed.

A private wide-clear control combined adjacent zero stores. [Go 1.23
arm64](https://github.com/golang/go/blob/go1.23.0/src/runtime/memclr_arm64.s#L40-L76)
can use wider clearing for a known writable range. Our short tail must
preserve the live input prefix and avoid an external call. Six pairs
against shared credit gave +.61% for repeat, −.12% for Storage and
+3.51% (+2.98 to +3.89) on matched recursion. Discarded the extra path.

### JB2 implementation and deletion gates

Keep powi as the ordinary control. Leave powf, log and lerp under
the [Std policy owner](../crates/kagari-stdlib/src/math.rs) until a
measured workload warrants moving their complete semantics.

| Disposition | Scope |
| --- | --- |
| Removed | UnaryMath and its handwritten wrappers, the CompactBinding factory, NumericMethod math variant, width-specific signature, VM and backend arms and erased allocations for the selected registrations. |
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

**Integer carriers, 2026-12-26.** The [implementation](value-layout-design.md#connect-the-existing-producers)
reuses the prepared signature, VM layout and JIT call slot. Deleted the
captured checked and overflowing thunks, private pair builder and duplicate
per-operation destinations. Reuse the existing ordinary reference conversion
for a managed output and keep Buffer transfers separate. No new group ABI.

Use the [post-GC protocol](#post-gc-comparisons) after JI3, with
`cargo build --locked --release -p kagari-bench --example intrinsics`
and `target/release/examples/intrinsics 65536`. The [additional controls](../benchmarks/examples/intrinsics/scalar.kgr#L674)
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

An initial version grew the VM interpreter by 1,872 B and added two
stack loads around scalar transfer. The saturation library and expression
controls moved +3.74% and +3.04%. Splitting component placement into a
method reduced the interpreter from 27,180 to 26,928 B. LLVM still
inlined the method and retained the loads. The final comparison gave
−3.97% and −2.29%. Do not credit a general speedup. Six eager JIT pairs
before this VM extraction gave CD +.26%, DeltaBlue +.60%, Havlak −.23%,
JSON −.45%, Storage +.08%, Richards −.38% and Towers +.13%.

The [banked reply test](../crates/kagari-runtime/src/vm/tests/jit/groups.rs#L387)
checks reversed i64 ordinals, both words, canaries, interrupted publication
and old roots. Reversing u64 instead correctly failed verification on a
separate standard library constructor. Stripped VM and JIT tests include
a one-byte heap, high bits, invalid signed division, loops, both arithmetic
policies, eager and conditional callbacks through an array join, repeated
traps and collection. The selected replay, Buffer, mixed-root, interface,
offline projection, SDK, structure, formatting, Clippy and diff checks
passed locally. Leave actual Windows DLL calls and the full matrix to CI.
Retain the original general ABI, independent oracles, polls and Host
checks. Only actual surviving storage feeds Steps 25–26.

### JI2 and W5. Guarded factories

[JI2](jit-inlining-escape-and-call-abi-design.md#ji2-follow-temporary-objects-through-the-final-graph)
found a growth limit at the consuming decision. Relaxing producer
liveness left the same final code. Keep the original checks. Reuse the
existing [W5 residual call](#w5-materialize-escaping-keys-once) and share
one total decision leaf. On rejection only its scalar fields need an
outgoing slot. An accepted key still goes through its original factory.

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
[`jit-keys`](../benchmarks/tests/fixtures/jit-keys.kgr), insert 8, 16,
24 or 32 false rejections (`key.y > origin.y + k.0`, k starting at 2)
before the x test. Add one to both coordinate offsets before conversion
to accept every candidate. Check 50,003 iterations using
[`jit-calls`](../benchmarks/README.md), six warmups, eleven samples and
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

Keep sharing only [across siblings](jit-inlining-escape-and-call-abi-design.md#sharing-a-recursive-decision-on-w6).
An ordinary call or a block with a single recursive edge cannot use
this shortcut. On the final build, four alternating pairs per input
against the build before JI2 and JI4, the four large publications and
four chains kept identical emitted sizes and changed −0.22 to +0.13%.
The four trees saved 3.69–7.54% and added 232–304 bytes. One-minute
load 35.80–60.29 after the builds. Repeating pure work on acceptance
remains possible. The
[SDK control](../crates/kagari/tests/compact_jit/materialization.rs)
checks both refusals, then replaces the leaf so a previously rejected
child escapes. Also check aliases across collection, frame denial, trap
location and subsequent actor reuse.

### JI4. Closure construction at the first use

[Classify the nested failures](jit-inlining-escape-and-call-abi-design.md#traversals-on-the-w6-collector)
before considering virtual frames. Six Havlak and three DeltaBlue
traversals can place a captured closure on the nonempty arm. Use the
same W5 motion and NI03 admission. On arm64 the entry loads one byte
from the activation and combines it with the capacity result. Both
the [empty control](../crates/kagari/tests/compact_jit/materialization.rs)
and the [scoped rejection](../crates/kagari/tests/compact_jit/reference_calls.rs)
retain this branch in the linked code. With a 32-byte limit, the
ordinary and nonempty calls fault at MakeClosure. The admitted empty
case fits and the same actor can retry immediately. An issued scoped
handle still fails retention at the original word for a constant false
condition.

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

Use the [existing post-write contract](spec/codegen-backend.md#managed-reference-stores).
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
reference as well made the [stress test](../crates/kagari/tests/compact_jit/fields.rs)
fail at the [independent observer](../crates/kagari-runtime/src/heap/verify.rs)
with a missing old-to-young record.

### Post-GC integration

**Full checked AWFY, 2026-12-26.** Use the [Mac protocol](#post-gc-comparisons)
with three Release executables. G0 is the original synchronous collector
at `d104d5099`, W6 is `2489889bc` with generational and incremental GC,
and the last column of times includes the changes above on W6. Reuse
the two previously built control workers. Verify their hashes and the
identical KBC inputs. Run all six orders of the three processes,
reversing order on alternate cases. All 252 workers passed the result
and full-native probes. Load 4.95–35.80, falling after builds. Times
are median process medians in ms, changes are paired median elapsed
ratios with their observed range. Comparisons to G0 include all changes
since G0, including the heap and other runtime work.

| Case | G0 | W6 | Current | Δ vs W6 % (range) | Δ vs G0 % (range) |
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

| Case | W6 → current JIT ms | Paired Δ % (range) | W6 → current code bytes |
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

The [scorecard](native-execution-architecture-design.md#scorecard)
geometric means are 1.616× micro, 1.979× macro and 1.738× overall.
All three exceed NA07 (1.30× / 1.80× / 1.30×). NA09 remains open.
Six cases miss the independent per-case target. CD, DeltaBlue and
Bounce had individual pairs on both sides of 2×.

**VM screen.** Use the same W6 and current workers, four alternating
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
- **Frames.** Follow the [game tick oracle](../benchmarks/tools/game_tick.py)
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

**Local checks.** Selected Runtime and SDK tests cover GC pressure,
retained closures, traps, cancellation, reentry, materialization and
publication with and without entry counters. Selected compiler tests
cover SSA edits, origin checks and call planning. The AOT controls cover
manifest rejection, caller roots and native cards across a quota failure
and a tier change. Structure, formatting, workspace Clippy and diff checks
passed. Actual Windows DLL execution, other target ABIs, full workspace
tests and the remaining feature and backend matrix belong to CI.

### Individual AWFY diagnoses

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
with the [macOS sampler](../benchmarks/tools/macos.py) for five seconds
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
   [JI3 controls](jit-inlining-escape-and-call-abi-design.md#decision-on-w6)
   took 111.14 ms for full construction, 48.93 ms for isolated repeats
   and 29.36 ms for recursion with preallocated arrays. The [matched
   controls below](#storage-versus-hotspot-on-arm64) separate which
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
   240,800 take the [slice fallback](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/text.rs#L194).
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

#### Storage versus HotSpot on arm64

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

**Same graph, different representation.** Both [Kagari](../benchmarks/suites/awfy/micro/storage.kgr)
and [Java](../benchmarks/upstream/awfy/java/Storage.java) build 1,000
depth-seven trees and verify 5,461 visits per tree. Replaying the seed
gives 4,096 leaves of length 1–10, 22,420 leaf slots and 1,365 four-way
parents per tree. The result drops after each tree. Both allocate the
arrays. Java's 16-byte headers, four-byte references and eight-byte
alignment predict 207.088 MB of arrays. Add 273,000 surviving 24-byte
lambdas and 1,000 each of Random and boxed count for exactly 213.672 MB,
confirmed separately with `ThreadMXBean.getThreadAllocatedBytes`.
Kagari charges 346.432 MB including 79.688 MB of padding. The
[classes](../crates/kagari-runtime/src/heap/page.rs#L17) round lengths
8–10 from 72–88 to 128 bytes, accounting for 59.032 MB of padding alone.
Charge influences pacing. The padding does not require initialization.

**Which body runs.** Map a one-second `sample PID 1 1` window to C2
address ranges from `-XX:+UnlockDiagnosticVMOptions -XX:+LogCompilation`.
Print `Storage::benchmark`, `Storage::buildTreeDepth` and
`java.util.Arrays::setAll` with `-XX:CompileCommand=print,CLASS::METHOD`
and decode arm64 words with `llvm-mc`. In the default trace, 733 of
747 worker samples landed in compiled `Arrays.setAll`. C2 inlined the
root into `benchmark`. Each physical `setAll` covers two further levels
through the lambda. Following the emitted calls gives 1 + 16 + 256
physical `setAll` entries per tree. All 4,096 leaves execute inside
their parent's loop. See the [JDK 17.0.7 recursive inline limit](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/bytecodeInfo.cpp#L400-L427).

Kagari has 5,460 recursive calls per tree. Its private arm saves the
parent, stores two arguments, clears five [root slots and records the
PC](../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs#L914).
The five clears alone imply 27.3 million word stores on the normal
path. This is repeated traffic to a small window. Only 83,641 frames
were actually published in the measured invocation. A cold allocation
can still collect and expose these roots.

**One leaf.** On a hit C2 advances a [thread-local allocation
pointer](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/macro.cpp#L1062-L1082),
emits the header and clears aligned words in place. The observed
[G1 barrier](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/g1/c2/g1BarrierSetC2.cpp#L410-L427)
still tests the child store. Kagari inlines the fixed parent reservation.
For a dynamic leaf it checks the [callback and Host state](../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs#L76)
then enters [Runtime](../crates/kagari-runtime/src/vm/jit.rs#L847)
4,096,000 times. The helper checks count and value, selects a class,
[charges within credit](../crates/kagari-runtime/src/heap.rs#L431),
consumes a bitmap bit, computes the slot address, writes the header,
[fills](../crates/kagari-runtime/src/heap/storage/arrays.rs#L185)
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
Retain checked arithmetic.

**Length order.** Replay the same 4,096 lengths from an array in both
a tree and a flat length-sum loop. Eight rotations each (3/7, load
4.05–5.37), matching machine bodies within each family. In original
order these took 97.25 and 42.30 ms. Stable grouping by slot class
gave 91.55 and 44.40 ms. Sorting within those groups gave 72.93 and
33.17 ms. The last pair of flat loops had identical class sequences,
4,096,000 repeats, 32,482 replays, 150 collections and zero traced
edges. Their instruction totals differed by less than 0.1% but sorting
saved 25.30% (24.83–25.92%). Variable fill lengths affect throughput
independently of tracing. Branch misses and cache effects remain
unseparated. Grouping alone increased flat replays from 11,046.

**Java counterexamples.** Use 30/11 and fresh processes throughout.
Replacing `Arrays.setAll` with an explicit indexed loop kept the tree
and reduced measured allocation to 207.120 MB. Move zero, one or two
outer levels into `benchmark` in source. C2 inlined two more levels
at a time. In all six permutations (load 2.93–3.48) the three medians
were 79.81, 45.40 and 80.00 ms with identical allocation. Only the
middle shape inlined leaves into their parent. Its paired saving was
43.48% (27.19–49.39%). The effect includes layout and register use.

Eight JVM flag rotations (load 2.27–3.99) gave 18.49 ms default, 42.52
without compressed references (319.184 MB), 75.00 blocking tree inlining
and 90.63 without escape analysis. In eight separate source rotations
(load 3.58–6.52) the unchanged default ranged from 18.24 to 38.59 ms.
The three fastest processes peaked near 580 MiB RSS. The five slower
ones peaked at 347–452 MiB with similar instruction totals. Java
`Arrays.fill(leaf, this)` took 98.87 ms and introduced managed stores
absent from both originals. A fixed pre-touched 64 MiB G1 heap still
gave 19.21–39.81 ms default across four processes. Keep JVM variability
visible. These changes affect several mechanisms and cannot divide
the gap into independent percentages. The largest confirmed differences
are the surviving leaf calls, dynamic reservation and fill, and live
graph tracing. Keep object identity, precise roots, quota and recovery
semantics in any subsequent investigation.

The [frame and root publication review](jit-inlining-escape-and-call-abi-design.md#frame-and-root-publication-review)
keeps the pending PC chain and shared scanner. First distinguish
redundant outgoing clears on a miss from the much more frequent local
initialization on entry. Test deferring the latter only on paths that
can return before observation. Keep the existing ABI until its
initialization guarantee can be replaced and measured independently.
No performance credit for either proposal yet.

#### Allocation routes on the W6 heap

This is a second reading of the unchanged `dda6749e2` arm64 runs
[above](#individual-awfy-diagnoses). Use the final warm full invocation
of each diagnostic worker. Sum [linked bitmap hits](../crates/kagari-runtime/src/jit_metrics.rs#L183)
across all classes. Subtract null results from `reserve` calls and
separately from `repeat_ref` and `new_buffer` attempts. Count the actual
allocation once, including on replay. Other covers every remaining
allocation, including ordinary effects and individually owned blocks.
Page attaches and collections are separate events.

| Workload | Objects | Inline bitmap | Fixed helper hits | Repeat or Buffer hits / attempts | Other | Dynamic helper / GC samples |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Storage | 5,462,001 | 1,328,417 | 32,802 | 4,076,795 / 4,096,000 | 23,987 | 41.93% / 17.95% |
| Havlak | 6,123,522 | 3,982,743 | 112,516 | 2,001,790 / 2,009,480 | 26,473 | 7.73% / 30.83% |
| CD | 2,511,577 | 2,252,305 | 43,072 | 208,282 / 211,398 | 7,918 | 2.22% / 4.95% |
| DeltaBlue | 780,388 | 654,591 | 14,854 | 107,653 / 108,247 | 3,290 | 2.33% / 23.06% |
| JSON | 1,606,100 | 1,149,417 | 25,481 | 172,646 / 173,700 | 258,556 | 0.62% / 4.08% |
| Bounce | 153,000 | 147,791 | 3,700 | 0 / 0 | 1,509 | 0% / 0.32% |
| Queens | 40,005 | 1 | 0 | 0 / 0 | 40,004 | 0% / 0.02% |

The last column uses separate ordinary-worker profiles (4,011, 3,853,
4,105, 4,076, 4,045, 4,095 and 4,098 samples respectively). Count
stacks under the helper, including callees. For example, 1,648 samples
in `repeat_ref` itself plus 34 in page advancement give 1,682 in Storage.
These include useful work. Inline allocation belongs to generated code.
Only Storage uses the repeat leaf here. Queens takes 40,000 scalar
repeat effects. JSON includes 241,000 individual allocations. Neither
workload can be explained by the dynamic leaf alone.

**Shapes visible to codegen.** Inspect optimized CLIF in the matching
mapped workers. Select calls through the linked `JitVmCtx.new_buffer`
field with signature `(pointer, i16, u64) -> pointer`. All 61 calls
pass a constant physical kind. The final count operand is a literal
zero at 7 of 29 Havlak sites, 5 of 15 CD, 2 of 11 DeltaBlue and 2 of
6 JSON. These are static counts. The [paired experiment](#allocation-experiments-after-the-review)
below measures the executed sites while preserving distinct identities.

**Fill versus class selection.** On the [same Storage input](#storage-versus-hotspot-on-arm64)
the Rust arm64 leaf already folds the layout into length comparisons.
It processes blocks of eight reference words with paired vector stores,
then writes the remainder one word per loop iteration. Recount the
grouped and sorted flat streams above. Adjacent lengths change 2,243
versus 9 times per 4,096 inputs, with the same sequence of classes,
1,223 vector cases and 8,976 taken scalar loop back edges in the
all-hit path model. Sorting within each class while preserving the
original interleaved class sequence instead changed 42.30 to 41.52 ms.
The 25.30% grouped-to-sorted difference depends on order. No fixed
speedup from changing the fill, class selection or callback follows.

**Separate physical size from work.** Decimal MB for arrays alone,
replaying the same lengths. Each tree has 5,461 headers, 27,880
reference slots and 2,048 odd-length arrays. The current charges and
the compressed HotSpot array total agree with the full-run accounting
above after adding each engine's non-array allocations.

| Layout | Headers | Element bytes | Rounding | Array bytes |
| --- | ---: | ---: | ---: | ---: |
| HotSpot 17 compressed references | 87.376 | 111.520 | 8.192 | 207.088 |
| Kagari current | 43.688 | 223.040 | 79.688 | 346.416 |
| Model with a midpoint in each doubling above 64 B | 43.688 | 223.040 | 40.552 | 307.280 |
| Model with 16 B steps through 128 B and midpoints above | 43.688 | 223.040 | 27.304 | 294.032 |

For example, an eight-element leaf needs 72 B and consumes a 128 B
slot. Only the header and eight words are initialized. A 96 B slot
would fit 41 objects per page instead of 31. All of the first model's
39.136 MB reduction comes from 1,223,000 arrays of length 8–10.
Both alternatives are arithmetic only. They omit changes in page
occupancy, per-actor class state, branch layout, GC cadence, retention
and allocation failures. Neither predicts RSS or execution time.
Follow the [allocation review](native-execution-architecture-design.md#object-and-array-allocation)
for decisions and rejection criteria.

#### Allocation experiments after the review

Use the [post-GC protocol](#post-gc-comparisons) on the same machine and
toolchain at `dda6749e2`. Compare ordinary release workers with identical
stripped checked inputs. Unless specified, use six fresh process pairs,
alternating order, or all six permutations for three workers.
Negative changes mean shorter execution. Use the public tree and the
[matched controls](#storage-versus-hotspot-on-arm64). For additional
controls, replace the flat stream with 1,024 lengths, load each dynamically
and check the sum on every pass. Shuffle equal repetitions of 0–15,
0–63, then 0/1/2/3/4/7/8/15/16/31/32/62/63/64/65/129, then a constant
12, then four repetitions of 128/512/1024/2048 with one Python
`random.Random(155)` in that order. Run 1,000 passes. These controls
check length and allocation work. Runtime tests check the stored words.

**Fill only.** With the same reference leaf, classes and collector,
compare full typed words in overlapping groups of four with the original
slice fill. Load 2.35–3.51. Peak process RSS 26.14/25.97/26.81 MiB
for original, pointer loop and safe slices. Inspect the release
`repeat_ref` with `nm` and `xcrun llvm-objdump -d`. In this comparison
the arm64 symbol grew from 165 to 197 instructions including cold code
in either version.
The scalar remainder loop disappeared. The safe version writes the
last group and fills complete groups starting before it. Only slots
inside the initialized length are touched.

| Control | Pointer loop | Safe slices |
| --- | ---: | ---: |
| Storage | −2.54% | −1.66% |
| Repeat only | −10.03% | −10.20% |
| Recursion only | +0.27% | −0.11% |
| Grouped / ordered | −25.94 / −20.35% | −22.89 / −20.26% |
| 0–15 / 0–63 | −17.06 / −3.50% | −14.85 / +3.30% |
| Class cuts / constant / long | −2.31 / −11.70 / +0.36% | −1.75 / −13.15 / +1.57% |

The isolated repeat gain held in every pair for both forms. The safe
version ranged from −13.89 to −8.02% there, −2.89 to +2.38% on the full
tree and +2.92 to +4.12% on 0–63. Compare each subsequent experiment
independently against this same safe fill unless noted.

**Constant empty Buffers.** A first version emitted its own bitmap join
and fell back to `new_buffer` for the last bit. Load 4.15–7.55. Havlak
changed −4.71% (−13.11 to +2.33%) and DeltaBlue +2.02%. Remove the
extra path. Instead link the empty shape once per installed operation
and use the same fixed reservation as ordinary constructors, including
the last bit. No extra generated branch tests the capacity. A dynamic
zero still uses the ordinary leaf.

With the same safe fill, eight alternating pairs on load 7.18–27.35
gave Havlak −3.59% (−13.58 to −2.65%), CD −1.15% (−6.37 to −0.11%),
DeltaBlue +0.22%, JSON −0.27% and Bounce −0.03%. Storage changed +6.11%
(+2.68 to +10.38%) despite no Buffer construction, unchanged process
instruction count and identical 7,436 diagnostic JIT bytes by size.
Keep this result visible when evaluating the combined build. Peak RSS
across these controls was 52.53/52.73 MiB.

A separate diagnostic replay increased bitmap hits by 1,236,900 in
Havlak, 102,656 in CD, 84,692 in JSON, 12 in DeltaBlue and none in
Storage. Object counts, charged bytes and page attachments were
unchanged. Havlak added 35,401 fixed reservation calls and 713 misses.
Its diagnostic machine code grew from 165,292 to 166,580 bytes.
Use these counts only for routing. The ordinary Havlak processes
retired 4.72% fewer instructions including setup and compilation.

**Host exclusion.** Let the verified destination element type discharge
the no-Host guard for opaque references only. The Storage builder lost
12 bytes in the diagnostic image. On load 7.16–10.88, full Storage
changed −1.09% (−2.87 to +1.34%), repeat alone −0.59% (−4.37 to +2.69%),
grouped −2.72% and 0–15 −5.94%. Leave the leaf contract alone. The
short-stream gain did not carry over reliably to the complete workload.

**Generated dynamic reservation.** Select a linked stride and active word
by the full unsigned length, use the same bitmap and ceiling, keep the
original leaf for the last bit and large requests and emit a private
four-word fill. On load 6.54–11.67, Storage changed −7.69% (−7.99 to
−5.78%), isolated repeat −23.08% and 0–15 −24.58%. But 0–63 took
+2.26% (+1.17 to +4.40%) and the class cuts +2.01% (+1.27 to +5.77%).
The whole 0–63 process retired 9.66% more instructions. Recursion alone
changed −0.02%. The matching diagnostic Storage invocation increased
inline hits from 1,328,417 to 5,311,194, with identical charges, 23,659
page attaches, 186 collections and 4,885,013 edge slots. The diagnostic
builder grew from 1,768 to 2,272 bytes with the same stack adjustment.
Drop the per-site selector, linked shape list and second initializer.
The small-size win gives a reason to revisit a cheaper shared leaf.

**Density.** Add 96, 192 and 384 B classes, including the counters.
On load 4.33–10.07, Storage charged 307,296,016 instead of 346,432,016 B
for the same 5,462,001 objects. Page attaches fell from 23,659 to 20,047,
collections from 186 to 166, peak retained bytes from 5,050,368 to
4,739,072 and edge slots from 4,885,013 to 4,382,098. Havlak peak retained
bytes fell from 25,078,952 to 24,051,448 but peak slack rose from
6,040,464 to 6,692,880. Across these controls peak RSS fell from 52.64 to
50.09 MiB. Storage changed −2.45% (−6.62 to −1.81%), 0–63 −11.22%,
Havlak −2.29% (−11.13 to +8.57%), CD −0.52%, JSON +0.49%, DeltaBlue
+0.66%, Bounce −0.20% and Queens −0.14%. Isolated repeat took +17.45%
(+11.93 to +18.27%) and 0–15 +2.52%. The release leaf gained three
class branches. This does not isolate a single cause of the slowdown.

Reject this geometry before changing quotas or actor layout. A 32-word
field tail now charged 384 B and a 400-byte string still charged 512 B.
This broke the same-class premise of the interrupted string test. Using
48 words in the experiment restored the intended last-slot assertion.
Keep the original test with the original geometry.

**Class lookup alone.** Restore seven classes. Compare the first fit
against counting smaller strides with the same table, safe fill and
fixed empty Buffer path. The latter compiled to arm64 vector comparisons,
constant loads and a horizontal sum. In six pairs on load 5.95–12.47 it
increased Storage +3.42%, repeat +6.19% and 0–63 +17.95%. The complete
repeat process retired 7.17% more instructions. Keep the linear search.

**Integration cut.** Run all 14 AWFY cases and six controls in all
six orders of original, pointer fill and pointer fill plus the shared
empty Buffer reservation. The pointer fill writes complete leading
groups before the final group. It also improved 0–63 in the isolated
comparison, where the safe variant regressed. Load 2.95–10.84, 360
processes, peak RSS 53.14/52.72/51.09 MiB. Relative to the original,
the pointer version changed Storage −1.32% (−3.15 to −0.53%), repeat
−8.03%, 0–15 −17.39% and 0–63 −4.23%. Relative to that version,
adding the empty Buffer path changed Havlak −2.87%, CD −0.86%, Storage
+3.09% and isolated repeat +16.48% (+10.04 to +19.84%). The last two
controls execute no Buffer constructors. The binaries differ in code
placement. This does not price the Buffer path on those inputs. Keep
the existing Buffer implementation. The isolated benefit is too narrow
for the additional linked layout, codegen path and build sensitivity.

**VM check.** Run the flat length controls through the same worker
with `awfy vm full 2 5 0 true`, six alternating pairs. On load 2.66–4.05,
the pointer version changed 0–15 and 0–63 by −5.14% and −5.59%, but
the long stream took +12.51% (+10.87 to +13.20%). Peak RSS was 19.91
and 20.27 MiB. The ordinary arm64 repeat now called a separate helper
in place of an inline vector loop. Even lengths divisible by 32 left
seven four-word iterations and a final group in that helper. Reuse the
existing individual allocation flag to keep the original slice fill
for those objects. The page path gets the bounded word loop. Neither
classes nor admission change.

**Retained implementation.** On the same VM controls, load 14.22–20.22,
peak RSS 19.64/19.70 MiB, the page-only change gave 0–15 −5.18%,
0–63 −5.12%, class cuts −1.56%, constant −0.78% and long +0.19%
(−0.34 to +5.00%). The ordinary repeat again has inline vector stores
for individual allocations. No new length threshold is needed.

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
Do not repeat the per-site expansion without a simpler shared design.

**Local verification.** Two filtered Runtime library selections (22
cases) covered the guarded range, typed tails and cards, failed polls,
quota and retry, page reuse, collection, live roots, Native reentry,
Host rejection and AOT fallback after patching. Two SDK library and
seven Compact JIT cases sampled eager and tiered cards, pending roots,
bulk construction, identity, publication and failures. Three of the
JIT cases also passed with cancellation enabled. Structure, formatting,
workspace all-target Clippy and diff checks passed. Native LLVM and
Windows AOT execution, cross-target code generation and the full test
matrix remain for CI.

### Windows AWFY and the redesign decision

**Scope, 2026-12-26.** Assess the RS v2 proposal for a register ABI,
broader inlining and a copying nursery against the
[arithmetic-matched scorecard](native-execution-architecture-design.md#scorecard).
Keep W6 and the current ABI as controls. Compare complete execution
paths against the [same work model](#whole-invocation-awfy-work-model)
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

**Primary timing.** Use the [full comparison](../benchmarks/suites/awfy/README.md#hotspot-acceptance)
with four rounds, 30 warmups and 11 unbatched observations. Run fresh
[driver processes](../benchmarks/tools/awfy.py#L218) serially with normal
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
[joint constraints](#closing-the-work-and-time-budgets) below.

#### Storage call placement on Windows

This earlier checked control uses the same Release worker and [Storage](../benchmarks/suites/awfy/micro/storage.kgr)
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

#### Whole-invocation AWFY work model

**Decision rule.** Compare complete designs on the same wrapping workload
before selecting a migration. The RS labels below identify design
hypotheses within the existing plan. Apply the model independently
per platform. Freeze the [inputs](../benchmarks/suites/awfy/cases.csv),
results, runtime limits, selection history, cancellation policy and the
observation window. Keep source verification, code generation,
installation, first entry, reload and retained
memory outside warmed execution. Report affected bodies, emitted bytes,
map bytes and compilation time separately. A larger inlined body pays for
its code even if a cold branch never executes.

**Common input.** Derive an ordered graph of semantic actions from both
ports. Match visits, values, data dependencies, branch outcomes, object
identities, stores and last uses. Record extra work in either port, such as
Java lambdas and Kagari index conversions. Keep allocation *requests* in
the graph even when a lowering can discharge them without materialization.
An AWFY result alone cannot establish the graph. Storage checks visits
without checking the shape or contents of the tree.

```text
G[b,r,0] = lower(actions for port r of input b, implementation[r])
G[b,K,s] = transform[s](G[b,K,s-1])     H uses its own warmed compiled bodies
(x[i+1], w[i]) = execute(G, x[i], next operation selected by x[i])
W[b,r,s] = sum_i w[i]                   one vector over the whole window
gap[b,s,k] = W[b,K,s,k] - W[b,H,0,k]    only for like units and scope
```

Here `b` is an input, `r` is Kagari or HotSpot and `s` is a cumulative
design. Carry stack, live values, heap, allocation credit, remembered set
and GC phase between events. Carry state across repetitions just as the
worker does. Compute a hit or miss at its actual depth, length and heap
position. A histogram of depths multiplied by an average miss rate loses
this dependence. Recompute placement, liveness, layout and subsequent
events after any change. A materialized object can move a later collection
into a different tree. Deleting a call can extend a caller's live range.

| Stage of execution | Count for each complete design, in execution order |
| --- | --- |
| Body and checks | Weight each final machine block by its visits. Separate useful loads, stores and arithmetic, retained checks and polls, guard failures and spills. Compare selected code versions on both sides. |
| Call and return | Count surviving edges by target, argument and result moves, initialization, PC stores and actual returns. Charge the callee body to its own blocks. Inlining preserves logical depth, faults and call selection. |
| Allocation and fill | Partition requests into eliminated, inline success, helper success, slow success and failure. Count attempted probes separately. Each success that materializes an object charges one layout and initializes it once. Separate useful bytes, padding, metadata, fills and copies. |
| Mutation | For each committed reference store, use actual parent and child generation and mark phase. Distinguish barrier checks, first dirties, repeated writes, card bytes and enqueues. Count overwrites separately from initial fill. |
| Transfer and recovery | At each exposure, publish exactly the pending suffix, then mark it exposed. Sum newly exposed depths. Finish only frames that require it. Price map stores on paths that execute them, scans at stops and reconstruction on actual exits. |
| Collection | At each trigger follow live roots and remembered edges in the current graph. Count roots, scanned slots, unique live objects, copied and promoted bytes, page visits, old marking and frees. Update ages, relocated aliases, charges and debt before resuming. |

These are different views of one execution. For instruction totals give
each executed instruction exactly one owner, including paths through
helpers, failures and GC. Never add events, bytes or inclusive samples
to instructions. Compare each resource per invocation and per shared
action. Show absolute extras for a zero reference and `unknown` for
missing evidence. Distinguish a source count, a derived scenario, an
observed count and a fitted cost. Do not replace an unknown with zero
or a fixed percentage of HotSpot.

For a concrete lowering use a row per executed machine block and incoming
state class `j`. Let `v[j]` be its visits, `a[j,k]` its exclusive work
in resource `k` and `m[j]` the number of instructions executed through
the taken exit. Then `W[k] = sum(v[j] × a[j,k])` and
`I = sum(v[j] × m[j])`. Split blocks at exits and account for helper
bodies separately. Every block's visits must equal incoming edge counts
plus external entries and its outgoing edges plus terminations. Require
the same flow balance for allocation requests and committed results.
Use joint counts, for example `visits[leaf, length, grant miss, depth]`.
Two sites may share a row only while their work and successors agree.
This permits analytic recurrence, ordered replay or measurement of the
same quantities without a new production counter on every instruction.

**Windows observations.** Use the [primary run](#windows-awfy-and-the-redesign-decision)
environment, cached wrapping inputs and default concurrency. In a separate diagnostic
build use `cargo build --locked --profile profiling -p kagari-bench --bin kagari-bench --features jit-dump,gc-stats`
(444 s with a partially warm build cache, binary SHA-256 prefix
`b6458300273f`). Run one fresh process per full case per engine serially.
Set `KAGARI_JIT_METRICS=1` and run
`kagari-bench --overflow-checks=off awfy jit full 40 1 0 true CASE 0 FILE`.
Discard the separate route probe and the first 30 invocations. The worker
allows one unbatched sample, so take the last ten warmups plus that sample
from the [counters](../crates/kagari-runtime/src/jit_metrics.rs#L257).
All 14 probes ran full-native and all results passed.

On HotSpot use `java -Xss16m` with the cached upstream classes. Create the
benchmark and MXBeans once. Call and check `innerBenchmarkLoop(size)`
41 times. Save [current thread allocated byte](https://docs.oracle.com/en/java/javase/17/docs/api/jdk.management/com/sun/management/ThreadMXBean.html)
deltas around each call in a preallocated array. Difference the G1 young
and old [collection counts](https://docs.oracle.com/en/java/javase/17/docs/api/java.management/java/lang/management/GarbageCollectorMXBean.html)
around calls 31–41. Print only after the window. Neither diagnostic supplies
elapsed scores.

All columns are rounded means per invocation except **GC**, which gives
whole-window Kagari commits / G1 young collections. G1 reported zero old
collections throughout. Collector definitions, available memory and
concurrency differ. Compare frequency separately from pause and CPU work.
Kagari bytes are charged storage, Java bytes approximate calling-thread
allocation. Neither measures bus traffic. Private entries exclude outer
entries. Chains count publications of pending chains, frames count their
members. Finishes matched published frames here. Scans count traced edge
slots. Only Java bytes and G1 counts are observed on the Java side here.

| Case | K private | K chains | K frames | K objects | K bytes | Java bytes | GC over 11 | K scans |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Sieve | 3,001 | 3,000 | 3,001 | 3,000 | 15,024,000 | 15,077,958 | 88 / 0 | 0 |
| Mandelbrot | 1 | 0 | 0 | 0 | 0 | 0 | 0 / 0 | 0 |
| NBody | 14 | 0 | 0 | 7 | 384 | 416 | 0 / 0 | 0 |
| Queens | 1,141,001 | 10,001 | 11,001 | 40,005 | 1,280,112 | 1,360,000 | 8 / 1 | 5 |
| Permute | 3,621,001 | 1,001 | 1,001 | 1,002 | 32,048 | 56,000 | 0 / 0 | 0 |
| List | 4,296,001 | 57 | 822 | 46,501 | 1,488,016 | 1,116,000 | 9 / 0 | 7 |
| Towers | 4,915,801 | 1 | 2 | 9,002 | 288,048 | 230,400 | 1 / 0 | 4 |
| Bounce | 153,001 | 1,541 | 1,716 | 153,000 | 8,448,000 | 5,496,000 | 50 / 0 | 0 |
| Storage | 5,463,001 | 23,848 | 83,152 | 5,462,001 | 346,432,016 | 213,672,000 | 2,044 / 3 | 4,896,158 |
| JSON | 6,774,401 | 257,963 | 583,296 | 1,606,100 | 40,936,000 | 151,322,400 | 241 / 2 | 337,998 |
| Richards | 6,580,701 | 301 | 402 | 3,600 | 176,000 | 115,200 | 1 / 0 | 3 |
| DeltaBlue | 2,076,627 | 2,383 | 4,684 | 780,388 | 25,299,464 | 13,010,176 | 92 / 0 | 1,177,557 |
| CD | 6,322,800 | 7,463 | 38,575 | 2,511,577 | 91,382,096 | 78,499,408 | 538 / 2 | 481,891 |
| Havlak | 11,854,598 | 22,970 | 220,000 | 6,123,522 | 253,559,784 | 154,157,464 | 724 / 2 | 7,975,384 |

Private entries, object counts and charged bytes were constant within
each case. Java bytes varied within Sieve (15,048,000–15,096,000).
A previous Java window gave 12,338,088 B for DeltaBlue and
157,250,488 B for Havlak. Keep process variation visible. The Kagari
non-time counters above, including each invocation's allocation,
publication and scanning totals, matched the earlier checked diagnostic
window on the same worker. Changing the arithmetic policy changes the
emitted code but leaves these particular event counts intact. Richards
has more private entries than Storage and beats Java. JSON charges far
fewer bytes than Java yet misses the time gate. NBody has 14 private
entries and no collection. Account for work inside surviving loops.

**From Compact to machine work.** Run the same wrapping artifacts through
`kagari-bench --overflow-checks=off awfy count full 0 0 0 false CASE 0 FILE`
once each. The [VM observer](../benchmarks/src/profile.rs#L51) checks the
result and counts executed opcodes. Under script calls sum `CallDirect`
and `CallClosure` here. Compare `CallNative` with actual JIT helper entries
for that opcode. Outer counts include entry through Runtime, separately
from private entries above. For both policies, set `KAGARI_JIT_DUMP` to
a fresh directory per case on the diagnostic worker with metrics enabled.
Use the wrapping window above and one probed checked sample with zero
warmups. Verify the projected overflow mode, then sum the byte lengths
of all [finalized definitions](../benchmarks/README.md#inspect-jit-code).
Text sizes include instrumentation and cold code and exclude alignment
between definitions. They do not measure dynamic instruction counts.

| Case | VM opcodes | VM script calls | VM Native calls | JIT Native helpers | JIT outer | Text B off | Text B on |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Sieve | 313,212,009 | 9,001 | 0 | 0 | 1 | 6,508 | 6,596 |
| Mandelbrot | 129,277,230 | 3 | 0 | 0 | 1 | 5,449 | 5,681 |
| NBody | 196,000,752 | 250,016 | 9,250,037 | 0 | 1 | 30,973 | 31,312 |
| Queens | 192,393,018 | 12,082,001 | 0 | 0 | 1 | 16,478 | 17,222 |
| Permute | 221,251,013 | 18,740,001 | 0 | 0 | 1 | 11,608 | 11,832 |
| List | 348,852,011 | 8,511,001 | 0 | 0 | 1 | 23,246 | 23,638 |
| Towers | 282,526,213 | 19,668,601 | 0 | 0 | 1 | 20,820 | 21,313 |
| Bounce | 235,141,509 | 10,393,501 | 1,500 | 0 | 1 | 87,816 | 90,880 |
| Storage | 180,228,011 | 9,560,001 | 0 | 0 | 1 | 12,692 | 13,219 |
| JSON | 141,955,234 | 6,895,002 | 7,172,600 | 241,898 | 1 | 247,289 | 249,410 |
| Richards | 445,197,508 | 24,074,701 | 0 | 0 | 1 | 50,424 | 50,961 |
| DeltaBlue | 93,035,662 | 7,634,094 | 2,929,467 | 311 | 1 | 233,168 | 235,911 |
| CD | 366,043,357 | 26,428,623 | 1,432,319 | 3,142 | 1 | 306,094 | 308,122 |
| Havlak | 366,459,714 | 28,797,037 | 19,894,977 | 8,310 | 3,340 | 265,573 | 268,433 |

The counts cross-check the shared action graph below. For example,
Sieve's 14,997,000 `ArrayGetScalar` and 33,207,000 `ArraySetScalar` and
Queens' 14,520,000 and 7,670,000 match the independent derivations.
NBody has 18,750,003 field writes including the three momentum adjustments.
Its 9,250,037 Native opcodes leave no normal `CallNative` helper entries.
Its 250,016 direct calls leave 14 private entries. Optimizing generic
transfer on each source call would overstate the work available to remove.
For Havlak, 3,302 direct and 37 closure helper entries plus the initial
entry account for 3,340 outer entries. Preserve the distinction between
a checked fallback route and interpreted execution.

**Cross-stage accounting.** For a fixed exposure sequence let `E` count
entries through the generic opcode helper and `h` the number redirected
to successful non-exposing A1 paths. For a redesigned graph the resulting
count is `E − h + d`, where `d` includes changed refill, failure and other
transfer paths. Under unchanged successful control flow each remaining
helper entry can publish at most one pending chain. Recompute exposed
*frames* at each actual entry, including those now first exposed later.

- JSON averages 258,800 opcode helper entries. The two slice sites
  contribute 173,900 and 66,900. The scalar repeat contributes 15,700.
  If all three sites hit and other paths stay fixed, about 2,300 helper
  entries remain. The 240,800 wide slices still require their results.
  Measure `d` and the new depth sequence before estimating B3 work.
- Queens has 40,004 helper entries. The same optimistic A1 calculation
  leaves four. Its 10,001 chains and 11,001 frames cannot be subtracted
  a second time at B3. The 1.13M logical recursive solver entries persist.
- Permute demonstrates why depth alone fails as a B4 budget. The input
  gives 8.66M logical visits, including 5.04M base cases. The 3,621,001
  private entries for the entire invocation already exclude most of
  the source calls. A plain two-level expansion with 5.923M entries
  would reintroduce work if it discarded the existing base-case path.
- For C1 split allocation by size and eligibility *after* A3 and B4.
  Even Sieve's 15.024 MB of charges and 88 collections per window had
  zero traced edges. A collector targeting only tracing cannot explain
  this case. Price reservation, fill, scanning and old work separately.

#### Shared work on the new baseline

Use a comparable logical action in each of the [Kagari ports](../benchmarks/suites/awfy)
and [pinned Java programs](../benchmarks/upstream/awfy/java) before
examining the implementation overhead. These counts describe a single
full invocation. Derive them from the unchanged loops or replay the
input in order, using the result oracle to check the replay. The same
algorithm can have different index widths, temporary carriers and GC
barriers. A logical write need not become a machine store. None of
these counts implies a fixed number of cycles.

| Input | Work on both sides | Consequence for the stage model |
| --- | --- | --- |
| Sieve | 3,000 arrays of 5,000 flags. Test 14,997,000 candidates. For each of 669 primes `p` mark `floor(5000/p) − 1` multiples per sieve, or 33,207,000 writes. | A1 can change allocation and fill. A2 must still account for marking and bounds in the surviving loops. |
| Mandelbrot | 250,000 pixels. Replay the early exits through iteration 50 for 8,195,047 iterations and checksum 3,233,055. | Pure loop control. No object, GC or activation savings per pixel. |
| NBody | In 250,000 steps, five bodies give 2,500,000 pairs, 15M velocity updates and 3.75M position updates, then one energy pass. | Check repeated field and mass loads and floating-point order in A2. Calls per step must be counted after expansion. |
| Queens | 10,000 solves, 1.13M logical solver entries and 14.52M availability reads. | Recompute the nonuniform search tree below after B4. |
| Permute | At depth `d` descend into `7 − d` children until depth 6. Per permutation the levels have `1,7,42,210,840,2520,5040` entries and there are 10,078 swaps. | Across 1,000 repetitions B4 grouping from the root in pairs still enters 5.923M groups. Moving the root outside leaves 2.737M. Do not replace a better existing expansion. |
| List | Start from lengths 15, 10 and 6. Replay `tak` on lengths, counting `min(x,y)` paired advances per call. Per iteration 2,809 visits produce 18,050 pairs. | In 1,500 iterations 4,213,500 visits require 54.15M logical next-field reads in the comparison loop alone. Inlining changes call overhead and access reuse. |
| Towers | 600 runs × 8,191 moves. Each move pops and pushes one disk with four reference assignments, or 19,658,400 assignments before optimization, excluding setup. | Recompute which stores and barriers remain after A2 and B4, then run C1 with the new edge sequence. |
| Bounce | 7.5M ball updates, 15M axis decisions and 2,139,000 clamped axes. | Retain the clamp distribution at control-flow merges. |
| Storage | 1,000 complete trees with 4,096,000 draws and 5,460,000 child commits. | Use the [ordered replay](#storage-from-source-to-collection) through every stage. |
| JSON | 100 parses of the RAP document. Each covers 601 keys, 1,355 string values and 715 numbers. | Preserve text, escapes and number boundaries. The Kagari slice and publication counts depend on its representation. |
| Richards | 100 schedules with 2,324,600 queued packets and 929,700 holds in total. | Guard against regressions from B2–B4 even with many surviving calls. |
| DeltaBlue | Build 12,000 chain links, run 100 assignments, then construct 12,000 projection pairs and perform four changes. | A3 and B4 must preserve ordered endpoints and propagation. Charge the actual materialized closures once. |
| CD | 200 frames × 250 aircraft and 10,830 detected collisions. | Keep the red-black tree and shared vectors. Distinguish insertion attempts from collision count and escaping results. |
| Havlak | 1,500 small and 51 full traversals, including 265,863 full-pass node positions. | Price per-pass storage and surviving graph edges separately. The old-space lower bound below applies even with zero promotion. |

In Permute, List, Towers and Queens, let `N[d]` count logical visits
at depth `d`. If a call covers `s` levels and starts at depth `r`, sum
`N[r + j × s]` over valid depths. The formula assumes complete expansion
at the selected sites. Count residual calls on missed guards separately.
For two-level bodies starting at the root this yields 1,987,500 `tak`
entries, 3,276,600 `move_disks` entries and 530,000 `place_queen` entries.
A three-level body gives 1,465,500, 2,808,600 and 390,000 respectively.
These are topology scenarios for one function per case. Compare with the
actual selected body and its code size before accepting the transformation.

#### Cumulative redesign stages

Apply these transformations to the same graph. At every row report the
entire resulting vector against both baseline and HotSpot. The counts
below constrain the row. They are not incremental credits. Until a
lowering exists, show conditional counts or bounds. Never infer the
remaining instructions from an opcode count.

| Through | Recompute on the resulting graph | Constraint from the full input |
| --- | --- | --- |
| A1 | Reclassify eligible slices and scalar repeats, page attachment, quota misses and slow entries. Recompute exposure and subsequent heap state. | Queens has 40,000 scalar repeats, 10,001 chains and 11,001 published frames. JSON has 15,700 scalar repeats and 241,000 individual allocations. Avoiding one transfer need not prevent the next operation from exposing the same chain. |
| A2 | Propagate values through proven joins and loops. Count surviving loads, checks and spills on both successors. | [Bounce](../benchmarks/suites/awfy/micro/bounce.kgr) has 7.5M updates and 15M second axis tests. Seed replay gives 1,426 axis clamps per 1,331 bounced updates per round. Preserve the effects of 15M position writes plus 4.278M clamp writes. At most 15M join reloads are candidates. |
| A3 | Remove eligible carriers and closure storage after escape, identity and Host checks. Rebuild root sets and lifetimes. | Even eliminating every [CD result carrier](#individual-awfy-diagnoses) alone leaves 1,984,855 objects and 82,954,544 B, against about 78.5 MB on Java. A later inline gets no second credit for those 526,722 objects. |
| B1 | Place live references at every collecting PC and map logical scopes. Count hot spills, map bytes, cold walks and restored values. | Storage still has 5.46M recursive edges under unchanged placement. The parent must survive every collecting child. One live value may cover several sites. |
| B2 | Assign arguments and returns to registers or stack. Remove superseded home traffic only with a replacement initialization proof. | The Windows Storage path has 38.22M argument and clear stores on recursive edges. Queens has 2.24M. New spills, depth checks and selection remain to be counted. |
| B3 | On each actual exit distinguish a non-collecting leaf, a collecting continuation and full reentry or fault. Recompute pending depth before the next exit. | JSON has about 241,898 Native transfers and 583,296 published frames per invocation on Windows. Neither number counts removable calls. Count retained roots, borrows, cancellation and return work even with zero publication on a path. |
| B4 | Rebuild the call tree with final inlining, guards, size limits and escape results. Repeat A2 through B3 on this tree. | Storage can expose 4,161,000 or 260,000 builder boundaries at the same expansion depth. The 4,096,000 dynamic leaf requests still exist in either shape. |
| C0 | Enumerate relocatable roots, handles, reentry and suspended state. Price extra spills, updates and rescans. | Same requests as B4. No removal of allocations or copies follows from changing root ownership. |
| C1 | Change placement, survivor ages and eviction policy. Rerun the allocation sequence and barriers including direct old allocations, promotion and old debt. | The conditional Storage geometry below charges 266,744,016 B. Every full Havlak pass still allocates large arrays outside Eden under the proposed threshold. |
| C2 | Inline proven reservation and barrier paths. Account for grants, refills, checked sizes, initialization, committed stores and remaining exits. | With unchanged C1 geometry and order, the same objects are allocated and copied. Only the route changes. The Storage scenario gives about 3,187 leaf grant misses per invocation. |
| C3 | Recompute field offsets and aligned sizes per materialized object. Replay C1 and C2. | Packing the scalar field of Storage or Random leaves each at 16 B under eight-byte alignment. Array reference slots stay eight bytes. |
| C4 | Compare the complete candidate with its predicted counts and the independent wrapping scorecard. | No transformation. Include preparation, first call, RSS, pauses, reload and embedding controls in their own units. |

**Applying the same recurrence to a search.** The [Kagari Queens](../benchmarks/suites/awfy/micro/queens.kgr#L21)
and [Java Queens](../benchmarks/upstream/awfy/java/Queens.java) solvers
visit rows 0 through 7 in order, stopping at the first solution. Replay
with occupied sets for row, sum and difference. Starting empty yields
`[1, 1, 3, 11, 22, 36, 27, 12]` visits by column per solve. Of 876 row
tests, 336 reach the sum test and 240 reach the difference test. There
are 113 placements and 105 undos. Both ports therefore require the
same 14.52M logical availability reads and 7.67M search writes over
10,000 solves, excluding array initialization. The latter count is
`10,000 × (4 × 113 + 3 × 105)`. With the first column at a call boundary,
covering one, two or three levels per body gives 1.13M, 530,000 or
390,000 solver entries. The logical reads and writes hold in all three
cases. Compare physical field reloads, array accesses, spills and
surviving calls from the final bodies. The same model handles unequal
fan-out without assuming a fixed percentage of inlined calls.

**Windows C2 placement.** In the separate Java allocation window for
Queens and Storage add `-XX:+UnlockDiagnosticVMOptions -XX:+LogCompilation`,
a distinct `-XX:LogFile=FILE` and `-XX:CompileCommand=print,CLASS::METHOD`
for each of Queens' `benchmark`, `queens` and `placeQueen`, Storage's
`benchmark` and `buildTreeDepth`, and `java.util.Arrays::setAll` as
applicable. Inspect the final C2 methods, actual call sites and inline
scope chains. Do not transfer their compilation decisions to a timed
process as a measurement.

In the Queens dump `benchmark` calls `queens`. The first remaining
`placeQueen` call in `queens` has two `placeQueen@43` scopes above
`queens@66`. The recursive machine call again has two such scopes.
Thus the normal path first enters the separate solver at column 2,
then 4 and 6. This gives `(3 + 22 + 27) × 10,000 = 520,000` entries.
Kagari's projected call graph retains the initial solver and self-call.
Its total reconciles as `1 + 1,000 + 10,000 + 1,130,000 = 1,141,001`
private entries. For just the solver the ratio is 2.17×. Two-level
grouping from the root gives 530,000, within 2% of the reference
boundary count. At the wrapping x64 solver self-call (wire 2, PC 30),
the emitted path writes one reference argument, clears one slot and
stores the PC. The 112 recursive edges per solve imply 2.24M word
stores plus 1.12M PC stores. Exclude the initial solver call and the
diagnostic entry counter. A B2 estimate assuming seven word stores
like Storage would overstate this mechanism by a factor of 3.5. The
logical checks and writes remain. Compare the resulting body size,
spills and memory work as well.

**Havlak sanity check.** Both [Kagari](../benchmarks/suites/awfy/macro/havlak.kgr#L433)
and [Java](../benchmarks/upstream/awfy/java/havlak/LoopTesterApp.java#L115)
create a finder per pass. Java's [size test](../benchmarks/upstream/awfy/java/havlak/HavlakLoopFinder.java#L176)
uses an [instance field](../benchmarks/upstream/awfy/java/havlak/HavlakLoopFinder.java#L41)
starting at zero. There is no cross-pass array reuse in that source.
Keep 1,500 small passes, one retained and 50 discarded full passes.
The 3,102 scalar repeats match two per finder. For just the 51 full
passes, [two i32 arrays and a node Buffer](../benchmarks/suites/awfy/macro/havlak.kgr#L270)
need at least `51 × 5,213 × (4 + 4 + 8) = 4,253,808` payload bytes
with [these widths](../crates/kagari-exec/src/heap.rs#L96). All 153 exceed
8 KiB individually. Count them in old space under C1 even if no young
object is promoted. Vector backing, direct parent references and closure
transport are separate port and representation differences.

#### Storage from source to collection

**One graph.** For each of 1,000 trees, reset the [seed](../benchmarks/suites/awfy/som/random.kgr)
to 74,755. Visit the [Kagari](../benchmarks/suites/awfy/micro/storage.kgr)
and [Java](../benchmarks/upstream/awfy/java/Storage.java) tree in preorder.
At depth 0 through 5 allocate four slots, recurse four times, committing
each child once on return. At depth 6 advance `seed = (1309 × seed + 13849)
mod 65536` and allocate `seed mod 10 + 1` slots. The result dies at tree
return. The two ports agree on 5,461,000 array requests, 27,880,000 slots
and 5,460,000 child commits. Preserve all of them in this scenario.

**Placement.** If a builder covers `s` consecutive levels beginning at
level `r`, its physical entries under that exact lowering are
`1000 × sum(4^j for j = r, r+s, ... ≤ 6)`. Setting `s = 3` and moving
the root into the caller changes the last boundary from depth 6 to 4.
The [Windows controls](#storage-call-placement-on-windows) count these
source boundaries. In the Windows C2 dump, `benchmark` calls `setAll`
under one `buildTreeDepth@42` scope. The recursive `setAll` machine
call has two `setAll@17` scopes. As in the [arm64 C2 dump](#storage-versus-hotspot-on-arm64),
the normal path has `1 + 16 + 256` entries per tree, or 273,000
`Arrays.setAll` entries and zero separate leaf calls. The
260,000-entry design is close in boundary count and leaf placement.
Argument traffic, live maps and work inside each body are still unknown.
On Windows the current 5,463,001 private entries include 2,001 other
calls. About 19,092 leaf and 4,756 parent slow transfers together account
for the 23,848 chains. They do not create extra arrays.

**Bytes per request.** Current Kagari rounds `8 + 8n` to its first
fitting [page class](../crates/kagari-runtime/src/heap/page.rs#L17).
C1 keeps `8 + 8n`. The compressed Java layout uses `align8(16 + 4n)`.
Include one 16 B Storage per Kagari invocation and 16 B Random per
tree. For the Java scenario, use the matching C2 shape with 16 B
Random, 273 surviving 24 B lambdas and a 16 B boxed count per tree.

| Per invocation | W6 | C1–C3 scenario | Compressed Java shape |
| --- | ---: | ---: | ---: |
| Array bytes including padding | 346,416,000 | 266,728,000 | 207,088,000 |
| Total allocated bytes | 346,432,016 | 266,744,016 | 213,672,000 |
| Logical slot initialization plus replacement bytes | 266,720,000 | 266,720,000 | 133,360,000 |
| Same plus array headers | 310,408,000 | 310,408,000 | 220,736,000 |

The total allocation ratio drops from 1.62× to 1.25×. Initializing
and replacing every slot still describes 2× the payload and 1.41×
including headers. These are layout calculations. Dead stores, aligned
clears, vector width and cache behavior affect actual writes and cycles.
Never price the 79,688,000 B of removed class padding as saved fill.

**Absolute stage comparison.** Use one illustrative lowering with
unchanged materialization, the root moved out and three-level bodies
from B4, and 32 MiB Eden from C1. Keep the dynamic reservation helper
until C2. Each row is the work left per invocation. Group adjacent
stages only where these columns coincide. The old home column counts
only argument homes and clears on the normal recursive edge. In the
wrapping Windows x64 diagnostic VCode for wire 2 (PC 46), two reference
stores at offsets 56 and 64 are followed by five clears at 72 through
104, then a separate 32-bit PC store. That is 38.22M word stores and
5.46M PC stores, excluding the parent save, spills and diagnostic entry
counter. The home count agrees with the earlier arm64 path. Assume B2
replaces all seven word stores per recursive edge. The replacement cost
includes register moves and spills, which are unknown. The helper
column counts ordinary leaf probes, excluding slow exits.

| Through | Builder or setAll entries | Calls into a leaf body | Old home stores | Leaf helper probes | Allocated MB |
| --- | ---: | ---: | ---: | ---: | ---: |
| W6, A1–A3, B1 | 5,461,000 | 4,096,000 | 38,220,000 | 4,096,000 | 346.432 |
| B2–B3 | 5,461,000 | 4,096,000 | 0 | 4,096,000 | 346.432 |
| B4, C0 | 260,000 | 0 | 0 | 4,096,000 | 346.432 |
| C1 | 260,000 | 0 | 0 | 4,096,000 | 266.744 |
| C2–C4 | 260,000 | 0 | 0 | 0 | 266.744 |
| HotSpot C2 shape | 273,000 | 0 | inapplicable | 0 | 213.672 |

C2 moves 4,096,000 leaf reservations into the caller, retaining the
grant misses below. A zero in a retired mechanism says nothing about
its replacement. All rows still have 4,096,000 leaf fills and 5,460,000
committed child stores. Only the current and HotSpot designs have observed
machine paths. `C2` as a stage denotes RS-C2, distinct from HotSpot's
optimizing compiler.

**One policy for both layouts.** The following deterministic counterfactual
isolates layout and request order. It does not simulate adaptive G1.
Start with an empty Eden, one stream, 64 KiB grants, reusable grant tails
and separate survivor space sufficient for one tree. Carry top and end
across 41 invocations. Place auxiliary objects in execution order, with a
Java lambda immediately after each parent at depths 0, 2 and 4. Include
all objects in capacity. Report evacuation work for arrays only. No
stress, quota clamp, pinned array, major interruption or other allocator
uses Eden in this scenario.

```text
before each tree reset the live array prefix (bytes, objects, slots)
for each request of size z in program order
    if top + z > end
        count one grant, recording whether this request is a leaf
        if top + z > Eden capacity
            count one minor and the entire live array prefix
            top = 0
        end = min(top + 65536, Eden capacity)
    top += z
    if array, extend the prefix by (z, 1, length)
at tree return clear the prefix before allocating any boxed result
```

Every constructed array is reachable through active parents and completed
children until return. No tree spans two minors here. Larger live ranges
require following references and ages, including edges out of survivors.
The [OpenJDK 17.0.7 allocator](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/shared/memAllocator.cpp#L246-L328)
can retain a TLAB, retire it or allocate outside it. Its actual miss rate
cannot be inferred from this common grant rule.

| Layout and Eden MiB | Grants | Grants on leaves | Minors | Array bytes copied | Array slots scanned |
| --- | ---: | ---: | ---: | ---: | ---: |
| Kagari 16 | 44,947 | 35,494 | 175 | 23,417,152 | 2,447,975 |
| Java 16 | 36,004 | 27,532 | 140 | 14,462,400 | 1,947,794 |
| Kagari 32 | 44,860 | 35,056 | 87 | 11,483,336 | 1,200,430 |
| Java 32 | 35,934 | 27,575 | 70 | 7,069,760 | 952,068 |
| Kagari 64 | 44,816 | 34,478 | 43 | 5,834,992 | 609,964 |
| Java 64 | 35,899 | 27,424 | 35 | 3,356,792 | 451,992 |

Totals cover invocations 31–41. Direct event replay and an independent
search for the last fitting request in cumulative byte offsets agreed
on all six rows. At 32 MiB the ratios are 1.25× for grants, 1.24× for
minors, 1.62× for copied array bytes and 1.26× for scanned slots.
In the first empty-heap Kagari invocation, omitting the 16,016 auxiliary
bytes leaves seven minors but changes slots scanned from 116,862 to
94,880. Position matters. The real Windows G1 window recorded three
young collections against 70 in the equal-policy Java scenario. Even
identical allocation code could leave a large policy and memory gap.

#### Closing the work and time budgets

**Historical checked instruction example.** Use the [arm64 evidence](#storage-versus-hotspot-on-arm64)
only to illustrate the arithmetic. Neither instruction count calibrates
the Windows wrapping baseline. Express the entire Storage instruction count in millions as
`I = 4.096 × h + R`. Here `h` is the estimated complete normal leaf
iteration, including parent loop, child, allocation and store. Define
`R` by subtraction. It includes corrections for actual misses, all
other execution, GC threads and estimation error. It is a signed
remainder, not an independent GC measurement.

| arm64 input or hypothesis | Instructions per normal leaf | R, millions | I, millions | I / HotSpot |
| --- | ---: | ---: | ---: | ---: |
| HotSpot reference | 68 | 87.472 | 366 | 1.00× |
| Measured Kagari process with estimated path | 207.5 | 514.080 | 1,364 | 3.73× |
| Give Kagari the entire HotSpot leaf, hold R fixed | 68 | 514.080 | 792.608 | 2.17× |
| Illustrative 1.30× instruction budget at that leaf cost | 68 | 197.272 | 475.800 | 1.30× |

This gives a joint constraint `R ≤ 475.8 − 4.096 × h` for that
illustration. Even at the reference leaf cost about 317M more
instructions must disappear elsewhere. At reference R the leaf can
spend about 95 instructions. Recompute both terms when placement or
collection changes. Precision here shows arithmetic on rounded estimates.
The instruction example is independent of the elapsed-time target.
The same runs showed a 3.73× instruction ratio and about 5.57× cycles.
Throughput, stalls, scheduling and overlapping GC must be measured.

For example, the observed aggregate cycles per instruction were about
0.249 and 0.167. At unchanged Kagari throughput, a hypothetical 1.30×
cycle budget permits only `1.30 × 61 × 1364 / 340 ≈ 318` million
instructions. At reference throughput that budget permits 476 million.
These are two points on the same joint constraint. They show why a count
near HotSpot's is insufficient evidence of comparable elapsed time.

**Joint elapsed constraint.** For each case let `r` be the baseline
ratio of median process medians, `p` the median within-round ratio
and `f` the candidate fraction of baseline elapsed time with the Java
reference fixed. In a scenario applying one multiplier per case to
all its rounds, require all of the following at once.

```text
sum over b in group of log(r[b] × f[b]) ≤ group size × log(target)
p[b] × f[b] < 2 for every case
overall 14 at 1.30, micro 9 at 1.30, macro 5 at 1.80
```

Use fresh paired observations for actual scoring. With unrounded
Windows medians the geometric mean of `f` must be at most **0.7087**
overall for NA07, **0.6542** for NA09, **0.8381** for micro and
**0.7256** for macro. These are time fractions, independent of how
the work changes. For each failing case, solve `f < 2 / p` separately.
The boundary is strict. Values below are rounded.

| Input | Paired K/J | Time reduction at the 2× boundary | Implication for a single mechanism |
| --- | ---: | ---: | --- |
| Storage | 3.803 | 47.4% | B4 changes call placement but leaves the fills and child stores. Recompute C1 tracing and C2 reservation. |
| JSON | 2.786 | 28.2% | A1 can suppress Native transfers. B3 then sees a different set of published chains. |
| DeltaBlue | 2.689 | 25.6% | Re-evaluate projection, closures and the retained graph together. |
| CD | 2.535 | 21.1% | Even the illustrative A3 carrier deletion leaves most allocated bytes and the tree search. |
| Havlak | 6.124 | 67.3% | Include large old allocations and retained edges even under a copying nursery. |

For a candidate affecting only a set `S`, the allowed geometric mean
of its resulting ratios in a group of size `n` is
`(target^n / product(r outside S in group))^(1/size(S in group))`
when the intersection is nonempty. If only the five cases above move,
their mean must fall from 3.4034× to **1.2979×** for NA07 or **1.0373×**
for NA09. Taking all five to parity gives 1.1844× overall but still
**1.3372× micro**. With the other eight micro cases fixed, Storage alone
would need 0.7758× or better. This is a consequence of this particular
window. The per-case gate stays below 2×.

**A feasible distribution of the time budget.** For illustration,
suppose each of the five misses reaches a ratio of medians of 1.30×.
With all other times fixed the suite would reach 1.301× and macro
1.174×, but micro would still be 1.377×. The other eight micros
average 1.3867× geometrically. They need a combined time factor of
0.9375 or less in geometric mean. If only NBody, Queens, List,
Towers and Bounce share that remaining work, their geometric mean
time factor must be at most 0.9019. This follows by solving the same
micro inequality for those five factors. A complete candidate therefore
needs evidence for A2 and surviving calls as well as transfer and heap
changes under this distribution. Recheck each paired gate separately.
These values allocate a budget without predicting any stage's speedup.

#### Testing the proposed architecture as a whole

**Decision.** Keep the RS design as a candidate. The first question is
whether the proposed changes reach enough of the elapsed work, including
the cost of their replacements. Neither the need to replace W6 nor a
Cranelift ceiling follows from the score.

**Sensitivity, not a forecast.** On the Windows baseline substitute the
slower ends of the proposed ratio ranges for ten cases. Use 1.19 for
NBody, 1.20 each for Queens, List and Towers, 1.32 for Bounce, 1.52 for
Storage, 0.89 for JSON, 1.18 for DeltaBlue, 1.32 for CD and 1.45 for
Havlak. Keep Sieve, Mandelbrot, Permute and Richards at their measured
ratios. This tests the proposed targets without importing arm64 times
or assuming gains in the grouped controls.

| Conditional ratios | Overall | Micro | Macro |
| --- | ---: | ---: | ---: |
| Only the five misses reach those ratios | 1.283× | 1.401× | 1.095× |
| All ten reach those ratios | 1.182× | 1.234× | 1.095× |
| All ten reach them, then every case takes 10% longer | 1.301× | 1.358× | 1.204× |

The second row has only 5.3% uniform time headroom in micro at NA07.
Paired gates still need measured rounds. Havlak is the strongest test
of the assumptions. Its ratio of medians would have to fall from 6.394
to 1.45, removing 77.3% of its time. Even a fourfold speedup of the
entire invocation would leave 1.599×. For the less ambitious paired gate,
if a fraction `p` of elapsed work gets four times faster and the rest
stays fixed, `6.124 × (1 − p + p/4) < 2` needs more than 89.8% coverage.
This is a break-even calculation. Exclusive critical-path work must
support any claimed coverage.

**Next architecture decision within the existing sequence.**

1. Close the whole-run accounting first. Compare all 14 matched inputs
   on one platform. Resolve the largest uncertainties in Havlak traversal
   and object lifetimes, Storage recursive roots and fill, JSON transfers,
   and the surviving micro loops. Reconcile with independent totals.
2. Compare complete candidates under identical memory and execution limits.
   Give both the same post-inline optimization, call placement and precise
   recovery contract. Compare retaining W6 against adding a moving young
   generation. Separate allocation speed from relocation and retain the
   cost of spills, quotas, old work, pause tails and retained memory.
3. Prototype the smallest complete candidate whose bounds can meet the
   joint budget. Use the same backend for every case. Check predictions
   against held-out full runs and the embedding controls. If a miss exceeds
   the model's uncertainty, revise the responsible assumption before wider
   migration. Keep existing paths until their consumers and guarantees
   have been replaced.

**When to commit to a redesign.** For each candidate freeze the combined
lowering, GC policy and memory allowance first. Derive the complete
vector and its uncertainty before timing. Check it against the executed
bodies and whole-window counts on each engine. Reconcile total instructions
and cycles on the same platform. For elapsed estimates use exclusive
work along the critical path, with one model for both engines on that
machine. Calibrate on whole invocations and check held-out runs. Keep
concurrent work out of the serial sum. A residual large enough to change
the decision leaves the result open. Report pause tails and memory as
separate constraints. Preserve the [scorecard](native-execution-architecture-design.md#scorecard)
and the [embedding controls](#execution-outside-awfy).

#### Phase 1 · What each complete design must remove

**Scope.** Use the Windows wrapping baseline and all 14 cases above.
Candidate A combines the post-inline pass, precise recovery, private ABI,
transfer changes and inlined reservation on non-moving W6 pages.
Candidate B keeps that compiler and substitutes compact bump allocation
and a moving young generation. Both owe the same semantics, memory
limit, old-generation service and embedding controls. The letters here
name complete candidates, distinct from the RS stage labels. This is a
feasibility calculation. Neither candidate has executed.

**Second observation of the same workload.** Use the [Windows sampler](../benchmarks/tools/windows.py#L269)
on the same shared machine with default parallelism, one process at a
time and no affinity. Sample the busiest thread at readiness every
1.5–2.5 ms. Run `kagari-bench --overflow-checks=off awfy profile-jit CASE`
with the release worker, then repeat with
`cargo build --locked --profile profiling -p kagari-bench --bin kagari-bench --features kagari-codegen-cranelift/jit-dump`
at `03a9113f5` (406 s, partially warm cache, SHA-256 prefix
`07493283a082`). Benchmark and execution sources were unchanged between
these builds. Set `KAGARI_JIT_DUMP` per case for the latter. This enables
the backend [address map](../crates/kagari-codegen-cranelift/src/dump.rs#L74)
without Runtime counters or the GC census. Both [windows](../benchmarks/src/profile.rs#L31)
check three warmups then every call for at least ten seconds.
For the cached Java classes use `-Xss16m -XX:+UnlockDiagnosticVMOptions -XX:+LogCompilation -XX:LogFile=FILE -Xlog:gc:file=GCFILE`.
Use the same benchmark instance for 30 checked warmups and at least
four seconds of checked calls. Match sampled PCs to logged nmethod
address ranges. This indicates compiler coverage, subject to code reuse.
Unmatched samples include VM and system code. A suspended mutator
cannot report collector thread work.

Take [cycle readings](https://learn.microsoft.com/en-us/windows/win32/api/realtimeapiset/nf-realtimeapiset-querythreadcycletime)
for that thread and the [process](https://learn.microsoft.com/en-us/windows/win32/api/realtimeapiset/nf-realtimeapiset-queryprocesscycletime)
from just before sampling to the last successful sample in each mapped run. Divide each delta by completed
calls times the observed fraction of the timed window. These approximate
counts include instrumentation effects. Never convert them to elapsed
time or add process cycles to thread cycles.

**Disjoint accounting.** For compiled Kagari PCs decode at the sampled
address with Capstone 5.0.7 x64. S covers call, return, push, pop,
enter, leave and explicit RSP/RBP based memory operands except LEA.
J covers the remaining generated body, including inlined allocation,
checks, loops and barriers. S includes required work and misses some
frame traffic. A sampled PC can follow a stall. These shares are neither
spill counts nor retired instructions. For other PCs require a
[range-checked physical symbol](../benchmarks/tools/windows.py#L153).

| Bucket | Physical owner in the current worker |
| --- | --- |
| P | Runtime code lookup and dispatch, tier Body vector lookup, direct publication and finish, native call and effect dispatch, call handoff, scratch, commit and return, bank refresh and native ref/string admission |
| D | JIT helpers for reserve, new buffer and repeat ref, page next-slot and advance, heap allocate, reserve, commit storage and finish string, including in-function fill |
| G | Heap collection module, page sweep and heap reclaim |
| U | All other samples including system libraries, unresolved addresses and remaining Native operations |

Count one physical owner per sample. Never add inline frames, GC timers,
or percentages from the source model to this partition. Use release
anonymous-code share for S+J and the mapped build's relative shares
within each side of that split. Use its raw partition separately as a
sensitivity. The release address class is a proxy.

**Model inputs and cross-check.** The six left columns are shares of
Kagari samples in percent after the above adjustment. The next two
give approximate million cycles per invocation for thread / process.
The last column gives percent of HotSpot thread samples in C2 ranges.

| Case | S | J | P | D | G | U | K cycles | H cycles | H C2 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Sieve | 0.15 | 87.35 | 3.62 | 0.18 | 0.00 | 8.69 | 85.5 / 85.5 | 67.4 / 68.4 | 99.0 |
| Mandelbrot | 0.00 | 99.98 | 0.00 | 0.00 | 0.00 | 0.02 | 100.1 / 100.1 | 122.5 / 123.2 | 99.7 |
| NBody | 1.31 | 98.67 | 0.00 | 0.00 | 0.00 | 0.02 | 47.7 / 47.7 | 31.1 / 31.2 | 99.7 |
| Queens | 14.99 | 66.82 | 14.04 | 1.09 | 0.14 | 2.92 | 64.0 / 64.0 | 39.1 / 39.4 | 99.5 |
| Permute | 22.78 | 75.51 | 1.20 | 0.07 | 0.00 | 0.44 | 59.7 / 59.7 | 40.5 / 40.8 | 99.7 |
| List | 11.38 | 87.49 | 0.32 | 0.42 | 0.07 | 0.32 | 82.6 / 82.6 | 49.4 / 49.9 | 99.4 |
| Towers | 21.30 | 78.35 | 0.07 | 0.15 | 0.04 | 0.09 | 68.2 / 68.2 | 46.3 / 46.7 | 99.4 |
| Bounce | 0.91 | 91.66 | 1.77 | 1.93 | 0.28 | 3.46 | 55.2 / 55.2 | 30.9 / 31.3 | 99.5 |
| Storage | 9.40 | 16.82 | 5.98 | 37.15 | 14.98 | 15.67 | 415.4 / 415.4 | 107.0 / 110.4 | 97.6 |
| JSON | 3.42 | 19.41 | 54.12 | 3.91 | 2.27 | 16.87 | 440.8 / 440.8 | 145.2 / 149.3 | 85.9 |
| Richards | 10.63 | 88.90 | 0.31 | 0.07 | 0.00 | 0.09 | 126.6 / 126.6 | 167.0 / 169.9 | 63.1 |
| DeltaBlue | 6.77 | 55.22 | 3.35 | 8.07 | 19.28 | 7.30 | 88.7 / 88.7 | 31.4 / 33.3 | 86.2 |
| CD | 8.18 | 59.95 | 11.70 | 7.80 | 3.87 | 8.49 | 181.6 / 181.6 | 74.6 / 76.9 | 97.5 |
| Havlak | 6.43 | 28.93 | 13.89 | 11.88 | 31.84 | 7.03 | 549.6 / 549.6 | 86.3 / 103.0 | 93.6 |

There were 59,353 release, 55,733 mapped Kagari and 22,132 HotSpot
samples with no reported sampling errors. All 28 Kagari routes were
full-native. In each mapped Kagari run the anonymous count agreed with
the mapped code count. The largest absolute difference from the release
share was 1.85 percentage points. Cycle readings covered 99.3–99.4% of
K and 98.3–98.9% of H windows. Average sampled call times relative to the
primary medians ranged from 0.889–1.053 for release, 0.994–1.107 for
mapped K and 0.931–1.126 for H. Keep the original timing denominator.

For a whole-case check let `x` be the sampled K/H thread cycle ratio
and `r` the primary elapsed ratio of medians. Predict each held-out
`r[i]` as `x[i] × median(r[j]/x[j] for j != i)`. The median absolute
relative error is 3.0%, worst 10.3% (Queens), Havlak −2.5%. With process
cycles the errors are 3.4%, 17.0% and −17.0% respectively. Both raw
cycle ratios pick out the same five cases above 2×. Only elapsed paired
rounds determine acceptance. This tests scale on the current architecture.
It does not validate a decomposition or candidate speedup.

**Joint projection.** For each case take the six shares as fractions.
Lowercase coefficients are remaining cost per bucket, including the
new work replacing it. For example, a reservation moved into a compiled
body is charged once against D, a new spill against S. Use `e` only
for additional work outside those prices, expressed relative to D+G.
In a real candidate charge all relocation, barrier, old and root work
where it occurs. This normalization makes no claim about what causes it.

```text
w = s S + j J + p P + d D + g G + u U
m = max(w, min(1, 1/r)) + e (D + G)
ratio of medians' = m r              paired median' = m paired_median
```

Apply the same `m` to all four K rounds of that case and recompute
every gate. The floor withholds new wins beyond parity or a pre-existing
lead. It is a planning convention, not a physical limit. With all
coefficients one and no extra work the model recovers the primary run
by construction. Zeroing just G leaves 1.729× overall and 4.174× paired
Havlak. Zeroing D and G together leaves 1.606× overall, 1.422× micro,
1.998× macro and three misses (JSON 2.614×, CD 2.239×, Havlak 3.447×).
Zeroing **all** non-generated work still leaves Havlak 2.166×. Zeroing
only generated work leaves it 3.959×. These are tests of coverage with
the complement fixed. An architecture changing both sides must reprice
both.

**How hard must the complete change work?** Sweep the same coefficients
over all 14 cases without fitting to any case. Stress levels I–III
halve S, P and D successively, taking the remaining generated body
through 20%, 35% and 50% reductions. Hold U fixed. Give B twice the
reduction factor on G and charge an illustrative 5% of D+G extra.
This deliberately tests an advantage for B. No measurements establish
those factors. Vary G independently below. The last column ranges over
both sample partitions and either all rounds or each common one-round
omission with the original floor held fixed.

| Design | s = p = d | j | g | e | Overall | Micro | Macro | Paired Havlak | Cases ≥2× | Havlak sensitivity |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| A I | 0.5 | 0.8 | 1 | 0 | 1.434 | 1.208 | 1.953 | 4.784 | 3 | 4.634–4.938 |
| B I | 0.5 | 0.8 | 0.5 | 0.05 | 1.393 | 1.198 | 1.827 | 3.943 | 2 | 3.809–4.066 |
| A II | 0.25 | 0.65 | 0.5 | 0 | 1.189 | 1.055 | 1.474 | 3.050 | 1 | 2.947–3.146 |
| B II | 0.25 | 0.65 | 0.25 | 0.05 | 1.170 | 1.053 | 1.417 | 2.697 | 1 | 2.599–2.781 |
| A III | 0.125 | 0.5 | 0.25 | 0 | 1.056 | 1.006 | 1.153 | 2.050 | 1 | 1.977–2.115 |
| B III | 0.125 | 0.5 | 0.125 | 0.05 | 1.053 | 1.009 | 1.137 | 1.941 | 0 | 1.868–2.001 |

At level II the paired ratios for A / B are Storage 1.796 / 1.753,
JSON 1.281 / 1.274, DeltaBlue 1.543 / 1.450 and CD 1.428 / 1.418.
Only Havlak misses. Replacing the primary rounds with the earlier
loaded control gives 3.097 / 2.738 for Havlak at II and 2.082 / 1.971
at III. These sensitivities exclude prediction error. Even the nominal
B III pass changes under round omission. None is an acceptance result.

**Solve the limiting inequality.** On Havlak the paired gate requires
`m < 2 / paired_median ≈ 0.326565`, equivalent to less than 57.36 ms on the
175.64 ms K median if all rounds scale uniformly. This differs from
twice the Java median. At II, before G and extra costs, the common
part alone takes 33.88% (59.51 ms). No collector can close that gap
with those other terms fixed. At III, S+J alone must reach 26.81 ms
versus **27.47 ms for the entire HotSpot invocation**. Add 5.66 ms
for P+D and 12.35 ms for U. The remaining constraint is

```text
0.31838 g + 0.43721 e < 0.07137       (rounded, Havlak III)
```

A needs G below 22.42% of its present cost. B at the illustrated
surcharge needs below 15.55%. Across both partitions and every omitted
round those limits tighten to about 19.30% and 12.43%. The nominal
B III margin is only 1.71 ms. At equal common costs B must save more
than its surcharge. On this case that requires an additional 6.87
percentage points of G at `e = 0.05`. Give A the same 12.5% G residual
as B III and A reaches 1.807× paired. Give B the same 25% residual
as A III and B lands at 2.184×. The sensitivity is to the work removed.
The collector label establishes no advantage.

**Separate capacity from relocation.** Replay [Storage](#storage-from-source-to-collection)
again with a common trigger on the first request exceeding a young byte
budget. For A charge the first fitting W6 class, for B the aligned size.
Keep the same auxiliary objects, start state and order over 41 calls.
Advance to each cutoff using cumulative request offsets. Count the
reachable array prefix just before satisfying the triggering allocation.
No tree crosses a second cutoff. The table sums calls 31–41.

| Layout and budget | Cutoffs | Live arrays at cutoffs | Slots in those arrays | Charged live array bytes |
| --- | ---: | ---: | ---: | ---: |
| A classes, 2 MiB | 1,817 | 4,957,412 | 25,326,221 | 314,774,272 |
| A classes, 32 MiB | 114 | 354,987 | 1,815,216 | 22,560,544 |
| A classes, 40 MiB | 91 | 265,857 | 1,358,577 | 16,884,464 |
| B compact, 32 MiB | 87 | 234,987 | 1,200,430 | 11,483,336 |

The 2 MiB cutoff count agrees with observed W6 minors. Its one-pass
prefix covers only 25.33M of 50.69M minor edge visits. W6 also recorded
3.17M non-minor visits. The cutoff model predicts neither total tracing
nor wall time. A promotes in place and pays subsequent old work. B
must copy or promote, update pointers and handle overflow. A larger
budget alone removes 1,703 of the 1,730 cutoffs between the first and
last rows. B's two proposed 4 MiB survivor spaces motivate the 40 MiB
sensitivity for A. None of these byte budgets equalizes committed RSS,
fragmentation, old space or reserve. Hold the full memory cap fixed in
an implementation comparison.

The independent [census](../crates/kagari-runtime/src/heap/metrics.rs#L92)
gives the following sums over the original eleven-call window. At each
collection commit count occupied young objects and marked young objects
before sweep. Count edges at every stop, including incremental old work.
These are object fractions under W6. They cannot price B's copy bytes.

| Case | Marked young / occupied young | Minor edge visits | Other edge visits |
| --- | ---: | ---: | ---: |
| Storage | 9,921,857 / 60,079,403 (16.5%) | 50,685,582 | 3,172,154 |
| JSON | 2,111,522 / 17,690,373 (11.9%) | 3,360,543 | 357,436 |
| DeltaBlue | 2,269,335 / 8,610,381 (26.4%) | 9,348,752 | 3,604,374 |
| CD | 1,297,727 / 27,608,645 (4.7%) | 4,889,746 | 411,060 |
| Havlak | 22,358,968 / 67,406,549 (33.2%) | 55,289,355 | 32,439,871 |

All 14 edge sums match the per-invocation counters. In
Havlak, 37.0% of visits occur outside minors. Even zero-cost young
tracing leaves old work if the promotion stream stays unchanged. Replay
the new stream before crediting reductions there.

**A falsifiable condition on Havlak.** Of 1,286 mapped G samples,
884 were in `Trace::edges`. If each edge visit costs the same across
phases and the non-minor stream stays unchanged, those visits alone
retain `(884/1286) × (32,439,871/87,729,226) = 25.42%` of G. Even with
all other G work free, III would give 2.059× for A and 2.192× for B.
Under this assumption the old edge term alone must fall by more than
11.8% for A or 38.8% for B, with additional savings needed to pay for
any remaining G work. A visit through a different layout or phase can
cost a different amount. A new promotion schedule changes the stream.
This is a testable dependency, not an unconditional lower bound.

**Decision after phase 1.** Keep A with an enlarged budget as the
nonmoving control for the proposed native contract below. The evidence
does not select a moving nursery or rule out W6. Require a joint
prediction for the same final bodies and heap policy across all 14
before committing to either migration. Use Havlak to falsify it early.

* Reconstruct the ordered allocation, last-use, promotion and mutation
  stream including the retained graph and direct-old arrays. Replay A
  and B under a common committed-memory cap. Reconcile W6 minor and
  non-minor counts before trusting predictions for new policies.
* From the same lowering, count physical calls, spills, checks, live
  references, map updates and barriers. Replace the stress coefficients
  with complete-path costs including fallbacks. Hold unrelated paths
  and the arithmetic policy fixed. Carry uncertainty on U, IPC and
  layout through the inequalities. For example, an extra 1% of the
  original Havlak time already consumes the B III margin.
* Proceed with moving collection only if its incremental saving exceeds copying,
  relocation and old debt with margin and the whole scorecard holds.
  If neither candidate fits, revisit surviving body and graph work
  before broad migration. Validate with fresh held-out full runs and
  the existing pause, RSS, startup, reload and Host controls.

The accounting closes at sampled physical owners. Retired instructions,
stall attribution, matched HotSpot root and spill counts, post-change
lifetimes and exclusive costs of the new paths remain unmeasured.
There is no empirical upper speed bound for either implementation.

#### A native execution contract derived from observable behavior

**Design C, proposed, not shipped.** A synchronous invocation may use
any physical representation between observable operations. At a boundary
the next consumer must be able to perform its exact operation using the
selected program, live values and committed effects. That is the reason
to save a value. A source call alone is insufficient reason. A stack
map describes locations. It cannot replace a live value or a borrow.

For example, consider `parent[i] = build(next_length())`. Suppose the
length calculation advances a random seed and an allocation inside
`build` runs out of space. The seed has already advanced. The collector
needs the parent and other live references. The allocator needs the
evaluated length and layout. The continuation needs the original checked
destination or the data to rederive it. A debugger may need both logical
functions. No consumer requires a second evaluation of `next_length`.
A byte offset into a movable payload is usable only with its live base
and a still-valid access proof. Preserve the original order of checks.

**Ownership.** Keep the [verified program](spec/execution.md#common-executable-contract)
as the portable input. Do not encode a register, a compiler decision or
a machine map in Compact. Use one installed revision per synchronous
turn, one native stack segment per uninterrupted entry from Runtime,
and one authoritative location per live value at a stop. A segment
means a bounded stretch of the existing machine stack.

| Owner | Produces once | Consumed while executing |
| --- | --- | --- |
| Linker and actor | Sealed declarations, layouts, authority, stable slots and an adopted revision | Select the current implementation on ordinary calls. An exact direct edge is legal for the lifetime of its proofs. Keep admitted bodies, closures and Futures with their own providers and type environments. |
| Shared optimizer | Final typed SSA with ordered effects, explicit failure edges, virtual objects, inline scopes and dependencies | Pick direct, guarded or general calls. Eliminate a temporary only if identity, resource failures, cleanup and observation permit. A virtual object observable on exit needs a reconstruction recipe with alias identity or must stay materialized. |
| Machine backend | Actual private ABI, final code ranges, frame sizes, return PCs, root locations, continuation and origin records | Pass ordinary arguments and results in target registers with excess arguments on the stack. Use a context pointer for actor services. No mandatory parallel VM argument window, local clears or dynamically pushed logical PC per private edge. |
| Runtime and heap | Per-entry anchor, code leases, storage bounds, scoped Host roots, heap and barrier state | Admit execution, perform slow operations, walk suspended segments, transfer results once and release owned resources. Only interpreter and explicit observation boundaries need their own frame format. |

A native image and its maps have the same lifetime. Publish both
atomically after checking every final callsite, frame offset, map and
origin against that image. Index by exact image and stop/return PC.
A general entry can bridge retained code through Runtime. Never select
a map by the latest function ordinal. Retire code only after the last
active or parked owner and reader releases it. Charge executable and
metadata bytes separately. Rebuild affected consumers under the
[patch rules](spec/jit.md#optimization-dependencies-across-patches),
including absorbed callees, provider effects and stack bounds. Avoid
per-call version checks where the [turn snapshot](spec/module-activation.md#selected-code-and-adoption)
proves stability. Synchronous Host reentry sees that same adoption.
A resumed old body keeps its own code but selects the newly adopted
ordinary callees. Check saved target identity before using a specialized
closure path. A guard miss uses the already evaluated arguments.

**Derive the optimized body before assigning storage.** Propagate
collecting, reentry, mutation and failure effects through recursive
groups to a fixed point. Unknown calls take the conservative path.
Use profile frequencies to select profitable inlining, target guards
and loop paths, never as a proof of safety. After expansion rerun
alias-aware load elimination, range proofs, escape analysis, scalar
replacement and dead-store elimination across the joined body. Stop
expansion on measured code growth, compile work or register pressure
and retain a cheap real call. Recompute effects, live values, fault
origins, physical storage and maps from the final graph. Invalidate
facts across aliasing writes, reentry and relocation as appropriate.
Preserve checked arithmetic where selected, floating-point order,
actual commit points and all enabled call and taken-backedge polls.
A clear cancellation poll cannot collect. The scored default has no
cancellation load. These are independent decisions from call removal.

**Three consumers of an exit.** Store immutable descriptions with code.
Save dynamic data only when a consumer can need it.

| Event | Values and action | Resume rule |
| --- | --- | --- |
| Pure call, sealed noncollecting leaf, fast allocation hit | Native dataflow, depth admission, required checks, initialized result and committed barrier. No root walk. | Continue in native code. Preserve any legitimate trap origin. |
| Allocation miss or collecting descendant | Map live references in every suspended native caller. Keep evaluated operands, output location, owned cleanup and success/failure PC for the stopped operation. | Runtime collects only at an allowed boundary. Complete once, reload relocated references, rederive interior addresses and join the native successor. |
| Host, interpreter or other reentrant call | Seal the suspended segment with an exit PC and frame pointer. Root arguments, intermediate values and results in their owning scopes. Revalidate dynamic authority, leases and borrows. | A nested entry links another anchor. Unlink in reverse order on success, trap, panic or cancellation. Preserve outer roots even during a second allocation in the callback. |
| Fault or observation | Read inline scopes, body and exact Compact word PC. Materialize only promised values, at the observation point, before unwinding destroys their locations. | Unwind on terminal failure. Never restart an admitted operation. Select interpreter entry before execution for unsupported stepping or suspension. |

In the example, the success edge publishes the new child once. On
failure the seed stays advanced, the parent store has not happened
and the fault belongs to the allocator's original word. A post-store
failure cannot undo the child. A nested Rust callback may allocate
while the outer parent is live. Crossing Rust requires an anchor even
if no debugger is attached. No unrestricted Rust reference or borrowed
payload crosses a moving point.

**Physical realization.** Use a walkable frame convention on supported
targets. Register the entry limit and outer owner once. At a stop walk
only compiled frames between the recorded exit and entry, following
validated frame links and actual return PCs. Visit each suspended
segment across native/VM/Host nesting, plus independent VM, handle,
static, task and parked roots. Never infer a frame by scanning Rust
stack bytes. Bound native headroom before entry and recursive descent.
Bound actual Scratch, leases, bridge arguments, inspection and cleanup
capacity separately under [execution control](spec/security.md#execution-control).
Reserve required failure-state capacity before effects. Preserve
distinct exhaustion, allocation, cancellation and trap outcomes.

OpenJDK 17.0.7 C2 [builds physical maps](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/buildOopMap.cpp#L100-L124)
and separately [emits logical scopes](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/output.cpp#L963-L1090).
Kagari can limit recovery to specified continuations and observation
points. No arbitrary mid-instruction deoptimization is assumed. Use
[Wasmtime's segmented walk](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/crates/wasmtime/src/runtime/vm/traphandlers/backtrace.rs#L124-L138)
as a precedent for entry/exit anchors. Kagari owns its own nested
borrow, version and failure lifetimes.

The ABI permits register roots only with an exact saved context and
writeback. The first Cranelift 0.139.1 lowering uses explicit writable
[stack locations](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/cranelift/codegen/src/ir/user_stack_maps.rs#L14-L45).
For a local allocation miss, spill only on the taken cold edge. For a
surviving call that can collect in a descendant, the parent **must
already be recoverable before the call**. Reuse a valid slot or spill
before the call, then reload any potentially moved value before use.
Never count this cost as cold just because collection is rare. For
Storage, one new 8 B save and reload at each of 260,000 surviving
builder boundaries would mean 4.16 MB of access operands per invocation,
before other live roots. It is an example, not measured bus traffic.
All paths must expose every live copy needed after the stop. Rebuild
aliases from the canonical relocated value. Decline unsupported code
before entry if map, walker or machine-stack guarantees cannot be met.

**Heap behind this interface.** Keep the choice of object motion out of
the call ABI. For a concrete C target use one actor-local bump cursor,
32 MiB of Eden and 64 KiB grants as replay parameters, 8 B references,
direct old allocation above 8 KiB and for address-sensitive or
non-relocatable payloads. Promote live young objects once into stable
old storage. This follows the [one-survival contract](spec/runtime.md#collection-pressure-and-failure)
and differs from the earlier two-survivor-space experiment. It can
increase old work. Use the existing incremental old collection rules.
Keep A with matched memory as a control. These sizes set no new
validity limit and do not promise actual RSS or a speedup.

A grant ends at the earliest of usable space, pacing or resource
credit. Check size and alignment without wraparound. Pay actual charges
including tails and peak growth. Recheck credit after Runtime changes
it. Initialize before exposure. Track old-to-young edges and ongoing
marking on committed writes. On metadata failure use the specified
full-trace fallback. A collection cannot occur merely because a call
or loop is present. In contrast to [G1 evacuation](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/g1/g1ParScanThreadState.cpp#L386-L433),
one stopped actor owns relocation. Before irreversible forwarding
identify live destinations and secure promotion, bookkeeping and fixup
space, including any class rounding. Price the extra walk. Update all
roots, remembered edges, handles and collector worklists before reuse.
Do not copy identity or finalization ownership twice. Use the required
fresh full trace before reporting a recoverable hard-limit failure.
For unsupported limits or payload inventories select a nonmoving heap
before activation. No speculative arena size may reject a valid program.
The moving variant remains gated on the root and peak-space audit below.

#### What would remain relative to HotSpot

**Work eliminated and work exchanged.** C is the complete native
contract above, distinct from the RS-C heap stages. It changes the unit
of execution and recovery before choosing an allocator. Keep the
[whole-invocation recurrence](#whole-invocation-awfy-work-model).
Rebuild all dependent work in order, including work outside generated
code. Never stack the following changes on the A/B elapsed estimates.

| Event in one final execution | Candidate C work | Reason a gap can remain |
| --- | --- | --- |
| Normal private return | Zero Runtime frame publications and completions for this edge. Pay actual calls, arguments, spills, return and machine headroom. | Cranelift placement, code size, retained checks and register pressure. HotSpot can also spend registers or spill. |
| Collecting call inside an expansion | One physical root location per distinct live reference needing preservation, plus required outputs and aliases. No tracing of dead logical locals. | A slot-only implementation can save more often than C2 with saved register locations. Walk only on an actual stop, price saves on every exposed edge. |
| Dynamic dispatch or callback | Guards, residual target selection, exact reentry and borrow state, results and cleanup. No generic transfer for an operation proved local. | An unknown callback remains real. Count only executed crossings. AWFY does not establish the price of Rust host services. |
| Allocation and mutation | Eliminated requests cost no physical reserve. For the rest count actual top checks, fill, grants, barriers, misses, promotion and old debt. | 8 B references, bounded actor memory, layout, remembered edges and stop frequency differ from compressed Java and adaptive G1. |
| Observation, publication and reload | Metadata and code retention outside warm execution. Charge actual map reads, guard failures, spills, exits and repairs when taken. | The score does not include a live update or enabled cancellation. No arbitrary surcharge for either. Verify them independently. |

**A concrete C2 comparison.** In the mapped Havlak run, match the
`nmethod` ranges to the compilation tasks for `stepD` and
`stepEProcessNonBackPreds` (IDs 423 and 420 in this run, 86 and 161
samples). Both have a hot inline success for
[findSet](../benchmarks/upstream/awfy/java/havlak/UnionFindNode.java#L36)
and a Lambda allocation elimination record with that method at bytecode
index 47 in its scope chain. This establishes two compiled paths, not a
dynamic allocation count. The Kagari [find_set](../benchmarks/suites/awfy/macro/havlak.kgr#L217)
body (wire 29, private definition 18 here) had 55 samples. Its emitted
loop still sign-extends the parent index, compares it with capacity and
loads an indexed reference. Java follows a parent reference directly.
Kagari's [empty vector](../benchmarks/suites/awfy/som/vector.kgr#L12)
also requests a Buffer where [Java](../benchmarks/upstream/awfy/java/som/Vector.java#L48)
leaves storage null. These source differences survive arithmetic
matching. Keep both official ports unchanged. Use separate matched
representation controls to attribute any difference. Even matching
C2's inline decision does not equate the two loops. The earlier
[traversal audit](jit-inlining-escape-and-call-abi-design.md#traversals-on-the-w6-collector)
found just three of eleven incomplete expansions first blocked by a
frame requirement. The new contract does not resolve an unknown target
or make further expansion profitable.

**Forward calculation for a concrete lowering.** Withdraw the earlier
1.143× scenario as an estimate. Its body cap and residual fraction were
inputs. Neither follows from C. Start with the wrapping Compact programs,
expand and lower them, execute the resulting memory policy, then price the
result. H enters only after computing a time. Keep the earlier A/B
break-even tests separate.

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

1. Visit direct sites depth first in Compact order. Clone at most 240
   operations per compilation root, at most 64 per callee and five nested
   expansions. Allow up to three occurrences of the root on a path and
   one of another target before declining recursion. Retain residual
   functions out of line. Compute may-collect transitively. Solve
   `liveIn = use ∪ (liveOut − def)` backwards on the expanded graph.
   Publish only nonempty lists of reference addresses, live-out minus
   result around residual collecting calls and live-in on allocation
   misses. Unlink on return. Ordinary private returns create zero VM
   frames. Distinct locals can still hold the same pointer.
2. Count aligned requests in order. Charge an 8 B header plus the payload
   rounded up to 8 B. Use 8 B fields and references, 1 B byte and boolean
   elements, 4 B i32 elements. A request above 8 KiB goes directly to old
   space. Otherwise test the bump limit, extending the usable tail with
   a grant up to 64 KiB on a miss. Collect when Eden cannot fit the next
   request or a direct old request sees old debt at the threshold.
   Initialize the object. Count reference store tests and record each old
   parent once until the next minor if it acquires a young edge.
3. At each stop trace young references from roots and dirty parents to
   closure. Let P count discovered objects and F count reference fields
   examined in those parents and objects. Reserve old slots, copy each
   survivor once and forward. Scan F fields again and revisit roots to
   repair pointers. Charge rounded old bytes for promoted and direct
   requests, in 16 B steps through 64 B, then 128, 256, 512 and exact
   aligned sizes above that. At or above the old allocation threshold
   after a minor, trace old edges and inspect objects to release wholly
   dead chunks, then reset debt. Count these two visits together as O.
   Eden capacity and the old trigger both start at 32 MiB. Carry heap
   state across all 41 invocations.
4. Independently count dynamic visits in the optimized x64 assembly
   before each basic block. Multiply visits by original instruction
   counts, treating repeated string instructions as one. I covers
   generated functions, entry and named allocation helpers outside the
   named collectors. G covers the minor and major functions. Exclude
   counter code, external library bodies and other outlined helpers.
   This is partial instruction coverage. The estimate below uses I only
   for the time outside collection. Adding G again would double count.

**Execution work per invocation.** Millions, averaged over calls 31–41.
Direct counts the sites left after expansion, closure counts dispatches,
slots counts addresses supplied to root lists. Bounds and barriers count
lowered tests before machine optimization. None of these is an exact
machine spill, branch or call count. For example List has 3.095M residual
direct calls and 2.582M observed call instructions in the covered code.
Small positive numbers can round to zero throughout.

| Case | Direct | Closure | Slots | Bounds | Barriers | Objects | I | G |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Sieve | 0 | 0 | 0 | 48.204 | 0 | 0.003 | 713.84 | 0.00 |
| Mandelbrot | 0.000001 | 0 | 0 | 0 | 0 | 0 | 127.38 | 0.00 |
| NBody | 0.250 | 0 | 0 | 5.000 | 0 | 0.000007 | 182.75 | 0.00 |
| Queens | 0.350 | 0 | 0.000048 | 22.190 | 0.040 | 0.040 | 338.46 | 0.00 |
| Permute | 5.222 | 0 | 0.000001 | 40.312 | 0.001 | 0.001 | 398.30 | 0.00 |
| List | 3.095 | 0 | 0.014 | 0 | 0 | 0.047 | 282.76 | 0.00 |
| Towers | 4.914 | 0 | 0.000014 | 19.675 | 19.676 | 0.009 | 369.06 | 0.00 |
| Bounce | 7.646 | 0 | 7.560 | 7.500 | 0 | 0.153 | 322.17 | 0.00 |
| Storage | 0.260 | 0 | 2.354 | 5.460 | 5.460 | 5.462 | 425.54 | 11.44 |
| JSON | 1.394 | 0 | 2.420 | 0.460 | 3.083 | 4.019 | 333.40 | 3.34 |
| Richards | 0.000100 | 6.579 | 13.158 | 5.185 | 14.182 | 0.004 | 534.63 | 0.00 |
| DeltaBlue | 0.505 | 1.992 | 5.259 | 2.473 | 0.996 | 0.781 | 171.27 | 60.52 |
| CD | 4.143 | 0.281 | 9.518 | 0.527 | 1.802 | 3.337 | 401.48 | 1.90 |
| Havlak | 3.749 | 1.507 | 9.391 | 13.981 | 5.515 | 6.516 | 533.45 | 602.42 |

Cross-check the first invocation by opcode against the independent VM
counts, including static initializers. Exclude synthetic capture loads
and the expanded DeltaBlue range helpers that the VM fuses. All remaining
differences are one fewer `LoadStaticRef` each for JSON and DeltaBlue and
two fewer for CD with eager setup. Keep these differences explicit.
The corresponding per-op counts in T were stable across all 11 measured
calls. Matching results and counts do not prove full semantic equivalence.

**Heap work compared with H.** Each pair reads T / H. Allocation, copy
and old allocation are decimal MB per call. Grants versus TLAB fills and
minor versus G1 young collections are totals over 11 calls. Major counts
T full old passes. H had no G1 old collections in this diagnostic window.
F and O are millions per call. T old allocation includes class rounding
and direct requests. Copy compares T source bytes with H evacuation
destination usage, including survivors. It does not equate promotion ages.

| Case | Alloc MB | Grants / fills | Young | Major T | Copy MB | Old MB T | F | O |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Sieve | 15.02 / 15.08 | 2541 / 39 | 5 / 0 | 0 | 0.000 / 0.000 | 0.00 | 0 | 0 |
| Mandelbrot | 0.00 / 0.00 | 0 / 0 | 0 / 0 | 0 | 0.000 / 0.000 | 0.00 | 0 | 0 |
| NBody | 0.00 / 0.00 | 0 / 0 | 0 / 0 | 0 | 0.000 / 0.000 | 0.00 | 0 | 0 |
| Queens | 1.04 / 1.36 | 175 / 14 | 1 / 1 | 0 | 0.000 / 0.084 | 0.00 | 0.000000 | 0 |
| Permute | 0.03 / 0.06 | 6 / 0 | 0 / 0 | 0 | 0.000 / 0.000 | 0.00 | 0 | 0 |
| List | 1.12 / 1.12 | 189 / 14 | 1 / 0 | 0 | 0.000 / 0.000 | 0.00 | 0.000001 | 0 |
| Towers | 0.22 / 0.23 | 37 / 2 | 0 / 0 | 0 | 0.000 / 0.000 | 0.00 | 0 | 0 |
| Bounce | 7.24 / 5.50 | 1217 / 21 | 2 / 0 | 0 | 0.000 / 0.000 | 0.00 | 0 | 0 |
| Storage | 266.74 / 213.67 | 44860 / 842 | 87 / 3 | 1 | 2.109 / 0.265 | 2.74 | 0.221 | 0.050 |
| JSON | 74.08 / 151.32 | 12458 / 596 | 24 / 2 | 0 | 0.582 / 0.221 | 0.70 | 0.034 | 0 |
| Richards | 0.13 / 0.12 | 22 / 2 | 0 / 0 | 0 | 0.000 / 0.000 | 0.00 | 0 | 0 |
| DeltaBlue | 23.08 / 11.95 | 3111 / 42 | 6 / 0 | 3 | 6.417 / 0.000 | 11.86 | 0.971 | 0.275 |
| CD | 95.78 / 78.50 | 16108 / 309 | 32 / 2 | 0 | 0.391 / 0.195 | 0.47 | 0.031 | 0 |
| Havlak | 226.03 / 160.93 | 32909 / 603 | 65 / 2 | 32 | 92.643 / 0.381 | 140.85 | 7.732 | 3.766 |

For H use a fresh 30+11 invocation window with current-thread allocated
byte deltas, G1 beans and process-wide
[TLAB fills](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/shared/threadLocalAllocBuffer.cpp#L169-L175).
Sum young and old [PLAB used](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/shared/plab.cpp#L102-L117)
plus [direct evacuation bytes](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/g1/g1EvacStats.cpp#L30-L43)
from `-Xlog:gc+plab=debug,gc+tlab=trace,gc=info` between markers.
Check both destination records per collection and zero failure usage.
This is an allocation proxy. It is sensitive to adaptive sizing, warmup
and other threads. H has no matching dynamic slot, instruction, edge or
barrier census here. Do not impute zero or subtract T counters from
Java source operations. The observed H elapsed denominator includes
all of its runtime work.

**From work to elapsed time.** Use separate instrumented builds for
semantic counters, assembly visits and phase clocks. In the latter,
split each invocation at trace, reservation plus copy, repair and old
pass boundaries. Subtract their elapsed sum from the same invocation
to obtain the remainder including execution, allocation, barriers,
library work and stalls. For case i, pool the other 13 cases, using
their full 11-call sums for each coefficient. No existing Kagari times,
HotSpot times or target ratios enter this fit.

```text
x = (I, F + P, P, F, O)
p[i,k] = sum(elapsed_ns[j,k] for j != i) / sum(x[j,k] for j != i)
t[i,call] = sum(p[i,k] * x[i,call,k] for k in stages)
estimate[i] = median(t[i,31..41])
```

Use mean I on each call and the actual per-call heap events. The
all-case pooled unit prices for scale are 0.101, 4.66, 27.29, 4.82 and
5.84 ns respectively. Refit without i for each row. These are empirical
averages. P hides object size, F hides locality, O combines two walks,
and I hides dependency chains and omitted code. Root processing and
fixed stop costs are folded into the phase times. The comparison is
retrospective cross-validation within one suite.

**Independent timing check.** Same shared Windows 11 x64 26300,
i9-12900K, cached wrapping artifacts and Java classes as above. Generate
C++17 offline with MinGW GCC 8.3.0 x86_64, four build jobs,
`-O3 -march=haswell -ffp-contract=off -fwrapv -fno-strict-aliasing -Wl,--stack,33554432`.
Use Zulu 17.0.7+7, `-Xss16m`, default G1 and the unmodified Java worker.
Setup and compilation are outside timing. Run fresh processes serially,
30 warmups and 11 single invocations, four rounds alternating order
by case and round. No diagnostic counters or GC logs in timed runs.
Use the median of process medians in ms per side. Paired is the median
of within-round ratios with the full range alongside. First two columns
split the median predicted call. All four rounds stay in the result.

| Case | Est. outside GC | Est. GC | Est. total | T ms | H ms | T/H | Paired | Range |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Sieve | 76.03 | 0.00 | 76.03 | 52.97 | 31.50 | 1.682 | 1.631 | 1.55–1.84 |
| Mandelbrot | 12.12 | 0.00 | 12.12 | 36.94 | 41.93 | 0.881 | 0.902 | 0.81–0.94 |
| NBody | 18.50 | 0.00 | 18.50 | 13.61 | 13.56 | 1.004 | 1.034 | 0.95–1.24 |
| Queens | 34.56 | 0.00 | 34.56 | 25.43 | 17.10 | 1.487 | 1.505 | 1.28–1.55 |
| Permute | 41.08 | 0.00 | 41.08 | 22.93 | 16.75 | 1.368 | 1.303 | 1.13–1.60 |
| List | 29.10 | 0.00 | 29.10 | 20.57 | 23.44 | 0.877 | 0.887 | 0.82–1.09 |
| Towers | 38.41 | 0.00 | 38.41 | 20.20 | 19.57 | 1.032 | 0.906 | 0.84–1.32 |
| Bounce | 32.92 | 0.00 | 32.92 | 24.60 | 16.97 | 1.450 | 1.642 | 1.20–1.94 |
| Storage | 42.42 | 3.69 | 46.11 | 47.92 | 43.49 | 1.102 | 1.156 | 0.94–1.18 |
| JSON | 32.55 | 1.22 | 33.77 | 46.23 | 73.32 | 0.631 | 0.624 | 0.56–0.77 |
| Richards | 54.81 | 0.00 | 54.81 | 45.70 | 69.19 | 0.660 | 0.647 | 0.57–0.67 |
| DeltaBlue | 17.07 | 27.62 | 44.69 | 50.39 | 14.30 | 3.523 | 3.526 | 2.98–4.59 |
| CD | 39.92 | 0.58 | 40.50 | 52.59 | 37.88 | 1.388 | 1.389 | 1.25–1.83 |
| Havlak | 51.12 | 191.60 | 242.72 | 216.78 | 38.42 | 5.643 | 5.632 | 4.52–6.69 |

The geometric means of predicted time divided by measured H are
**1.450 / 1.421 / 1.504** overall, micro and macro. Pricing the mean
work instead of the median call gives 1.420 overall. Uninstrumented
T/H gives **1.323 / 1.178 / 1.630**. Omitting one common round gives
1.304–1.364 overall. DeltaBlue and Havlak exceed the strict case gate
in every round. Median absolute relative prediction error against T
is **34.8%**, worst 90.2% on Towers. Mandelbrot alone takes 36.94 ms
against 12.12 predicted. Reject this pricing model for acceptance or
extrapolation to production C. An aggregate near the measured ratio
can conceal opposing errors.

**Test the lifetime mechanism.** Repeat the entire suite with W, changing
the one constant that controls Eden and old debt from 32 to 256 MiB.
Keep the 64 KiB grants, direct cutoff and all generated bodies. Confirm
identical dynamic operation, direct, expanded, closure, object and byte
totals for each case. This changes two coupled triggers and the available
space. It does not isolate Eden or hold peak memory constant. Rotate
T/W/H order by case, reverse it in round two, use fresh 30+11 processes.
Report both ratios against the new H in this separate experiment. W
estimates reuse T's mean I and held-out prices with W's own per-call
heap counts. Young and major are W window totals, MB are W per-call means.

| Case | Young | Major | Copy MB | Old MB | Est. W ms | T ms | W ms | H ms | T/H | W/H |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Sieve | 1 | 0 | 0.00 | 0.00 | 76.03 | 43.91 | 48.47 | 27.34 | 1.61 | 1.77 |
| Mandelbrot | 0 | 0 | 0.00 | 0.00 | 12.12 | 33.06 | 33.53 | 38.58 | 0.86 | 0.87 |
| NBody | 0 | 0 | 0.00 | 0.00 | 18.50 | 12.54 | 12.05 | 11.12 | 1.13 | 1.08 |
| Queens | 0 | 0 | 0.00 | 0.00 | 34.56 | 23.26 | 27.40 | 17.59 | 1.32 | 1.56 |
| Permute | 0 | 0 | 0.00 | 0.00 | 41.08 | 17.84 | 17.59 | 13.34 | 1.34 | 1.32 |
| List | 0 | 0 | 0.00 | 0.00 | 29.10 | 15.42 | 16.32 | 15.14 | 1.02 | 1.08 |
| Towers | 0 | 0 | 0.00 | 0.00 | 38.41 | 13.39 | 12.27 | 16.69 | 0.80 | 0.74 |
| Bounce | 1 | 0 | 0.00 | 0.00 | 32.92 | 20.97 | 21.80 | 11.24 | 1.87 | 1.94 |
| Storage | 11 | 0 | 0.26 | 0.34 | 43.01 | 38.93 | 41.99 | 31.64 | 1.23 | 1.33 |
| JSON | 3 | 0 | 0.05 | 0.06 | 32.55 | 37.30 | 36.44 | 51.22 | 0.73 | 0.71 |
| Richards | 0 | 0 | 0.00 | 0.00 | 54.81 | 37.80 | 39.06 | 59.47 | 0.64 | 0.66 |
| DeltaBlue | 0 | 0 | 0.00 | 4.58 | 17.07 | 44.87 | 20.56 | 16.44 | 2.73 | 1.25 |
| CD | 4 | 0 | 0.05 | 0.05 | 39.92 | 47.85 | 50.07 | 35.29 | 1.36 | 1.42 |
| Havlak | 8 | 4 | 91.11 | 139.02 | 259.11 | 180.97 | 269.12 | 29.33 | 6.17 | 9.18 |

T/H and W/H are 1.330 and 1.328 overall in this control. Two rounds on
a shared host cannot resolve that difference. Extend the *counting*
window for the three lifetime cases to calls 31–74, verifying the first
11 calls against the shorter runs. Keep separate phase-clock means for
T below. They include zero-event calls and must not be subtracted from
the independent medians.

* **Storage.** The 9,560,001 direct call events minus 9,300,001 expansions
  leave 260,000 direct calls. The 4,096,000 leaves, 1,365,000 internal
  arrays and 1,001 other objects request 266,744,016 B. The 87 minors
  match the earlier compact replay. An extra independent reachability
  census before visiting remembered parents found exactly the replay's
  234,987 arrays and 11,483,336 B from young roots. Including remembered
  parents gives 474,847 arrays and 23,192,184 B over 11 calls. A parent
  promoted midway through construction subsequently receives children.
  Even after the tree dies, a minor scans that old parent until old
  liveness is established. This accounts for 239,860 extra arrays.
  The census leaves regular counter totals unchanged. T averaged 3.39 ms
  in collection. W has 44 minors over 44 calls and copies 0.267 MB per
  call. Eliminating most copying leaves initialization and traversal.
* **DeltaBlue.** T still constructs 408,222 closures and dispatches
  1,992,233 closure calls per invocation. T averages 23.07 ms outside
  collection and 4.40 / 6.37 / 4.93 / 2.35 ms in trace, reservation
  plus copy, repair and old work. W has zero minors in the timed
  window. The next one at call 44 copies 92,767,536 B. Calls 44, 59
  and 73 together copy 279,573,656 B, or 6.35 MB per call over the
  extended window. The apparent 1.25× in W defers work. Report
  sustained throughput over complete cycles and pauses separately.
* **Havlak.** T dispatches 1,506,566 closure calls and constructs
  1,642,393 closures. It promotes 2.535M objects and visits 7.732M
  young or remembered fields **twice** per invocation. The old pass
  adds 0.911M edges and 2.855M object inspections. The independent
  phase means are 76.70 ms outside collection plus 49.60 / 67.88 /
  37.71 / 20.77 ms, totaling 252.66 ms before rounding. H had two
  young collections over 11 calls in the PLAB window, about 0.381 MB
  of destination usage and 0.203 ms of logged pause per call. Timing
  and memory policies differ. This cannot identify a C2 instruction
  advantage of any particular size. W reduces minors from 65 to eight
  but still copies 91.11 MB per call versus 92.64 MB for T. Each of
  those eight stops copies 122.6–127.1 MB. Three calls avoid collection,
  so the median still lands on a collecting call. The 44-call control
  has 32 minors, 16 old passes and 4,009,539,992 B copied. Fewer stops
  did not remove the live graph.

**Design consequence.** Keep native execution and operation-specific
recovery as a contract to test. Reject the inference that this plus
one-survival promotion and a larger fixed Eden solves AWFY. Before
choosing a heap, feed the same post-expansion graph into both the
nonmoving control and moving candidate at matched peak space. Include
the remembered closure, old debt and full cycles. Check whether closure
and carrier materialization actually disappears and whether an object
surviving one cutoff dies before the next. Distinguish a lifetime-policy
change from a change to the mandatory one-survival contract. A change
to that contract needs its own semantic review. On both engines collect
comparable final instruction, branch, memory and stall data before
pricing remaining body work. Revalidate with held-out paired runs,
including the actual backend, incremental old service, required checks,
pause tails and embedding controls. The production C ratio stays open.

#### Which objects force the work

The previous T experiment left two coupled choices. Which objects are
retained at a young collection? Where do survivors go? Cross them on the
same generated bodies, requests and reference mutations. Keep the same
32 MiB **logical** young allocation interval, 8 KiB direct threshold,
32 MiB old debt threshold, one-survival rule and synchronous old service.
The interval can still end early on direct old pressure. The two
nonmoving models charge the same hypothetical rounded bytes to the
trigger as the moving models. Record actual page occupancy separately.

| Start of young traversal | Copy and repair | Promote at the same address |
| --- | --- | --- |
| Young roots plus every remembered old parent | T | N |
| Follow the entire graph from current roots through both generations | F | FN |

These are four experimental configurations within C. F and FN follow
reachable old fields even when unchanged.
They omit the remembered-parent barrier and retire old storage only
at the old threshold. Unreachable old payloads can contain obsolete
pointers and are never traversed again. This is valid only for this
closed graph with no weak handles, resurrection, finalizers or active
incremental marker. F repairs references in all reached old objects.
N and FN bump through 64 KiB pages. At a stop, flip survivor flags in
place, retain every page containing a survivor and recycle the others.
A major inspects the object headers of retained pages and releases only
wholly dead pages. Page tails can cause extra refills. N and FN model a
nonmoving alternative, distinct from [W6](../crates/kagari-runtime/src/heap/collection.rs#L257)
with its own hole reuse and incremental work.

**First establish liveness independently of the proposed fix.** Before
copying in T, independently walk the full graph from current roots,
ignoring remembered parents as entry points. Mark each root-reachable
young object. Tag that cohort through promotion and count the ones still
reachable at the next young stop. Use the original promoted cohort as
the denominator, excluding the last stop without a successor. Verify
that the census preserves every per-call baseline counter. This tests
reachability at the recorded maps. It cannot detect omitted roots shared
by both walks or prove that a reachable value will be used again.

Calls 31–41, decimal MB per invocation. T live is the young subset of
the independent walk. Eligible counts all T promotions with a following
stop inside the window. Next counts the bytes from those cohorts still
reachable then. F copy is a fresh execution including the change in old
pressure. Fields are millions per invocation in the discovery pass before
repair, including old fields reached by F. Stops are window totals.
Show cases with at least 0.1 MB of mean copying in T.

| Case | T copy | T live | Eligible | Next | F copy | T fields | F fields | T stops | F stops |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Storage | 2.109 | 1.044 | 2.089 | 0.000 | 1.044 | 0.221 | 0.109 | 87 | 87 |
| JSON | 0.582 | 0.299 | 0.551 | 0.000 | 0.299 | 0.034 | 0.018 | 24 | 24 |
| DeltaBlue | 6.417 | 1.321 | 5.379 | 0.000 | 1.430 | 0.971 | 0.110 | 6 | 7 |
| CD | 0.391 | 0.240 | 0.384 | 0.021 | 0.240 | 0.031 | 0.019 | 32 | 32 |
| Havlak | 92.643 | 9.109 | 91.165 | 3.040 | 9.192 | 7.732 | 1.876 | 65 | 65 |

Havlak has **83.53 MB per call** retained exclusively through remembered
parents, 90.17% of T's promoted bytes. Only 3.33% of eligible promoted
bytes are reachable at the next cutoff. DeltaBlue has 5.10 MB retained
exclusively this way, and none of the eligible bytes survive to the next
stop. This does not make arbitrary barrier removal safe. For example,
a promoted parent may receive a new child, remain reachable and be the
child's only owner. A collector must either visit that edge or establish
that the parent is dead. The earlier Storage example exercises the
opposite case when the parent has already died.

**Locate the retaining parent.** At each T stop start two independent
walks from *unreachable* dirty parents, excluding the full-root
closure. Partition parents by reference-array versus other layout,
then repeat with only reference arrays larger than 8 KiB in the first
set. Walk only young children to match T. If the total excess is X
and the two walks reach A and D bytes, count X − D exclusive to A,
X − A exclusive to D and A + D − X shared. Reconcile both probes with T’s per-call counters and the earlier
opcode comparison.

Havlak has 82.199 MB exclusive to unreachable reference arrays. The
narrower split finds **81.342 MB** exclusive to large reference arrays,
2.091 MB shared and 0.102 MB exclusive to other parents. DeltaBlue
has **4.840 MB** exclusive to large reference arrays. Storage has
zero in this narrower class. T places every such large array directly
in old space. Even if it dies before the first young stop, it can
still hold an entire graph through the remembered set. This result
describes T's policy. It does not attribute the same bytes to W6.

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

**Escape versus survival.** Track closures allocated in the window,
counting the first publication through a heap store or initialization,
or the first physical return of the closure itself, whichever happens
first. Include references copied into arrays. Calls passing a closure
to a synchronous helper are allowed. Track the tag through promotion.
Counts and bytes below are per invocation including zero-copy calls.

| Case | Created | First stored | First returned | Allocated bytes | Copied bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Richards | 600 | 600 | 0 | 9600 | 0 |
| DeltaBlue | 408222 | 168027 | 0 | 7874648 | 1.45 |
| CD | 1200 | 0 | 0 | 24000 | 48 |
| Havlak | 1642393 | 0 | 0 | 41188168 | 50.91 |

The 41.19 MB of Havlak closures affect allocation pressure, yet only
about 51 bytes per call enter the copy stream. The [path visitor](../benchmarks/suites/awfy/macro/havlak.kgr#L228)
is one example of a closure used by a traversal. All 1,551 observed
scalar cells per call were stored into heap objects. A compiler still
has to follow captures, calls, aliases and identity across every path.
Storage in a removable parent need not force a cell onto the heap.
An observed lack of publication cannot license scalar replacement.
[OpenJDK 17.0.7 C2](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/escape.cpp#L217-L243)
separately tests escape and scalar replaceability. Do not subtract
closure allocation bytes from copied bytes or assign a speedup to them.

**Work and time on the same inputs.** For each of the 154 calls per
configuration, match per-opcode counts, direct and closure events, object
count and requested bytes against T. Within each traversal pair also
match stop counts, fields visited, survivor counts, old trigger debt,
major counts and old edges. Actual bytes moved are zero in N and FN.
This checks the effect of changing placement at matched traversal.
Retain each variant's own sequence of stops. Reuse the previous
leave-one-case-out coefficients to predict F, keeping T's mean I as a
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

Havlak old header inspections rise from 2.855M in T to 8.029M in N
and from 0.393M in F to 1.450M in FN. F cuts the window's major count
from 32 to 13. Changing placement and retaining the old debt schedule
can exchange copying for fragmentation and later scans. A window with
zero majors cannot establish steady retention.

**Check H's different heap policy.** In new untimed Java processes
repeat the same 30+11 input with default G1 (H), fixed 512 MiB heap
(L), then the same heap with `-Xmn32m` (Y). Count current-thread
allocation and window-wide evacuation as above with G1 heap and PLAB
logs. G1's [adaptive young target](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/g1/g1Policy.cpp#L220-L257)
and [remembered card scan](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/g1/g1RemSet.cpp#L765-L800)
differ from both T and F. Y includes survivor regions in its young
budget. It cannot equate the Eden interval, object layout or promotion
age. Stops are window totals. Destination and old destination are
decimal MB per call.

| Case | H stops | L stops | Y stops | H dest | L dest | Y dest | Y old |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Storage | 3 | 8 | 73 | 0.280 | 0.073 | 0.691 | 0.00 |
| JSON | 2 | 5 | 51 | 0.215 | 0.059 | 0.633 | 0.00 |
| DeltaBlue | 0 | 1 | 4 | 0.000 | 0.223 | 0.847 | 0.00 |
| CD | 2 | 3 | 27 | 0.189 | 0.278 | 0.197 | 0.00 |
| Havlak | 2 | 5 | 55 | 0.630 | 1.878 | 11.292 | 2.41 |

For Havlak the observed G1 destination volume rises from 0.630 to
11.292 MB as the collection window changes. At 32 MiB only 2.41 MB
per call go to old destinations. The rest use survivor space. Compare
F's 9.192 MB of one-survival promotion with those two quantities
separately. The original 92.643 versus 0.381 MB observation cannot
be interpreted as an intrinsic copying disadvantage. H's allocation
volume also varies across these processes. Keep the default H as the
only timing denominator.

**Decision within C.** Separate placement of large reference buffers
from their lifetime classification. Preserve the one-survival rule
and test young ownership of large, stable-address buffers with the
same data and metadata budget at the heap owner. Keep F as a
reachability oracle. A complete traversal scales with the entire live
old graph at every young stop. These AWFY inputs do not price that
on a large persistent actor. Keep remembered edges for correctness
unless the selected traversal demonstrably covers them. Require
real slot reuse, actual incremental old service, bounded pauses,
reentry and long-lived roots before choosing a production policy.
For the remaining body gap measure surviving path objects, callback
expansion and indexed loads against C2's final paths. The current
two-round experiment cannot establish CPU parity or production C's
final ratio.

#### What needs redesign

**Migration and rejection criteria.** C is a design decision within
the existing [recovery review](jit-inlining-escape-and-call-abi-design.md#design-required-before-general-non-leaf-expansion).
Today's [local reference](../crates/kagari-exec/src/jit.rs#L149)
can block [expansion](../crates/kagari-codegen/src/compact/graph/flow.rs#L274).
A [stateful transfer](../crates/kagari-runtime/src/vm/jit.rs#L763)
can [publish](../crates/kagari-runtime/src/vm/jit/direct.rs#L35) the
pending chain, then finish each published child. The earlier JSON
control added four callers with constant slice count. Publications
rose from 50,003 to 250,015. The extra recursion also costs time.
Use the current implementation and A as controls until the following
consumers migrate.

1. Before implementation amend [optimized synchronous calls](spec/execution.md#optimized-synchronous-calls)
   and the [native ABI](spec/jit.md#runtime-abi-and-safepoints) to allow
   a complete walkable segment to publish live roots and logical
   frames without constructing a bank frame for every suspended call.
   Until then the current full-chain rule governs. Keep Compact, VM,
   public ingress, AOT and unsupported platforms on their existing
   contracts. The private convention is installation-local. No format
   change or general deoptimizer is required.
2. Start with one complete path from expanded Storage through a real
   recursive parent and a collecting miss on W6. Use the same lowering
   for the full suite. Check exact root sets against a VM oracle,
   including partially prepared arguments, live parent as sole alias,
   double allocation, cold failure, nested Host reentry and a resumed
   old caller. Check final tree contents and seed, precise fault origin,
   cleanup, cancellation, reload, and true stack and quota failures.
   Reject bad maps before entry. An unexpected fault after entry must
   propagate through the admitted path without replay.
3. Migrate tracing, inspection, completion, reentry and failure consumers
   together for that native convention. Remove native-only spare PC
   writes, bank clears and publication/finish loops when their last
   consumer moves. Never require both representations on a migrated
   edge. Keep VM bridges, independent root oracles and dynamic checks.
   Compare matched complete runs with execution and memory limits held
   fixed, including first call, code and map size, compile work, peak
   RSS, pause tails and the [embedding controls](#execution-outside-awfy).
4. Gate motion separately. Prove every writable root and payload visitor
   before enabling it. Verify adversarial promotion, reference equality,
   handle generation, old-to-young mutation, collection failure, panic
   and finalization. Reject motion if the net saving cannot pay for
   spill, scan, forwarding, fixup, peak reserve and old work. Retain
   the native contract independently of that outcome.

**Additional constraints on motion.** LLVM needs its own
[relocation lowering](https://llvm.org/docs/Statepoints.html#base-derived-pointers)
for references used after a moving safepoint.

- Separate bump allocation from object relocation. Compare reservation
  and fill on the same flat stream and full tree. Test collection frequency,
  survivors, old work, pause distributions and retained bytes separately
  on Havlak and multiple actors. Keep [actual storage charges](spec/runtime.md#collection-pressure-and-failure)
  including padding and cards. A 72-byte young array promoted into a
  128-byte old slot needs 56 more charged bytes. A logical-size charge
  changes this contract. Reserve for live Eden overflow as well as aged
  survivors before any irreversible forwarding.
- Keeping young survivors changes the [one-survival rule](spec/runtime.md#collection-pressure-and-failure).
  A handle held through two Minors can still name a young object after
  [the recent interval clears](../crates/kagari-runtime/src/heap/roots.rs#L204).
  Rescan it or retain its location and price that work. A flush at Remark
  alone misses [Start followed directly by Finish](../crates/kagari-runtime/src/heap/collection.rs#L263).
  Even zero promotion does not suppress the [volume trigger](../crates/kagari-runtime/src/heap/collection.rs#L240)
  for reclaiming abandoned old graphs. Resolve these cases before choosing
  a nursery policy.
- Keep [field reuse](../crates/kagari-codegen/src/compact/graph/memory.rs#L135)
  separate. Bounce can test merging a scalar from both predecessors
  without moving either committed store or changing overflow behavior.
  If the collector moves objects, even a `val` reference field in an old
  object can be rewritten during evacuation. [Cranelift readonly](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/cranelift/codegen/src/ir/memflags.rs#L347-L357)
  requires a guarantee about the physical bytes after the load.

#### Research protocol for the next machine

**Planned study within the existing execution cost review.** Start here
on the measurement host. The decision is which changes the production
JIT and Runtime need to meet the [scorecard](native-execution-architecture-design.md#scorecard).
Keep the smallest design supported by complete runs. A finding that
none qualifies is a valid outcome. Progress depends on evidence. There
is no deadline, scheduled run or prescribed duration.

Use the matching checkout and follow its [repository rules](../AGENTS.md),
the [work model](#whole-invocation-awfy-work-model), the [native contract](#a-native-execution-contract-derived-from-observable-behavior)
and the [migration gates](#what-needs-redesign). This protocol governs
the next experiments. Earlier T/N/F/FN/P results describe offline
prototypes. Do not require their generators, local logs, downloaded
reports, a particular workstation or the separate redesign proposal.
**Work directly in the current checkout.** Edit the production JIT,
Runtime, GC and related tests as needed to implement, build and verify
each candidate. No separate checkout or sandbox is required. Before
editing, inspect Git status and relevant diffs, preserve existing work
and save the baseline worker. Keep logs, saved binaries and per-variant
patches under ignored `target/` so comparisons can be reproduced without
commits. When switching variants, undo only your own experimental edits.

Keep public contracts, official benchmark inputs, oracles and acceptance
rules intact. Document any proposed contract change separately. Leave
the selected changes in the working tree for review. Do not commit or
push unless the user explicitly requests it.

**Correct the starting assumptions.**

- W6 already allocates [individual blocks](../crates/kagari-runtime/src/heap.rs#L446).
  A [new large array](../crates/kagari-runtime/src/heap/storage/arrays.rs#L144)
  carries LARGE independently of [OLD](../crates/kagari-exec/src/heap.rs#L28).
  A [minor](../crates/kagari-runtime/src/heap/collection.rs#L522) processes
  the young suffix and [advances the boundary](../crates/kagari-runtime/src/heap/collection/sweep.rs#L80)
  after [survivors become old](../crates/kagari-runtime/src/heap/storage.rs#L725).
  There is already [card tracking](../crates/kagari-runtime/src/heap/barrier.rs#L25)
  and [hole reuse](../crates/kagari-runtime/src/heap/tests/generations.rs#L22).
  The 81.342 MB attributed to direct-old arrays in T cannot be entered
  as a W6 saving. Measure retention after **actual** promotion.
- Derive storage from the [installed layout](../crates/kagari-exec/src/layout/storage.rs#L240).
  In particular [packed enum widths](../crates/kagari-exec/src/layout/storage.rs#L429)
  can change Havlak's `Buffer<BlockClass>` from the prototype's pointer
  slots to bytes. Confirm the selected descriptor and allocation counts
  before grouping large arrays. Count tags, cards and occupancy data.
- The previous five cases with substantial copying give F/FN geometric
  means of 1.179/1.280 versus 1.109/1.109 across all 14. The other nine
  include tiny nonzero copies. Recompute the split locally as a diagnostic
  only. A changed barrier, code layout or processor placement can affect
  even a case with zero collections. Treat the earlier 1.143 scenario,
  the proposed 1.08–1.20 range and any claimed per-feature savings as
  unvalidated. Keep full traversal as a reachability oracle.

##### 1. Establish a reproducible local baseline

From the repository root, record Git revision and relevant diff, platform,
CPU topology, memory, toolchain, JVM distribution and effective options,
profile, features, parallelism, cache state and input hashes. Check
[benchmark setup](../benchmarks/README.md) and the [14 cases](../benchmarks/suites/awfy/cases.csv).
Use a supported native host. Report platform-specific gaps explicitly.
Build on that machine. Keep a copy and hash of each ordinary worker
before rebuilding with instrumentation. Run serially without competing
builds, with normal GC and the default warmed HotSpot denominator.

```sh
cargo build --release --locked -p kagari-bench --bin kagari-bench -p kagari-cli --bin kg
uv run python scripts/bench.py run awfy --full --engines jit,java-jit --overflow-checks off --runs 4 --warmups 30 --samples 11
```

Follow [HotSpot acceptance](../benchmarks/suites/awfy/README.md#hotspot-acceptance).
Require all 112 process results and 56 full-native Kagari routes.
Keep process samples, execution order, warmup and GC window boundaries.
Separate startup, compilation, first call and steady execution. Keep
checked arithmetic and changed Java heap limits in separate controls.
For runtime-only comparisons save both Release executables and use
the [paired driver](../benchmarks/tools/awfy_pair.py) with their paths
in place of WORKER_A and WORKER_B.

```sh
uv run python benchmarks/tools/awfy_pair.py WORKER_A WORKER_B --full --engines jit --overflow-checks off --runs 4 --warmups 30 --samples 11
```

Require matching input and artifact hashes for that comparison. When a
producer changes, report emitted differences separately and run the
complete wrapping comparison against Java again. Never replace the
denominator with a worker-to-worker ratio. Compare two copies of the
same executable first to establish run variation. Include an independent
layout control for claims sensitive to function addresses. On hybrid
CPUs identify cores from the host topology. Keep any process-affinity
control symmetric and separate from default scoring. Record unavailable
counters as unknown. Do not change machine-wide power settings.

##### 2. Account for the actual W6 run

Use separate [JIT diagnostics](../benchmarks/suites/awfy/README.md#native-transfers-and-managed-storage)
and [GC frame measurements](../benchmarks/README.md#gc-frames).
Match the wrapping artifacts and invocation sequence. The README's
checked diagnostic example needs the wrapping policy for this study.
Do not include the route probe in the measured window. Existing counters
give totals. Enable additional counters only in diagnostic builds.
Keep their timings out of the ordinary elapsed samples.

| Observation | Required reconciliation |
| --- | --- |
| Final compiled body and runtime crossings | Per site count expanded and surviving direct and closure calls, guarded targets, exact allocations, root locations, published frames, helper calls, barriers and residual checks. Separate algorithm work inside a callback from dispatch. Inspect each configuration's own emitted code. |
| Allocation and pressure | Per site and physical kind record logical requests, objects actually reserved, payload, charged bytes, direct versus page placement, refill, slack, card metadata and the precise trigger for each stop. Distinguish virtual objects and materialization. |
| Tracing and survival | Join each allocation to its root and edge history, first stop, promotion, next stop and reclamation. Track object identity across slot reuse. Count discovered objects, visited cards and fields, bytes moved, repair visits, old work and outstanding sweep debt. |
| External comparison | Match source operations and outputs between ports, then measure each engine's own code, runtime, library and collector work. Report Java thread allocation, G1 evacuation destinations, ages, pauses and worker counts separately. Do not turn elapsed time into a guessed instruction count. |

At matched stops run a non-mutating shadow traversal from all strong
roots through both generations in a separate replay. Respect weak,
native and finalization semantics. Compare young objects retained by
the actual minor with the root-reachable young set. Any missing required
object invalidates the candidate. Partition the excess by remembered
parent type, direct placement versus later promotion and size, counting
shared descendants once. If the independent walk is unavailable, leave
the attribution open. Compare the root recording itself to an independent
VM or fixture oracle. Reconcile per-call counters and final state with
the unmodified execution. Do not accept Storage's count alone as a
tree-content check.

**Decision point.** Identify which cases are limited by generated
execution, crossings, allocation, young work or old work. Retain unknown
time explicitly. If W6 already avoids T's large-array pathology, drop
that justification for a heap rewrite. If observed collector costs and
their uncertainty cannot account for a miss, prioritize the compiler
comparison. Take a heap alternative forward only for measured pressure,
fragmentation, pause or retention costs it can plausibly change.

##### 3. Compare complete alternatives with one change at a time

Use the same full inputs, observable limits, result checks and initial
heap state. Freeze the lowering and policy before measuring each row.
These are research comparisons, not new feature flags or production
phases. Establish the current JIT on W6 first. Record unsupported rows
and their blocking dependency rather than substituting the C++ prototype.

| Comparison | Keep fixed | Change and decision |
| --- | --- | --- |
| Native recovery on W6 | Object layout, W6, call targets and expansion choices where possible | Test walkable native calls on the [Storage recovery path](#what-needs-redesign), then the same lowering across AWFY. Count required saves, map bytes, stack bounds, exits and code growth against deleted publications. Check spills in final code even when objects never move. |
| Optimizer on W6 | Selected recovery contract and heap | Specialize known closure arguments, retain residual edges, then apply escape and alias proofs and loop simplification. Record each resulting graph and rerun its whole heap history. Test Havlak and DeltaBlue callbacks, JSON transfers and Sieve, Queens and Permute loops. |
| Region allocation with one survival | One frozen compiler, representation, age rule, barrier semantics, large-object treatment and resource limits | Compare W6 with a nonmoving block/line allocator with real hole reuse. Measure refills, wasted tails, reused lines, pinned fragments and old-region inspections. Reject a comparison based on the old whole-page N proxy. |
| Second-survival promotion | The same allocator, compiler, memory limits and trigger accounting | Compare K=1 to experimental K=2 only after the safety cases below. If age is the suspected cause on W6, isolate age there first. Price the extra young tracing, retained edges, pressure and major transitions. |
| Final interaction | Full contract and scorecard | Run the selected combination end to end and repeat its decisive comparison with the original compiler or heap restored. Preserve a moving control only if measured fragmentation or other costs warrant its relocation work. |

Use [Immix, PLDI 2008](https://doi.org/10.1145/1375581.1375586) for
block allocation and line reuse. Its opportunistic copying and reported
performance do not establish the cost of a permanently nonmoving actor.
Treat 32 KiB blocks, 128 B lines and 32 MiB young space as experimental
settings. Preserve production defaults as a control. If a decision
depends on collection boundaries, repeat the relevant pair with
16 and 64 MiB intervals at equal hard limits where feasible. Compare
the actual stop locations, survival and outstanding debt. Charge backing
retained by sparse survivors, free lists, cards, mark maps, worklists
and old debt against a common resource envelope. Keep logical event
replays for attribution and run real pressure policies for selection.
Report peak committed memory and process RSS separately.

**Correctness gates before timing a candidate.**

- Follow [call selection](spec/module-activation.md#live-installations-and-call-selection).
  Keep retained closure targets and type environments distinct from
  current ordinary inner calls. Verify aliasing and identity, exact
  trap and committed effects, root cleanup, cancellation, quota and
  depth failure, Host retention and synchronous reentry on the admitted
  path. No store replay. Require proof of physical immutability for
  readonly loads. Address stability alone is insufficient.
- The [current contract](spec/runtime.md#collection-pressure-and-failure)
  promotes every survivor immediately. A K=2 experiment cannot count
  as production acceptance. Exercise a rooted young parent surviving
  once, taking a new child and surviving again. The parent now becomes
  old while the child stays young. The promotion must expose the edge
  before the next minor even if no store barrier fired. Drop every
  other child root and check identity and value through the next stop.
  Repeat on separate cards of one parent. A queued array still needs
  each affected card recorded. Check stale-card cleanup and a failed
  metadata reservation after a committed store.
- Cover [recent roots](../crates/kagari-runtime/src/heap/roots.rs#L203),
  weak references, release and slot reuse, incremental marking including
  [direct finish](../crates/kagari-runtime/src/heap/collection.rs#L263),
  aborted marking, sweeping and finalization. Specify exactly how age,
  mark state and mixed-age blocks survive each transition. Reuse
  [generation controls](../crates/kagari-runtime/src/heap/tests/generations.rs#L81).
  A missing edge, changed error or observable reordering disqualifies
  the row until repaired.

##### 4. Price the work and decide

Before looking at confirmation times, save one forecast per candidate
and case. Use exclusive serial phases and the same costing rules on
both engines. Count body dependencies and throughput, actual loads,
branches, cache misses, external calls and fill traffic. Separate stop,
root, card, field, object, line, large-block, copy-byte, repair and old
costs. Account for overlap and parallel GC separately. Do not add
stalls already included in measured throughput. Fit on complete training
windows only. Hold out entire cases and a different resident-heap size.
Do not fit a missing counter to the desired answer. Publish per-case
predicted and measured times, signed residuals and median and worst
absolute relative errors. If uncertainty crosses a gate, leave that
prediction unresolved.

Run the [graph, links, drop and buffer controls](../benchmarks/README.md#gc-frames)
alongside full AWFY. Compare churn with zero and approximately 200 MiB
of persistent data at equal node counts when supported. Vary one
survival or mutation input at a time. Include sparse live lines and
one persistent parent with widely separated dirty slots. Observe
through complete major and sweep cycles where triggered. Extend the
diagnostic window when a short run hides debt. Report no-cycle cases,
outstanding work, pause tails, peak space, compilation and first entry
separately. Never substitute this extended window for the scorer.

Confirm with fresh balanced runs. Report group geometric means of
ratios of median process medians and all 14 paired medians, ranges
and counts at or above 2×. Retain the [official limits](native-execution-architecture-design.md#scorecard)
of 1.30× overall at NA07, 1.20× at NA09, 1.30× micro and 1.80× macro,
and strictly below 2× paired for every case. If a result reverses with
order, layout or a common omitted round, report that sensitivity.
Prefer W6 when no alternative demonstrates a repeatable net advantage
under the memory, pause and embedding constraints.

**Selection rule.** Keep the compiler improvements that still win on
W6 with the required checks. Select line reuse only if it improves
the measured allocation or retention problem after accounting for
line pinning and sweep work. Select delayed promotion for further
contract review only if the saved old work outweighs added young
visits, barriers and retention across complete cycles. If neither
heap change earns its cost, recommend the verified compiler changes
on W6 and identify any remaining scorecard miss. Never infer the
combined result from the sum of isolated improvements.

**Handoff.** After each comparison record input and binary hashes,
commands, build settings, validation, raw sample location, counters,
unknowns, failed attempts and the next unresolved decision. Resume
from the last verified comparison. Invalidate downstream evidence
when its inputs change. Finish with one recommended architecture or
a rejection, the work removed and added per stage, residual gap to
HotSpot, correctness and resource tradeoffs, smallest migration order
and explicit rejection criteria. Keep lasting conclusions and a
reproducible method here. Separate local evidence from pending CI.
Stop when the decision is supported or the remaining questions have
a named blocker and no independent comparison can resolve them.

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
keep some empty pages backed by live demand. [G3](#g3-pressure-write-costs-and-activation)
added bounded reuse across Minors. [G6](#actor-local-pages) measured
contention and removed the seven-page Engine pool. The comparisons
below describe the earlier synchronous heap.
Use the [existing allocation study](native-execution-architecture-design.md#object-and-array-allocation)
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

Keep the actor-local policy for subsequent W3 controls. Measure actual
backing and retained bytes, pressure, allocator traffic, pauses,
throughput and tick p99 before changing reuse again.

**Reservation handoff.** Separate expanded constructors, bitmap misses,
dynamic repeats and actual collections. [Cranelift](../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs)
deliberately shares the helper for expanded constructors after the
[Bounce regression](native-execution-architecture-design.md#na04-consuming-the-linked-bitmap).
Compare code placement and the shared leaf at identical source. Feed
remaining costs to the [existing allocation review](native-execution-architecture-design.md#object-and-array-allocation).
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

**W1 decision, before W6.** Retain the existing floor, pool, actor credit and eager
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

The [SDK tests](../crates/kagari/tests/compact_jit/materialization.rs) verify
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

**Local acceptance, 2026-12-26.** Each actor uses one collector.
The [simplification review](#simplification-across-g0g6) removed
duplicate publication and wakeups, a second sweep cap, a private
string slot, redundant page state, a lock on reused roots and the
[Engine page cache](#actor-local-pages). JIT and LLVM share the
[byte tests](#independent-g6-reviews-and-local-acceptance).

On the [150 MiB graph](#primary-graph-and-mixed-lifetimes),
5.4M frames per arm gave isolated Minor P99 .0120 ms, Major P99
.153 ms, frame GC P99.9 .146 ms, maximum 1.787 ms and −.24%
throughput versus synchronous Major with the same Minor (Sync).
In the separate G3 comparison, G6 had a 29.399 ms pause during
measurement and a 6.997 ms pause during graph construction.
Against G0, mixed frame GC P99 improved 6.65× and churn elapsed
fell 6.18%. All three [barrier controls](#awfy-and-other-execution-paths)
passed. Full JIT elapsed rose 17.13% on Havlak, 4.36% on
DeltaBlue, 4.14% on Towers and 1.64% on JSON versus G0.

At [high survival](#survival-mutation-and-fanout) the 524,288-slot
ring used 96 MiB more than Sync. [Pressure](#limits-large-replacements-and-external-roots)
included a 54.74 ms GC frame at a 151 MiB quota and a 12.17%
throughput loss versus Sync under 128-byte lease churn.
See [long-run memory](#long-run-memory), [arena and server
results](#arena-reload-and-sustained-execution), [offline execution](#offline-execution)
and [lifetime and failure checks](#lifetime-failure-and-backend-coverage).

The [primary series](#verification-and-measurement-method)
reconciled 60.5M frames. [Independent repeats](#independent-repeats-after-simplification)
added 1.61M frames. The 128-byte lease throughput loss repeated
at 11.56%. See [G6 reviews and local checks](#independent-g6-reviews-and-local-acceptance)
for remaining CI coverage.

The [server workload](native-execution-architecture-design.md#sustained-server-run)
and AWFY supply controls. W6 excluded independent Native call,
value carrier and scalar replacement work. The
[post-GC review](#post-gc-comparisons) resumed that work with W3 and
W5. Compressed references remain out of scope.

**Acceptance decision, 2026-12-25.** Keep all numerical G3 and G6
targets on the original workloads. The ordinary 150 MiB graph uses
1,024 positions and 16,384 fresh allocations per frame. Retain the
mixed-lifetime, barrier-only and churn controls. Report high survival,
mutation, large replacements, lease churn and quota exhaustion separately.
For extreme inputs optimize pauses on a best-effort basis. Still verify
progress, bounded retention on stationary inputs, exact Host limits and
the same observable semantics, including after failure and immediate retry.
Keep every slow path in its measured series.

[JDK 25 G1](https://docs.oracle.com/en/java/javase/25/docs/specs/man/java.html)
uses a soft pause target. [Unity 6](https://docs.unity3d.com/cn/6000.0/ScriptReference/Scripting.GarbageCollector-incrementalTimeSliceNanoseconds.html)
allows synchronous recovery when incremental work falls behind.
[Lua 5.4](https://www.lua.org/manual/5.4/manual.html#2.5.1) relates
incremental work to allocation. Kagari controls work at rooted polls
of a single actor. It has no background collector, per-frame deadline
or permission to exceed a Host quota. Prefer one rule that makes
progress over extra scheduling modes for rare workloads.

| Change | Local checkpoint |
| --- | --- |
| Synchronous reference, starting at `d59036968` | [G0](#g0-full-collection-control) `d104d5099` |
| Managed stores | [G1](#g1-one-post-store-barrier) `9b6457fa6` |
| Minor and synchronous Major | [G2](#g2-young-collection-and-synchronous-major) `1e4f2ba9a` |
| Young pressure and activation | [G3](#g3-pressure-write-costs-and-activation) `45ddf472e` |
| Incremental marking | [G4](#g4-interleaved-old-marking) `826dfecd9` |
| In-place sweep | [G5](#g5-in-place-sweep) `ec7c25e47` |
| Pacing and default activation | [G6](#g6-pacing-integration-and-activation) |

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
slots. Never allocate extra pages for reuse. The separate Engine pool
was unchanged at G3 and [removed at G6](#actor-local-pages).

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
and G3 poll boundary. The G4 workers used
`--features kagari-runtime/gc-incremental` and the same flags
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
G4 missed the frame target at high survival. [G5](#g5-in-place-sweep)
splits physical sweep. [G6](#survival-mutation-and-fanout) adjusts
the allocation window and measures the cost in retention. Long
indivisible visits or callbacks can still exceed either pause goal.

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
cycle. [G6](#survival-mutation-and-fanout) tests large allocation
overshoot and large non-leaf fanout alongside ordinary churn. The original diagnostics attributed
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
The G5 [sweeper](../crates/kagari-runtime/src/heap/collection/sweep.rs)
examined up to 1,024 physical owners and stopped after 512 releases
per step. [G6](#cost-attribution) replaces these two limits with one.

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

**G5 counterexamples for G6.** A further architecture counterexample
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
array before draining the queued children. These two cases kept G5
opt-in. [G6](#g6-pacing-integration-and-activation) retains the replacement,
fanout and hard-limit controls and tests the revised worklist order.

### G6. Pacing, integration and activation

One collector now runs by default on each actor. The G4 build
switch and selection branch are gone. See [Runtime](architecture/runtime.md#values-and-roots)
and [the design](gc-implementation-design.md#pacing-and-resource-limits)
for the actual policy. Explicit requests and recovery keep the fresh
synchronous trace. There is no timing option or second production scheduler.
The [paired controls](#decisions-from-paired-controls)
and [rejected policies](#controls-excluded-from-the-default) explain
the choices below.

#### Simplification across G0–G6

| Owner | Kept and why | Removed or declined |
| --- | --- | --- |
| G0 observation | The independent precommit graph detects lost edges even behind an unrooted continuation. Intrusive census and timer workers are separate. | No clocks, reference graph, history generator or dual execution in the throughput build. |
| G1 stores | The same old-parent flag, card tail and fallible queue serve both generations and all execution paths. A committed store cannot be replayed. | No child age check, second barrier or early record draining. Generated code passes only a parent to the recorder. |
| G2 lifetime | One promotion, one age projection for reclaiming pages, one weak-table implementation. Retain checked admission, retirement reservation, panic cleanup, literal and code ownership. | No survivor copying, promotion log, second owner vector or per-object generation counter. |
| G3 pressure | The 2/6 MiB interval reuses two differences of existing charges. The spare limit pays for measured page reuse. | Removed the [Engine page pool](#actor-local-pages). No separate survival history or allocator quota. A fixed interval lost the [high-survival comparison](#g3-pressure-write-costs-and-activation). |
| G4 marking | One visitor for full, young, young during Mark and old. Ordinary work holds one pointer. Save an index only for a suspended owner. | Removed the separate whole-owner drain. One bit permits a single reopening. An optional rollback scope replaces a kind plus a finished flag. |
| G5 sweep | Freeze existing prefixes, charge until reclaimed, derive the first touched page and rotate boundaries in place. One limit bounds examined blocks and pages. | No second release counter, private string page, reordering pass or occupancy publication at Finish. |
| G6 polling | The rooted poll alone reconciles completed work with charged allocation. Storage commits still establish a safe ceiling before provider drops can unwind. | No extra wakeup on pure discovery, prediction of future survival, deferred promotion, pressure mode for Mark or second catch-up rate. |

From G5 to G6 the structure checker's effective-line count fell
by 43 in heap sources and 63 in VM and API integration.
Separate test files added 121, verification and metrics files 50 and
Rust benchmarks 72. This grouping counts mixed files in full, including
test and diagnostic sections. The Runtime barrier stays at 72 effective
lines. Sharing all three flag tests adds two lines to code generation.
The collector splits into 436 for decisions and commit, 271 for
discovery and 178 for reclamation. No new structure exceptions.
Across G0–G6, heap files grew by 1,614 effective lines, Runtime
integration by four and other crates by 106. Separate test, diagnostic
and benchmark files grew by 1,083, 597 and 357 respectively.

#### Verification and measurement method

The [pressure inputs](../benchmarks/suites/gc/pressure.kgr) add
large replacements, fanout and frequent mutation of old parents to
the existing measurement driver. For example, one frame overwrites
16,384 old edges with references into the resident graph after
allocating 16,384 separate short-lived objects.
An independent Host control rotates string leases on an otherwise idle
actor. Check final values and aliases outside timing. Keep pre-stop
charge separate from peak RSS and count allocations through shutdown.

**Comparison method.** Use [G0](#g0-full-collection-control)'s
machine, build options, cache state and inputs and [G3](#g3-pressure-write-costs-and-activation)'s
poll clock. Additional pressure KBC hash prefix `eb4dfe6bd7267978`.
One pair uses two fresh processes on exactly the same checked KBC.
Alternate order. Use [GC frames](../benchmarks/README.md#gc-frames)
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

On arm64, compare distances between neighboring release symbols
with LLVM 22.1.8. From two limits to one, then the smaller
class layout and finally removing the shared pool, page sweep changed
from 1,052 to 1,008 to 1,000 to 1,040 bytes and the rooted poll from
2,316 to 2,332 to 2,304 to 2,304.
The mark and edge loops remained 3,748 and 820 bytes.
Both page and individual paths test before writing the mark. The census for
6,000 fanout frames, including graph construction, peaked at
393,216 young pointers, 1,026 old pointers and one suspended
tail. A separate Native census detached 1,048,576 payloads and
131,072 pending owners, at most 65,529 payloads per batch.
Payload release took 10.73 ms across 29 batches, maximum .797 ms.
Retiring pending owners took 11.97 ms across 25 batches, maximum
1.894 ms. The fanout worker spent 22.98 ms scanning recorded
writes, .064 ms on retirement preparation and weak processing,
and .00063 ms sweeping literals. These are single-process observations with probes.

**Retained size and survival.** At 1 / 16 / 64 MiB retained with
1,024 ring slots and 16,384 allocations per frame, three workers
× 8,000 frames after 512 warmups gave frame GC P99.9 of .137 /
.133 / .165 ms, maxima .145 / .140 / .239 ms, load 4.6–4.9.
Isolated Minor P99 8.71 / 8.87 / 9.96 µs (2,625 / 2,760 /
2,832 pauses). With no fixed graph, one / 1,024 / 8,192 / 65,536
slots, three workers × 4,000 frames after 256 warmups gave
frame GC P99 .015 / .022 / .068 / .367 ms, maxima .029 / .025 /
.071 / .392 ms, load 4.9. A separate census of young
intervals ending in 120 frames after 24 warmups including remark
and intervals spanning warmup gave .00076 / .781 / 6.25 / 27.54%
survival.

**Independent reconstruction.** From raw scores and phase streams,
check the worker and input hashes, alternating order, frame indices
and checksums. Keep cold preparation separate. Match phase costs to
transactions, transactions to rooted polls and polls plus explicit
collections to frames. Recompute sums, maxima and nearest ranks
including zero-work frames. Including the four page-cache comparisons,
110 series covered 37 inputs, ten binaries and 948 processes.
Reconciled 31,396,336 ordinary frames and 29,107,376 timed
frames, including 3,238,951 isolated Minor and 2,770,928
Major-related pauses. AWFY, the server and
the offline loader use their own input and result checks.

#### Primary graph and mixed lifetimes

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

**150 MiB.** Release seconds are the median time to run all
measured frames per worker. Whole-frame tails use that build.
Measure the remaining columns with timers. Count each pause once.

| 150 MiB, ms | Release seconds | Frame P99.9 / max | GC total Δ % | Frame GC P99 | Major n / P99 / max | Isolated Minor n / P99 / max |
| --- | --- | --- | --- | --- | --- | --- |
| G0 | 25.910 → 15.947 | 18.214 / 30.035 → .203 / 2.533 | −72.54 (−72.75 to −72.41) | 0 → .1311 | 2,064 / 18.743 / 52.906 → 71,736 / .161 / 1.430 | — → 145,912 / .0147 / .2744 |
| G3 | 28.191 → 27.563 | .077 / 21.621 → .190 / .395 | −13.59 (−14.26 to −9.61) | .0140 → .1312 | 2,240 / 19.952 / 47.981 → 313,110 / .164 / 29.399 | 672,760 / .0170 / 4.0225 → 635,330 / .0163 / 1.3687 |
| Sync | 27.750 → 27.826 | .077 / 18.714 → .202 / 13.162 | −1.59 (−1.97 to −1.36) | .0107 → .1270 | 2,240 / 17.531 / 22.923 → 313,110 / .153 / .326 | 672,760 / .0113 / .4601 → 635,330 / .0120 / 1.7869 |

| Control | Median install / setup, ms | Peak pre-stop MiB | Final charge MiB | Mean root / trace / weak / storage, ms |
| --- | --- | --- | --- | --- |
| G0 | 5.26 / 60.83 → 5.49 / 80.74 | 300.05 → 157.32 | — → 155.30 | .88 / 7380.35 / .29 / 1847.39 → 2.72 / 2134.37 / 1.82 / 386.41 |
| G3 | 5.44 / 87.01 → 5.46 / 81.43 | 156.81 → 157.32 | — → 153.14 | 2.53 / 4366.21 / 2.13 / 752.56 → 4.66 / 3734.70 / 3.39 / 699.25 |
| Sync | 5.54 / 89.43 → 5.57 / 81.44 | 156.81 → 157.32 | 151.79 → 153.14 | 3.04 / 3858.92 / 1.91 / 573.53 → 3.26 / 3692.85 / 2.29 / 663.35 |

The matched run has enough samples to inspect each component.
A step clock starts after root publication. Use entire pauses
and per-frame sums for acceptance. The paired throughput change
against Sync in percent was −.24 (−1.00 to −.09).
The primary graph meets the three G6 targets.

| Matched, ms | n / P50 / P99 / P99.9 / max |
| --- | --- |
| Frame GC | 5,400,000 / 0 / .011 / .012 / 22.923 → 5,400,000 / 0 / .127 / .146 / 1.787 |
| Major pause | 2,240 / 16.887 / 17.531 / — / 22.923 → 313,110 / .123 / .153 / .171 / .326 |
| Minor alone | 672,760 / .010 / .011 / .017 / .460 → 635,330 / .010 / .012 / .018 / 1.787 |
| Start | — → 2,130 / .126 / .136 / — / .231 |
| Mark | — → 283,290 / .123 / .133 / .163 / .326 |
| Final Minor | — → 2,130 / .010 / .016 / — / .054 |
| Finish | — → 2,130 / .003 / .006 / — / .008 |
| Sweep | — → 29,820 / .052 / .105 / .123 / .186 |

Across G6 workers with Sync as control, Major P99 was
.1491–.1592 ms and frame GC P99.9 .1432–.1523 ms.
No catch-up or emergency completion. The Sync control's full
stops are rarer than one per thousand frames. G6 spends longer
in more frames, reducing the worst observed pause.

Reconstructing all frame sums from rooted polls gave 2,240 Sync
frames at or above 2 ms and zero on G6. The longest G6 pause was
a Minor with 1,024 edges and 624 pages. Storage took 1.776 of
1.787 ms. On the first reviewed build two frames took 2.177 and
3.395 ms in a single mark step.

In the G3 comparison, of 5.4M frames, 2,241 on G3 and four
on G6 spent at least 2 ms in GC. The four G6 pauses lasted 2.322,
2.452, 5.132 and 29.399 ms. Each took one 49,152-edge mark step.
The second and fourth included a 1,024-edge Minor. The last mark
alone took 29.339 ms. The other nine processes at measured index
366,425 took .140–.153 ms for the same poll. In the ten ordinary
processes the corresponding whole frame took .184–.195 ms.
Load at the two affected timer worker starts was 2.0 and 4.2.
There was no extra work allowance or emergency completion.
These clocks cannot distinguish preemption from slow execution.

In the ordinary G6 arm against Sync, 29 whole frames reached
2 ms (maximum 13.162 ms). At the two worst indices the other
nine processes took .183–.192 and .042–.044 ms. Timer runs
showed one .139–.145 ms combined poll at the first index
and no collection at the second. The G0 and G3 comparisons
had three and zero ordinary G6 frames at or above 2 ms.
Separate runs cannot attribute those delays.

**Before the measured frames.** Separately reconstruct rooted
pauses during [graph setup](../benchmarks/suites/gc/graph.kgr)
and all 2,048 warmup frames. Over the ten matched processes,
Sync had 30 setup pauses ≥2 ms (max 16.859 ms) and ten in
warmup (max 17.461 ms). G6 had one per setup (6.287–6.908 ms)
and none in warmup (max 1.263 ms). Initializing the graph puts
the same node into 6,553,600 array slots. The first Minor to
see that array traces all its slots synchronously before the
opening 49,152-slot old step. The same pause reached 6.997 ms
in the separate G3 comparison. Retained-graph percentiles do
not bound first-use latency.

**8 MiB.** G6 reduces frame GC P99 6.65× against G0.
Relative to both generational controls, more frequent old work
raises P99 and lowers P99.9.

| 8 MiB, ms | Frame GC P99 | P99 factor | Major n / P99 / max |
| --- | --- | --- | --- |
| G0 | .8467 → .1272 | 6.65 | 3,116 / .888 / 1.333 → 5,600 / .137 / .162 |
| G3 | .0106 → .1268 | .08 | 736 / — / 1.200 → 5,600 / .136 / .166 |
| Sync | .0086 → .1271 | .07 | 736 / — / 1.012 → 5,600 / .136 / .174 |

#### AWFY and other execution paths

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

| VM | G3 → G6 ms | G0 | G3 |
| --- | --- | --- | --- |
| Richards | 2196.23 → 2194.50 | +.25 (−.21 to +1.17) | −.02 (−4.13 to +.06) |
| List | 750.52 → 736.49 | +.27 (−.25 to +1.45) | −1.57 (−1.95 to +4.04) |
| DeltaBlue | 897.57 → 897.94 | +.80 (+.40 to +1.32) | +.13 (−.23 to +1.27) |
| Storage | 1014.60 → 1016.94 | −1.04 (−1.45 to −.88) | +.07 (−.26 to +.97) |

For GC costs take the median of three worker means over the six
complete intervals between seven sample records. Three additional
timer pairs per case and control, load 1.5–2.3. The last three
columns compare Sync → G6 per invocation. The clocks include
instrumentation.

| Timer case | G3 GC, ms | Sync → G6 GC, ms | Rooted polls | Young edges, M | Old edges, M |
| --- | --- | --- | --- | --- | --- |
| Havlak | 31.19 | 39.32 → 43.94 | 57.33 → 120.50 | 4.15 → 5.49 | 3.12 → 2.81 |
| Storage | 13.54 | 16.12 → 17.98 | 165.17 → 165.17 | 4.03 → 4.61 | .29 → .29 |
| DeltaBlue | 3.55 | 4.49 → 5.07 | 8.00 → 13.83 | .73 → .94 | .36 → .30 |
| CD | 2.17 | 2.37 → 2.63 | 55.33 → 55.33 | .50 → .57 | .05 → .05 |
| JSON | 5.08 | 5.71 → 5.95 | 19.50 → 45.17 | .26 → .31 | .03 → .03 |

On Havlak, opening Minor accounts for 1.17M young edge visits and
remark for .34M. The extra visits outweigh fewer old edges.
Storage completes 20.67 cycles at opening, adding .584M young visits.
Across the six complete intervals, the Havlak trace cost rose from
34.22 to 38.21 ms per invocation and storage from 4.98 to 5.59 ms.
Corresponding figures for Storage were 13.79 → 15.52 ms and
2.21 → 2.34 ms. G3 also differs in visitor, triggers and allocation.
The timer builds include diagnostic output, so the difference in
total elapsed time cannot be attributed to these phases alone.

**Short-lived objects and writes.** The first row pair uses one
ring slot and 16,384 allocations after 256 warmups. The second
overwrites 65,536 old parents each frame with no warmup. The
VM and tiered controls use 1 MiB, 1,024 slots, 4,096 allocations
and 128 warmups. These are ordinary builds. Report percent change
with the paired range and peak process RSS.

| Input | Control | Pairs × frames | Load | Elapsed Δ % (range) | RSS MiB |
| --- | --- | --- | --- | --- | --- |
| Short lived | G0 | 6 × 25,000 | 1.9–2.0 | −6.18 (−6.28 to −5.48) | 16.56 → 18.59 |
| Short lived | G3 | 6 × 25,000 | 2.0–2.8 | −.56 (−.93 to +.12) | 18.64 → 18.61 |
| Old stores | G0 | 10 × 1,024 | 2.0–2.0 | −1.88 (−3.17 to +.77) | 21.47 → 24.53 |
| Old stores | G3 | 10 × 1,024 | 2.8–3.0 | −.10 (−.47 to +.79) | 24.52 → 24.44 |
| VM | G0 | 4 × 1,500 | 2.3–2.3 | −3.02 (−3.25 to −2.90) | 14.39 → 19.42 |
| VM | G3 | 4 × 1,500 | 2.3–2.4 | +1.10 (+.88 to +1.72) | 19.66 → 19.50 |
| Tiered | G0 | 4 × 1,500 | 2.2–2.3 | −36.68 (−36.79 to −36.54) | 17.16 → 22.44 |
| Tiered | G3 | 4 × 1,500 | 2.3–2.3 | +.17 (−.11 to +.37) | 22.45 → 22.42 |

The old-store census recorded 65,536 first registrations, zero
subsequent registrations and no GC polls in the timed loop. Median
first batch / median later batch in µs against G0 was 87.21 / 83.54 → 270.00 / 81.65.
Against G3, 256.35 / 81.67 → 270.83 / 81.67. Only the first batch pays for
registration. The [mutation runs](#survival-mutation-and-fanout) include both
logging and subsequent scanning.

**Remaining AWFY.** Same checked eager JIT procedure, six pairs,
three warmups and seven samples. Batch load 2.5–2.7.

| Eager JIT | Sync → G6 ms | G0 | G3 | Sync |
| --- | --- | --- | --- | --- |
| Sieve | 29.43 → 29.37 | +.17 (−.03 to +.43) | +.19 (−.12 to +.53) | −.17 (−.48 to +1.15) |
| Mandelbrot | 39.02 → 39.05 | −.02 (−.16 to +.19) | −.20 (−.38 to −.01) | +.02 (−.09 to +.33) |
| NBody | 20.69 → 20.70 | +.04 (−.12 to +.32) | −.02 (−1.40 to +.29) | −.02 (−.17 to +.10) |
| Queens | 24.14 → 23.85 | +.41 (+.24 to +2.00) | +.40 (−.33 to +.65) | −1.21 (−3.19 to −.49) |
| Permute | 19.86 → 19.81 | +.57 (−2.27 to +.82) | −.18 (−2.49 to +1.36) | −.34 (−.48 to +.37) |
| Towers | 26.51 → 26.52 | +4.14 (+3.70 to +4.45) | −1.97 (−2.18 to −1.69) | 0.00 (−.23 to +.27) |
| Bounce | 21.26 → 21.29 | −1.02 (−2.44 to +.65) | +.29 (−.12 to +3.87) | −.06 (−.56 to +.61) |

**Generated store isolation.** Both arms use the G6 visitor and
G0's synchronous full collection growth formula. Their initial
threshold and floor are 2 MiB. The original G0 used 256 KiB.
Remove only the two [emission sites](../crates/kagari-codegen/src/compact/physical/access.rs)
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
work. [Towers](../benchmarks/suites/awfy/micro/towers.kgr) has four
source-level reference updates per disk move and 8,191 moves per
iteration. Its increase reproduces with the barrier alone. On
Havlak the smaller barrier change leaves most of the regression
unexplained. The full-only control omits incremental retracing.

**Emitted instructions.** Dump relocated Cranelift bodies separately
with `jit-call-controls,kagari-codegen-cranelift/jit-dump`, no
Runtime counters, on arm64. Compare the synchronous pair and G6.
Count the byte extents, indirect calls and single-register stack
accesses as in [G1](#g1-one-post-store-barrier), using LLVM 22.1.8.
All 689 functions in the synchronous build with barriers and
the final default matched byte for byte (363,020 bytes). Across
the [last emitter change](#independent-g6-reviews-and-local-acceptance)
VCode changed in 54 functions. Encoded instructions differed in
124 functions, including relocated calls. Sharing the zero gave
identical VCode to emitting it per test.
All 45 different instructions in that comparison were direct calls
in 23 Havlak bodies. The difference was ±72,237,056 bytes in the
relative target address.

Isolating the earlier removal of the Engine pool gave changes in
57 bodies. That deletion shifted [the live counter](../crates/kagari-runtime/src/heap/page.rs)
from 1,032 to 1,024 in this build. Check both VCode and every arm64
word. Only 65 load and 65 store displacements changed. Decode
the signed `bl` displacements from the instruction addresses.
In each comparison all 519 direct calls resolved to the same IDs via
the per-image [maps](../crates/kagari-codegen-cranelift/src/dump.rs).
Rebuild native artifacts for the changed allocation layout. The
[lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs)
reads process-local offsets. KBC and ABI identifiers stay unchanged.
The table isolates the barrier using the synchronous pair.

| Program | Bytes | Indirect calls | Stack accesses |
| --- | --- | --- | --- |
| Richards | 27,696 → 31,460 | 142 → 194 | 287 → 312 |
| List | 13,504 → 13,504 | 78 → 78 | 138 → 138 |
| DeltaBlue | 131,288 → 135,124 | 748 → 806 | 1,870 → 1,909 |
| Towers | 12,104 → 13,588 | 49 → 69 | 116 → 146 |
| Havlak | 157,404 → 160,964 | 890 → 936 | 2,668 → 2,680 |
| Field mutation | 576 → 660 | 2 → 3 | 3 → 8 |
| Ring churn | 708 → 784 | 3 → 4 | 9 → 11 |

The field store still uses `str`, `ldrb` and `tbnz` on bit one.
The large array path uses the checked length to address its tail,
shifts the index right by six, writes the card byte and tests
bit zero before requesting a registration. Repeated writes skip
the registration, preserving the card update.

#### Arena, reload and sustained execution

Four eager JIT actors × 1,024 players after 512 warmup frames.
Publish every 2,000 measured frames on the reload arm. Each
series covers 100,000 measured frames per side.

| Input | Control | Pairs × frames | Load | Elapsed Δ % (range) | RSS MiB | Frame GC P99.9 / max, ms |
| --- | --- | --- | --- | --- | --- | --- |
| Steady | G3 | 4 × 25,000 | 2.0–2.2 | −.68 (−.97 to −.46) | 42.22 → 42.28 | .125 / .257 → .099 / .281 |
| Reload | G3 | 4 × 25,000 | 1.9–2.1 | −1.11 (−4.12 to −.72) | 42.91 → 42.91 | .127 / .274 → .099 / .224 |

Only 384 G6 Major polls per case. Whole-frame P99.9 / max in
ordinary builds was .136 / .204 → .110 / .214 ms. With edits it was
.156 / .370 → .173 / .366 ms. Median / maximum publication across
48 edits per side .870 / .990 → .843 / 1.042 ms. First frame
after adoption .053 / .360 → .052 / .366 ms. Median
installation 48.89–49.15 ms across lanes.

Eight more ordinary pairs per comparison. These report
whole-frame tails, including the first frame after each publication.

| Input | Control | Load | Elapsed Δ % (range) | RSS MiB | Frame P99.9 / max, ms | Publication P50 / max, ms |
| --- | --- | --- | --- | --- | --- | --- |
| Steady | G3 | 2.9–3.2 | −.54 (−.99 to +.95) | 42.27 → 42.77 | .122 / .191 → .114 / .259 | — |
| Reload | G3 | 3.0–3.2 | −.69 (−1.60 to −.13) | 42.58 → 43.14 | .155 / .444 → .174 / .392 | .867 / .954 → .867 / 1.000 |
| Steady | Sync | 2.8–3.0 | +.06 (−1.49 to +1.72) | 42.44 → 42.59 | .123 / .218 → .109 / .233 | — |
| Reload | Sync | 2.7–2.8 | +.28 (−3.63 to +1.22) | 42.86 → 42.73 | .138 / .443 → .172 / .375 | .856 / 1.098 → .845 / 1.016 |

**Retained tasks.** Run the lifetime check described below with
and without its two edits in each epoch on G6. Increase revision V
starting at zero on every publication. Set power to 7 + 2 × (V mod 13)
and the queued and suspended body constant to 10,000 × V. Verify
against the corresponding revision. Time every actor call including
the first. Separate queue drive plus first literal access and source
publication from tick time. Four alternating pairs per cadence, no
warmup, load 1.7–2.7. Report median process tick P99.9 and worst tick.

| Edits | Tick elapsed Δ % (range) | Tick P99.9 µs | Max ms | RSS MiB | Publication total per worker, ms | Adoption P50 µs |
| --- | --- | --- | --- | --- | --- | --- |
| 512 | +7.37 (+6.72 to +7.91) | 130.19 → 131.08 | 1.182 → 1.133 | 155.86 → 165.61 | 1,455 | .98 → 7.02 |
| 1,536 | +15.52 (+15.17 to +15.55) | 129.81 → 132.38 | 1.145 → 1.235 | 147.66 → 168.12 | 3,950 | .96 → 6.88 |

Tick changes include new code behavior and cold calls.
Use the identical edited program across collectors below to
isolate the cost of collection.

**Same edits across collectors.** Four ordinary process groups per
input with G0, G3, Sync and G6. Rotate the starting version and
reverse alternate orders. Load 1.7–2.9. Arrows show Sync → G6.
The paused calls retain old bodies in every arm.

| Epochs, edits | G0 Δ % | G3 Δ % | Sync Δ % | RSS MiB | Tick P99.9 µs | Max ms | Publication ms | Adoption P50 µs |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 256, none | −29.62 (−31.01 to −28.00) | −2.26 (−12.88 to −1.07) | −.69 (−9.75 to +1.78) | 164.94 → 154.80 | 26.54 → 129.79 | 10.52 → 5.12 | — | .96 → .98 |
| 256, 512 | −26.24 (−26.74 to −25.97) | −1.77 (−2.44 to −1.40) | +.02 (−.51 to +.32) | 173.27 → 165.62 | 28.94 → 130.67 | 3.73 → 1.20 | 1457 → 1465 | 7.00 → 7.02 |
| 768, none | −29.27 (−29.98 to −28.38) | +.06 (−.60 to +2.35) | +1.03 (−.22 to +3.31) | 162.55 → 147.36 | 25.00 → 130.19 | 3.49 → 1.26 | — | .96 → .96 |
| 768, 1,536 | −24.83 (−25.36 to −24.74) | −1.11 (−2.36 to −.79) | −.09 (−1.05 to +.71) | 182.64 → 168.17 | 52.06 → 132.62 | 3.99 → 1.19 | 3926 → 3924 | 6.79 → 6.83 |

**Sustained server.** Run the ordinary [game tick](../benchmarks/examples/game_tick/main.rs)
example with four actors, 128 players, one million ticks, seed
271. Use four G0 / G3 / G6 triples per route, then one residency
run per build. Rotate the first collector and reverse alternate
triples. Load 2.3–3.2. Match every score, read, commit and terminal
state to Rust. Exclude the first tick and 16,384 warmups. Time the
remaining 983,615 ticks. With cancellation instrumentation off, G6
recorded 4,000,000 JIT entries, 4,000,001 through Host scopes.
The 64-tick route probes saw no interpreted frames. Times and
memory below follow G0 / G3 / G6 order.

| Route | Median seconds | G6 vs G0, % | G6 vs G3, % | Median P99.9 µs | Maximum µs | Peak RSS MiB |
| --- | --- | --- | --- | --- | --- | --- |
| JIT | 3.812 / 3.816 / 3.812 | −.07 (−.09 to +.23) | −.07 (−.33 to +.16) | 10.31 / 9.83 / 10.48 | 90 / 84 / 92 | 62.09 / 62.52 / 62.28 |
| Scoped Host | 5.746 / 5.745 / 5.736 | −.17 (−.66 to +.06) | −.32 (−.50 to +.11) | 16.77 / 17.77 / 16.83 | 157 / 202 / 166 | 63.11 / 70.73 / 70.62 |

G6 median engine / export / load and bind / actor setup took
7.24 / 47.57 / 3.68 / .41 ms on JIT and 7.20 / 46.36 / 3.57 / .39
ms on Host. With .1 s RSS sampling, G6 quartile medians were
36.31 / 47.67 / 59.12 / 62.22 MiB on JIT and
44.31 / 54.48 / 64.44 / 70.50 MiB on Host. The benchmark retains
30.52 MiB of scores and times through output. The first quartile
Host medians in G0 / G3 / G6 order were
36.78 / 44.20 / 44.31 MiB.

#### Survival, mutation and fanout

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

#### Limits, large replacements and external roots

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

**Memory at replacement.** For 32 + 8, G5's 1,304.03 MiB became
128.03 MiB on the same 160 frames, compared to 88.03 MiB on G3.
Each G6 process completed 20 cycles in 160 frames or 150 cycles
in 1,200 frames. The peak held at 128.03 MiB. At 150 + 8,
G6's faster completion costs about 241 MiB of peak RSS over
Sync. In the longer comparison with G3, four of 32k G6 frames
reached 2 ms. The worst took 3.307 ms, including 3.302 ms of
marking on 589,824 edges. Before removing the pool, three frames
reached 2 ms, the worst with 8.108 ms of marking on 540,672 edges.
At 32 + 64, G6 completed 7,000 old cycles vs 20,996 Sync full
traces. Frame GC P99.9 of 3.677 ms and Major P99 of 3.581 ms
reflect the choice to repay committed work promptly. The 13.669 ms
maximum included 13.576 ms of marking with an 86-step allowance.

A 49 MiB quota can fit the 32 MiB graph and only two 8 MiB
arrays. The current array must stay live through allocation.
The older one has already survived a Minor. Reclaiming it
requires an old liveness decision. Of 21,000 frames, 20,996
needed old work on each side including 20,992 G6 full traces.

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

Each worker finished 525 cycles on the long 128-byte input.
Every allocation occupied a 256-byte slot. Count pages lost
between an all-surviving Minor and the following full trace on
Sync, or sum releases from G6 sweep slices. Visits per worker
changed little, 6,879,974 → 6,880,112. Detachments rose
1,788,526 → 2,864,840, leaving 4,232 → 2,322 pages attached at
the last recorded stop. Detached pages need replacement outside
collection. Mean storage time grew 189.77 → 259.66 ms, total GC
+23.61% (+19.61 to +27.73). Throughput fell **12.17%** (11.16–12.98%)
against Sync. This exceeds the ordinary 8% target. The
[spare and ordering trials](#controls-excluded-from-the-default)
did not justify another retention policy.

With 524,288 leases in the G3 comparison, 180 G6 frames reached
2 ms at eight bytes, 5,815 at nine bytes with a 128 MiB quota.
In the latter case the slowest 21 averaged 253,664 releases,
524,287 root visits and 124 polls, 3.966 ms in storage and
1.416 ms on roots. Short pauses can add up to a long frame.

**Work and charge.** Charge is the maximum observed at stop
entry and, where available, at shutdown. It excludes collector
scratch. Report the highest G6 committed
overshoot and step allowance per poll. A catch-up poll receives
more than one allowance.

| Case | Control | Charge MiB | Frame GC P99, ms | Full traces | Catch-up n / P99 / max, ms | Peak debt MiB | Steps |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 524k ring | G3 | 326.11 → 337.85 | 1.536 → 1.509 | 124 → 0 | — | 0 | 1 |
| 262k parents | G3 | 158.11 → 158.11 | .616 → .495 | 40 → 0 | — | 0 | 1 |
| Fanout 159 long | Sync | 156.81 → 157.75 | .012 → .391 | 84 → 0 | — | 0 | 1 |
| Fanout 151 | Sync | 151.00 → 151.00 | 2.097 → 49.640 | 208 → 212 | — | 0 | 1 |
| 150 + 8 | Sync | 238.11 → 478.11 | 16.874 → 1.489 | 1600 → 0 | — → 7,426 / 1.519 / 1.911 | 8.25 | 12 |
| 32 + 8 | G3 | 88.03 → 128.03 | 4.017 → 1.398 | 800 → 0 | — → 1,800 / — / 1.461 | 8.25 | 12 |
| 32 + 8 at 72 | G3 | 64.03 → 64.03 | — → — | 212 → 208 | — → 8 / — / 1.473 | 8.00 | 11 |
| 32 + 8 at 49 | Sync | 48.03 → 48.03 | 3.743 → 3.736 | 20996 → 20992 | — | 0 | 1 |
| 32 + 64 | Sync | 160.03 → 352.03 | 3.727 → 3.565 | 20996 → 0 | — → 7,000 / 3.609 / 13.669 | 63.75 | 86 |
| 524k × 8 B | G3 | 22.00 → 33.00 | 14.834 → 1.992 | 1500 → 0 | — | 0 | 1 |
| 8 B at 20 | G3 | 20.00 → 20.00 | — → — | 60 → 60 | — | 0 | 1 |
| 9 B at 128 | G3 | 24.00 → 37.92 | 15.207 → 5.181 | 1872 → 0 | — | 0 | 1 |
| 32k × 128 B | Sync | 28.00 → 28.00 | .519 → .503 | 2100 → 0 | — | 0 | 1 |

#### Long-run memory

**Last root removed.** Release a 150 MiB graph and 1,048,576
modified parents. Make 16,384 JIT allocations per frame, 50k frames
without warmup. Verify every result against the last-index formula.
Run three ordinary and three diagnostic workers at load 1.3–4.4.
Each trace reached 1,577,008 bytes in frame 765. Sweep ended at
766. At 767 Minor left 96 bytes and released the 2,097,152-entry
parent log. At the last stop its capacity was four, charge
128 bytes and attached pages 2,121,728 bytes. During measured
frames the longest individual step lasted 5.4856 ms and the longest
rooted pause 5.4859 ms. During setup these maxima were 7.340 and
7.423 ms. Each diagnostic run ended at 224 bytes.
Ordinary RSS sampled at about 50 ms intervals
peaked at 213.75 MiB. Medians of the last five samples were
154.80–157.16 MiB. Reclaimed objects and detached pages can
remain resident in the system allocator.

In longer ordinary G6 arena runs (same actors, 500k frames after
512 warmups, load 3.7–4.0), each actor reached 500,512 native
entries without updates and 998,512 with 249 updates. Whole-frame
P99.9 / max was .158 / .309 and .165 / 1.054 ms respectively.
First and final RSS samples after setup were 42.08 → 57.14 MiB
and 42.23 → 57.17 MiB. The measurement driver alone fills a
15.26 MiB sample vector over 500k frames. All RSS figures include it.

**Process sampling.** One ordinary G3 and one G6 process per
input. Alternate which runs first. Equal checksums across each
frame sequence. Sample RSS with `ps` about every .1 s, 56–216
observations per process, load 2.6–3.8. Compare the first and last
quartile medians, including startup and shutdown. The peak column
uses the largest sample. The paired tables use OS high-water marks.
Use 2,048 warmups on both graphs and the parent writes, zero elsewhere.

| Workload, measured frames | G3 first → last, MiB | G6 first → last, MiB | Peak G3 → G6, MiB |
| --- | --- | --- | --- |
| 150 MiB, ring 1,024, 320k | 178.39 → 186.06 | 178.78 → 186.48 | 187.14 → 187.56 |
| 150 MiB, ring 524,288, 120k | 356.30 → 359.14 | 368.67 → 371.53 | 359.67 → 372.08 |
| 524,288 leases, eight bytes, 1,400 | 139.23 → 139.28 | 92.91 → 93.17 | 139.28 → 93.17 |
| Same, nine bytes under quota | 128.41 → 128.41 | 167.42 → 167.44 | 140.12 → 191.03 |
| 150 MiB, replace 8 MiB, 8k | 339.11 → 339.30 | 499.50 → 499.69 | 339.33 → 499.72 |
| 150 MiB, 262,144 parents, 120k | 191.52 → 194.34 | 183.27 → 186.12 | 194.80 → 186.69 |
| 150 MiB fanout, 100k | 423.25 → 2038.23 | 185.92 → 188.27 | 2263.75 → 188.66 |

The result vector alone grows 7.32 MiB between quartile midpoints
on the 320k graph (32 bytes per frame). On fanout, G3 touches
up to 50 MiB of temporary pointers per full walk. Its final sample
was 185.19 MiB. The peak is consistent with worklist growth and
delayed allocator release. The short lease and replacement series
show higher steady costs on some sizes. These observations cover
the indicated durations only.

**Repeated release.** On the same actor repeat the 150 MiB drop
setup 24 times, with 1,048,576 parents, then 2,048 frames at 16,384
allocations per frame after each release. Check graph identity,
every churn result, the final ring and 2,049 JIT entries for the
release and churn. No explicit GC. Sample RSS at each boundary
with `ps`. Rotate three ordinary G3 / Sync / G6 process triples,
load 1.9–3.8. Report medians across processes
for the first and last six rounds, and largest OS peak in MiB.
This is a residency check only.

| Collector | Before release | After 2,048 frames | Peak RSS |
| --- | --- | --- | --- |
| G3 | 269.22 → 433.44 | 242.70 → 435.44 | 451.59 |
| Sync | 253.15 → 369.62 | 249.13 → 371.62 | 379.67 |
| G6 | 210.09 → 212.12 | 218.09 → 220.12 | 224.12 |

On G6 after the first drop, RSS was about 152 MiB. It rose on the
second round and stayed near 218–220 MiB through actor destruction.
In separate timer runs with unlimited and 192 MiB heaps, each
round reached 64 charged bytes. Its last stop left 96 / 144 bytes,
4 parent slots and 2,113,536 / 2,121,728 bytes of attached pages.
After remaining allocations and final verification, shutdown charge
was 176 / 24,640 bytes. Peak charge at stops was 188,862,640 bytes
in both, with 552 / 504 incremental finishes and zero full traces.
An ordinary 192 MiB worker peaked at 222.09 MiB, load 2.6–2.7
for these three processes. Resident pages can outlast the actor.

#### Offline execution

Discard early shared-directory LLVM comparisons. Preserved source timestamps
let Cargo reuse the wrong executable. In one run Sync matched G3's
hash and in another recorded 150 incremental finishes over 1,200
replacements. Build in fresh separate workspaces. Check hashes and
actual phases for each collector, as for the ordinary JIT comparisons.

Follow the [LLVM producer test](../benchmarks/examples/llvm_ir/tests/windows.rs)
to run the same verified graph and pressure modules locally. Start
with G3 sources and substitute each of the three Runtime variants.
Keep the [store lowering](../crates/kagari-codegen/src/compact/physical/access.rs)
identical across all three. Project each body, emit with
`Unsupported::Interpret`, verify with LLVM 22.1.8 `opt -verify-each`
and `default<O2>`, then use Clang `-O2 -S -fstack-usage` and
`-shared` on the local C ABI. Check emitted IR, optimized IR,
assembler and disassembly for equality across collectors. Inspect
the [static stack reports](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.8/llvm/lib/CodeGen/AsmPrinter/AsmPrinter.cpp#L1552-L1601)
and prologues. These bodies have static frames of 0–112 bytes
and no direct native callees. Count four bytes per arm64 instruction
and at least 16 bytes per entry frame. Install the selected entries
with their projected root maps and a shared library owner through
`Engine::link_aot` in static mode. No production loader change.
These checks exercise real offline code on arm64. Windows x64
DLL execution still needs CI.

14 of 15 graph functions and 18 of 20 pressure functions are
selected. The cold graph check can enter the interpreter after
timing. In short VM and AOT controls on G3, matched and G6, with
and without timers, verify each result, final graph and route.
Three warmups plus 48 frames give 51 AOT entries for churn and
153 for rewrite including nested churn and mutate. Nine replacements
give ten entries including [first access](spec/module-activation.md#lazy-static-activation)
to `BUFFER`. No JIT or interpreted entries inside those
AOT intervals. The long runs use ordinary counters without backend
observation and exclude installation, setup and verification.

**Evidence across the emitter change.** Reuse the long series
from before narrowing the flag tests. The new emitter shortened
raw IR by 143 bytes per module but reproduced all six dynamic
libraries byte for byte. KBC, selection, symbols, stack and
entry-size reports, Runtime and driver sources also matched.
Repeat all 36 short checks with freshly built workers. Entry counts,
checksums and 6,422 records including phases, charge and work
matched after excluding clock fields. The Rust executables have
different hashes. The long timings below describe the original
workers running those identical offline libraries.

Four groups of three processes per input and build. Reverse every
other group and rotate the starting collector after two groups.
Check exact entries including warmup, frame sequence, result and
final identities. Each graph has 1,024 ring slots and 16,384
allocations per frame. The write case uses one ring slot, 65,536
parents, a priming churn and 16,384 writes per frame. Use 25,000
frames after 256 warmups at 8 MiB or 2,048 at 150 MiB. The
replacement case uses 32 MiB plus one 8 MiB array per frame,
1,200 frames without warmup. Check all 1,828,800 measured results
from 96 processes. Six distinct worker hashes and the same checked
modules. For each timed input require a full collection on both
synchronous controls and completed marking and sweep on G6. Arrows
show Sync → G6.

| Local LLVM | Load | G3 Δ % | Sync Δ % | RSS MiB | Frame GC P99.9 / max, ms | Major polls | G6 Major P99, ms |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 8 MiB graph | 1.6–7.3 | −.37 (−.89 to −.19) | −.20 (−.53 to +.13) | 25.02 → 24.98 | .9420 / 1.1698 → .1383 / .2703 | 736 → 5,600 | .1421 |
| 150 MiB graph | 1.7–3.1 | +.08 (−.97 to +.10) | −.03 (−.69 to +.83) | 172.22 → 172.75 | .0302 / 18.0625 → .1578 / .4033 | 40 → 5,880 | .1662 |
| 150 MiB writes | 1.3–4.1 | +.11 (−.26 to +.62) | +.83 (+.40 to +1.52) | 173.62 → 173.38 | .2840 / 18.2890 → .4705 / .6774 | 44 → 6,000 | .4781 |
| 8 MiB replacement | 1.8–2.1 | −29.49 (−29.63 to −29.37) | −55.43 (−55.76 to −55.34) | 74.75 → 139.02 | — / 3.8077 → — / 1.5725 | 1,600 → 2,400 | 1.4034 |

At 150 MiB, median elapsed 32.196 → 32.257 s with installation
5.62 → 5.51 ms and setup 583.29 → 578.32 ms excluded. Peak
sampled charge 156.81 → 157.32 MiB. Only 40 of 100,000 graph frames
include a synchronous Major, fewer than one per thousand.
Replacement has only 4,800 frames per arm. Frame GC P99
3.6015 → 1.3955 ms and peak charge 64.03 → 128.03 MiB.

At 150 MiB the worst G6 graph pause included a 17,408-edge
mark step, closing work and a .334 ms sweep. The longest write
pause combined a .124 ms mark step with .553 ms of Minor work.
All 40 Sync Major pauses on the graph and 44 on writes exceeded
2 ms. No G6 frame on either input spent 2 ms in GC.

In ordinary builds graph whole-frame P99.9 / max at 150 MiB
changed from 1.510 / 19.330 to 1.506 / 2.360 ms. Four G6
workers recorded 0 / 1 / 1 / 0 frames ≥2 ms. Neither index
(5,216 or 22,379) involved a collection in the corresponding
timer run. On the first reviewed build a worker had a 33.044 ms
frame with just .010–.020 ms of Minor in the separate timer
runs at that index. Separate runs cannot attribute the stalls.

**Mixed execution on arm64.** Use the [two-module fixture](../crates/kagari/tests/fixtures/aot/root.kgr)
and [unoptimized Compact producer](../crates/kagari/src/aot/compact/tests.rs).
Emit in the same directory to avoid path bytes in KBC. Use one
verified KBC and nine bodies with 32–80 byte static frames and
no direct native callees. Comparing the final flag test with the
reviewed emitter, the IR changed but the KBC, entry selection,
static frame report and arm64 text section matched. With
`gc-stress,gc-stats` check actual routes on VM, AOT, VM calling
AOT and AOT calling VM. Each failure followed by retry on the same
actor returned 42 on all four routes.

| Operation | Failure | Retry and independent stress checks |
| --- | --- | --- |
| `cards(1024)` | Allocation at 8,704 bytes | `cards(128)` uses rows 63, 64 and 128. Six young commits, one in Mark and three in Sweep. |
| `pressure(2048)` | `consume` word 2 at 14 KiB | At 1,024 both argument and caller array survived. Nine collections across failure and retry, seven young. |
| `advance` | Bounds at word 35 before write | 12 / 6 / 14 / 6 young commits left 256 bytes each. With ordinary pacing, retained 896 / 448 / 960 / 448 bytes. |

**Retired code on arm64.** Use the final build with the [closure patch](../crates/kagari-runtime/src/vm/tests/jit/aot.rs)
and an actual library owner in an isolated test. An initial probe
incorrectly treated the complete LLVM module as reloadable. Static
optimization had folded the old call to 7. The old closure assertion
failed as it expected 9. Discard that harness. The [LLVM product](spec/aot.md)
is static. All timed LLVM runs use static installation.

Instead emit just the old captured body. Check its indirect Runtime
call, single entry and 48-byte static stack. Use its projected root
map at the test's reloadable image boundary. Publish and adopt once in Mark
and once in Sweep with stress at every poll. Over the next 128 text
allocations, 84 / 78 Minors ran during marking and 40 / 45 during
sweep. Check a weak library owner at every step. The old native closure
called the replacement function (9), the new closure returned 12.
Only the old closure entered offline code. After dropping it at Idle,
the first run released the library after 19 polls. In the second,
force retirement reservation to fail during Mark. Verify the owner
is still alive in Idle, retry immediately and observe release after
18 further polls. Both releases occurred during incremental processing,
before the explicit final trace. Verify the surviving closure again,
drop the remaining leases and check zero final charge. The optimized IR and assembly matched the
first reviewed build. This checks Runtime ownership. Windows product and loader checks remain in CI.

#### Decisions from paired controls

The following trials isolate design choices on the same checked
inputs and toolchain. They include intermediate builds. Use the
[primary graph](#primary-graph-and-mixed-lifetimes) and
[other routes](#awfy-and-other-execution-paths) for acceptance.

**One publication.** Like [Lua 5.4.9's final marking](https://www.lua.org/source/5.4/lgc.c.html#atomic),
finish only after closing the mutator interval. A successful opening or
closing Minor has drained pending root releases and installed occupancy.
Nothing can allocate or register a root before Finish. A last drop on
another thread can only reduce reachability. It can wait for the next
insertion or consuming trace. This removes one sweep of the allocation
classes and, for a slab with leases, a second release-queue lock per
Major. Keep fresh root discovery on explicit collection, every Minor
and the independent check at both commits.

**One wakeup.** [Lua 5.4.9](https://www.lua.org/source/5.4/lgc.c.html#incstep)
converts work into allocation credit. [Go 1.24.0](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgcpacer.go#L508-L546)
and [its sweep pacer](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgcsweep.go#L826-L885)
relate remaining work to allocation. [V8 in Node 22.14.0](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/heap/incremental-marking.cc#L731-L750)
also advances on allocation. A Kagari poll uses the excess D already
committed beyond the previous wakeup. With S = 256 KiB, the credit
is at most S + floor(D / 3S) × 3S, and sweep can lower it further.
Credit minus D therefore never exceeds S. The old intermediate ceiling
at live + S was redundant on discovery. Apply the earlier of young
pressure and the adjusted live charge once, using saturating arithmetic.
No allocation counter on stores or reservation hits.

Compared old and new bounds under 5,598,774 combinations including
exhaustive nine-bit live charges and debts and 32/64-bit boundaries.
A test that called the internal marking step directly missed the poll
after the move. Drive the retry through [a real allocation](../crates/kagari-runtime/src/heap/collection/tests.rs)
after a failed suspension. Check one byte below and at the step limit,
the generated reservation ceiling, the eventual burst and both ends of
the array. [String construction](../crates/kagari-runtime/src/vm/strings.rs)
also derives lengths at the writer. Only a join carries a computed
length. Keep the distinct cancellation points for prepared text,
Host snapshots and joins.

**Progress and memory.** The 16-step cap accumulated 928 MiB of
managed charge after six 64 MiB replacements over 32 MiB live.
For each 768 KiB of excess allow another 49,152 old slots or 2,048
owners. The marking rate is one slot per 16 bytes.
Credit at most a quarter of examined bytes during sweep. Crediting
half on 20-byte individual objects lowered frame GC P99 from 5.341 to
4.230 ms in two 1,024-frame pairs but raised elapsed 2.9%, total GC
1,371 → 1,540 ms and RSS 190.9 → 198.2 MiB. Stay with a quarter.

[Go's minimum goal](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgcpacer.go#L1123-L1135)
avoids frequent small cycles. A 16 MiB minimum for both triggers reduced
Havlak visits from 8.74M to 7.44M and frame publications from 225,126 to
212,762 in a census. Misses rose 12,291 → 13,040, peak sampled charge
21.54 → 23.72 MiB. Halving the retained-growth interval gives room for
promotions during Mark. Saving the opening charge until Major commit
required two rollback counters and raised Storage elapsed 13.15% over
three pairs. Count through commit. At 150 MiB and high survival an
earlier trigger reduced RSS 527.86 → 418.80 MiB. In step trials,
32,768 / 49,152 / 65,536 slots gave .094 / .129 / .168 ms mixed frame
GC P99 and 414 / 369 / 344 MiB RSS on the wide ring. Keep the middle
step and the independent hard limit.

**Traversal.** [V8 chunks](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/heap/marking-visitor-inl.h#L385-L410),
[Go oblets](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgcmark.go#L1312-L1331)
and [OpenJDK 21.0.8 G1 full marking](https://github.com/openjdk/jdk21u/blob/jdk-21.0.8%2B9/src/hotspot/share/gc/g1/g1FullGCMarker.inline.hpp#L146-L157)
split wide owners. Process children before resuming a tail even during
emergency recovery. With 6,553,600 one-edge wrappers over one child
at a 151 MiB quota, a fresh trace used at most 1,026 queued pointers
and one suspended tail. Four pairs at load 8.2–9.1 reduced peak RSS
832.19 → 178.28 MiB, elapsed +3.90% (−.15 to +4.68), maximum full
pause 53.48 ms. Splitting into two specialized loops cost 4,296
versus 3,752 bytes on arm64 for marking and advancement. Six Storage
pairs showed no clear benefit. Keep one loop with an optional budget.

[OpenJDK's visitors](https://github.com/openjdk/jdk21u/blob/master/src/hotspot/share/gc/g1/g1OopClosures.inline.hpp#L195-L217)
and [Go's first visit](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgcmark.go#L1500-L1520)
avoid generic work on every edge. Test marks before writing them,
share the first-visit hook for blocks and pages and choose a worklist
only for a new object with edges. This avoids 6,553,599 writes to the
shared child. Three pairs each on aliases and distinct leaves gave
1.000× (.983–1.001) and 1.003× (.995–1.005). No throughput claim.

**External handles.** [V8 young handles](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/handles/global-handles.cc#L573-L585)
record new roots and [Go](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgcmark.go#L244-L263)
splits root work. Kagari leases have immutable targets. Use one
conservative insertion interval and step through the original slab
by index. With 524,288 leases and 65,536 replacements per frame,
two 1,024-frame pairs reduced eight-byte frame GC P99 from 4.130 to
1.905 ms. Ordinary elapsed fell 3%, RSS 96.4 → 101.2 MiB.
The independent finite model over three indices, two objects and a
literal checked 49,847 states and 17,089 closures. It detected loss
after a failed trace cleared the interval, reuse behind the cursor
and extension beyond the original extent. The stress verifier still
checks every handle including aliases.

[Go's string allocator](https://github.com/golang/go/blob/go1.24.0/src/runtime/string.go#L290-L297)
uses ordinary pointer-free storage. Share placement for joins and
synchronous text, including the individual fallback. Retain the separately
owned Native builder until publication. Eight-byte snapshots previously
used a Rust block per object. Two 1,024-frame pairs on the same leases
gave .816× elapsed (.810–.821) and RSS 162.5 → 96.3 MiB. Finite heaps
keep exact admission. A nine-byte string still occupies a 20-byte
block at a finite quota. Limiting all heaps to exact fits cost 30.20%
and 23.63% at 9 and 72 bytes over three 1,024-frame pairs.

**Hard pressure.** [V8](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/heap/heap-allocator.cc#L66-L126)
can retry the requested generation. In Idle, try one Minor when the
committed baseline could fit beside the request and even full promotion
would leave Major below threshold. Recheck the exact charge. A dead
old parent may keep the only reclaimable young child. In that case
fall back to fresh full collection before denying admission. At 151 MiB
quota, four 48-frame pairs cut full stops per worker 13 → 1 and elapsed
654.34 → 53.75 ms. Two 640-frame pairs gave 182 → 7 and 9,168.70 →
381.62 ms, RSS 176.33 → 176.66 MiB, load 5.1–8.0. At a 20 MiB quota
and 524,288 leases, four 190-frame pairs still needed all 60 full
stops and paid +1.21% elapsed (+.04 to +1.72). The [owner test](../crates/kagari-runtime/src/heap/tests/generations.rs)
forces retirement failure after promotion, checks the previous Minor's
commit and retries immediately.

**Sweep budget review.** [Lua 5.4.9](https://www.lua.org/source/5.4/lgc.c.html#sweepstep)
limits entries examined per sweep step. [Go 1.24.0](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgcsweep.go#L326-L367)
sweeps spans and accounts for returned storage. Kagari can count
owners without charging a second time for returning a block.
Test a single cap of 1,024 or 2,048 on the sum of examined
pages and individual blocks, with no change to the allocation,
marking or byte-credit rules. Derive released counts from
storage deltas in diagnostic builds. Compare both against the
two-limit build and measure the 128-byte case against Sync.

Keep one limit of 2,048 owners. This removes 21 effective Rust
lines, a shared budget type and a branch per examined owner.
Compared to examining at most 2,048 and releasing at most 1,024,
three pairs × 25k frames gave +.06% elapsed (+.05 to +.72) at
150 MiB and +.10% (+.03 to +.24) at 8 MiB. Frame GC P99.9
.166 → .164 and .136 → .136 ms. On the 524,288-slot ring,
three pairs × 20k gave +.24% (−.11 to +2.30), sweep P99
.116 → .186 ms and frame GC P99.9 1.536 → 1.532 ms, RSS
369.06 → 369.02 MiB. For nine-byte strings at a finite quota,
two pairs × 1,024 gave +.67% (−.31 to +1.64), 160,312 → 96,312
sweeps, sweep P99 .017 → .031 ms and frame GC max 5.523 →
5.670 ms. Load 1.4–2.2. A single limit of 1,024 increased sweep
counts to 192,624 on the latter input and doubled them on the
primary graph. The 128-byte comparison still cost +11.66% and
+10.89% elapsed against Sync at 1,024 and 2,048 respectively,
four pairs × 5,250 frames. Keep that regression visible.

**Publication control.** With triggers and both old sweep caps fixed,
remove redundant wakeups, Finish publication and extra text lengths.
Four paired Release processes per arm and input at load 1.5–4.8.
Elapsed changes were +.11% (−1.01 to +.80) at 150 MiB and −1.18%
(−5.68 to −.54) at 8 MiB over 25k frames, +.50% (−1.18 to +1.52)
over 1,024 large handle batches and +.31% (−.18 to +3.40) over 50k
small batches. At 150 MiB frame GC P99.9 changed .156 → .155 ms.
In six full AWFY pairs at load 2.8–3.3, Storage −2.00% (−2.79 to
−1.70), other medians −.36 to +.18%, range −1.47 to +9.65%.
Non-clock fields in both timed builds matched across 413,312 frames,
40,556 polls and 956 finishes per arm including warmup. Check order,
roots, edges, charge, dirty slots, releases, credit and final usage.

#### Allocation, VM and string placement

[Go 1.24.0](https://github.com/golang/go/blob/go1.24.0/src/runtime/malloc.go#L881-L905)
caches an allocation mask. Kagari's [active word](../crates/kagari-runtime/src/heap/page.rs)
already excludes frozen pages and incomplete slots. Only activation
compares page boundaries now. Stress reconstructs the word from
occupancy. On arm64 `Classes::allocate` lost a pair load, comparison
and branch, gained a direct jump and shrank from 1,004 to 992 bytes.
Class stride was still 72 bytes.

On the 1 MiB VM graph with 4,096 allocations, G6 previously added
4.83% elapsed over G3. Eight pairs per control, 128 warmups then
1,500 frames. Reversed builds gave +4.50% (+4.15 to +4.70) and
independent builds +3.46% (+3.23 to +4.34), load 3.2–34.1.
The 1,453 frame indices with no poll in either timer build showed
+4.55% and +3.52%, despite .06 ms less GC per worker. One ring
slot still gave +4.66% (+4.00 to +5.69). Existing links without
allocation gave 0.00% (−1.50 to +1.00).

Using only the active word changed elapsed as follows. The VM
load was 39.0–55.1 and the JIT load 11.6–36.6. Small differences
can also reflect code placement.

| Single change | Pairs × frames | Elapsed Δ % | Frame GC P99.9, ms |
| --- | --- | --- | --- |
| VM, 1,024 slots | 8 × 1,500 | −1.65 (−2.34 to +1.14) | — |
| VM, one slot | 8 × 1,500 | −2.68 (−4.06 to −2.41) | — |
| JIT, 150 MiB | 4 × 25k | −1.21 (−1.90 to −.17) | .169 → .167 |
| JIT, 8 MiB | 4 × 25k | −.37 (−.78 to −.13) | .139 → .137 |
| JIT, short lived | 4 × 25k | −.68 (−2.71 to +.89) | .023 → .023 |

On full AWFY, four VM pairs gave Storage −.57% (−1.09 to +.33)
and DeltaBlue +.33% (−.46 to +.45). Six eager JIT pairs gave
List +1.17%, Storage −.20%, Richards +.77%, DeltaBlue −1.50%
and Havlak −.67%. All five ranges crossed zero. Usual warmups
and samples for each backend, batch load 4.0–11.6.

**Independent builds before the lock change.** Rebuild G3 and G6
in fresh targets (′) and check worker and input hashes. Eight
alternating pairs per 1 MiB comparison and build type. Timed
workers agree on the poll indices per lane. Applying their union
to ordinary workers assumes the same placement. Report paired
elapsed Δ % and total GC per timed worker.

| Before → after | Load | All frames | No poll index | Poll index | Poll indices | Mean GC ms |
| --- | --- | --- | --- | --- | --- | --- |
| G3 → G6, reversed | 43.7–48.7 | +1.42 (+1.19 to +2.43) | +1.48 (+1.27 to +2.48) | +.02 (−.85 to +1.20) | 47 | 1.437 → 1.333 |
| G3′ → G6′ | 40.1–43.7 | +1.17 (+.90 to +2.05) | +1.21 (+.96 to +2.10) | +.13 (−1.54 to +.73) | 47 | 1.470 → 1.377 |
| G6′ → G6 | 37.2–40.1 | +.09 (−.18 to +1.04) | +.11 (−.12 to +1.03) | +.36 (−1.66 to +1.27) | 47 | 1.341 → 1.346 |
| G3′ → G3 | 32.6–37.2 | +.12 (−.78 to +.46) | +.11 (−.72 to +.39) | −.14 (−2.95 to +2.34) | 47 | 1.418 → 1.443 |

Repeat four JIT cases, eight pairs of full inputs after three
warmups, seven samples per worker, batch load 2.6–4.9.

| JIT | G3′ → G6′ elapsed Δ % | G6 → G6′ elapsed Δ % |
| --- | --- | --- |
| DeltaBlue | +5.58 (+4.51 to +6.78) | −.47 (−2.31 to +4.12) |
| Storage | +3.35 (+2.48 to +4.09) | +.32 (−2.91 to +3.02) |
| Towers | −.05 (−.75 to +.15) | −.16 (−2.62 to +.45) |
| Havlak | +8.32 (+1.93 to +10.48) | +.29 (−2.17 to +2.01) |

The JIT table repeats a run whose batch load log was overwritten
by a duplicate build request. That first run had eight pairs per
case. In row order the medians were +4.68 / +2.30 / −.19 / +8.60%
and +.20 / −.14 / +.15 / −.30%. Recheck all 128 VM processes
against the original input and eight worker hashes.

In a separate eight-pair VM replay at load 2.4–2.8, reducing the
1 MiB ring to one slot gave G6 +1.97% (+.45 to +3.25) against
G3. Updating existing links gave +.01% (−1.31 to +.66).
On the original 1,024-slot graph Sync cost +6.24% (+5.84 to
+6.86) against G3, despite mean timed GC falling from 1.393
to 1.216 ms. G6 cost −4.03% (−4.55 to −3.48) against Sync,
mean GC 1.240 → 1.311 ms. These very short loops remain sensitive
to differences outside the collector.

The two release binaries for Sync and G6 have the same arm64
opcode sequences for `construct_tail`, `next_slot` and `consume_slot`
(311, 238 and 17 instructions). Their addresses within a 4 KiB page
differ for the last two, 1,588 → 3,180 and 2,424 → 4,016 bytes.
The dispatcher has 1,218 instructions in each. This comparison
cannot separate placement from other whole-build effects.

**String copies.** The [VM checks pressure](../crates/kagari-runtime/src/vm/strings.rs)
before selecting the output slot. The remaining work reads rooted
inputs, copies bytes and checks cancellation. Only tests allocated
or collected during that copy. [Lua 5.4.9](https://www.lua.org/source/5.4/lstring.c.html#luaS_newlstr)
copies directly after allocation. [V8 in Node 22.14.0](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/heap/factory-base.cc#L885-L903)
excludes GC during initialization. [Kagari's writer](../crates/kagari-runtime/src/heap/strings.rs)
borrows the heap immutably until the copy finishes. Cancellation or
unwind in the last available hole leaves it free. A retained Native
builder still owns a block.

This removes a reservation field, guard, page search, rollback,
extra sweep mask and special page at freeze. Only one available
page can have young occupants. Derive its position from existing
boundaries. Class stride returns from 72 to 64 bytes on arm64.
Stress checks every young slot in the Minor range and reconstructs
the active word. Three isolated compile probes confirmed the heap
cannot be collected or mutated during copy (`E0596`) and the
writer cannot escape (`E0521`).

Repeat [G2's independent partition check](#g2-young-collection-and-synchronous-major)
for zero to nine pages over ordered cuts, full / partial / detached
outcomes and up to seven spares. Verify identity, holes, active
page, frozen membership and coverage over 220 attachments, 495
exhaustions, 178,544 Minor partitions, 904,772 full partitions
and 148,149 slices. Force errors before and during copy, panic,
word and page exhaustion and a poll freezing the last old hole.
Check charges, bytes, reuse and promotion while sweeping.

**Placement and copy costs.** Against active-word allocation, the
first shared writer (dynamic append callback) matched non-clock
fields over 440,648 frames, 294,344 rooted pauses and 210,636
sweeps per timed arm including warmup. Four pairs per input, eight
on VM, batch load 2.0–41.0. At 150 MiB × 25k frames elapsed changed
−1.07% (−1.22 to −.66), frame GC P99.9 .171 → .164 ms. With
524,288 slots × 20k, −.19% (−.28 to −.10), 1.566 → 1.574 ms.
VM +.49%, mixed +.34%, churn −.90%, 8 / 128 / 9-byte leases
−.60 / −3.42 / +1.13%. One 128-byte worker recorded nine frames
over 2 ms. P99.9 / max .762 / 1.505 → 1.123 / 10.706 ms over
21k frames. Sweep took 10.187 ms in the worst frame, cause unknown.

Use `benchmarks/tools/jit_pair.py micro --only string_concat`,
checked arithmetic, three warmups, eleven samples and 50,003 joins
of three fragments (KBC `5e6f445a86b735ca`). Passing the borrowed
destination directly changes seven indirect calls in the arm64
copy loop to `memcpy` stubs. Two build methods, fill and callback
shims total 3,656 → 3,468 bytes.

| Elapsed Δ % | Pairs | Load | VM | JIT |
| --- | --- | --- | --- | --- |
| Active word → callback | 10 | 2.5–2.8 | +1.91 (+.56 to +11.13) | +.46 (−.66 to +5.32) |
| Callback → direct | 12 | 23.1–46.2 | −3.76 (−7.67 to −2.77) | −1.26 (−4.22 to +.12) |
| Active word → direct | 12 | 23.1–46.2 | −1.90 (−3.99 to −.34) | −.84 (−3.92 to +.67) |

Compared to active-word allocation, direct copying gave −.95%
(−1.51 to −.69) in eight VM pairs at 1 MiB. Four pairs per lease
case, load 2.2–23.1. Eight bytes −1.78% (−3.61 to −.85), 128 bytes
−.19% (−2.71 to +1.11), P99.9 / max .735 / 1.174 → .740 / 1.265 ms
in the latter. Against the callback that case cost +2.03% (+.93 to
+3.37), .772 / 1.676 → .798 / 1.345 ms. Keep the direct writer
for the simpler lifetime and the measured join cost.

#### Actor-local pages

[V8 in Node 22.14.0](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/heap/memory-allocator.cc#L388-L405)
can release pages directly or keep suitable regular pages for reuse.
[Go 1.24.0](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgcsweep.go#L716-L731)
hands empty spans back to its own heap. Kagari has no separate runtime
page allocator. Its existing class partition provides bounded reuse
within an actor. Returning a vacant 4 KiB page used to take the Engine
lock even when the seven slots were full. The next request locked
again even if the pool was empty.

All comparisons in this section use the emitter before the
[byte tests](#independent-g6-reviews-and-local-acceptance) to isolate
page ownership. For the combined change see [independent repeats](#independent-repeats-after-simplification).

First isolate the lock and cache by leaving the optional pool absent
on the reviewed Runtime with root reuse. Use one shared program,
one JIT actor per thread, a start barrier after warmup and the slowest
elapsed time divided by total ticks. Require exact return values
and one JIT entry per tick. Use the existing checked Storage dev KBC
(30 trees), ten warmups, 400 ticks and six alternating pairs.
Bypassing the pool reduced elapsed time with eight actors by 26.10%
(24.29–27.50) and with 512 KiB per actor by 32.29% (31.75–33.38).
The latter peak RSS increased 23.05 → 26.72 MiB. Load 2.1–6.5.
One actor gave −1.63% and −1.18% respectively. In six pairs of the
longer official JIT benchmark, Storage instead cost 1.27% more
(.66–2.44). Over four pairs of 5,250 frames the 128-byte lease case
saved 2.06% (.67–2.33), with the same release counts.

Remove the pool entirely from Engine, both kinds of program, Runtime,
heap, allocation and sweep. The page owner now allocates and initializes
its own block. Dropping a detached page calls the allocator directly.
Reuse stays local under the existing G3 allowance. Keep the ability
to move the whole heap across threads. Test empty and excess page
release by counting remaining owners. A retiring Native payload
still allocates in a sibling heap and checks every detached header
during destruction, including after the first panic. Only the live
leaf page remains after the drain. An allocator need not return
the same address to the sibling.

In arm64 Release, `Classes::next_slot` went from 968 to 800 bytes
between neighboring symbols. The former 548-byte `Class::remove`
called the mutex and vector growth helpers. It is gone. Frozen sweep
now calls deallocation directly. The prior and new layouts show
the same distinction in both one- and eight-actor drivers.

The whole heap can move to another thread. An attempt to put `Send`
only on immutable strings failed at that test with `E0277`.
Retain the proof on `Block`. Moving the exclusive owner leaves its
bytes in place, Native payloads require `Send` and the allocator
accepts deallocation on another thread.

**Final deletion against the same source before deletion.** Rebuild
the earlier Runtime in a separate workspace. Check the input, symbols
and executable hashes for each arm. Repeat the same six pairs, then
use a separate build with clocks around each invocation. Report
median paired changes in inverse throughput, the largest process
peak from untimed workers and pooled tick P99 and maximum from
the clocked workers. Exclude installation (median 3.60–3.72 ms).
Load 14.4–20.5 without clocks and 10.4–23.6 with clocks. Each side
has 2,400 or 19,200 observations. The ticks include all execution.

| Storage actors, quota each | Elapsed Δ % (range) | Peak RSS MiB | Tick P99 ms | Max ms |
| --- | --- | --- | --- | --- |
| 1, unlimited | +2.10 (+1.80 to +2.75) | 18.98 → 18.89 | 3.608 → 3.773 | 3.796 → 4.709 |
| 8, unlimited | −24.39 (−26.21 to −23.71) | 115.58 → 74.55 | 8.223 → 4.595 | 13.959 → 12.695 |
| 1, 512 KiB | +1.68 (+1.42 to +2.26) | 14.58 → 14.44 | 7.782 → 7.943 | 8.319 → 8.196 |
| 8, 512 KiB | −30.69 (−32.48 to −29.39) | 26.23 → 27.92 | 15.283 → 9.651 | 17.748 → 22.182 |

On an 8 KiB actor, churn 256 nodes per tick with a one-node
graph and a single ring entry. Six pairs × 75k ticks per actor,
1,024 warmups, load 9.6–21.0. One and eight actors gave −.24%
(−.84 to +.13) and +1.89% (−4.42 to +8.58), tick P99.9
4.88 → 4.67 and 13.38 → 13.00 µs, maxima 35 → 42 and 216 → 69 µs.
Keep the deletion for simplicity and the multi-actor gains.
The 512 KiB eight-actor peak and maximum rose, and the two
single-actor Storage controls disagree on the sign. Avoid a
second path for single-actor Engines.

For the full JIT inputs compare the pre-deletion Runtime with
G6. Eight alternating pairs with three warmups and seven samples
per worker. Load 2.4–9.6 at batch boundaries. Elapsed rose 3.47%
(2.84–4.03) on Storage and 1.79% (1.58–2.25) on JSON. Changes
on Richards, List, DeltaBlue, CD and Havlak ranged from −.57%
to +.51% with each range crossing zero.

Repeat the [four lease controls](#independent-g6-reviews-and-local-acceptance)
with the root change in both arms. All non-clock fields matched
again over 333,288 frames per arm. In table order the median
paired elapsed changes were −.03% (−1.86 to +.56), +.36% (−.25
to +3.54), +.29% (−.34 to +1.55) and −.85% (−2.65 to +.69),
load 1.6–2.5.

#### Independent repeats after simplification

Rebuild the default and Sync in separate workspaces. A prime
marks a second build. Wide uses actor-local pages with the
earlier 64-bit flag tests. Check KBC and distinct
worker hashes. G6 Release SHA-256 prefixes `06ebf9be9f91` and
`13419a4b2c91`, Sync `d6ea3ed8970e` and `94d1a566ef9e`.
Alternate order in each series. Reverse worker arguments for the
matched graph and lease controls. Report paired changes and full
ranges in percent.

On the 1 MiB VM graph, eight pairs × 1,500 frames at load
3.0–3.2 gave +2.18% (+.77 to +3.47) against the independent
G3 build. The 47 poll indices accounted for 1.382 → 1.294 ms
of mean GC per timed process. The change outside those indices
was +2.17% (+.86 to +3.50). Comparing two builds of final G6
gave +.75% (−2.73 to +13.67), load 2.9–3.1. Keep the VM
regression visible. The time spent inside collection cannot
explain the difference.

Before narrowing the flag tests, repeat the six ordinary
[multi-actor pairs](#actor-local-pages) per case at load 10.4–35.8.
Deleting the pool saved 25.26%
(22.02–26.57) with eight Storage actors, 32.25% (30.28–33.07)
at 512 KiB each. Peak RSS fell 81.45 → 70.09 MiB without a limit
and rose 24.25 → 28.89 MiB at the limit. With one actor the signs
reversed, −1.93% (−2.82 to −.92) and −1.01% (−1.97 to −.60).
The 8 KiB graph gave −.27% (−1.01 to −.04) with one actor and
−1.23% (−10.95 to +3.65) with eight.

In the original eight-actor Storage processes, median involuntary
context switches from `/usr/bin/time -l` fell from 182,984 to 215
without a limit and from 542,134 to 1,398 at 512 KiB. Median system
CPU time fell from 2.755 to .105 s and from 7.550 to .090 s.
On the independent builds switch counts fell from 175,833 to
506 and from 517,916 to 1,118. These are whole-process counts
including startup. They support the lock contention explanation.

**Final actor check.** Compare the earlier pool with the final
emitter and actor-local pages together. A scratch driver lacked
per-tick output and tripped the sample-count assertion. Discard
that series. Use the same driver source in both arms and repeat
the six ordinary and six timed pairs, load 4.2–7.9 and 4.4–7.5.
Reconcile every tick count, input and worker hash. For the eight
actors at 512 KiB each the maximum rose despite the lower P99.
These maxima include script execution, scheduling and allocation.

| Storage actors, quota each | Elapsed Δ % (range) | Peak RSS MiB | Tick P99 ms | Max ms |
| --- | --- | --- | --- | --- |
| 1, unlimited | +3.72 (+2.84 to +4.88) | 18.92 → 18.86 | 3.674 → 3.854 | 4.104 → 10.616 |
| 8, unlimited | −23.89 (−26.03 to +20.80) | 84.28 → 80.58 | 7.858 → 4.906 | 10.863 → 8.188 |
| 1, 512 KiB | +1.18 (−1.80 to +2.04) | 14.78 → 14.45 | 7.925 → 8.033 | 9.126 → 8.682 |
| 8, 512 KiB | −31.28 (−31.73 to −29.71) | 23.06 → 27.67 | 15.420 → 10.327 | 18.342 → 56.512 |

On the 8 KiB graph, elapsed changed by −.56% (−.91 to −.31)
with one actor and −.70% (−7.24 to +5.47) with eight. Eight-actor
tick P99.9 was 13.75 → 13.63 µs and maximum 218 → 628 µs.

Run eight full JIT pairs per case with the same warmups and
samples as the primary comparison. Batch load 1.9–3.1. Isolate
narrow tests on both builds. The Towers medians reproduce the
initial saving. Storage saved less than in the initial trial.
Each range against the wide tests includes zero. Havlak, Towers,
DeltaBlue and JSON still cost more than G0 on both builds.

| Eager JIT | Wide → G6 | Wide′ → G6′ | G6 → G6′ | G0 → G6′ | Sync′ → G6′ |
| --- | --- | --- | --- | --- | --- |
| Richards | +.09 (−2.37 to +.23) | +.02 (−1.71 to +.45) | +.05 (−.13 to +2.02) | −12.13 (−14.81 to −9.48) | −.01 (−.20 to +.24) |
| List | +.06 (−.46 to +2.92) | +.09 (−.30 to +.40) | +.04 (−.28 to +.62) | −1.91 (−2.54 to +1.08) | +.07 (−1.07 to +.56) |
| DeltaBlue | 0.00 (−5.81 to +3.30) | +.06 (−.63 to +5.11) | −.22 (−26.63 to +.43) | +4.25 (+3.66 to +4.76) | +2.53 (−.62 to +6.24) |
| Storage | −.56 (−.81 to +.02) | −.31 (−.67 to +.11) | −.13 (−.73 to +.32) | −11.04 (−12.78 to −9.36) | +4.80 (+4.33 to +5.15) |
| CD | +.39 (−.34 to +1.21) | +.29 (−2.76 to +.87) | −.80 (−3.00 to +.30) | −13.43 (−15.90 to −12.92) | +.36 (−3.06 to +.92) |
| JSON | +.18 (−1.49 to +.69) | −.09 (−.41 to +.59) | +.02 (−.80 to +.40) | +1.50 (+1.21 to +1.72) | +.42 (−.09 to +1.46) |
| Havlak | −.58 (−2.62 to +4.72) | +.20 (−1.88 to +1.70) | −.45 (−2.86 to +1.02) | +16.30 (+4.94 to +18.70) | +4.61 (+2.72 to +6.95) |
| Towers | −2.04 (−2.15 to +.42) | −2.01 (−2.24 to +.73) | −.01 (−1.37 to +3.06) | +3.95 (+3.63 to +4.10) | −.06 (−.50 to +.01) |

Repeat the [150 MiB graph](#primary-graph-and-mixed-lifetimes)
and [128-byte leases](#limits-large-replacements-and-external-roots)
with six pairs × 50,000 and 5,250 frames respectively. Use the
same warmups. Take pause distributions from separate timed builds
of the matched pair. The independent repeats for VM, graph
and leases account for a further 148 workers, 900,000 ordinary
and 711,000 timed frames.

| Control → build | Load | Elapsed Δ % (range) | Throughput Δ % (range) | RSS MiB | Frame GC P99.9 / max, ms | G6′ Major n / P99, ms |
| --- | --- | --- | --- | --- | --- | --- |
| 150 MiB, Sync′ → G6′ | 2.8–9.3 | +.84 (+.26 to +1.36) | −.83 (−1.35 to −.26) | 178.80 → 179.36 | .033 / 37.325 → .164 / .837 | 17,640 / .175 |
| 128 B, Sync′ → G6′ | 3.2–7.0 | +13.08 (+10.24 to +15.94) | −11.56 (−13.75 to −9.29) | 45.80 → 46.05 | .675 / .920 → .666 / 1.106 | 12,588 / .507 |
| 128 B, G3′ → G6′ | 2.5–3.0 | +8.77 (+8.52 to +9.37) | −8.06 (−8.57 to −7.85) | 41.17 → 45.75 | — | — |
| 128 B, Wide′ → G6′ | 2.1–2.5 | −.08 (−1.05 to +6.19) | +.08 (−5.83 to +1.06) | 45.84 → 45.75 | — | — |
| 128 B, Sync → Sync′ | 2.0–2.6 | −1.81 (−3.13 to +1.00) | +1.84 (−.99 to +3.23) | 45.92 → 45.92 | — | — |

The shorter graph series covers 120 cycles per arm. It supports
the G6 pause measurements but has too few synchronous stops for
a Sync P99. On the leases the page counts reproduce exactly.
Mean storage time rose 197.17 → 277.28 ms per process. Both
comparisons with Sync exceed the 8% throughput reference on
that input. The G3 comparison is less stable. The independent
repeat lost 8.06% throughput, while the initial series showed
+.19% elapsed at higher system load. Neither build of the direct
Host loop executes the generated array stores.

#### Controls excluded from the default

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
- **Circular handle ranges.** Like [Rust 1.100 VecDeque](https://github.com/rust-lang/rust/blob/1.100.0/library/alloc/src/collections/vec_deque/mod.rs#L1648-L1660),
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

#### Cost attribution

Isolate the allocator and observation overhead on the final build.
The small-block and Havlak comparisons used earlier G6 builds.

- **Long individual releases.** On the 131,072-wide ring, timing each
  aligned release with Rust System in three diagnostic processes
  identified one 4 KiB release in frame 181 taking 3.572 / 3.825 /
  3.937 ms. Whole-frame wall and thread CPU agreed within 1 µs.
  The frames took 3.933 / 4.200 / 4.301 ms at load 3.6–3.8.
  The slow call was release 1,418 of 2,048 in all three.
  With the Engine pool the same frame also stalled, 2.880–2.907 ms
  in a single release out of 2,041.
- **Many small releases.** One nine-byte snapshot frame released
  263,168 blocks. Reproduce only deallocation after touching 20-byte
  Rust System blocks aligned to four. Return them in reverse batches
  of 1,024. Four release workers, ten warmups, 100 samples each,
  no collector or per-block clock. Median 3.021 ms (2.957–3.208) at
  load 36–39, 2.967 ms (2.955–3.154) at load 1.77. All 800 exceeded
  2 ms. This isolates one component on this allocator and machine.
- **Havlak.** An initial count-only run reconciled reservations,
  stop order and page acquisitions. The matched control and incremental
  candidate recorded 10,994 → 15,311 JIT misses, 15,776 → 22,778
  acquisitions. Among 22,848 failed existing-slot requests across
  all paths, 99 crossed the ceiling, 22,092 found no slot in Idle,
  59 during Mark and 113 in Sweep without frozen candidates.
  At most 485 could have reused frozen capacity. Earlier reclamation
  alone cannot account for this cost.
- **Observation.** Six pairs × 25k frames at 150 MiB after 2,048
  warmups gave +29.45% elapsed (+27.93 to +31.69) with pause timers.
  Four pairs × 256 frames at 524,288 leases of eight bytes gave
  +4.63% (+2.56 to +5.07), load 3.6–4.7 across both controls.
  This includes diagnostic output within timed calls. Use
  probe-free builds for throughput.

#### Lifetime, failure and backend coverage

**Local checks.** The root oracle also checks each young lease's
index against the interval, including when another alias would keep
the target alive. Check interval rollback on failure and its reset
on commit. A dropped 32 KiB argument, followed by a small live input
and a 16 KiB input on a 48 KiB actor, forces collection between
arguments. The previous 512 KiB witness no longer reached the
collection threshold. The same test forces collection while two
returned strings are externally rooted.

Two [DTO checks](../crates/kagari-stdlib/tests/native_schema.rs)
initially failed at package admission with `missing package game`.
Their common source-free helper serialized only the root package.
Pass the emitted companions to the existing dependency loader.
All 14 `native_schema` tests with `full` then passed, including string
fields, partial conversions and unwinding. No product format change.

With a 32 MiB graph, 1,024 ring slots, a live 8 MiB buffer and its
replacement, 50,361,760 bytes admitted 16 successive replacements.
One byte less rejected each attempted replacement in `replace`
with the resource error and prior values intact. In each iteration
retry with one fewer u64 then restore the original width on the same
actor. The VM, eager and warmed tiered JIT gave the same results in
ordinary and census builds with native entries checked. Repeat
on arm64 with the installed [LLVM pressure module](#offline-execution)
and VM. Require exactly one expected backend entry per replacement
including the failures. The two actors ended at 50,361,760 and
50,361,752 bytes in both routes.

A separate Host probe rotated 1,048,576 Shared payloads in 8,192 slots and
dropped 131,072 pending Futures. Retain 256 scalar producers
and 256 owned producers. After releasing the ring, 256 allocations
of 256 KiB left only the original Arc. Each retained scalar completion
succeeded once, delivery to a retired owned endpoint failed, and
actor destruction left that same single owner.

An initial `gc-stress` driver build failed with `E0599`. The
independent occupancy check read the active address via a test-only
method. Compile that method under the checker's own diagnostic
condition. Rebuilt the verification driver and repeated the reload,
async and retention checks. No change to ordinary builds.

The default build passed 12 focused tests and 3 AOT mounting, fallback
and retained code tests. The stress build passed 90 Runtime tests plus
25 with cancellation including the ignored deep chain and Native
reentry. Separate integration runs passed 2 pending handoff and 2 SDK
tests, 3 LLVM link and local IR checks, 2 Cranelift lowering checks,
30 JIT cases and 4 deployment and admission checks. On the final
Runtime, Miri passed 23 strict-provenance tests, including failed
suspension of a partially scanned object, sweep boundaries, last-drop
handoff, Native quarantine, page reuse and interrupted string fills.
The existing nightly Sema trait recursion warning remains.
Use nightly 2026-10-22 with `-Zmiri-strict-provenance` and the
`x86_64-unknown-linux-gnu` target. Local scope samples GC owners,
handoff, reload, execution failure and generated routes. Leave the
full workspace, platform and feature matrices to CI.
Build the verification driver with
`cargo build --locked -p kagari-syntax-fuzz --features verification --example verify`.
It passed `smith 64 0 1` with 58 returns, 6 traps,
128 native routes, zero fallbacks and 3,999 VM and 3,502 native
stress collections. It also passed `reload 32 128 1` with 8,192
actions including 1,643 rejected patches and 693 resumed Futures,
`async 32 1` with 563 reentries, 286 borrow conflicts, 219
cancellations and 303 trap recoveries, and `reload-soak 4096`
with 4,096 completed Futures and 12,293 collections. All used one
driver thread.

**Publication during ordinary collection.** Combine the
[arena](../benchmarks/suites/gc/arena.kgr) with a 1,048,576-slot array
of distinct hits and a 64 MiB limit on each of four actors. Edit
slots 0, 63, 64 and the last slot respectively, checking the prior
value. In each epoch keep a literal lease and park a task on a Host
gate with a cold child Future and a closure over the same hit. Submit
a second call just before each of two source publications. Change
the task, child, closure, queued body, literal and `power`. Drive the
queue and read the new literal after each publication. Complete the
gate only after both changes. Check old body constants, current inner
calls, the first literal, exact damage and every fighter's aggregate
score against Rust. Check actual JIT entries on every tick batch.

Count an adoption during sweep only with slices of the same
decision on both sides. With 173 ticks before, between and after
publications, 256 epochs gave 531,456 actor ticks. Of 512 updates,
27 spanned Mark and none spanned Sweep. A typical sweep took three
slices about 32 ticks apart from first to last. With 13 ticks per
batch, two batches fit in that window. In 768 epochs with 1,536
updates, 61 spanned Mark and nine spanned Sweep (244 and 36 actor
adoptions respectively).
All 3,072 parked tasks and 6,144 queued calls returned exact results.
In both runs, clear the array then drop 512 successive 256 KiB strings
per actor. Each actor finished at 319,552 charged bytes. These runs
establish interleaving and lifetime coverage separately from timing.

**Independent operation histories.** Besides the permanent precommit
walk, keep an independent graph of integer names in a temporary
Runtime owner test. Choose operands only from the model's current
transitive closure over eight VM slots, two statics and ten
replaceable leases. Give nodes a sequence number, a node edge and
a Buffer edge. Exercise all seven page strides and larger blocks.
Choose reference Buffer lengths from 1, 17, 63–65, 127–129, 257
and 513. Model overlap by copying a separate range of names first.
Before a stop save expected names by reachability alone. Afterwards
locate every allocation by address before reading any payload,
check identities, values, edges, roots and admission, then require
exact surviving counts and charges at fresh full collections.
Compute charges from header plus payload rounded to the physical
class, adding one eight-byte group per 512 elements of a large
reference array. Retry injected failures after checking the graph.
Clear all roots and check zero bytes at the end of each history.

Release, `gc-stress`, one actor per seed, 25–1,024 inclusive,
4,096 choices each. Cycle through 24, 64, 128 KiB and unlimited
heaps and through 1, 4 and 8 KiB young intervals. Use the high
32 bits after a wrapping 64-bit multiply by 6364136223846793005
and add 1442695040888963407. Nominal weights 30 / 18 / 30 / 22
for allocations, root edits, object edits and collector work.
Include automatic pressure, manual mark steps of 1–90 slots,
sweep slices of 1–5 owners, injected mark growth failure on
one in 19 selected polls and dirty growth failure armed on one
in 37 edits. The model passed 1,005,490 stop sequences, 1,222,564
allocations, 163,009 copies, 47,585 failures with retry, 32,833
missed-log recoveries and 8,664 denied allocations. Hard pressure
arose 22,096 / 30,683 / 580 times in Idle / Mark / Sweep.
Native callbacks, weak registrations and backend publication
remain separate owner and integration checks.

A separate last-drop witness released a lease on another thread
after the Minor and before the opening step. The queued root
survived Finish. A new lease reused that index at a new generation
during Sweep. An explicit full collection retained precisely the
other old lease and the new target, 32 bytes, then zero after
dropping both. No references to the retired target were read.

**String placement histories.** A second model held expected UTF-8
bytes, handle identity and charge for 33 replaceable leases. Run
32 seeds × 8,192 updates with 512 or 4,096-byte young budgets.
Cycle over unlimited, 8, 32 and 64 KiB heaps, forcing a poll on
every attempt for half the seeds. Drop the selected lease first.
Pick one of 27 lengths from zero to 4,097 crossing all page
classes and the block boundary. Copy up to a random character
boundary, then fail one time in seven or finish the string.
Compute exact charge from the eight-byte header and four-byte
alignment. Round to a fitting class only for an unlimited heap.
Recheck every 17th step and force a full trace every 211th,
checking exact bytes, identity, counts and charge at all 1,216
such traces. Across 262,144 attempts, observed 134,569 page and
84,242 block publications, 36,311 interrupted copies and 7,022
quota denials. Every phase saw successes and interruptions.
Dropping all leases and collecting returned every heap to zero.

#### Independent G6 reviews and local acceptance

The safety review traced whole and partial owners, missed records,
failed closing steps, JIT root masks, cross-backend stores, Native
cleanup and retained code. The heap oracle takes the VM and Native
provider's published roots and projections as inputs. A root missing
from those inputs can escape both walks. The independent operation
histories test graph transitions directly. Generated execution,
interpolation, reentry and reload test the producers of those inputs.

The architecture review reconstructed all 5.4M frame sums per side
on the reviewed build. It confirmed two G6 frames at or over 2 ms
versus 2,240 with Sync, the generated stores, and distinct offline
collector routes. It caught an inaccurate description of the
synchronous controls used to isolate the barrier. Both arms used
the G0 formula with a 2 MiB floor.
It also found the redundant queue lock and a sparse-root cost.

**Root reuse.** [V8 in Node 22.14.0](https://github.com/nodejs/node/blob/v22.14.0/deps/v8/src/handles/global-handles.cc#L221-L236)
grows handle storage only on free-list exhaustion. Kagari also
has a cross-thread last-drop queue. Its [Rust vector](https://doc.rust-lang.org/std/vec/struct.Vec.html#guarantees)
retains capacity on drain. Releasing a live lease makes its slot
free or retires the generation. Neither increases live plus reusable
slots. Reserve for that sum only when extending the slab. On arm64
a reused slot now bypasses the second lock, capacity check and
unlock. Keep the drain lock. Check capacity independently in the
[slab inventory](../crates/kagari-runtime/src/heap/roots.rs).

A five-slot model with three generations explored 193,153 states,
including 96,826 reuse transitions and 2,401 failed reservations.
Allow last drops between drain, reserve and publication. A separate
Runtime stress probe raced four releasing threads with actor insertion,
checked surviving clones, forced generation exhaustion on 128 separate slots
and verified 244,352 registrations. After destroying the slab, all
8,192 remaining leases released on another thread without queue
growth. The safety re-review confirmed that a failed reservation
precedes any new live entry, insertion interval or handle publication.
The existing cross-actor and generation checks stay in force.

The lock change passed nine default Runtime cases, ten covering
stress and cancellation, two pending handoffs, two SDK and six
JIT cases. Five strict-provenance Miri checks covered cross-actor
results, root reuse at closing, scope unwind, exact limits and
page string publication. Removing the Engine pool prompted a fresh
[local suite](#lifetime-failure-and-backend-coverage). Both changes
preserved the counts for the operation histories, parked tasks and
all four verification driver workloads.

Isolate the lock change against the reviewed build on the
[lease inputs](#limits-large-replacements-and-external-roots).
Alternate fresh processes, no warmup, ordinary Release elapsed
time. The two arms matched on all non-clock fields across 22
timed workers per build, 333,288 frames, 312,436 rooted pauses,
298,630 sweep steps and 2,736 finishes. That includes work,
release counts, charges and results. The matched Sync control in
the main comparisons includes the same lock removal.

| Leases × bytes | Pairs × frames | Load | Elapsed Δ % (range) |
| --- | --- | --- | --- |
| 4,096 × 8 | 6 × 50,000 | 34.2–44.6 | −8.61 (−9.52 to −8.24) |
| 524,288 × 8 | 6 × 1,024 | 8.8–34.2 | −6.63 (−7.77 to −5.64) |
| 524,288 × 9, 128 MiB limit | 6 × 1,024 | 2.9–8.3 | −5.84 (−6.95 to −4.38) |
| 32,768 × 128 | 4 × 5,250 | 2.7–3.3 | −7.99 (−10.96 to −2.49) |

**Sparse slabs.** Keep one of 524,288 leases on a single leaf.
If it occupies slot zero, the first old step sees it. Ten more
steps still budget for 475,136 vacant positions. The live count
bounds the iterator within one stop. Reuse and release invalidate
a count accumulated across stops. Isolating all eleven iterations
in a Release stress test gave .177–.178 ms in total with the first
slot live, .197–.199 ms with the last. Four processes, 100 warmups,
300 samples each, load 44.6, range of medians. These are iterator
costs, excluding the rest of collection. Keep the per-step bound
and document the cost of the historical extent. Avoid a second index
or another counter across stops.

**Second independent pair.** After removing the pool and before
changing flag tests, a fresh safety review checked slab reservation,
unique page ownership, string publication and cancellation, Native unwind,
quota retries, old work crossing young collection, retained
code and VM, JIT and AOT publication. No new lifetime defect.

The performance review reproduced the matched primary distributions,
checked control sources, rebuilt AWFY results from raw samples and
independently decoded 689 functions and 519 direct calls. It checked
all 96 offline result streams, reproduced [the setup outlier](#primary-graph-and-mixed-lifetimes)
and identified the following remaining costs on that build.

- **Recent leases.** Keep just two of 524,288 leases. Drop and
  replace both with fresh leaf roots before each forced Minor.
  Reuse positions 0 and 1, or 0 and 524,287. Both contribute only
  two visited roots to the counters. The second [insertion interval](../crates/kagari-runtime/src/heap/roots.rs)
  examines 524,286 vacant positions synchronously. The same applies
  at remark. Time the complete Minor directly on an ordinary Release
  heap. Check interval, both identities and charge, then drop both
  roots and require zero charge after a full trace. Twelve alternating
  pairs, starting order reversed after six. After 128 warmups time
  2,048 Minors per worker. The adjacent case is near clock resolution
  (83 ns median). For opposite ends, medians .192–.196 ms, P99
  .198–.235 ms, maximum .377 ms. Load 12.9–21.1. This cost scales
  with historical extent. Keep one range without a second log.
- **Block-only slices.** Across the 21k frames of nine-byte leases
  under 128 MiB, 1,005,504 sweep steps touched no pages. Of those,
  1,004,340 spent the entire budget on individual blocks. The arm64
  [sweep](../crates/kagari-runtime/src/heap/page.rs) still checks
  seven class boundaries with a zero budget. Compare publication and
  empty sweep against breaking at budget exhaustion. Twelve paired
  Release processes per side, reversed after six, one warmup then
  ten batches of 2M calls with opaque inputs. Load 12.9–21.0.
  Median time fell 7.49 → 4.68 ns, paired savings 2.52–2.94 ns.
  That scales to about 2.8 ms over four workers with 124 s of total
  elapsed time if the saving carries over. The branch added eight
  code bytes and a test for each class reached. Keep the uniform
  loop. Publication still protects the independent occupancy
  walk and reactivation after page rotation.

**Flag tests.** [OpenJDK 21.0.8 G1 on arm64](https://github.com/openjdk/jdk21u/blob/jdk-21.0.8%2B9/src/hotspot/cpu/aarch64/gc/g1/g1BarrierSetAssembler_aarch64.cpp#L191-L222)
tests a card byte and can enqueue its address. Kagari has an
actor-local queue of parents. The first test reads an object
header. [Cranelift 0.139.1](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/cranelift/codegen/src/isa/aarch64/lower.isle#L3529-L3542)
can branch directly on an immediate single-bit mask.
The [emitter](../crates/kagari-codegen/src/compact/physical/access.rs)
widened the byte before three comparisons. A single test at
the original width can express all three without an extension.
Compare unsigned greater than zero with inequality on the two
positive tests. Keep equality on bit zero. Include the six
[generated inputs](#awfy-and-other-execution-paths) plus Storage,
CD and JSON. Count static sites across 1,306 functions.

| Mask width and test | Bytes | `uxtb` | Stack accesses | Bodies larger / smaller |
| --- | --- | --- | --- | --- |
| 64, greater (reviewed) | 708,104 | 358 | 9,439 | — |
| 64, unequal | 707,388 | 358 | 9,451 | 0 / 46 |
| 8, greater | 708,488 | 385 | 9,459 | 48 / 39 |
| 8, unequal | 707,756 | 295 | 9,439 | 0 / 56 |

Eight alternating ordinary JIT pairs per case, three warmups
and seven samples. Load 4.3–19.2 at batch boundaries. At 64 bits,
inequality added 12 stack accesses on Richards, elapsed +3.27%
(+2.21 to +3.33). At eight bits the greater test added 20 stack
sites overall. Inequality at eight bits cut Storage 2.61%
(1.97–2.67) and Towers 2.16% (1.93–5.02). Other medians ranged
from −.05 to +.14%, each range crossing zero. The graph loop
lost one `uxtb`, 788 → 784 bytes. The field loop stayed identical.
Keep the byte comparison. Reuse one zero in the three tests.

Folding the header offset into the card store alone did not
shorten the array loop. Storage and Towers, which write small
arrays, gave −.08% (−3.04 to +2.14) and zero (−1.93 to +.59).
Use twelve pairs in reverse order, load 9.6–14.7. With the
eight-bit greater test and the folded offset together, churn,
repeated field writes, mixed and 150 MiB elapsed changed by
+.42%, −.50%, −.29% and −.38% respectively, 1,016,384 frames
at load 21.4–47.8. Keep the existing address expression.

**Store recheck.** In a separate Release test, extend the
[installed Buffer scenario](../crates/kagari-codegen-cranelift/src/jit/compact/tests/bindings.rs).
Execute the actual two native stores with every value of the header
byte in a synthetic receiver. Keep these bit patterns outside
the actor. Use indices (0, 128), (63, 64), (64, 63), (128, 128),
(127, 128), (0, 63), (64, 127) and (128, 0). For each, admit and
reject the Host retention guard in separate executions. An
independent table expects one registration for low bits 2 or 6
and a card update for 6 or 7. Check all 131 words, exit status,
callback count and outgoing roots. A miss must preserve the entire
destination and stage both original arguments. All 4,096 cases
passed on each emitter.

**Independent recheck after changing the emitter.** The safety
review confirmed that the byte load and shared zero dominate
the tests in both backends. A failed guard precedes mutation.
A failed registration preserves the committed destination and
forces a fresh trace. Queuing an array still leaves later cards
eligible for recording. The audit also revisited interleaved
promotion, rollback, frozen owners, and the limits of the
independent graph. Keep the separate tests of root producers.

The independent performance review recomputed the primary graph,
lease and pressure comparisons, checked all four barrier series and
decoded the 689 bodies and 519 direct calls. Its offline check
confirmed the scope of reuse for the 96 longer runs. It identified
an ambiguous instruction count. The 124 differences are functions
whose encodings changed, including relocations. Keep whole-program
regressions separate from isolated barrier costs.

**Local acceptance.** Neither final review found a blocking defect. Keep G6 as the default. The ordinary targets
passed. Preserve the costs above as regression controls, including
the throughput miss on mass lease replacement and long synchronous
recovery at tight limits. Reviewed the changed imports, visibility,
module boundaries, mixed test scopes and effective sizes. The
structure check covered 2,037 Rust files with the existing 47
exceptions. Formatting, workspace all-targets Clippy with warnings
denied, diagnostic benchmark Clippy, fixture formatting and diff
checks passed. Leave Windows x64 DLL execution, full workspace
tests and the remaining backend, feature and platform matrix to CI.
