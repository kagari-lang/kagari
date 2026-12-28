# Native runtime workloads and decisions

## JIT performance priorities

The [roadmap](../implementation-roadmap.md#implementation-order) sets order;
[Native acceptance](native-execution.md#scorecard) sets limits. W6 passed local
collector gates before W3 and W5 finished. Follow the
[next-machine protocol](#research-protocol-for-the-next-machine) before choosing
a production JIT or heap redesign. See [workload evidence](../performance/native-workloads.md)
for recorded numbers and counterexamples.

| Study | Current status and decision |
| --- | --- |
| W1 | Isolate benchmark worker, features and stripped KBC; keep diagnostics out of timing. |
| W2 | Direct integer range pulls installed ([Route B](#w2-route-b-integration)); keep real cursor and poll controls. |
| W3 | Recount allocation, page reuse and 512→520 B transitions after Steps 24–25; no blanket policy change. |
| W4 | Isolate opt-in cancellation cost at Steps 27–28 without weakening required polls. |
| W5 | Partial expansion and guarded factories cover specific cases; escaping/erased/persistent values stay with [value layout](value-layout.md). |
| W6 | Keep G6 as local collector baseline (including known AWFY regressions); Windows DLL and full CI remain separate. |

## Evidence and decisions

### Windows AWFY and the redesign decision

At `9f9559c18` (Windows x64, `--overflow-checks off` vs warmed HotSpot), the
[four-round wrapping comparison](../performance/native-workloads.md#windows-awfy-and-the-redesign-decision)
scored **1.834× overall (1.551× micro, 2.481× macro)**, missing NA07/NA09 and
failing `<2×` in every round on Havlak (6.124×), Storage (3.803×), JSON (2.786×),
DeltaBlue (2.689×) and CD (2.535×). Even Java parity on the worst two leaves
1.460× overall. Checked runs (`1.738×` on Mac at `dda6749e2`) are regression
controls only, never a wrapping score.

### Individual AWFY diagnoses

| Case | Isolate next | Control against false conclusions |
| --- | --- | --- |
| Storage | Dynamic repeat, recursive ABI and parent tracing | Compare flat, matched recursion and fresh tree; verify final seed/contents. |
| Havlak | Temporary Vecs, traversals, union-find and Buffer layout | Match recognition passes; never share an empty `Buffer` across distinct identities. |
| JSON | One-byte hits, materialized slices, allocation and exposure | Vary width/pending depth; check keys, exact number text and malformed offsets. |
| DeltaBlue | Chain vs projection, fanout and live graph across transitions | Measure callbacks and allocation separately and together. |
| CD | Insertion-result transport vs call and escaping key | Preserve alias identity; keep rewritten results out of the score. |
| Queens, Bounce | Recursive machine body, joins, redundant loads and traps | Preserve committed stores and checked overflow order. |
| Sieve, Mandelbrot, NBody | Loop shape, arithmetic and code placement | Keep allocation-free controls, IEEE order and cyclic checks. |
| Permute, List, Towers, Richards | Call pressure, recursion, publication and barriers | Count calls as well as results; track code-layout shifts. |

### Post-GC comparisons

Follow [isolation controls](../performance/native-workloads.md#post-gc-comparisons)
while preserving [native boundaries](../architecture/native.md),
[shared proofs](native-execution.md#semantic-facts-and-proof-ownership) and
[NA06 LLVM integration](native-execution.md#na06-llvm-integration).

- **JB1 (shared closure binding):** on eligible same-image hits, read the
  defining unit's linked tag and reuse the actor row/bitmap without cloning a
  lease per hit; keep closure identity/captures distinct and fall back on
  missing, swept or conflicting bindings.
- **JB2 (installed Native operations):** keep [scalar leaves](native-execution.md#scalar-call-contract)
  and [managed operations](../architecture/native.md#installed-operations)
  distinct; keep `powi` ordinary and Guard/moves on the slot path. Require a
  measured consumer before adding new leaves.
- **JI1 (closure dispatch without expansion):** cap static predictions at eight
  per caller (reusing target choices per receiver SSA ID during projection);
  always resolve the rooted receiver on every call, check directory/signature/
  bank/stack bounds, keep terminal capture borrows safe across adoption and
  fall back to Runtime before effects on mismatch. Preserve transitive Host
  handle retention checks on captures.
- **JI3 (array construction vs recursion):** preserve `u64`→`u32` bounds,
  authority, inclusive charge and initialization; keep the
  [delayed-initialization ABI gate](native-execution.md#delayed-initialization-abi-gate)
  separate from expansion and collection.

#### JB3. Retain publication tables

[Isolated flat-table trials](../performance/native-workloads.md#publication-table-counterexample)
did not justify a blanket container rewrite. Reopen only for a specific measured
reader with 1M/10M-line reader time, patch latency, peak/retained bytes,
concurrent readers and rollback checks.

### NI08 value flow and deletion gates

Checked/overflowing integer operations reuse the prepared signature, VM layout
and JIT call slot ([value layout](value-layout.md#connect-the-existing-producers)).
Preserve `None` vs `Some(0)`, inactive payload clearing, division/min-negation
traps and materialization on escape. Component placement alone regressed wide
matches; Steps 24–26 own escaping results, persistent storage and GC.

## W2. Remove integer iteration overhead at the source

### W2 Route B integration

`for` over bounded integer ranges uses verified Core value structs and
`RangeCursor<T>`. The [installer](../../crates/kagari-runtime/src/code/fixed/ranges.rs)
certifies exact embedded Core bodies/layouts/transitive targets before
publication, and the [verifier](../../crates/kagari-bytecode/src/verify/iteration.rs)
checks staged bounds, argument windows and cursor lifetime independently.
Preserve full protocol execution for unknown operations, non-integer bounds,
erased cursors or any missing proof, including across reload.

## W3. Reduce allocation and page churn

Preserve distinct object identity for empty allocations (`Buffer::new(0u64)`,
`to_array(0)`). Compare lazy private storage against proven elimination of
unobserved allocations in `Vec` and Havlak. Re-measure fixed/dynamic
reservations, mixed classes, holes, 512→520 B transitions and retained slack
after [layout changes](value-layout.md#measurement-gates); keep actor-local
bounded reuse (no shared Engine page pool).

## W4. Separate cancellation from collection and dispatch

Measure opt-in `--features kagari/cancellation` in an isolated single-package
build (avoiding workspace feature unification) on identical stripped KBC.
Coordinate with [NA05-C](native-execution.md#na05-c-shared-call-effects-and-binding)
to separate successful token checks from normal-path frame publication while
preserving polls, fault PCs, sticky cancellation, cleanup and default-off code.

At **Step 28**, pair [CV04 cliff checks](continuous-verification.md#metamorphic-jit-checks-cv04)
with [NA05 stability rules](native-execution.md#na05-optimization-stability):
keep literal loads bound to the executing definition, renew stack credit only on
successful ordinary banked returns to the same outer frame, and verify
[retained loop bindings](native-execution.md#na05-hot-retained-loop-binding)
across updates.

## W5. Materialize escaping keys once

The [partial inliner](../../crates/kagari-codegen/src/compact/graph/inline/prefix.rs)
and [sinking pass](../../crates/kagari-codegen/src/compact/graph/escape/sink.rs)
allow a total prefix to read virtual fields when the residual call dominates
all escaping uses (running displaced polls before commit on rejection and never
replaying effects). For **JI2 guarded factories**, share a read-only decision
only for a recursive edge with an actual sunk input after retry (charging full
speculative growth, keeping `StaticRoot` barriers and ordinary ABI).

### JI4. Closure construction at the first use

Sinking a deferred, unpublished closure into its residual arm requires the same
alias, motion and activation proofs (verifying Host retention before the call
poll on misses). [First-use controls](../performance/native-workloads.md#closure-first-use)
saved allocations without a suite speedup; keep residual calls framed unless the
[non-leaf expansion gate](native-execution.md#design-required-before-general-non-leaf-expansion)
is met.

## W6. Generational and incremental GC

**Local G0–G6 acceptance, 2026-12-26.** [Collector architecture](../architecture/gc.md)
and [Runtime](../spec/runtime.md#collection-pressure-and-failure) own policy.
See [collector controls](../performance/native-workloads.md#collector-controls)
for full tables.

### G3. Pressure, write costs and activation

Target: Minor P99 <2 ms at 150 MiB retained, ≥5× lower mixed frame GC P99, <3%
barrier overhead on Richards/List/DeltaBlue and <5% churn regression (verified
against stopped-actor full reachability oracles and dirty-log failure recovery).

### G4–G5. Interleaved old marking and in-place sweep

Minor during Mark must discover old targets/leases, drain young edges and
preserve promoted marks (with fresh full trace as emergency fallback). In-place
sweep must bound debt across repeated large replacements (G6 held 128.03 MiB
peak vs 1,304.03 MiB earlier) and handle weak cleanup, hole reuse and failed
reservations.

### G6. Pacing, integration and activation

Ordinary 150 MiB gate passed locally against matched synchronous Major (Minor
P99 0.012 ms, Major P99 0.153 ms, frame GC P99.9 0.146 ms vs 2 ms gate, −0.24%
throughput vs 8% gate; mixed 8 MiB P99 6.65× vs G0). **Known regressions kept
open:** checked AWFY vs G0 slowed Havlak (+17.13%), DeltaBlue (+4.36%), Towers
(+4.14%) and JSON (+1.64%). Windows x64 DLL execution and full platform CI
remain open.

#### Limits, large replacements and external roots

Keep [quota and lease controls](../performance/native-workloads.md#limits-large-replacements-and-external-roots)
visible: tight 151 MiB quotas force full-frame pauses (54.7 ms), a 524k ring
adds ~96 MiB over Sync, and mass 128-byte lease replacement costs −12.2%
throughput. Reject policies that hide sweep debt or trade bounded memory for
unbounded latency.

## JIT measurement protocol

### Whole-invocation AWFY work model

Compare complete designs on one frozen wrapping workload before migrating.
Attribute every executed instruction and event to exactly one stage (body/checks,
call/return, allocation/fill, mutation/barriers, transfer/recovery, collection)
with full state carried across repetitions—never multiply independent averages
or substitute guesses for missing counters.

### Research protocol for the next machine

No scheduled migration; save baseline/variant Release binaries under ignored
`target/` and compare against actual production W6 (not the retired offline C++
prototype; W6 already has individual blocks, `LARGE` arrays, card tracking and
hole reuse).

1. **Reproducible baseline:** build `kagari-bench` and `kg` in workspace
   Release, record host/toolchain/JVM/hashes, and run 4 rounds of full wrapping
   AWFY (`--engines jit,java-jit --overflow-checks off --runs 4 --warmups 30 --samples 11`,
   requiring 112 process results and 56 full-native routes). Use
   `benchmarks/tools/awfy_pair.py` for runtime-only A/B pairs with identical
   artifacts.
2. **Account for W6:** run separate diagnostic builds for per-site calls,
   allocations, promotions, card scans, sweep debt and shadow-traversal root
   validation; identify whether each miss is compute, crossing, allocation,
   young-GC or old-GC limited.
3. **One change at a time:** isolate in order: (a) walkable native recovery on
   W6 ([candidate gates](proposals/jit-and-nursery.md#migration-and-rejection-gates)),
   (b) optimizer/closure/escape passes on W6, (c) Immix-style nonmoving line
   reuse, (d) experimental K=2 promotion (only after proving young→old edge
   exposure across barriers, weak refs, marking and sweep).
4. **Price and decide:** validate predictions on held-out cases, run full AWFY
   plus 0/200 MiB persistent-heap GC controls, and enforce the
   [official scorecard](native-execution.md#scorecard). Keep W6 unless a
   complete alternative proves repeatable net gains under memory, pause and
   reload constraints.
