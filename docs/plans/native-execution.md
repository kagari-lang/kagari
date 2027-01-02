# Native execution: design and acceptance

**Open.** The [roadmap](../implementation-roadmap.md#implementation-order) schedules
work. The [execution boundary](../architecture/native.md) owns current synchronous
behavior; [execution](../spec/execution.md), [JIT](../spec/jit.md),
[AOT](../spec/aot.md) and [backend](../spec/codegen-backend.md) specifications
govern it. This plan owns shared optimization, interpreter benefits and Cranelift
acceptance, not new LLVM delivery or a collector rewrite.

- **Performance is below target.** The [Windows wrapping comparison](native-workloads.md#windows-awfy-and-the-redesign-decision)
  misses all three groups and five individual `<2×` cases. Neither
  [hand-CLIF](../performance/native-controls.md#na00-baseline-and-attribution)
  nor [reload](#hot-reload-acceptance) controls close the integrated gates.
- **Next evidence:** follow the [next-machine protocol](native-workloads.md#research-protocol-for-the-next-machine)
  on W6 before adopting new recovery, object motion or promotion rules.
- **Independent delivery:** [LLVM LA02](llvm-aot.md#implementation-and-evidence)
  owns Windows DLL delivery; [NA06](#na06-llvm-integration) protects the existing
  LLVM subset; [NA08](#async-native-lowering) is separate from synchronous J07.

## Compact JIT coverage before 04

Synchronous projection covers verified Compact operations including rooted
Runtime effects for formatting and cold Future creation (with original PCs,
staged windows, rooted captures and body leases, without entering resume bodies).
Distinguish missing entries, projection rejection (PC, carrier and workspace
limits), backend omission, compilation failure and Runtime bridges inside an
admitted body. Test optional fallback and required rejection at link and patch
with rollback, using [route diagnostics](../spec/jit.md) and
[stability controls](#na05-optimization-stability) rather than verification alone.

J01–J07 established synchronous execution behind `Engine`, `LinkedProgram`,
`Actor` and `TypedFunction` (including Cranelift multi-body Windows DLL control
and unobserved synchronous scheduler drives). Verify Linux x64, macOS arm64 and
Windows x64 ABI/differential, source-free, bundle, reload and loader-only jobs
in CI. Rust-side Miri does not execute generated code.

## Final architecture

**Target, not current coverage.** Both Cranelift JIT and offline LLVM AOT consume
one typed scalar/reference SSA projected from verified Compact. The interpreter
remains an independent oracle and explicit mixed-mode option.

| Required outcome | Acceptance evidence |
| --- | --- |
| One semantic input | Source and stripped KBC retain use facts, effects, origins and fallback inputs through emitted machine code. |
| Interpreter benefits | With JIT off, fewer executed reads in loops and across proven calls; apply [NA05-E](#na05-e-workload-and-regression-acceptance). |
| Native calls without interpreter frames | Surviving calls within an owned compilation pass native values in registers/ABI stack; pure edges avoid Scratch frames, pending chains and Runtime dispatch. |
| Optimized managed code | Proven field/array access, generics, closures, interfaces and allocation eliminate checks/allocations on positive controls while preserving aliases, escape and fault order. |
| Precise recovery | Expose live roots, exact PCs, completed effects and owners at collection, reentry, failure and suspension; prove real GC across compiled frames. |
| Reloadable native execution | Current calls specialize for one adopted image; retained closures, queued calls and suspended Futures keep selected bodies with current inner calls until retirement. |
| Native async execution | Compile first entry, ready paths, pending exits and resume blocks; scheduler owns parked state. |
| Competitive JIT & deployable AOT | Meet the [scorecard](#scorecard) and [reload targets](#hot-reload-acceptance) on live reloadable JIT; deploy Static and Reloadable LLVM independently under LA. |

### Semantic facts and proof ownership

Sema and MIR own source decisions; Compact verification owns executable safety;
Runtime owns linked declarations, layouts, access, current bindings and live
state; Codegen owns proofs over its exact SSA revision and selected dependencies.
Recover facts from verified Compact first—no second portable graph,
compiler-dependent verifier or unchecked producer hints. Recheck transformed
output rather than replaying source proofs.

## Product decisions

- **Arithmetic (D04–D06 settled):** apply the [integer policy](../spec/value-semantics.md#explicit-integer-arithmetic)
  before optimization across VM, Cranelift and LLVM (checked in dev/default SDK,
  wrapping in Release scripts, explicit overrides win; division/remainder by zero
  and signed `MIN / -1`, `MIN % -1` always trap). D07 masks nonnegative shift
  counts and rejects negative signed counts at full width.
- **Field stability (D03):** a stable `val` chain fixes field identity, not
  pointed-to `var` contents across aliases or calls; never hoist a fault ahead
  of a committed store.
- **Compound assignment (D14 settled):** direct compound updates re-read the
  target slot after RHS evaluation (`S += rhs()` preserves writes made by `rhs`);
  projected updates keep the original captured object and indexes.

## Execution contract

### Call depth and storage

No synthetic frame quota for eliminated calls. Preserve actual Scratch capacity,
machine headroom probes (before prologue consumption across spills, outgoing
arguments, adapters, recursive cycles and reentry), heap checks, cancellation
and diagnostic truncation.

### Root handoff before frame retirement

Keep banks and the pending chain until every collecting descendant can expose
all callers. Separate the shared semantic transition contract from backend
root storage: prioritize Cranelift JIT `UserStackMap` + FP segments behind an
isolated experimental entry, retaining simplified fixed-cursor shadow slots as
fallback if paired end-to-end measurements (including spills, reloads, map
bytes and walking cost) favor them.

- **Before transfer:** expose live caller references, partially evaluated
  argument windows, exceptional successors and bases of live interior pointers.
  Protect last-use inputs until callee ownership is established; never lapse
  ownership on admission failure.
- **On return or failure:** protect results before retiring callee roots,
  reacquire bank addresses after callbacks, and never restart after effects.
- **Selected design:** unify the semantic transition contract first, then
  prioritize Cranelift JIT `UserStackMap` + FP segments in an isolated
  experimental entry (keeping simplified fixed-cursor shadow roots as fallback
  and AOT paths decoupled); see [native call ABI](proposals/native-call-abi.md#3-runtime-transitions-and-root-ownership).
  Require the [handoff fixture](../../crates/kagari/tests/fixtures/embedding/jit/reference-mixed.kgr)
  and [pending tests](../../crates/kagari/tests/compact_jit/pending.rs).

### Delayed initialization ABI gate

**Independent JI3 proposal, not implemented.** Distinguish redundant outgoing
clears (only removable with complete deferred-argument proofs) from shifting
non-input local suffix initialization of a fresh private framed call from caller
to callee. If adopted:

1. Keep the contiguous non-input suffix untouched on a single-entry private path
   that returns without observing it; keep public and observed entries eagerly
   initialized.
2. Complete initialization on every other edge **before** any read, partial
   write, spill, borrow, publishing child, cancellation hook, fault or callback;
   never repeat on resume or tail restart.
3. Audit every unsafe consumer and update [JIT](../spec/jit.md#runtime-abi-and-safepoints)
   and [Runtime call](../architecture/runtime/calls.md#same-image-machine-calls)
   contracts first. Reject per-frame dirty bits or cold-clear bloat; discard if
   paired uninstrumented runs show only shifted cost.

### Design required before general non-leaf expansion

Leave residual calls on physical frames under NI03. Revisit only for measured
residual cost after JI1 and W5. Require the [recovery design](proposals/native-call-abi.md)
and evidence for each expanded path covering:

1. Physical location or legal reconstruction of every live reference, scalar,
   argument window and result at each surviving call after register allocation.
2. Frame depth, bank capacity, slot initialization/reuse/retirement and pending
   physical callers during [publication](../../crates/kagari-runtime/src/vm/jit/direct.rs)
   and Host reentry.
3. Preserved polls, innermost fault PCs, committed writes, once-only argument
   evaluation (never replaying effects) and [patch invalidation dependencies](../spec/jit.md#optimization-dependencies-across-patches).

### Bindings and hot reload

Follow [publication and adoption](../architecture/runtime/reload.md) and
[call selection](../spec/module-activation.md#live-installations-and-call-selection):
static bindings fix proven targets on non-reloadable installations; ordinary
calls use the actor's adopted view; retained closures, cold Futures, admitted
frames and queued invocations keep selected bodies/providers/type environments
with current inner calls; dynamic calls guard receiver and view at use.

Enforce [reload scope](../spec/module-activation.md#reload-scope) on independent
graphs (bind trusted Core/Alloc/Std origins and providers; reject drift before
publication). Within one adopted image, optimize on the same evidence as fixed
code and invalidate affected purity/escape/inline proofs on adoption (e.g. if
v2 makes a pure helper allocate or collect, old callers must drop both the
inlined body and no-root proofs).

### NA05 hot retained loop binding

Reuse an installed expansion only while all dependencies and the no-private-transfer
proof hold; otherwise specialize an exact retained loop on measured demand,
keeping queued owners weak and attaching compiled batches to the adopting image.
Bind ordinary slots to live dependencies, clear stale cross-call reads, preserve
ordinary dispatch for effectful replacements and check staged release under
[reload acceptance](#hot-reload-acceptance).

### Async native lowering

**Through NA07:** async bodies and resumes may remain interpreted (recorded as
mixed execution). **NA08/NA09:** compile async entry, ready paths, pending exits
and resume blocks in Cranelift JIT from verified Compact while Runtime keeps the
[driver](../../crates/kagari-runtime/src/vm/driver.rs) and
[parked state](../../crates/kagari-runtime/src/vm/parking.rs). Keep synchronous
calls free of suspension overhead.

- Cold Future construction selects its body without starting it; ready awaits
  continue without yielding or repeating operands.
- Pending awaits save verified resume state, live values/roots, the awaited
  operand, code/provider leases, type environment, cancellation and error
  provenance—no native stack frame or Rust loan crosses suspension.
- Wakes restore once with retained body/literals/types and current ordinary
  inner calls. Prove actual Cranelift entry and resume PCs on stripped input
  across multiple suspensions, forced GC while parked, failure, cancellation and
  v1-Future-under-v2 reload.

## Standard library intrinsics

NI01–07 and JB2 scalar leaves are installed; see [intrinsic controls](../performance/native-controls.md#ni01-local-control)
for historical measurements. Registration supplies operation identity; Runtime
matches provider, signature, receiver, result encoding and policy—never license
an intrinsic by spelling or annotation.

### General Native calls

Keep process-local scalar leaves distinct from [managed operations](../architecture/native.md#installed-operations).

#### Scalar call contract

Admit only bounded, side-effect-free, non-unwinding, non-allocating computation
with one direct scalar output (`f32`/`f64`, sign/zero-extended `i8`–`i64`/`u8`–`u64`,
canonical `u32` for `bool`/`char`). Do not fold, merge or reassociate extended
math; keep panicking or allocating providers (`powi`, `gcd`, slices) behind
ordinary checked adapters. Preserve call polls, valid-bit checks and retained
provider selection. Exclude process-local targets from offline AOT bundles and
reject leaked process pointers in the backend.

### NI03 guarded calls

Expand a total prefix only when the residual arm still calls the original body
with evaluated arguments, full admission and exact PCs, preserving roots,
displaced polls, ordered stores and dependencies (see [W5](native-workloads.md#w5-materialize-escaping-keys-once)
and [codegen review](../review/codegen.md#intrinsic-and-offline-call-checks)).

#### Later intrinsic work

| Phase | Open decision |
| --- | --- |
| **NI07** | Extend the [scalar call contract](#scalar-call-contract) only for measured consumers under [JB2](native-workloads.md#jit-performance-priorities); keep offline AOT on Runtime imports. |
| **NI08 (Steps 24–26)** | Follow [value-layout producers](value-layout.md#connect-the-existing-producers) and [NI08 gates](native-workloads.md#ni08-value-flow-and-deletion-gates) through real calls and storage without Native-only layouts. |
| **NI09 (Step 28)** | Evaluate cross-function AOT expansion (static vs reloadable) while preserving current inner calls from retained bodies and rebindable expiring edges. |
| **NI10 (Step 30)** | Re-verify integrated execution, build costs, memory and reload; report external demo workloads separately with pinned revisions. |

## Migration and acceptance

| Scope | Status and next check |
| --- | --- |
| NA00 | [Historical controls](../performance/native-controls.md#na00-baseline-and-attribution), not a current denominator. |
| NA01–04 | Verified native SSA, call selection, private paths, guarded access and reservations have local evidence; preserve execution and publication controls. |
| NA05 | Interpreter benefits, surviving calls, effects, pressure and scale in [roadmap order](../implementation-roadmap.md#implementation-order). |
| NA06 | Protect existing LLVM consumers on every shared contract change. |
| NA07 | Synchronous JIT (current and retained code, real calls, tiering, scale isolation, sustained ticks, reload and first scorecard). |
| NA08 | Shared continuations and actual compiled Cranelift async entry and resume. |
| NA09 | Integrated VM, live JIT, async, scale, sustained server, retirement, final scorecard, independent review and CI. |

### NA06 LLVM integration

Keep the [existing LLVM subset](llvm-aot.md#implementation-and-evidence) working
whenever shared `NativeSsa`, physical scheduling, layouts, roots or call
contracts change; regressions block the NA checkpoint. Preserve mixed
native/interpreted root handoff ([LA04](llvm-aot.md#la04-collection-across-an-interpreted-caller)).
Additional LLVM coverage, deployment and performance belong to LA; CG proposals
remain [deferred](proposals/shared-codegen.md).

### NA05 shared optimization and interpreter acceptance

With JIT disabled, demonstrate fewer executed reads in loops and across proven
calls while preserving aliases, evaluation/fault order and bounded VM
preparation. Native timings cannot close interpreter work.

#### NA05-C shared call effects and binding

Track actual targets through copies and forwarding (never by signature or reused
slot), keep unknown operations as barriers, and invalidate affected summaries
and root/alias proofs on callee edits. Propagate unsigned bounds across exact
copies only (never self-proving backedges).

##### NA05-C P0 Native call protocol

**Gate before budget tuning.** Classify every call site: missing body,
Runtime-mediated dispatch, private machine call or eliminated call.

1. Plan legal calls from verified projection independently of expansion budgets;
   prefer compatible exact private targets and keep checked frames for managed,
   collecting and recursive edges.
2. Guard live closure tags/captures and interface views/slots at each call
   without turning one caller's prediction into a shared callee fact; keep
   ordinary bindings current and closures retained.
3. Keep ordinary Runtime fallback on misses/denials before effects—never
   deoptimize or replay committed writes.
4. **Required evidence (50,003 iterations):** across direct scalar/managed
   helpers, forwarded captures and alternating interfaces (1/8/9 targets,
   128/129 placements), prove **50,003 actual transfers** per eligible edge with
   zero interpreted entries and zero Runtime script dispatches on warmed hits
   (expansion disabled vs enabled), within the [1.25× hand-CLIF ceiling](#scorecard).

For **Route B concrete iterators**, preserve concrete associated cursors across
adapters alongside erased dynamic traversal, shared progress and reload without
per-item wrapper growth on eligible private paths.

##### NA05-C P2b-V Compact verification

Keep the [independent Compact verifier](../architecture.md#compact-verification-boundary)
authoritative over final emitted/decoded operands, types, access, applications
and activation coverage—never optimizer provenance.

#### NA05 optimization stability

Resolve semantics and safety before spending expansion/dispatch budgets; scope
proofs to the affected value, operation, binding and lifetime so a cold miss
never collapses unrelated hot paths. Enforce deterministic **metamorphic tests**
in CI covering folded branches, swapped comparisons, nested guards, unused
closures across 1/8/9 and 128/129 boundaries, unused Host types and reversed
root arrival:

1. **Behavior:** exact results, effects, fault PCs, cleanup and reload across
   VM, actual native execution and stripped KBC.
2. **Work:** non-timing assertions on MIR, verified Compact, allocations, field
   reads and `jit-entry-counts` (never gate CI on wall time or assembly dumps).
3. **Cost:** paired unobserved Release runs on dedicated hardware against the
   [scorecard](#scorecard) and [reload targets](#hot-reload-acceptance).

#### NA05-E Workload and regression acceptance

Require positive, negative and application controls; investigate repeatable
unrelated JIT or variant regressions >5% and reject cliffs or shifted cost (such
as the [cold division counterexample](../performance/native-controls.md#cold-division-counterexample)).
Track object/array reservation demand (including 512→520 B) under
[W3](native-workloads.md#w3-reduce-allocation-and-page-churn) and string slice/copy/allocation
costs separately at Step 25.

## NA05 resource limits and large programs

Bound local representations and disproportionate work, never whole-project
totals. Keep `max_stack_bytes` (8 MiB default) and `max_heap_bytes`
(`usize::MAX` default) independent of Native stack checks. Keep verifier storage
bounded per local bank and stream canonical F5 words (see
[verification scale study](../performance/scale/verification.md#combined-solver-and-linking)).

### Large project acceptance

Scale each dimension independently alongside a representative mixed project
(source, independent KBC, split packages, KAPP and whole successors). These are
test workloads, not validity ceilings.

| Workload | Required observation |
| --- | --- |
| 1,000,000 source lines & 10,000 linked modules (varied independently) | Compile, emit, load, bind and execute known results; record files, source bytes, reachable modules and outputs. |
| 100,000 functions & 100,000 distinct generic specializations | Resolve and execute low/high indices; verify deduplication, stable slots and a recursive-growth negative control. |
| 10,000,000 Compact words & valid ≥256 MiB artifact | Exercise direct, split KBC and KAPP using referenced data (no padding-only witness); separate input, expanded and retained bytes. |
| Same large program, one edited function + 10,000 successive fixes | Verify whole-successor correctness, preserved eligibility, retained calls, rollback and incremental cost. |

Exercise true encoding boundaries, malformed inputs, interrupted verification,
optional JIT exhaustion (huge body beside small hot sibling in both orders) and
actual VM/JIT/AOT execution. Keep 10M-line probes separate from defaults and
supported capacities until all routes complete.

### Scorecard

Run paired unobserved Release workers ([AWFY guide](../../benchmarks/suites/awfy/README.md#official-size-comparison),
[JIT controls](../../benchmarks/README.md#jit-isolation-controls)), recording
commit, host, toolchain, features, overflow policy, GC, cancellation, cache
state, medians and ranges. Keep compilation, verification, link, first call and
warm execution separate.

- **AWFY policy:** score release JIT with `--overflow-checks off` against
  unmodified Java on warmed default HotSpot (matching Java wrapping arithmetic)
  while keeping `--overflow-checks on` as an independent correctness/regression
  control. Never mix policies, rewrite scored AWFY algorithms with manual
  pooling/value structs, or drop slow cases.

| Comparison | Required result |
| --- | --- |
| Production JIT vs strongest legal hand-written Cranelift | Geomean ≤1.10× (compute ≤1.05×, branches/fields ≤1.10×, arrays ≤1.15×, surviving calls ≤1.25×, recursion ≤1.30×). |
| Full AWFY (`--overflow-checks off`) vs warmed HotSpot | **NA07:** ≤1.30× overall, micro ≤1.30×, macro ≤1.80×. **NA09:** ≤1.20× overall (same group bounds). **Every case <2×** (median of within-round paired ratios) at both stages. |
| Stability & Host | Stable across 16/32/128 boundaries; unused Host registration ≤1.10× control; investigate repeatable VM increases >3% overall or >5% per case. |
| Go & LLVM controls | Report 14-case Go controls separately; score LLVM independently under [LA](llvm-aot.md#performance-objectives). |

### Hot reload acceptance

Measure warm paired process ratios (median + range) with live compatible-update
support enabled; report cold/first-use latency and surviving Runtime transitions
separately.

| Warm work (numerator / denominator) | Maximum ratio |
| --- | ---: |
| JIT pure computation with subscription / fixed installation | 1.03× |
| JIT ordinary business tick with subscription / fixed installation | 1.05× |
| Unchanged hot code after unrelated compatible update / before | 1.05× |
| Current code after repeated updates / single update to final version | 1.05× |
| Current code with many old computations live / equivalent fresh state | 1.05× |
| Warm retained JIT handler / equivalent fresh handler | 1.20× |

### Sustained server run & closing NA09

Drive multi-actor business ticks across v1→v2→v3 updates with retained closures,
queued calls, cold Futures and parked tasks; verify exact outputs, current inner
calls, once-only effects, p50/p95/p99 tick stability and reclamation of roots,
type environments and specialized code after final release.

Close NA09 only when all of the following hold together with CI evidence on
Windows x64, macOS arm64 and Linux x64: NA05 interpreter benefits, Route B
iterators, large-project resource admission, full live JIT + compiled async
entry/resume, hand-CLIF + HotSpot + reload scorecards, zero NA06 LLVM
regressions, and updated specs/architecture/benchmark docs.
