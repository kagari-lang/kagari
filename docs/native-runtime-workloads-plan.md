# Native runtime workloads and decisions

## JIT performance priorities

The [roadmap](implementation-roadmap.md#implementation-order) sets order;
[Native acceptance](native-execution-architecture-design.md#scorecard) sets
limits. W6 passed local collector gates before W3 and W5 were finished.
Use the [next-machine protocol](#research-protocol-for-the-next-machine)
before choosing a production JIT or heap redesign. There is no accepted
result from that study. Use [measurements](performance/native-workloads.md)
for historical methods, comparison rows and counterexamples.

| Study | Decision |
| --- | --- |
| W1 | Isolate compiler, worker, features and installed product. Preserve source-free routes. |
| W2 | Direct integer pulls installed. Keep the real cursor and displaced polls as controls. |
| W3 | Recount remaining demand, reuse and large allocations after steps 24–25. No blanket policy change. |
| W4 | Measure cancellation separately at 27–28. No change to required polls. |
| W5 | Partial expansion and guarded factories cover specific cases. Escaping, erased and persistent values remain with layout and the shared optimizer. |
| W6 | Keep G6 as the local baseline, including its regressions. CI and Windows DLL coverage remain separate. |

## Evidence and decisions

### Windows AWFY and the redesign decision

At `9f9559c18` on Windows x64 the [four-round wrapping comparison](performance/native-workloads.md#windows-awfy-and-the-redesign-decision)
was **1.834× overall, 1.551× micro, 2.481× macro**. All exceed NA07 and
the overall result misses NA09. The paired medians missed the strict <2×
requirement in every round for Havlak (6.124×), Storage (3.803×), JSON
(2.786×), DeltaBlue (2.689×) and CD (2.535×). Even Java parity on the two
worst cases leaves 1.460× overall. Use unchanged full workloads, ordinary
GC, live reload semantics and `--overflow-checks off` against warmed
default HotSpot. Never convert a checked result by subtracting an assumed
cost for overflow. Keep the checked run for regression and correctness.

### Post-GC integration

[Mac checked integration](performance/native-workloads.md#post-gc-integration)
at `dda6749e2` gave 1.738× overall (1.616× micro, 1.979× macro) and six
paired misses including Queens. The changes together reduced the geometric
mean of paired elapsed ratios against W6 by 5.95%; that comparison is not
a wrapping score or an attribution to any one change. Report the separate
[reload and eight-actor tick variability](performance/native-workloads.md#execution-outside-awfy).

### Individual AWFY diagnoses

Use the [checked attribution and counterfactuals](performance/native-workloads.md#individual-awfy-diagnoses)
to design tests, not as a causal model for another platform. Keep all
14 [per-case rows](performance/native-workloads.md#windows-awfy-and-the-redesign-decision),
including faster cases. Match actual compiler versions and execution paths.

| Case | Isolate next | Control that prevents a false conclusion |
| --- | --- | --- |
| Storage | Dynamic repeat, recursive ABI and tracing of live parents | Compare flat, matched recursion and fresh tree. Preserve final seed and contents. |
| Havlak | Temporary vectors, repeated traversals, union-find, retained edges and physical Buffer layout | Match recognition passes. A null backing in Java is not permission to share an empty Buffer. |
| JSON | One-byte hits, materialized slices, allocation and caller exposure | Vary width and pending depth independently. Check ordered keys, values, exact number strings and malformed offsets beyond the official shape oracle. |
| DeltaBlue | Chain versus projection, scale/offset fanout and live graph across transition | Removing callbacks also changes allocation. Measure each half and the complete invocation. |
| CD | Insertion-result transport versus actual call and escaping key | Retain alias identity after insertion; keep rewritten results out of the score. |
| Queens, Bounce | Recursive machine body, joins, redundant loads and trap paths | Accessors already expanded can still cost time; preserve both committed stores and checked overflow order. |
| Sieve, Mandelbrot, NBody | Loop shape, arithmetic and code placement | Keep allocation-free controls, IEEE order, widths and cyclic checks without a valid induction proof. |
| Permute, List, Towers, Richards | Call pressure, recursion, publication and actual barriers | Even unchanged work can shift with layout. Count calls, not only results. Include large improvements and slowdowns. |

### Post-GC comparisons

Follow the [isolation controls](performance/native-workloads.md#post-gc-comparisons).
JB and JI identify decisions, not another execution order. Keep [current
contracts](architecture/native.md), [shared proofs](native-execution-architecture-design.md#semantic-facts-and-proof-ownership)
and [LLVM integration](native-execution-architecture-design.md#na06-llvm-integration).

#### JB1. Reuse an existing shared closure binding

On an eligible active same-image hit, read the defining unit's linked tag
and use the actor row and existing bitmap. The address for registration
is still the original 24-bit address. Do not resolve the owner or clone a
lease on each hit. Sharing selected code never shares closure identity or
captures. Keep active-entry and Host guards, inclusive charge and the class
owner's last bit. Missing, swept or conflicting bindings use the existing
callback. Keep the owner until the last instance, then release weak state
on sweep. Test first and repeated allocation, two actors, replacement,
forced collection, bounded heaps and failure before initialization.
Count resolutions, lease clones, registrations, refills and charge
separately. A binding hit does not promise a free slot.

#### JB2. Preserve installed Native operations

Separate [scalar selection](native-execution-architecture-design.md#scalar-call-contract)
from [managed operations](architecture/native.md#installed-operations). Do
not erase a closed function into an arbitrary callback or a resolved
operation into a slot just to resolve it again. No new registry, public
purity flag or serialized address. Keep `powi` ordinary. Require a real
new consumer, measurable gain and no unexplained regression before moving
further functions. Check malformed VM words, signed zero, NaN policy,
upper bits, both widths and independent math oracles, not just agreement.

For managed hits compare lookup alone, reduced staging and removed
transitions. Keep Guard and moves on the slot path. Test denied authority
on retained and rebound entries even with credit, pending-child cancellation
on ASCII hits, bounded misses that collect before continuation, exact
wrapper tags and sticky failure after a move. Preserve invocation lifetime,
root publication, panic capture and pointer renewal.

#### JB3. Retain publication tables

[The isolated flat-table trials](performance/native-workloads.md#publication-table-counterexample)
did not establish a general migration. Reopen only a measured reader.
Native prefix, free-list address rows, paged active bindings, statics,
interface applications and queue inputs have different update costs.
Require reader time, patch latency, peak and retained bytes at 1M and
10M lines, sparse and batched changes, concurrent readers, rejection and
rollback. No new size limit or blanket container replacement.

#### JI1. Closure dispatch without expansion

[Projection](../crates/kagari-bytecode/src/native/jit/dispatch.rs) charges
up to eight static predictions per caller. Under pressure it remembers
the chosen targets for a receiver SSA ID. Repeated calls have the same
input definition, signature and candidate set. Their PC, physical placement
and result may differ. Construct each site's arms from that site's verified
call. Charge each occurrence to both the
[graph](../crates/kagari-codegen/src/compact/graph.rs) and
[tier](../crates/kagari-runtime/src/compact/jit/tier.rs) work budgets.
No cache survives projection.

As in [OpenJDK 21+35 C2](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/opto/callGenerator.cpp#L747-L780),
keep a checked receiver and a complete miss. Kagari derives candidates
statically and can reuse its existing framed call at each hit.
The [paired results](performance/native-workloads.md#ji1-repeated-receivers)
remove the [site-placement cliff](performance/native-workloads.md#call-placement-and-escape-counterexamples)
without an indirect framed ABI. A separate,
unrelated receiver can still exhaust the prediction budget. Indirect
leaf selection and ordinary Runtime fallback remain necessary.

Follow the [dynamic closure contract](spec/jit.md#runtime-abi-and-safepoints).
Resolve the rooted receiver on **every call**. Two instances with the same
tag can capture different values. Never cache an earlier match, row pointer
or capture address across calls. Recheck directory bounds, presence, the
same projection's signature and explicit bank lengths, and the actual
target's stack admission. A retained caller cannot use the active closure
directory.

- A terminal call can borrow that receiver's captures across adoption
  when the same definition and all consumed dependencies are proven.
  Preserve this direct path for old closures.
- A call that can publish also needs the actor binding's current image.
  Use the existing framed handoff on a match.
  Copy and root its capture prefix. Preserve staged user arguments and
  require full frame and bank capacity. If overlap cannot be handled
  safely or selection differs, fall back before effects under the
  receiver's saved selection. Ordinary inner calls stay current.

Check both paths with two same-tag instances and a saved closure across
adoption. Preserve call polls, fault origin and cleanup. Keep the leaf
ABI restricted to eligible targets.

Keep the [transitive retention check](../crates/kagari-runtime/src/vm/host.rs)
for captures: a struct can hide an array of Host handles. Even eliminating
an unused closure cannot remove an observable retention failure. Test
fresh captures, the overflowing second input, distinct same-tag instances,
retained selection, reentry and unknown targets with expansion disabled.

#### JI3. Array construction versus recursive calls

Use the [three Storage inputs](performance/native-workloads.md#storage-controls)
under identical arithmetic. Preserve checked `u64` to `u32` length conversion,
current Host authority, layout, inclusive charge and initialization. A Rust reborrow
renews the pointer, not the limit. Only a rooted transfer can change pages,
pacing or credit. Failed dirty logging revokes credit even below pending
frames. Keep the [delayed-initialization ABI decision](native-execution-architecture-design.md#delayed-initialization-abi-gate)
independent of expansion and collection. Inverse tables, wider clears and
per-site allocation expansion have not justified their cost.

### NI08 value flow and deletion gates

Checked and overflowing integer operations now reuse the prepared signature,
VM layout and JIT call slot. Use the [shared result model](value-layout-design.md#connect-the-existing-producers).
Keep exact `None` versus `Some(0)`, inactive payload clearing, divide by zero
and signed minimum/−1, consumed flags, staged operands and materialization
on a real escape. Compare packaging, component placement, actual provider
calls and physical allocation separately. [Component placement alone](performance/native-workloads.md#integer-carriers)
regressed wide matches. Keep ordinary managed conversion, general replay,
stored and erased controls, both overflow policies, VM and no-inline JIT.
Steps 24–26 still own escaping results, persistent storage and GC.

## W1. Isolate products and refresh the baseline

Build only the named benchmark package and CLI in the workspace release
profile. Record resolved features and hashes; save each worker before
changing features. A workspace build can unify cancellation into a control.
For Runtime comparisons reuse exactly the same stripped KBC. For producer
changes recompile both and compare outputs. Separate diagnostics from timing,
including forced public-entry probes versus normal private dispatch.

## W2. Remove integer iteration overhead at the source

Keep the source protocol: evaluate bounds once in order, advance shared
progress once per pull and preserve call polls, endpoint faults, closed
MAX, exclusive MIN, empty and descending ranges. Compare explicit pulls,
erased aliases and dynamic dispatch. Verify unchanged DeltaBlue, not a
hand-rewritten counted loop.

### W2 Route B integration

**Direct pulls with range values (`f1135ba75`).** Both bounded forms are
value structs. The synthetic [Core client](../crates/kagari/src/engine/bundled_image/compact.rs)
selects 16 pairs through direct `iter` and `next` calls on each integer
range and its concrete `RangeCursor<T>` before the root is stripped.
Only [embedded, independently verified Core](../crates/kagari-core-image/src/lib.rs)
can supply reference bodies. The [installer](../crates/kagari-runtime/src/code/fixed/ranges.rs)
compares normalized applications and authors, signatures, captures, canonical
instructions, resolved layouts and transitive targets including `end_bound`,
comparison and successor. Reestablish the proof for every prior application
before publication, including dependencies of retained callers. No lookup
is added to ordinary entry or each iteration.

For `for n in 1..5`, the [verifier](../crates/kagari-bytecode/src/verify/iteration.rs)
checks the staged `start` and `end` fields of `MakeStruct`, exact argument
windows and cursor lifetime independently. A pending scalar write also
matters at a clean entry. The pull result must reach the successful test
and payload on the expected CFG edges. Require all connected opens and
pulls to agree on the certified targets. A second function with the same
signature may consume two items. Preserve real protocol execution for
unknown operations, non-integer endpoints, an erased cursor alias or any
missing correspondence, dependency or lifetime proof.

The earlier [stripped controls](../crates/kagari/tests/compact_composition/fixed_library.rs)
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

Repeat reservation measurements after [layout changes](value-layout-design.md#measurement-gates).
Measure fixed and dynamic paths, mixed classes, rollover, holes, refills,
slot padding, dirty cards, 512→520 B, page attaches, sweep debt and retained
slack per actor. Include many independent actors. Keep actor-local bounded
reuse. The shared Engine pool was removed; extra spare pages and a faster
isolated fill do not establish an application benefit. Check publication,
Host scopes, retained code, tight quotas, GC, peak RSS and unrelated VM
regressions. Revisit policy only for demand left after escape analysis.

## W4. Separate cancellation from collection and dispatch

An earlier workspace build enabled cancellation through feature unification
and timed DeltaBlue near 1,070 ms. Exclude it from attribution. Repeat the
W1 package build with only `--features kagari/cancellation` added, save both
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

Use the [metamorphic controls](native-execution-architecture-design.md#na05-optimization-stability).
Hold admission, selection and executed work fixed while changing a cold
branch, module placement, register pressure or call order. A helper in an
untaken arm need not impose a Runtime transition on the loop. Test forced
misses separately; stable wrong results or equally slow variants do not pass.

#### Implementation order and gates

1. Use [CV04](continuous-verification-design.md#metamorphic-jit-checks-cv04),
   `verify cliff 3 1 13` and `verify cliff-scan --save target/base.json`
   then `verify cliff-scan --baseline target/base.json --save target/next.json`.
   Check the same logical site with expansion disabled and enabled. Separate
   projection, committed expansion, actual first bridge, nested helpers,
   guard failure lane and unknown attribution. Never infer dynamic calls
   from a sole planned site or count a diagnostic worker as timed evidence.
2. Classify effects before arm filtering. Captures and empty dispatch sets
   can miss. Frame use need not imply a transfer. Preserve original graphs
   on decline. Inspect final x64 and arm64 loops, spills, short equality,
   recovery edges and constants. Vary trip counts 16/64/256 and branch order.
3. **P0 literal ownership is implemented at the load.** Resolve through
   the executing definition, not the outer caller or the newest table.
   Preserve rooted literals and exact old-image lookup after adoption.
   Require zero literal-caused bridges, no helper growth on repeated reads,
   and matching taken panic texts, PCs and cleanup on first and warm calls.
4. Only a successful ordinary banked call returning to the same outer
   physical frame can renew credit. Prove active authority, depth, identity,
   new bounds and no sticky failure. Use the same checked credit for guard
   and residual call, keep machine debit. No renewal from generic refresh,
   opaque scalar callbacks, completion, polls, restart or failure. Test a
   published child calling a grandchild, moving banks, rebound entry,
   tight limits and reentry failure. Once sufficient, require at most one
   capacity miss for the eligible fixed loop edge.
5. Check unrelated publication, effectful edit, pure replacement and
   restoration, nested active graphs and [saved closures](native-execution-architecture-design.md#na05-hot-retained-loop-binding).
   Keep original providers and current inner calls, including independently
   built Host layouts. Measure JSON, CD, scalar and retained ticks, code,
   compile and adoption costs. Block scaling failures regardless of timing.

## W5. Materialize escaping keys once

A rejected CD voxel needs coordinates. An accepted insertion into `seen`
can retain the key before `put_into_map` uses it. Preserve one identity on
that path. This is not proof that the object never escapes.

### W5. Guarded direct arguments, 2026-12-17

The [partial inliner](../crates/kagari-codegen/src/compact/graph/inline/prefix.rs)
and [sinking pass](../crates/kagari-codegen/src/compact/graph/escape/sink.rs)
follow definitions, not reused homes. A total prefix may read virtual fields
when the residual call dominates all escaping uses. Do not move across a
write, fault, collection, unknown call or repetition. On rejection run
displaced polls before committing the result. On acceptance keep the real
producer and consumer, standard admission and original failure coordinates.
Never replay a completed effect. Compare with [Graal 24.1.2](https://github.com/oracle/graal/blob/graal-24.1.2/compiler/src/jdk.graal.compiler/src/jdk/graal/compiler/virtual/phases/ea/PartialEscapeClosure.java#L259-L298):
Kagari has no general deoptimization snapshots to recover an arbitrary use.

### JI2 and W5. Guarded factories

In CD a 198-unit decision over 39 blocks did not fit eight times in the
remaining 123/256 growth units. [Relaxing root liveness](performance/native-workloads.md#call-placement-and-escape-counterexamples)
changed no final use after retry. Do not remove the four `StaticRoot` barriers, blindly
rerun escape analysis or raise limits. Share a selected read-only decision
only for a recursive edge with an actual sunk input after retry. Charge
the complete speculative decision. Decline sharing throughout a body with
any single-self-call block. Siblings are a profitability heuristic, not a
safety proof. [Long chains and all-accept controls](performance/native-workloads.md#guarded-factories)
can repeat most of the work. Reject pressure or residual size alone as a
selection rule.

Admit one unmodified root-free struct or tuple from a verified factory in
one position. No captures, repeated aliases, mapped storage or outstanding
Host checks. Verify relocated operands and the callee independently. Use
the outgoing slot only for a temporary field view: no escaping address,
heap header, new GC map or new ABI. Preserve stack and patch dependencies.
Check replacement making a rejected child escape, aliases through collection,
frame denial and failure followed by retry.

### JI4. Closure construction at the first use

Count [vector traversals](../benchmarks/suites/awfy/som/vector.kgr)
in the linked full KBC, including those inside Set. In a temporary
diagnostic build, follow each outer call through nested selection,
expansion, rollback and the last committed graph. The following are
wire function / Compact word pairs, local to those inputs.

| First reason full expansion stops | Havlak | DeltaBlue |
| --- | --- | --- |
| Fully expanded | 29/32 | 42/6 |
| Depth five | 27/7 | |
| Required growth exceeds available | 33/66 (328 vs 232), 34/13 (232 vs 226), 36/29 (281 vs 237), 37/41 (240 vs 216) | |
| No exact nested target | 66/4, 103/4 | 28/10 |
| Reachable reference Buffer write at 75/27 | 37/77 | 50/36, 51/7 |


All eleven residual traversals have a legal empty path. Only three first
stopped for transfer recovery. Move a deferred, unpublished closure with
no field uses into its own residual arm only under the same alias, motion
and activation proof. The first Host handle cannot be issued by synchronous
reentry. Verify the guard on the actual sunk constructor even on a constant
branch. Preserve public execution. On a miss check retention before the
call poll at the original allocation word. Exercise the 32-byte heap,
issued scoped handle, denied nonempty arm and immediate retry.
[First-use controls](performance/native-workloads.md#closure-first-use)
saved allocations but did not establish a suite speedup. Leave residual
calls framed unless the [non-leaf gate](native-execution-architecture-design.md#design-required-before-general-non-leaf-expansion)
is met. Manual expansion also changes dispatch and allocation.

## W6. Generational and incremental GC

**Local G0–G6 acceptance, 2026-12-26.** Keep one collector per actor.
[Collector design](gc-implementation-design.md) and [Runtime](spec/runtime.md#collection-pressure-and-failure)
own policy. Ordinary workload gates passed, not a pause guarantee. Preserve
all slow paths in the sample. For extreme inputs retain progress, bounded
stationary memory, hard limits, rollback and retry; report tails separately.
No production scheduler choice or compressed references. See [paired methods](performance/native-workloads.md#collector-controls).

### G3. Pressure, write costs and activation

Apply the [matched collector criteria](gc-implementation-design.md): Minor P99
below 2 ms at 150 MiB retained, at least 5× lower mixed frame GC P99,
under 3% barrier overhead on Richards, List and DeltaBlue and under 5%
churn regression. Do not use the later Sync comparison to score G3.

Compare the original synchronous trace (G0), one post-store barrier (G1),
Minor with synchronous Major (G2) and pressure plus bounded page reuse
(G3). Keep a stopped-actor full reachability oracle before reclamation and
an independent source of expected roots. Check old-to-young writes, dirty
log failure after commit and retained code. Separate generated barrier
costs from policy, especially on Towers. Increasing spare credit did not
justify higher retention.

### G4. Interleaved old marking

A Minor during Mark must discover old targets and leases, drain young edges
and preserve promoted marks. Process dirty destinations together before
clearing records. A full fresh trace remains the control for emergency
recovery. Exercise opening, direct finish, interleaving and aborted marking.

### G5. In-place sweep

Check frozen versus active pages, release, hole reuse, weak cleanup,
failed reservation and completion across repeated large replacements.
The earlier 32 + 8 MiB control reached 1,304.03 MiB peak charge; G6 held
128.03 MiB over 160 and 1,200 frames. Delaying sweep or capping work can
hide accumulating debt in a short window.

### G6. Pacing, integration and activation

Require Major pause P99 below 3 ms, frame GC P99.9 below 2 ms and under
8% throughput overhead against synchronous Major with the same Minor on
the ordinary 150 MiB graph. Report extreme cases separately.

The [150 MiB graph](performance/native-workloads.md#primary-graph-and-mixed-lifetimes)
uses a 1,024-position ring and 16,384 new objects/frame. Against matched
synchronous Major (Sync), 5.4M frames per arm gave isolated Minor P99
0.0120 ms, Major P99 0.153 ms, frame GC P99.9 0.146 ms, max 1.787 ms and
−0.24% throughput. A separate G3 comparison had 29.399 ms in measurement
and 6.997 ms during construction. Mixed 8 MiB frame GC P99 improved 6.65×
against G0 (5× gate). Keep ordinary churn (elapsed −6.18%), drop, fanout,
mutation, repeated release and pressure controls. Do not hide outstanding
old work, no-cycle windows or process RSS behind a per-stop percentile.

#### AWFY and other execution paths

The [checked collector-only comparisons](performance/native-workloads.md#awfy-and-other-execution-paths)
against G0 regressed Havlak 17.13%, DeltaBlue 4.36%, Towers 4.14% and JSON
1.64%. Isolated Richards, List and DeltaBlue barrier medians stayed below
3%. This does not clear Towers or attribute Havlak. Keep separate VM and
stripped native execution, mixed calls, AOT fallback, retired code, active
and parked work, cancellation, Host loans, reentry and failure cleanup.
Windows x64 DLL execution and exhaustive workspace, platform, feature and
backend coverage remain in CI.

#### Limits, large replacements and external roots

Keep the [quota and lease controls](performance/native-workloads.md#limits-large-replacements-and-external-roots).
A 151 MiB quota forced a 54.742 ms GC frame. The 524,288-position ring
cost about 96 MiB more than Sync. Mass replacement of 128-byte leases
missed the ordinary 8% throughput target (−12.17%, repeated −11.56%).
Keep the 159 MiB sign reversal, high-survival and burst controls. The
[rejected policies](performance/native-workloads.md#controls-excluded-from-the-default)
exchanged time for memory or hid debt. No separate quota scheduler.

## JIT measurement protocol

Check a positive, counterexample and unrelated route at every affected
checkpoint. Count work with diagnostic builds, time ordinary workers only.
The [older Windows probes](performance/native-workloads.md#publication-table-counterexample)
are checked. Use the wrapping policy below for decision runs.

### Whole-invocation AWFY work model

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

### Research protocol for the next machine

This study has no scheduled duration or required second checkout. Save
baseline and variant binaries, hashes and patches under ignored `target/`.
Keep official inputs, public contracts and oracles unchanged. Any proposal
requiring new guarantees must pass its own review before migration.
Compare the [candidate contract](jit-and-nursery-architecture-redesign.md)
and [offline counterexamples](performance/native-workloads.md#offline-models)
against actual production W6. Neither the offline generator nor its logs
are required. No candidate may assume its predicted gain.

**Correct the starting assumptions.**

- W6 already allocates [individual blocks](../crates/kagari-runtime/src/heap.rs).
  A [new large array](../crates/kagari-runtime/src/heap/storage/arrays.rs)
  carries LARGE independently of [OLD](../crates/kagari-exec/src/heap.rs).
  A [minor](../crates/kagari-runtime/src/heap/collection.rs) processes
  the young suffix and [advances the boundary](../crates/kagari-runtime/src/heap/collection/sweep.rs)
  after [survivors become old](../crates/kagari-runtime/src/heap/storage.rs).
  There is already [card tracking](../crates/kagari-runtime/src/heap/barrier.rs)
  and [hole reuse](../crates/kagari-runtime/src/heap/tests/generations.rs).
  The 81.342 MB attributed to direct-old arrays in T cannot be entered
  as a W6 saving. Measure retention after **actual** promotion.
- Derive storage from the [installed layout](../crates/kagari-exec/src/layout/storage.rs).
  In particular [packed enum widths](../crates/kagari-exec/src/layout/storage.rs)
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

#### 1. Establish a reproducible local baseline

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

#### 2. Account for the actual W6 run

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

#### 3. Compare complete alternatives with one change at a time

Use the same full inputs, observable limits, result checks and initial
heap state. Freeze the lowering and policy before measuring each row.
These are research comparisons, not new feature flags or production
phases. Establish the current JIT on W6 first. Record unsupported rows
and their blocking dependency rather than substituting the C++ prototype.

| Comparison | Keep fixed | Change and decision |
| --- | --- | --- |
| Native recovery on W6 | Object layout, W6, call targets and expansion choices where possible | Test walkable native calls on the [Storage recovery path](jit-and-nursery-architecture-redesign.md#migration-and-rejection-gates), then the same lowering across AWFY. Count required saves, map bytes, stack bounds, exits and code growth against deleted publications. Check spills in final code even when objects never move. |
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
- Cover [recent roots](../crates/kagari-runtime/src/heap/roots.rs),
  weak references, release and slot reuse, incremental marking including
  [direct finish](../crates/kagari-runtime/src/heap/collection.rs),
  aborted marking, sweeping and finalization. Specify exactly how age,
  mark state and mixed-age blocks survive each transition. Reuse
  [generation controls](../crates/kagari-runtime/src/heap/tests/generations.rs).
  A missing edge, changed error or observable reordering disqualifies
  the row until repaired.

#### 4. Price the work and decide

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
