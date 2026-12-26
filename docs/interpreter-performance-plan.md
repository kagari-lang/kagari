# Interpreter performance investigation and execution plan

## Status and authority

[IP20 VM data production](#ip20-vm-data-production) concluded locally.
The [measurements](#ip20-execution-notes) support keeping packed BX01
and holding BX03.2. No VM or Core change passed the performance gates.

**Status: active, authorized on 2026-10-17; IP08-IP11 evaluated; IP12 lifecycle
performance acceptance remains blocked; IP13 first checkpoint measured on
2026-12-09 with decisions D2-D5 open.** Retained changes and integrated execution
results are committed; do not treat this status as complete acceptance. The user
requested autonomous execution and coherent phase commits. The
[roadmap](implementation-roadmap.md#interpreter-performance-follow-up) owns activation
and dependencies. This document owns the finite phase order, decisions, acceptance
and progress ledger; it does not reopen completed IP01-IP07 work.

The [plain Result work](#plain-result-and-standard-propagation) supersedes
implicit diagnostic capture in the earlier propagation trials. Direct lowering
and managed-slot enums pass both pinned comparisons. P1's three historical
microbenchmark regressions remain unattributed.

On 2026-10-19 the user separated and prioritized the
[bytecode optimization plan](bytecode-optimization-plan.md). BO01-BO04 may proceed
before IP12 completes, with their own current-revision baseline, acceptance and
ledger. The former instruction-model extension is no longer part of this plan.
This document retains only IP08-IP12 and its unresolved lifecycle gate; the separate
migration neither waives that gate nor requires resolving it first.

On 2026-12-09 the user authorized the first [IP13](#ip13--compact-dispatch-and-call-protocol)
checkpoint from the [remediation checklist](interpreter-remediation-checklist.md).
Its [ledger](#ip13--first-checkpoint-2026-12-09) and
[follow-up record](#ip13-follow-up--guarded-roofline-and-single-mechanism-experiments)
hold the retained and reverted experiments, the reorganized
[Wave 1–3 `/goal` execution queue (`G1`–`G13`)](interpreter-remediation-checklist.md#43-sequential-goal-queue-g1g13),
and the open decisions `D2`–`D5` that remain outside autonomous execution.

[Performance measurements](performance-baseline.md#interpreter-attribution-windows-2026-10-17)
own the measured revision, machine/toolchain, raw-data methodology, results and
reproduction commands. [Architecture](architecture.md#runtime-model) and the
[execution specification](spec/execution.md) own current behavior. Proposed models
below are not implemented contracts.

On 2026-12-11 the user authorized **IP14: await-only driving** from the
[runtime review](runtime-architecture-review.md#64-shortest-convergence-path-and-minimum-evidence).
This is an explicit execution-policy change, not another IP13 micro-optimization.
It removes transfer slicing and its public budget API while retaining cancellation,
real Await continuations, cleanup and current-call reload selection. Scheduled
synchronous JIT and a new explicit `yield_now` API remain separate, unactivated work.

On 2026-12-11 the user authorized **IP15: allocation-driven GC and opt-in
execution cancellation**. Keep the unlimited-quota zero-estimate fast path;
collect only at rooted managed allocation/backing-growth boundaries. Remove the
entry Poll opcode and Return polling. Default trusted execution has no automatic
loop/call cancellation checks; the `cancellation` feature opts in. Compilation,
task lifecycle and explicit provider token checks remain separate. JIT/AOT return
PC publication and one AOT cancellation-mode bit are part of the same finite cut.

On 2026-12-12 the user authorized the six [IP17](#ip17-normal-completion-in-concrete-mir)
steps after the post-IP16 review of Never, cold branches and array linking.
Earlier lifecycle gates are independent.

On 2026-12-12 the user authorized [IP18](#ip18-suspension-at-await) to review
and simplify suspension from bytecode admission through parked-chain restore.

On 2026-12-12 the user authorized [IP19](#ip19-outgoing-window-consumption)
to separate logical argument consumption from GC root retirement.

## Benchmark organization and AWFY (2026-12-13)

The user separated general language performance from standard library quality.
The [unified CLI](../benchmarks/README.md) supersedes historical runner commands,
package names and freeze paths below. Use those historical commands only with
their recorded revisions. Re-freeze matched baselines after the harness move;
do not weaken input checks to accept an older report.

- **BM00–BM03:** one `kagari-bench` package and `scripts/bench.py` entry point.
  Inventory: seven original, eleven source forms, 29 micro controls plus numeric,
  cost, execution-control, storage, initialization, SDK, stdlib and frontend
  probes. Matched cases share fixtures with JIT tests. Retired the transitional
  shared-generic comparison, not the real collection or Host coverage.
- **BM04–BM06:** separate artifact preparation, isolated workers, evidence and
  reports; named matched freezes and paired gates, content-addressed AWFY
  programs/classes and per-round checkpoints. AST/HIR/LSP retain their own
  contracts. CI runs Python tooling, HIR evidence, AWFY VM/Lua oracles and the
  existing Windows native matrix through the new routes.
- **BM07, AW00–AW05:** [pinned AWFY and port contract](../benchmarks/suites/awfy/README.md)
  with nine micro and five macro ports. All 14 reduced-input checks passed on
  VM, Lua, JIT and both JVM modes. AOT sampled Mandelbrot and DeltaBlue only.
  Havlak initially exhausted the Windows native thread stack; a benchmark-only
  64 MiB stack passed without removing DFS or bypassing native admission.
- **AW06–AW07:** [first official-size round and attribution](performance-baseline.md#awfy-windows-2026-12-13).
  VM speed 0.5795× Lua; JIT 13/14 unmixed, not scored. One complete round is
  exploratory: the second hit a 20-minute command timeout. No cross-process
  stability claim. Treat 1× Lua for the interpreter and 10× for full JIT as
  engineering targets, not measured parity, CI gates or promises. First isolate
  reference/enum traversal in List and separate native call and effect costs.
  No changes to execution policy or collection implementation in this work.

Local validation included the 47 matched checks, scoped Rust harness and JIT
fixture tests, Python evidence tests, one seven-pair precompiled micro self-pair,
HIR correctness, collection hit, runtime reload, Windows List sampling, fixture
formatting, structure, formatting and workspace Clippy. The one-pair smoke report
was correctly rejected by the gate; the seven-pair run passed. Other platforms,
workspace tests and broader native matrices remain CI scope. The longer second
round is outstanding, not silently replaced with a smaller workload.

### AWFY feedback latency (2026-12-13)

The original five-engine round took about 699 s by log timestamps, including
445 s for Kagari JIT. It is not the right feedback loop for interpreter work.
The [development workflow](../benchmarks/suites/awfy/README.md) now measures
all 14 VM cases by default. Calibrated smaller inputs and bounded batching keep
work visible without changing the problem per engine. Havlak needed a second
knob: even `n=1` builds 5,213 nodes. Limit only extra recognition passes in
short runs and keep the initial recognition and upstream oracle. `--full` owns
live official-size comparisons; historical VM and external medians are separate
trend columns, never regression gates or live scores.

At `e3b32a3a1` plus this change, same [Windows host and Release setup](performance-baseline.md#awfy-windows-2026-12-13),
normal GC, default Cargo jobs, one execution worker at a time. Cold sequential
KBC preparation initially took 11.10 s of 22.48 s. Grouping misses into at most
four parallel compiler processes avoids overlapping compilation and measurement.
Each group reuses the SDK. The [Engine](../crates/kagari-runtime/src/api/engine.rs#L52)
links programs independently and shares its page pool; each case gets its own
actor and heap. Do not use grouped measurements as process-isolated evidence.

Measured wall seconds inside the driver, including metadata and Cargo checks,
excluding shell startup and final report output. These are individual samples,
not a speedup estimate. The Release build was cached for all three VM commands.

| `uv run python scripts/bench.py` arguments | KBC hits | Cargo | KBC prep | Workers | Total |
| --- | ---: | ---: | ---: | ---: | ---: |
| `freeze --name awfy-dev-initial --suite awfy` | 0/14 | 0.57 | 2.00 | 5.06 | 9.74 |
| `run awfy --baseline awfy-dev-initial` | 14/14 | 0.53 | 0.02 | 5.28 | 7.85 |
| `run awfy --bench` | 0/14 | 0.67 | 2.10 | 26.84 | 31.65 |

`reference awfy` ran Lua and both JVM modes once each on the development set
(15.56 s including setup). Even with the same VM binary, CD showed +51.08%
(88.57 vs 58.63 ms); `--only cd` returned 59.57 ms (+1.62%). Keep outliers
and investigate before treating a change as causal. Selected checks covered
all check-scale VM/Lua oracles, grouped JIT on Mandelbrot and Havlak, full
Mandelbrot VM/Lua/JIT/AOT rotation with two rounds, reduced NBody counting,
snapshot compatibility and batch validation. No repeat of the long five-engine
full run. Other platforms and workspace test matrices remain CI scope.

## Objective and non-goals

Reduce the actual work required by pure interpretation, rather than accumulating
workload-specific shortcuts. Compare Kagari's interpreter with PUC Lua 5.4, not
LuaJIT, native helpers substituted for script bodies, or either language's JIT.

The existing long-term parity objective remains: every unchanged matched workload
must take no more than Lua time on the same machine, with uncertainty investigated
near parity. A successful bounded implementation checkpoint is not proof of parity.
There is no promised speedup from the source findings alone.

This follow-up owns internal call admission/return, prepared instruction and operand
transport, and bounded collection check/commit ownership. It does not activate:

- JIT/AOT expansion, automatic tiering or benchmark substitution.
- A new GC, universal eight-byte Value, enum unboxing or special Option semantics.
- Per-session storage segmentation or abandoned-owner notification queues.
- Further [object storage work](implementation-roadmap.md#object-storage-overhead),
  [collection-library follow-ups](implementation-roadmap.md#collection-follow-ups) or
  [host API follow-ups](implementation-roadmap.md#host-api-and-update-execution).
- Unrelated compiler/language changes, including the roadmap's shared-generic Add
  lowering follow-up. The generic identity benchmark does not prove that feature.

If attribution identifies a substantial change outside these boundaries, record it
here as a decision requiring separate authorization; do not silently expand a phase.

## Evidence and diagnosis

The Windows investigation at `88e87fd4` found 16 matched workloads taking
2.48-41.94 times PUC Lua 5.4.9 time. These are warmed complete workloads, excluding
compilation, verification, preparation and linking, not isolated operation costs.
The preceding macOS measurements are separate historical evidence.

| Finding | Confirmed evidence | What remains unknown |
| --- | --- | --- |
| Excess logical work | Arithmetic executes 550,015 Kagari operations versus 250,007 Lua operations; Kagari performs five local reads/writes per successful iteration. | Time attributable to transport versus dispatch, polling and arithmetic. |
| Heavy small calls | Moving the same recurrence into a helper increases Kagari elapsed time about 9.34x while logical operations grow about 1.40x. Calls and recursion have no per-call allocator traffic. | Non-overlapping time shares of admission, transfer, initialization, ownership and return. |
| Surviving scalar machinery | Release-object assembly contains a jump-table dispatcher, operand-state checks, an out-of-line cancellation check and indirect numeric-kernel Result transport. | Branch/cache effects and the gain from any particular representation change. |
| Dynamic invocation costs | Warm interface/shared-generic runs allocate no new environments or applications per call; application-key lookup and semantic admission still execute. | Relative cost of warm selection, application lookup, generic transport and return checks. |
| Repeated collection work | Map insertion has two contains_key calls followed by insert; sealed Vec set overlaps preflight and commit checks. | Elapsed benefit of a unified transaction and impact across custom-key/reentrant paths. |
| Map result protocol | The fixture's 2,000 successful gets construct 2,000 heap enum objects, then execute 2,000 variant tests and 2,000 payload reads through VM boundaries. | Separate contributions of allocation, native transition, enum handling and GC. |

These are not proof that every check is redundant. Nor do two-process diagnostic
measurements establish small-change significance. No current-HEAD CPU-stack or
hardware-counter profile was collected. The historical approximately 81% broader
scalar-loop sample share must not be relabeled as current dispatch cost.

### Example: a scalar loop

For the successful iteration of `sum += i % 97; i += 1`, current Kagari execution
can be summarized as follows. This is a logical sketch, not an instruction dump:

```text
load i; load n; compare; branch
load sum; remainder; add; store sum
increment; store i; jump
```

Lua's matching while loop uses comparison/control flow, constant remainder,
addition, immediate increment and a backedge: five dispatched handlers on the
successful numeric path. Both fixtures use while; specialized Lua numeric-for
instructions do not explain this comparison.

Kagari already hoists constants and reuses temporary storage. The remaining model
keeps named locals separate from temporaries and prepares their reads/writes as
moves. Reducing physical slot count therefore does not remove those operations.
A better model must explain how debugger-visible local values and canonical trap
positions remain available when physical transport changes.

### Example: a tiny script call

For `state = step(state)`, the current useful body is only a few arithmetic
operations, but the runtime performs:

```text
end caller cursor borrow
select prepared target
admit arguments and executable dependencies
initialize callee window; transfer arguments; publish roots
enter callee region
return; retire callee window; publish result
re-enter caller region
```

The proposed direction is one authoritative internal invocation transition carrying
already-established selection and source-window evidence through transactional
admission and return. It must still validate actual values, unavailable candidates,
changed dynamic receivers/environments, depth and destination authority. It is not
an unchecked public call API or a second fast-call implementation.

### Example: a map result

For `match values.get(key) { Some(value) => value, None => -1 }`, the integer-key
fixture performs a builtin-key lookup, allocates an ordinary enum result, then
separately tests and projects that enum. It does not call script Hash/Eq or allocate
a vector for each integer key. Lua returns the existing value or nil directly.

Option discrimination is required; today's allocation and VM transitions are
representation choices. First attribute them separately. This plan may investigate
prepared enum handling, but does not authorize a heap-layout/Option representation
migration or a private map-only result format.

## Mature architecture defaults

Prefer an established mechanism when its ownership and semantic assumptions fit.
The default is to adapt the models below through existing owners, not invent another
cache, proof wrapper or fast-path subsystem for each workload. A custom alternative
must explain which concrete Kagari requirement the mature model cannot satisfy,
what minimal adaptation is needed, and how correctness and performance will be tested.
This chooses reference models, not unmeasured implementation details or speedups.

### Reference versions and evidence

Sources were consulted on 2026-10-17. Lua sources identified themselves as **5.4.9**;
OpenJDK implementation references are pinned to **jdk-25-ga**, x86 template
interpreter code. These are not observations of JIT-compiled Java execution. The
**Java SE 25 JVM specification** establishes abstract contracts, not physical frame
layout or a requirement to generate assembly handlers. Rust implementation/API
references are pinned to **1.90.0**; the MIR development guide is a rolling explanation
read on that date, not a benchmark or versioned implementation guarantee.

| Source | Mechanism actually used as evidence |
| --- | --- |
| Lua 5.4.9 [lopcodes.h](https://www.lua.org/source/5.4/lopcodes.h.html), [lvm.c](https://www.lua.org/source/5.4/lvm.c.html), [ldo.c](https://www.lua.org/source/5.4/ldo.c.html) | Register operands, immediate/constants, comparison-controlled jumps, arguments already on the shared stack and frame switching within one interpreter invocation. |
| JVMS SE 25 [verification](https://docs.oracle.com/javase/specs/jvms/se25/html/jvms-4.html#jvms-4.10), [frames](https://docs.oracle.com/javase/specs/jvms/se25/html/jvms-2.html#jvms-2.6), [typed instructions](https://docs.oracle.com/javase/specs/jvms/se25/html/jvms-2.html#jvms-2.11.1) | Link-time instruction/initialization constraints, predeclared frame requirements and operations whose types are already known. |
| OpenJDK jdk-25-ga [verifier.cpp](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/classfile/verifier.cpp), [stackMapFrame.cpp](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/classfile/stackMapFrame.cpp), [templateTable_x86.cpp](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/cpu/x86/templateTable_x86.cpp) | verify_iload/get_local establish local contracts; fast_iload and iop2 generate direct typed handlers. prepare_invoke consumes resolved method-entry facts while retaining dynamic duties. |
| OpenJDK jdk-25-ga [templateInterpreterGenerator_x86.cpp](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/cpu/x86/templateInterpreterGenerator_x86.cpp), [interp_masm_x86.cpp](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/cpu/x86/interp_masm_x86.cpp), [frame.cpp](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/runtime/frame.cpp) | generate_normal_entry positions parameters and initializes additional locals; dispatch/safepoint handlers and VM calls publish execution state; oops_interpreted_do scans mapped live references. |
| Rust 1.90.0 [MIR VarDebugInfo and VarDebugInfoContents](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_middle/src/mir/mod.rs#L1231-L1289), [MIR guide](https://rustc-dev-guide.rust-lang.org/mir/index.html) | Named-variable debug identity maps to a place or constant independently of physical storage; source variables and temporaries need not have separate storage categories. |
| Rust 1.90.0 [HashMap Entry](https://doc.rust-lang.org/1.90.0/std/collections/hash_map/enum.Entry.html), Lua 5.4.9 [lvm.h](https://www.lua.org/source/5.4/lvm.h.html), [ltable.c](https://www.lua.org/source/5.4/ltable.c.html) | An occupied/vacant entry or found slot carries a membership decision into its update instead of asking independent layers to rediscover it. |

### Preferred models and priority

This table maps decisions into the existing phases; it adds no new work stream.
Priority follows proof dependencies and measured impact, not a claim that every
listed mechanism must be implemented.

| Priority / phase | Preferred mature model | Kagari change to investigate | Disposition |
| --- | --- | --- | --- |
| Prerequisite, IP08 | JVM verifier-to-interpreter proof boundary | Inventory exactly which facts the executable seal, physical preparation and admitted window establish. | Adopt the proof discipline; do not assume missing proofs. |
| First implementation focus, IP09 | Lua internal frame switching, OpenJDK resolved invocation facts | One internal call/return transaction consumes prepared facts instead of reacquiring the same evidence through general APIs. | Adapt through current windows/roots; a new stack ABI remains conditional. |
| Next representation decision, IP10 | Rust debug-location separation and Lua direct register operands | Map source locals to their current execution locations, avoiding a permanently separate mirror slot solely for inspection. | Prefer this model if local transport is changed; preserve existing debug availability. |
| Same IP10 decision, not a second phase | JVM type-directed handlers and Lua compact operand forms | Compare a uniform prepared operation model with the current indirect-kernel ABI and operand/state traffic. | Adapt only with attribution; retain common numeric semantics. |
| Bounded library work, IP11 | Rust Entry / Lua found-slot update | One checked map insertion owner; one sealed Vec admission/commit transaction where reentry is excluded. | Prefer existing standard mechanisms before custom handles/storage. |
| Cross-cutting, IP09-IP11 | Managed-runtime state publication at effect boundaries | Explicit PC, root and executable-dependency publication before callbacks, allocation/GC, parking and observation. | Retain/adapt the current foundation; do not weaken polling. |

#### Proof boundary: establish once, consume only while valid

**Historical IP08–IP10 diagnosis.** The cited verifier, frame and debug paths
predate Compact. Recheck their invariants against the current executable.

JVMS verification proves instruction types, valid local access and assignment before
use. OpenJDK's local-load handler therefore need not rediscover those facts. This
is a useful target for Kagari, but current verification is not yet equivalent:

- [MIR flow verification](../crates/kagari-mir/src/verify/flow.rs) checks definite
  initialization along reachable control flow.
- [Bytecode flow verification](https://github.com/kagari-lang/kagari/blob/ec3996a25d376d26dfb7ca2757c2669e6bc0c6bf/crates/kagari-bytecode/src/verifier/flow.rs)
  currently returns early for ordinary functions that neither suspend nor contain
  MakeFuture. Its full initialization analysis is therefore not a general seal for
  ordinary source-free bytecode. A declared slot representation is not that proof.
- [Physical layout](https://github.com/kagari-lang/kagari/blob/ec3996a25d376d26dfb7ca2757c2669e6bc0c6bf/crates/kagari-runtime/src/module/execution/layout.rs) assigns
  bank/slot locations. Slot coloring must preserve any initialization/type evidence;
  a ScalarSlot alone does not prove initialized contents or live-window authority.
- [Frame APIs](https://github.com/kagari-lang/kagari/blob/ec3996a25d376d26dfb7ca2757c2669e6bc0c6bf/crates/kagari-runtime/src/frame.rs), including jump_to and writes,
  and resume/native-result publication must be included in the proof inventory.
  An in-range arbitrary PC is not automatically a verified CFG successor.

Retain the existing dynamic checks pending this inventory. Their completeness is
not established here: scalar initialization flags describe physical slots rather
than every logical definition after reuse, managed slots have different admission,
and an in-range PC does not prove a legal CFG transition. This review demonstrates
neither a safety defect nor grounds for deleting checks. Before optimizing any check,
name its producer, consumer, validity interval and invalidation boundary. If the required general bytecode proof is outside the bounded
IP10 change, explicitly defer the dependent optimization. A larger verifier migration
requires a scope decision here before implementation, not a second verification engine.
Rust slice bounds that remain for safe memory access are also distinct from semantic
slot-range validation; a proof model does not automatically remove their machine cost.

#### Calls: reuse the execution model, not Lua's raw pointers

Both Lua and OpenJDK make callee frame requirements available before entry, and
parameters can already occupy the callee's expected area. Kagari already prepares
CalleeLayout and source/destination locations; retain them. The first change should
consolidate admission/transfer/publication through those owners, not add another
callsite table or skip dynamic selection.

A Lua-like outgoing/incoming argument-window convention is a conditional second
choice only if transfer/initialization attribution warrants a new ABI. It must
support disjoint live caller data, movable backing storage, stale-window rejection,
managed roots, owned suspension and synchronous host reentry. Lua's closure/stack
retention and OpenJDK's method-holder rooting are references, not substitutes for
Kagari's pinned Program/environment edges. OpenJDK still initializes extra locals;
verification is not evidence that mature interpreters perform no frame clearing.

#### Locals: debug information describes storage, not duplicate execution

For `sum = sum + value`, prefer an operation reading/writing the selected execution
locations with debug metadata explaining where source variable sum is available.
Do not require `load local -> calculate temporary -> store local` solely to keep a
second permanent copy for inspection. Rust's VarDebugInfo is the reference separation,
not a proposal to import Rust's ownership model or an SSA rewrite.

Kagari's [debug emission](https://github.com/kagari-lang/kagari/blob/ec3996a25d376d26dfb7ca2757c2669e6bc0c6bf/crates/kagari-compiler/src/bytecode/debug.rs) currently
records live ranges of fixed local slots, and
[frame preparation](https://github.com/kagari-lang/kagari/blob/ec3996a25d376d26dfb7ca2757c2669e6bc0c6bf/crates/kagari-runtime/src/module/execution/layout.rs) allocates
those slots separately from temporary colors. If transport is removed, MIR/debug
facts must map into valid execution locations at every existing observation point,
including branches, captures, calls and resume. Rust may report optimized-out values;
that is not authorization to weaken Kagari's current local-availability contract.
Location metadata is bounded immutable function data, not a second mutable local store.

#### Typed operations: specialize known facts, preserve checked semantics

Kagari already selects numeric types and kernels before execution. Borrow the mature
idea of type-directed execution; do not claim this selection is missing today.
The remaining question is whether a coherent handler/operand representation avoids
material kernel-call, Result-ABI and transport costs. A direct handler should reuse
the existing semantic owner through compiler-visible calls or bounded shared generation,
not duplicate checked i32 operations in another loop.

Do not import Java/Lua wrapping addition, Java's reduced narrow-integer instruction
set or its operand-stack architecture. Kagari's numeric domains, overflow traps,
evaluation order and source locations remain authoritative. Compact register encoding
is the closer interpreter baseline; JVM typing/proof separation is the useful lesson.
HotSpot's assembly-generated template interpreter is not a requirement to add a native
handler generator to this safe-Rust runtime.

#### Collections: carry the lookup decision into the update

Prefer occupied/vacant transaction ownership over outer contains_key, inner
contains_key and final insert. Use the existing Rust map and standard Entry-style
mechanism where compatible; no new hashing implementation or dependency is presumed.
The standard API alone does not guarantee Kagari's fallible reserve-before-commit,
exact growth accounting or custom-bucket atomicity. Capacity preparation, mutation
guards and auxiliary bucket updates must belong to the same authoritative transaction.
No entry reference may survive table growth or a callback. Do not promise exactly
one hash/probe merely from using Entry; measure the actual resulting searches.

For sealed Vec set, transfer the same principle to a checked element update whose
borrow excludes conversion/reentry. Keep SDK revalidation when conversion can run
foreign code. A lookup/update transaction is not a persistent cache and must not
outlive its exclusive storage access.

#### Publication: borrow the boundary discipline, not weaker cancellation

OpenJDK spills cached interpreter state and establishes runtime-visible frame/PC
state at VM/safepoint transitions. Its runtime interpreter oop maps are not the
class-file verification StackMapTable. Kagari already roots managed banks and frame
metadata; reuse that precise-root model instead of adding another GC-map subsystem
because Java has one.

Any reduced PC/state traffic must retain complete effects, live operands/results,
program/environment roots and released transient borrows before runtime observation.
Java safepoint coordination is not Kagari's per-execution cancellation.
Preserve the [specified execution boundaries](spec/execution.md#opt-in-execution-cancellation)
when optimizing PC publication. Do not copy a polling interval or combine
unrelated signals without proving ordering, wakeup and visibility semantics.

### Adoption rule

Retain already-sound foundations, use a mature model as the default, and adapt only
the boundaries that differ. A proposal must identify concrete remaining work,
mechanism/source version, semantic owner, evidence lifetime, mismatched assumptions,
expected work reduction and validation. If the mature mechanism fits, prefer it over
a bespoke alternative. If it does not, explain the smallest required difference.
Neither a source citation nor architectural familiarity establishes a Kagari speedup.

## Ownership and design constraints

### Calls and frames

- Retain prepared target records, direct argument transfer, scalar return packets
  and free-list window reuse. Do not replay superseded argument-vector or repeated
  preparation optimizations.
- Review candidate-value admission, heap-value admission, physical admission and
  transfer as one transaction. Scalar arguments already avoid heap graph walks;
  measure their remaining source-window/state work rather than claiming otherwise.
- Reuse evidence only while no callback, collection, suspension, mutation of the
  relevant state or authority change can invalidate it. Publication must establish
  all managed and executable roots before any safepoint.
- Keep host entry, untrusted/source-free products, dynamic selection and resumed
  execution as explicit checked boundaries. Prepared descriptors are not perpetual
  permission to execute a retired or unavailable candidate.
- Ordinary nested calls retire tail windows. Do not use independent-session
  compaction as their explanation or introduce segmentation without separate evidence.

### Instructions, locals and observation

- MIR owns checked program semantics and source/debug facts; bytecode/preparation
  owns their physical interpreter representation. Backends must not infer types again.
- Review a uniform operand/instruction/local model, not five isolated i32 shortcuts.
  Keep the shared checked numeric implementation; do not duplicate arithmetic semantics.
- Define logical-PC mapping, local availability, trap order, intermediate roots and
  slice/resume points before eliminating transport or combining operations.
- Keep cancellation and observation guarantees. Investigate generated call/ABI and
  state traffic without silently polling less often or disabling checks for a benchmark.
- A compact encoding trades decoding against footprint; direct handlers trade code
  size against indirect calls. Select through evidence, not a presumed winner.

### Collections and result publication

- One insertion owner should decide new versus replacement and own capacity,
  accounting and commit. Preserve allocation-failure atomicity and structural revisions.
- A sealed Vec transaction may share checks only if no conversion/reentry gap exists.
  General SDK operations must retain revalidation across real callbacks and conversions.
- Respect alias/mutation guards, checked handles, selected Hash/Eq and exact installed
  declarations. Do not recognize collection method names or create duplicate algorithms.
- Allocation-capable primitives require explicit roots, PC and effect transitions;
  never classify them as a nonallocating closed operation to keep them in a cursor.
- General enum representation changes remain outside scope. If needed, record the
  required decision and stop that branch rather than hiding it in a Map optimization.

## Phase order and bounded deliverables

### IP08 — Freeze evidence and attribute remaining execution costs

Before production edits, freeze the ordinary baseline with the existing benchmark
workflow on the implementation machine/toolchain. The Windows investigation is
starting evidence, not a substitute for that before/after baseline.

Select existing representative workloads: arithmetic/branches; direct/helper/calls/
fibonacci; concrete/interface/shared-generic calls; arrays/maps. Collect ordinary
CPU-stack or instruction-offset attribution where tooling permits, plus independent
logical/protocol/allocation counts and focused assembly. Do not start with a new
benchmark matrix or a permanent generic profiling framework.

Deliver a non-overlapping cost map where possible. Inclusive families must not be
added. Report missing symbols/inlined attribution and unavailable hardware counters.
For each proposed change, state concrete evidence, owner/model, preserved invariants,
selected contract tests, target benefit and regression/memory/setup gates **before**
implementation. Include the verifier/preparation/entry/PC proof inventory from
[the mature-model review](#proof-boundary-establish-once-consume-only-while-valid),
not just hotspot percentages. If a broad migration has no adequate attribution,
leave it deferred.

### IP09 — Internal call admission and return

Start from the mature-model defaults: retain prepared callee requirements and
resolve the remaining internal transition through one owner, adapting Lua/OpenJDK
call discipline to checked Kagari windows. Design that transition to reduce repeated
argument/state processing while retaining transactional publication. Treat concrete, interface, shared, closure and
managed-return paths as consumers of the same lifecycle, not separate semantic engines.

First validate the model on existing direct/helper, recursion and managed-string
controls. Extend only to the dynamic consumers actually affected. A new stack ABI or
retained backing-storage model is conditional on measured initialization/transfer
cost, with roots, active extents and stale-window behavior defined in advance.

Acceptance must show actual reduction in targeted work and a paired execution benefit,
without sacrificing cleanup, reload pinning, host reentry or memory bounds. A warm
preparation counter remaining zero is a guard, not the benefit itself.

### IP10 — Instruction and operand model

Using IP08 attribution and the retained IP09 model, select at most one coherent
representation change for the first checkpoint. Inspect the out-of-line poll call,
kernel Result ABI, surviving operand checks, local transport and logical-PC state.
Do not assume all source-level checks survive or that a jump-table change is needed.

Use Rust-style debug-location separation as the default if local transport is
changed, and provide debugger/local-location and control-flow mapping. Review which
verifier facts actually reach physical operands; do not treat current ordinary
bytecode as definitely initialized merely because MIR was verified. If numeric dispatch/encoding changes, cover all affected numeric domains
through the common semantic owner. If fusion lacks an interior-PC/root/resumption
model, leave it deferred. Acceptance includes code/metadata footprint and preparation
cost as well as execution; fewer logical operations alone do not establish speed.

### IP11 — Collection transactions and enum-boundary decision

Start with standard Entry/found-slot transaction ownership for the source-confirmed
map membership duplication and sealed Vec preflight/commit overlap through their
existing storage owners. Preserve the general custom-key
and reentrant SDK paths; update callers rather than retaining duplicate implementations.

Measure map native transition, result construction, enum handling and GC separately.
Only if attribution justifies it, design prepared enum test/projection using the
existing ordinary enum representation and one checked implementation. Otherwise
record the decision and leave that branch deferred. Do not require enum unboxing or
activate the separate collection migration to complete this phase.

### IP12 — Integrated evaluation and handoff

Evaluate the retained changes together against the frozen baseline, not just each
local success in isolation. Use the unchanged matched workloads and selected lifecycle/
retained-memory controls from the affected scope. Keep compilation/preparation,
execution, allocation and retained memory distinct.

If targets are missed, revisit the affected model and document the outcome; do not
add benchmark exceptions or endlessly extend the phase list. State separately:
implementation scope complete, local checks passed, pending CI and Lua parity met or
unmet. Move lasting contracts to architecture/spec owners and measured conclusions
to the existing performance document; remove this plan after completion and handoff.

### IP13 — Compact dispatch and call protocol

Reduce what the Compact interpreter re-derives per instruction and per call, as
the [remediation checklist](interpreter-remediation-checklist.md) itemizes it.
Lua 5.4.9 is the mature model for a switch-dispatch interpreter: `luaV_execute`
decodes a 32-bit word per dispatch, `luaD_precall` reuses one frame record and
`OP_RETURN` resumes the caller inline
([lvm.c](https://github.com/lua/lua/blob/v5.4.9/lvm.c#L1681-L1697),
[ldo.c](https://github.com/lua/lua/blob/v5.4.9/ldo.c#L614-L643)). Kagari differs
in four ways that the adaptation keeps: checked numerics and traps with exact
origins, two typed banks with admission limits, retained leases across reload,
and cancellation and heap polls at transfers and back edges. The work is
grouped by what it removes, not by file:

- **Framing once (IE01, IE12).** Link resolves each verified word into one
  fixed-width record, indexed by the unchanged word PC. IP16 supersedes the
  original link-time remainder multiplier with direct checked remainder.
- **Admission once per growth (IE04).** One successful admission records the
  storage it found under a byte limit. A later need inside that storage under
  the same limit commits without capacity arithmetic.
- **Frames in the loop (IE03).** The dispatch loop keeps body, bases and cursor
  in locals. A direct call whose caller runs the active image and whose callee
  needs no lease, growth or fault, and a return to a caller register, switch
  frames there. Closure, interface, helper, Native, static-destination,
  retained-image, growth and fault cases use the same frame records through
  the handoff in `call.rs`.
- **Profile before the next step.** Attribute with instruction-pointer samples
  on the shape that exists, as IP08 requires, and record each rejected probe.

Acceptance is a measured benefit on `calls`, `fibonacci`, `direct`, `helper`
and `interface` with no other workload above the regression limit, and the
call, return, frame, lease, self-tail, debugger-step, watch, parking and resume
contracts passing. IE05 and IE06 wait for decisions D3 and D2, IE02 for its
proof inventory, and the codegen items IE08-IE14 for the
[bytecode plan](bytecode-optimization-plan.md) owners.

### IP14 — Await-only driving (in progress)

**Authorized scope:** remove VM transfer budgets, `RunOutcome::Yielded`,
`Phase::Runnable`, scheduler dispatch credits and `drive_bounded`. Drive the ready
FIFO to quiescence; suspend only on unfinished Future awaits, not ordinary calls,
loop back edges or completed awaits. Preserve GC/cancellation polls, fault PCs,
result publication ordering, stable reload selection and current interpreter-only
scheduled execution. Keep observer/Step matching observational.

**Ownership and migration:**

- Runtime owns execution/driver simplification, await-only root snapshots and
  `drive_ready` / unbudgeted `drive_observed`. Bytecode removes entry/back-edge
  park maps and `ParkKind`. IP18 later confines continuation records to Await.
  Typed flow and window validation remain. The serialized ABI is unchanged.
- Replace slicing-dependent lifecycle arrangements with real pending inputs or
  deterministic cancellation observers. Retire pure slicing/fairness tests, not
  their source-free, root, reload or cleanup assertions.
- BrowserSession uses unbudgeted `drive()`. Playground Stop/Reset terminate and
  replace the existing Worker; do not rely on a message reaching a CPU-bound
  Worker. No destructor/rollback or unsent-output guarantee is made for termination.
- No automatic actor-local CPU fairness, native suspension, new `yield_now`,
  shared-memory browser cancellation or changes to compile/decode resource budgets.

**Primary mechanism reference:** [Rust Future polling](https://doc.rust-lang.org/std/future/trait.Future.html#tymethod.poll)
separates Ready from Pending and uses notifications for another poll; it does not
preempt an executing computation. Kagari parks an explicit, precise-rooted VM
continuation rather than a Rust async frame. The browser uses its existing Worker
termination boundary, not a replacement VM execution counter.

**Selected validation:** start with Bytecode park/async verification and Runtime
async, Host retention, entry/watchdog, JIT-root and source-free boundary filters.
Sample impacted SDK async/reload, Std shuffle cancellation and Web/session tests;
run site protocol tests and real Worker Stop/Reset checks when the local WASM
product/toolchain is available. These cover distinct changed mechanisms, not a
full-workspace test matrix. Format changed ordinary `.kgr` fixtures with `kg fmt`.
Implementation acceptance also requires structure checks, Rust formatting,
workspace all-target Clippy and `git diff --check`; full-workspace tests and
exhaustive feature/backend/platform matrices remain CI-only.

**Progress (2026-12-11):** implementation, selected native checks and the browser
follow-up below are locally accepted; full CI acceptance remains pending. No
measured speedup is claimed. IP14 removes transfer-budget and budget-yield paths;
separately authorized J07 owns subsequent scheduler JIT capability. `ParkKind`
and slice-only entry/back-edge facts are gone. IP18 supersedes the initial
choice to retain call masks alongside Await masks.

The lifecycle tests now use actual pending inputs or deterministic observers.
The partial-mutation GC case retains its `index == 1`, two collections, final
payload and Err-origin checks. Its old `ForLoopI32` shape assertion failed after
adding an Await inside the loop; it was removed because it tested the old slicing
trigger, not the retained GC contract. Existing compiler `branches` and Runtime
`control` cases remain the loop-fusion owners. The corrected case passes.

Selected local evidence (workspace profiles/default parallelism):

| Command / selection | Result |
| --- | --- |
| `cargo test -p kagari-runtime --lib vm::tests::async_execution --no-fail-fast` | 25 passed initially; the one fixture-shape failure above passed on its focused rerun |
| Runtime library filters `vm::driver::tests`, `api::tests`, `vm::tests::host` | 12, 12 and 12 passed |
| Runtime library filters `jit_root_windows`, `aot_fallback_scheduler`, `native::bundled::task_tests`, `renumbering_preserves_call_slots_without_sharing_bodies_or_pinning_the_base`, `task::ready::tests` | 1, 1, 8, 1 and 2 passed |
| `cargo test -p kagari-runtime --test core_calls compact_facade --no-fail-fast` | 11 passed, including source-free roots and reload |
| `cargo test -p kagari-bytecode --lib park --no-fail-fast`; separate `async_resume_evidence_requires_a_surviving_construction_and_exact_captures` filter | 4 and 1 passed |
| `cargo test -p kagari-web --lib`; `cargo test -p kagari-web --no-default-features --lib` | 11 and 8 passed; source and artifact-only adapter paths |
| `cargo test -p kagari --test async_execution`; `--test async_facade`; library filter `persistent_static_future_and_task_keep_old_code_but_observe_shared_state` | 2, 7 and 2 passed |
| `cargo test -p kagari --test artifact_features source_free_authored_future_runs_without_providers --no-fail-fast` | 1 passed |
| `cargo test -p kagari --features jit --test compact_jit reference_calls_preserve_aliases_and_leaf_traps_across_both_routes --no-fail-fast` | 1 passed with actual Cranelift execution, not scheduler JIT |
| Std library filter `cancelled_shuffle_keeps_the_first_swap_and_committed_draw`; compiler filter `named_async_factories_preserve_dual_banks_and_resume_watches` | 1 and 1 passed |
| `node --test site/scripts/wasm-worker.test.mjs site/scripts/wasm-products.test.mjs` | 11 passed; one Unix-only process-group case skipped on Windows |
| `uv run --locked scripts/check_structure.py`; `cargo fmt --all -- --check`; `cargo clippy --workspace --all-targets -- -D warnings`; `git diff --check` | Passed; no new structure exceptions |

All six changed/new ordinary `.kgr` fixtures were formatted with the existing
`target/debug/kg.exe fmt`; their formatting is checked again before handoff.
No `.kbc` format bump or fixture regeneration is needed for nonserialized park
facts. Browser products do need rebuilding before their new no-argument `drive`
ABI can be exercised.

**Browser follow-up (2026-12-11, `ff62c799a`):** installed the matching
`wasm-bindgen-cli 0.2.129` under ignored `target/wasm-tools`, then ran
`node site/scripts/wasm-products.mjs` to build both workspace-release WASM modes
and the source-free fixture. The lockfile and product ABI versions were unchanged.
`node site/scripts/wasm-worker.mjs` passed all 11 real-worker cases plus Node
contracts, teardown and provenance checks on Chrome 158.0.8127.108 / Windows x64.
The actual infinite WASM program remained non-returning while the main thread
responded; both Stop and Reset replaced its Worker and executed a fresh program.

`npm run build` in `site/` passed. `node site/scripts/playground-browser.mjs
--samples 1` passed all nine checks on that immutable build, including desktop
and mobile-emulated controls, load-time stop, restart/reset, output truncation and
provenance. The one adapter timing sample is observational, not speedup evidence.
This closes IP14's local browser gate; full-workspace tests, other browsers and
exhaustive platform/feature matrices remain CI-only and unrun.

The separate `npm run check` failed on existing host-guide content: description
mismatches on `host/overview` and `host/ownership`, and removed source links
`crates/kagari/src/runtime/tests/embedding/embedding_api.rs` and
`crates/kagari/src/runtime.rs` on `host/reload`. These are outside the Playground
change and were not modified. A passing Playground run is not a passing whole-site
content check. Full site acceptance remains with its existing documentation owner.

### IP15 — Allocation-driven GC and opt-in cancellation (in progress)

**Scope and invariants:** preserve `upcoming_tail_bytes() == 0` for unlimited
quota, but call the allocation GC check even for that zero estimate. Fill missing
allocation checks for proxy, Future, Task, park, join and Native wrappers while
all input/intermediate roots are live. Bottom-level allocators and root
registration still never collect. Non-allocating loops, calls, copies and returns
must not query heap pressure or run GC. `poll_heap` takes no cancellation token.
Interpreter interface boxing uses the live operand bank; only a Native temporary
needs a scoped root. Allocation batches that publish atomically admit their
combined peak before allocating, without GC between unrooted outputs.

Retire `Opcode::Poll` without renumbering other opcodes. Default execution omits
automatic cancellation checks; an opt-in Cargo feature forwards one shared Exec
policy to Runtime and code generators. Do not disable `CancellationToken` itself,
compilation cancellation, queued/waiting retirement, sticky reentry failures,
Host borrowing, object validation or allocation limits. Return is no longer a
cancellation checkpoint. Native code publishes the actual return PC directly in
its invocation context, including reference returns. AOT manifests carry one
`cancellation: bool` checked before DLL loading; preserve version identifiers and
invalidate obsolete products instead of introducing compatibility readers or a
new build-fingerprint framework.

**Validation plan:** regenerate Core then Std because old images contain Poll;
exercise small, distinct allocation/GC-root and native return scenarios. Verify
both default and opt-in execution using isolated consumers. Check Web source
and artifact-only graphs with cancellation off by default and explicitly on.
Require Runtime, Exec and Std in all four graphs and the SDK only with source.
Check actual resolved features and keep artifact-only builds frontend-free.
Verify that default loop and return code contains no cancellation helpers.
Both modes must preserve the exact fault and result PCs. AOT rejects mode
mismatches before loading.
Run focused tests plus workspace Clippy, structure, formatting and diff checks;
full workspace and exhaustive backend/platform matrices remain CI-only. No
speedup is claimed without a separate matched measurement.

**Local evidence (Windows, x86-64):** `243a39447` includes the implementation
and regenerated Core/Std images. The selected checks passed; no phase-owned build or
focused test failure is carried. In the fused loop witness the `counted` source
exit still executes a separate `JumpBack` due to block layout; the single-iteration
`rotated_literal` route reaches Return without another cancellation checkpoint.
The shuffle witness uses `Task::cancel()` after admission and distinguishes both
policies by committed swaps/RNG state, not by whether success is published.

| Boundary | Commands and result |
| --- | --- |
| Runtime GC/Host/cancellation/parking | `cargo test -p kagari-runtime [--features cancellation] --lib --no-fail-fast -- vm::tests::control vm::native vm::driver::tests api::tests::watchdog api::tests::entry vm::tests::async_execution vm::tests::host vm::strings::tests heap::` (126 default-off; 140 opt-in with `vm::tests::jit` also selected). After the interface root refinement, both modes passed 22 focused cases (`vm::tests::interfaces vm::tests::control cancelled_reference_entry_obeys_execution_policy index_scratch_checks_budget index_scratch_admission`). The final storage-only rerun (`heap::index_scratch heap::storage::native::lanes`) passed 14 in each mode. |
| Compiler and wire verification | `cargo test -p kagari-compiler --lib --no-fail-fast -- impossible_and_empty_entries real_induction_tail loop_poll_origin source_match_and_compare` (4; the origin fixture now includes `core::ops`'s `core::iter` dependency); `cargo test -p kagari-bytecode --lib --no-fail-fast -- verify::tests word::tests::rejection` (42). `cargo run -p kagari --example generate_standard_image -- --check` and `kg fmt --check --newline lf crates/kagari-compiler/tests/fixtures/compact-entry.kgr` passed. |
| Generated native code and source-free admission | `cargo test -p kagari-codegen-cranelift [--features cancellation] --lib --no-fail-fast -- jit::compact::tests` (10 each); `uv run --locked python scripts/check_features.py --jit-only` (both standalone JIT consumers and both Web production feature graphs). SDK `compact_jit` and `async_facade` samples cover Host reentry, retained code, a cold static and parked siblings. |
| AOT | The SDK `callee_metadata_is_rejected` test with `aot-load` passed in both modes; opposite manifest bits reject before DLL loading. `uv run --locked python scripts/check_aot.py` executed a source-free Windows bundle with two actual AOT frames and verified overflow diagnostic parity. |
| Std and Web | Std JSON/constructor/sort/shuffle cancellation samples passed in both modes, and the default warmed scalar/array-read allocation witness passed. `node site/scripts/wasm-products.mjs` rebuilt both WASM modes; `node site/scripts/wasm-worker.mjs --case wasm-infinite-stop-reset-recovery` passed on Chrome 158. This validates Worker replacement, not same-Worker preemption. |
| Quality gates | Repository structure, Rust formatting, workspace all-target Clippy, and `git diff --check` passed. The feature-check script's three Python unit tests also passed. |

Full workspace tests and exhaustive feature, browser and platform coverage remain
CI-only.

#### IP15 finite Native operations

**Policy decided; implementation cleanup pending.** [Execution cancellation](spec/execution.md#opt-in-execution-cancellation)
targets runaway execution. Keep call and taken-back-edge coverage, not a
per-byte or per-element latency guarantee. The earlier IP15 measurements and
tests above predate this decision. A disabled token check can still leave a
chunk loop, buffering adapter or undo path in the default build.

As each owner migrates, remove only machinery needed solely for internal polls:

- [Buffer shifts and growth](architecture/runtime.md#arrays-buffers-and-guards)
  use bounded moves in both builds. See the [machine-code check](performance-baseline.md#sc06-script-collections-windows-x64).
- [JSON decoding](../crates/kagari-stdlib/src/json/parse.rs) and [text kernels](../crates/kagari-runtime/src/native/bundled/string/stateless.rs)
  are finite. DOM traversal and collection algorithms use Script polling.
  Retain chunking needed for encoding, bounded scratch, output limits or actual
  I/O. Verify diagnostics and byte limits before changing codec entry points.
- Runtime owns remaining [DTO field polls](../crates/kagari-runtime/src/vm/dto.rs#L251-L268)
  and finite conversion loops. Do not remove size/depth checks or confuse a
  fixed input with an open-ended iterator, callback or external wait.

Check that enabled execution cancellation reaches runaway Script loops and
independently that unbounded Native retries cooperate. The [RNG rejection loop](../library/std/std/random.kgr)
is now Script; the [closed range helper](../crates/kagari-stdlib/src/random.rs)
is not a Native retry witness. Preserve nested termination, wait retirement,
roots and committed effects. Replace poll-count assertions with checks at
real boundaries. Compare both feature modes on affected finite operations;
inspect generated code before claiming a removed loop or a performance win.
No new scheduling budget, JIT redesign or maximum latency target.

#### IP15 paired interpreter timing — 2026-12-12

Compared `ba7113123` with `243a39447` on Windows 11 build 26300 / i9-12900K
(24 logical CPUs), Rust/Cargo 1.100.0, workspace Release (`opt-level=3`), default
Cargo parallelism, no affinity override, and sequential single-thread benchmark
processes. Both images used the same lockfile and benchmark features (SDK source,
JIT and Std linked, vendored Lua 5.4.9); `--interpreter-only` disabled native
execution. The candidate Exec graph did not enable `cancellation`.

Ran the original and micro-op suites with seven alternating process pairs, three
warmups and eleven samples per route. Build caches were reused for the measured
images (roughly 20–24 s build wall time per command, excluded); each process used
fresh runtime state with setup measured separately. Strict pairing initially
rejected the original suite before timing: its seven `.kgr` files had CRLF in the
candidate checkout and LF in the detached baseline. Verified newline-only diffs and
copied the candidate bytes into the temporary baseline checkout before freezing;
all other measured inputs were unchanged. Workload bytes and checksums matched
under the unmodified driver and checker. To reproduce, match fixture bytes across
checkouts, then freeze at `ba7113123` and pair at `243a39447` using these flags:

```text
uv run python scripts/benchmark_lua.py --interpreter-only --freeze-baseline <original-exe>
uv run python scripts/benchmark_lua.py --micro-ops --interpreter-only --freeze-baseline <micro-exe>
uv run python scripts/benchmark_lua.py --interpreter-only --baseline-executable <original-exe>
uv run python scripts/benchmark_lua.py --micro-ops --interpreter-only --baseline-executable <micro-exe>
uv run python scripts/check_benchmark.py <paired-results.json>
```

All 36 execution medians passed the 1.05 regression gate and were below 1.0
(0.82039–0.98914); 30 workloads were faster in every pair. Representative ratios
are medians of candidate/baseline process-median ratios; ranges are not confidence
intervals:

| Workload | Ratio [range] | Faster pairs |
| --- | ---: | ---: |
| `tail_recursion` | 0.8204 [0.8088, 0.8333] | 7/7 |
| `fibonacci` | 0.8369 [0.8091, 0.8506] | 7/7 |
| `string_concat` | 0.8443 [0.8302, 0.8614] | 7/7 |
| `call_one_arg_scalar` | 0.8564 [0.8474, 0.8771] | 7/7 |
| `calls` | 0.8778 [0.8520, 0.9065] | 7/7 |
| `nested_loop` | 0.9108 [0.9058, 0.9282] | 7/7 |
| `arithmetic` | 0.9228 [0.8795, 0.9519] | 7/7 |
| `maps` | 0.9891 [0.9594, 1.0180] | 6/7 |

The largest consistent reductions are in call/return-heavy workloads. The full
cut also changes bytecode and allocation boundaries, so this does not isolate
individual mechanisms. Source-to-artifact paired medians ranged from 0.973 to
1.051 across both suites; no setup improvement established. Vendored Lua diagnostic
ratios also shifted (1.033–1.275 across rows), so do not interpret changes in the
Kagari/Lua ratio as the IP15 effect. No timing claim for JIT/AOT, opt-in cancellation,
retained memory, or unmeasured workloads.

#### Windows interpreter hotspot attribution — 2026-12-12

The ordinary Release PDB omitted `drive_until_boundary`: the closest public
symbol was `drive_from` in a different unwind range. Keep rejecting that match.
The [Windows sampler](../benchmarks/tools/windows.py) now defaults to a
separate optimized `profiling` image with full debug information. DbgHelp alone
missed inline sites even on the live process (e.g. `reduced_remainder` inside
`drive_until_boundary`). Optional LLVM symbolization fills missing contexts for
verified main-image samples with a corroborating outer frame. The [sampling
guide](../benchmarks/README.md#interpreter-diagnosis-bp02-2026-10-03)
defines counting and coverage. No Runtime or ordinary timing changes.

Reproduce with `uv run python scripts/profile_lua_comparison.py arithmetic fibonacci maps`.
Windows 11 build 26300 / i9-12900K, Rust/Cargo 1.100.0, LLVM 16.0.4, default
Cargo parallelism, benchmark package only (`profiling`, 2m41s initial build, cached
artifacts for sampling). Interpreter only, one fresh process per workload,
three warmups then ten seconds of jittered main-thread RIP sampling each.
Selected straight-line arithmetic, recursive transfers and Std/native work to
exercise both inlined and out-of-line attribution. No thread-context errors.

| Workload | Samples | Verified function | Physical source line | Inline context present |
| --- | ---: | ---: | ---: | ---: |
| `arithmetic` | 4,235 | 4,235 | 4,156 | 2,129 |
| `fibonacci` | 4,233 | 4,233 | 4,202 | 1,420 |
| `maps` | 4,185 | 4,182 | 4,078 | 2,485 |

These are overlapping views, not additive time shares. The arithmetic run
attributed 4,225 samples to `drive_until_boundary` and exposed `reduced_remainder`
and `PreparedFunc::record` as inlines. Reusing the saved profiling EXE/PDB also
resolved both. Neither coverage nor source-line counts establish a speedup.
Two focused Python tests cover adjacent-symbol rejection and verified, rebased
inline counting. Structure, formatting and workspace Clippy passed locally;
full workspace testing remains CI-only.

### IP16 — Scalar loop attribution and verified operands (2026-12-12)

Freeze `52cc9cf69` before any Runtime edits. Compare direct checked remainder
(no per-word side table) and a link-prepared multiplier plus shift independently
against that image. Then isolate reuse of verified scalar operands against the
selected checked image. No wire/ABI change, dynamic index check removal, changed
numeric errors, raw pointer retained across calls, or GC/reentry policy change.
Use the seven original workloads, interpreter only, seven alternating process
pairs with three warmups and eleven samples. Target `arithmetic` <= 0.98 and at
least five faster pairs; guard every other execution median <= 1.05. Inspect
`branches` and `calls` for transfer to other remainder workloads, `fibonacci`
for unrelated dispatch changes. Separate preparation and retained layout costs.
After the scalar-window trial missed, isolate pre-resolving fixed branch targets
against the same checked image. Check the retained combination directly against
`52cc9cf69` using the same gates; do not compound independent ratios.

#### Decision and evidence

On the IP15 Windows host (i9-12900K, Windows 11 build 26300, Rust/Cargo 1.100.0),
use the same Release flags, default Cargo parallelism and warmed sequential
single-thread processes as above, no affinity override. Cached builds took
23–29 s per timing command, excluded from execution. JIT/Std linked, native
execution and automatic cancellation off, vendored PUC Lua 5.4.9. Use
`uv run python scripts/benchmark_lua.py --interpreter-only --freeze-baseline <exe>`
on the comparator and replace `--freeze-baseline` with `--baseline-executable`
on the candidate. Run `uv run python scripts/check_benchmark.py <results.json> --target arithmetic=0.98`.
Use the same fixture bytes throughout. Values are medians of seven within-pair
Kagari time ratios, not ratios to Lua. All checksums passed.

| Isolated candidate / comparator | Arithmetic [range], faster pairs | Branches | Calls | Fibonacci | Decision |
| --- | --- | ---: | ---: | ---: | --- |
| Direct checked remainder / `52cc9cf69` | 0.9590 [0.9412, 0.9642], 7/7 | 0.9781 | 0.9775 | 1.0202 | Retain |
| Multiplier + shift in unused prepared C lane / `52cc9cf69` | 0.9682 [0.9346, 0.9846], 7/7 | 0.9601 | 0.9870 | 1.0078 | Pass, not selected |
| Unchecked integer locals / direct | 0.9866 [0.9789, 0.9954], 7/7 | 1.0007 | 0.9490 | 1.0270 | Failed arithmetic gate; removed |
| Absolute fixed branch targets / direct | 0.9143 [0.7100, 1.2045], 6/7 | 0.9889 | 1.0031 | 0.9930 | Retain; noisy run |
| Final direct + resolved targets / `52cc9cf69` | 0.8738 [0.7292, 0.9051], 7/7 | 0.9362 | 0.9588 | 1.0143 | Pass |

- **Remove the side table.** Both remainder candidates passed independently;
  there was no direct head-to-head win established. The simpler one shares
  `i32_remainder` with dynamic remainder. Rust 1.100.0
  [`checked_rem`](https://github.com/rust-lang/rust/blob/1.100.0/library/core/src/num/int_macros.rs#L1212)
  guards zero and `MIN % -1`. Kagari distinguishes zero before that operation
  and reports both faults at the original PC. Release `llvm-objdump` showed
  `cdq; idiv` vs. multiply and a loaded shift without `bsr` in the alternative.
  Removing `PreparedFunc::resolved` saves one `u32` per original word and a
  boxed slice field per body, not a measured RSS change. Retire the differential
  test specific to the removed algorithm; it passed on the shift trial. Keep
  compiled negative, zero, overflow, exact carrier and origin checks.
- **Do not widen the unsafe boundary.** In [Lua 5.4.9 `lvm.c`](https://github.com/lua/lua/blob/v5.4.9/lvm.c#L1072)
  `RA` indexes from a frame base. Kagari's [verifier](../crates/kagari-bytecode/src/verify/structure/ops.rs#L203-L243)
  establishes typed local indices, but entry, calls, return, parking and reentry
  own the live scalar window. The trial borrowed the bank anew per integer ALU,
  comparison and fused-loop access, with debug assertions for both conditions.
  Disassembly confirmed removed bounds branches, but also a stack reload of
  the scalar base and scaled bank address construction in all three hot handlers
  instead of a register base. That is a plausible offset, not a cycle breakdown.
  Fibonacci slowed in all seven pairs. Keep safe indexing. A future trial must
  first address register pressure and window lifetime, not just delete checks.
- **Resolve fixed branches once.** Unlike Lua's [relative numeric loop](https://github.com/lua/lua/blob/v5.4.9/lvm.c#L1792-L1808),
  Kagari already builds per-body records. The [target proof](../crates/kagari-bytecode/src/verify/structure/control.rs#L37-L45)
  belongs to that body. Store its absolute word PC in the same payload and
  break the back-edge dependency on the previous PC: Release loads `r12d`
  directly instead of sign-extending and adding the displacement. `Switch`
  still uses table offsets. No extra table, changed wire format or unchecked
  fetch. The unpublished Rust framing API now resolves payloads internally;
  use `InstructionWords::relative_offset` for encoded offsets and
  `PreparedInstruction::branch_target` for executable targets.

Final `arithmetic` process medians were 394.7 → 344.9 µs per 50,000 iterations;
`branches` was faster 7/7 and `calls` 5/7. Other final ratios: entry 0.9907,
arrays 0.9847, maps 1.0027. Link ratios ranged 0.9205–1.0270, no general setup
claim. The final candidate/Lua arithmetic ratio was 1.03 [0.97, 1.05]; do not
claim Lua parity or a stable lead. The target-only comparison had substantial
outliers; none were dropped. A separate `profile_lua_comparison.py arithmetic`
run (cached profiling build 48.7 s, LLVM 16.0.4) found 4,182/4,189 samples in
`drive_until_boundary`, 36.62% at the remainder call site, 12.27% at the opcode
match and 9.41% at record fetch. These are line samples, not exclusive costs.
The observer still counted 50,000 each of `RemI32Imm`, `AddI32` and `ForLoopI32`.

Local checks passed: four Bytecode and ten Runtime cases (branch widths, prefix
and backward bases, verification, reload, calls, numeric errors, control flow,
tail reuse, resume and reentry); three cancellation-enabled loop cases; structure,
formatting, workspace all-target Clippy and diff checks. This does not cover other
CPUs, JIT/AOT timing or opt-in cancellation timing. Full test matrices remain CI-only.

### IP17 normal completion in concrete MIR

**2026-12-12.** The [baseline investigation](runtime-architecture-review.md#75-never-and-normal-completion-in-mir)
found that an extra semicolon could make an unoptimized function fail to
compile. Even after pruning the call, a leftover Never temporary disabled
slot reuse and fusion in an unrelated hot loop. The [architecture](architecture.md)
now assigns normal completion to concrete lowering before update evidence.

1. [Lowering](../crates/kagari-compiler/src/source/lower/completion.rs)
   distinguishes a normal block without a tail from a closed path. Only
   normal paths can synthesize Unit or supply SSA join arguments. Value joins
   allocate their parameter on the first incoming edge. Statement loops track
   their own breaks without scanning the function. The builder rejects writes
   to a closed block.
2. [MIR](../crates/kagari-mir/src/instruction.rs) carries Value, DiscardUnit
   or Diverges on Call and Await. Operand enumeration, signature checking,
   imported targets, generated bridges and canonical update records agree.
   Divergence defines no temporary and requires an immediate Unreachable.
   The verifier also rejects Never temporaries and ordinary Never locals.
3. An impossible parameter closes entry with the original signature, scope
   and materializable parameter watches. Checked layout projections close
   after receiver effects and before dependent calls, including patterns and
   both exits of propagation. A tag test still distinguishes the inhabited
   variant of `Result<!, i32>`. The projection fixture checks the preceding
   receiver call and the precise trap span on the same path.
4. [Compact](../crates/kagari-compiler/src/bytecode/compact_emit/function/result.rs)
   assigns physical slots to verified results. Removed the per-body clone,
   graph cuts, table edits, point substitution and optimization fallback.
   The existing bytecode verifier independently checks the Trap continuation.
   Regenerated and checked the Core/Std image pairs without changing format
   or runtime identifiers.
5. [Core array installation](../crates/kagari-runtime/src/native/array.rs)
   selects Never only for the checked index specialization of `[!]`. In the
   [source-free test](../crates/kagari-runtime/tests/core_foundation.rs),
   `values[values.len() / divisor]` traps at division for zero and reports
   bounds failure at the index for two. Length still returns a number.
6. Compared the pre-change Release interpreter with the revised implementation
   on identical inputs and checked the semantic boundaries below.

Rust 1.90.0 [MIR calls](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_middle/src/mir/syntax.rs#L765-L780)
keep a destination place and model divergence by omitting the normal successor.
Its [enum branch pass](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/unreachable_enum_branching.rs#L47-L75)
uses layout information to identify feasible variants. Kagari already has
instruction results and block terminators. A divergent operation can use the
existing Unreachable terminator without defining a temporary, moving every call
to a separate block or assuming foreign inputs are trusted. Mandatory lowering
must work without optimization. Independent Compact verification still checks
the trap continuation.

#### Release comparison

Use the IP16 method with the seven original controls (median ratio at most
1.05 each). For each cold arm below require a paired ratio at most 0.98,
at least five faster pairs and restored fusion. Keep setup separate.
Wrap the existing arithmetic body in the else arm of `if n < 0`, using
`fail()` or `val x = false && fail(); 0` on the cold side and the §7.5
definition of `fail`. Freeze each temporary input separately with the original
driver and `--workload arithmetic`, restore exact fixture bytes between
experiments and use unchanged checksums and evidence checks.

Measured against the frozen pre-change executable at `0ec9a0e3d` on an
i9-12900K (24 logical CPUs), Windows 11 build 26300, Rust/Cargo 1.100.0.
Workspace Release opt-level 3, Cargo default parallelism and reused build
cache, Kagari source/jit/stdlib and vendored Lua 5.4, interpreter-only route,
automatic cancellation off. Seven alternating process pairs with fresh state,
three warmups and eleven samples per route, single-threaded. Report execution
time per invocation as medians of process medians. Ratios are the medians of
within-pair candidate/baseline times. Build, compilation and loading are excluded.

| Cold branch | Instructions / words / scalar locals before → after | Before → after (µs) | Paired ratio [range] | Faster |
| --- | --- | --- | --- | --- |
| Direct `fail()` | 34 / 36 / 24 → 16 / 21 / 7 | 1510.5 → 348.2 | 0.2304 [0.2295, 0.2330] | 7/7 |
| `false && fail()` | 41 / 42 / 29 → 20 / 24 / 10 | 1507.9 → 346.8 | 0.2299 [0.2230, 0.2404] | 7/7 |

Both pass the targeted gate. Both regained `RemI32Imm` and `ForLoopI32`.
The direct call still precedes Trap. The short-circuited call is absent.
The i32 and bool controls stayed at 17 / 22 / 7 and 20 / 24 / 10.
The measured improvement applies to this loop with an untaken arm. It
does not estimate the latency of executing a failing call.

Setup diagnostics use one sample per process. For direct and short circuit
respectively, source-to-artifact medians were 292.75 → 294.19 and
336.69 → 313.74 ms, artifact preparation 59.65 → 58.88 and 63.40 → 62.60 ms,
and program link 10.16 → 10.52 and 11.84 → 11.25 ms. No setup speedup claim.

The default scheduling run **failed the arrays control**. Its seven pair
ratios in order were 1.209, 1.392, 1.774, 1.071, 0.842, 1.013 and 0.975.
Pair three was also above 1.6 for calls, entry, Fibonacci and maps.
This is evidence of large shared fluctuations. It does not establish a cause.

The [arrays workload](../benchmarks/suites/matched/arrays.kgr)
uses Std `Vec<i32>`. It never indexes a Core `[!]`. With `__N__ = 2000`,
`kg build` and `kg inspect --function` on both CLIs showed identical `run`
disassembly, including slots, all 39 instructions, 54 words and five Native
call sites. Only the artifact fingerprint differed in that listing. The
runtime change selects the result encoding at Core installation and does
not modify the Vec invocation loop. These observations rule out extra
dispatches in `run`. They do not rule out native code placement or scheduling.

To test sensitivity to placement, we ran the entire original suite once more as
a separate experiment. We fixed Windows process affinity to mask 4 (logical CPU 2)
for all 14 benchmark children by setting the driver's mask immediately before
the first benchmark spawn, after the ordinary Cargo build. We preserved the same
driver, frozen baseline, workload order, samples, thresholds and checksum validation.
The reports remain separate. The diagnostic cannot replace the original gate.

| Original workload | Default paired ratio [range] | CPU 2 diagnostic [range] |
| --- | --- | --- |
| arithmetic | 1.0041 [0.8031, 1.1813] | 1.0089 [1.0029, 1.0308] |
| arrays | 1.0714 [0.8424, 1.7740] | 1.0043 [0.9918, 1.0479] |
| branches | 1.0129 [0.9963, 1.2097] | 1.0028 [0.9965, 1.0345] |
| calls | 0.8509 [0.6420, 1.6241] | 0.9910 [0.9616, 1.0594] |
| entry | 0.9977 [0.6018, 1.7066] | 1.0058 [0.9907, 1.0292] |
| fibonacci | 0.9950 [0.8782, 2.0615] | 1.0059 [0.9998, 1.0081] |
| maps | 1.0222 [0.9784, 1.7387] | 1.0136 [0.9632, 1.0837] |

All checksums passed. Use `scripts/check_benchmark.py` on each report with
`--target arithmetic=0.98` only on the cold probes. The diagnostic passed all
seven controls and substantially narrowed the range for arrays. The frozen
baseline binary, workloads and lockfile matched. The driver rebuilt the
candidate from the same sources and its executable hash changed, so this
does not isolate CPU placement conclusively. All six implementation and
measurement steps ran. Default-scheduling performance acceptance remains
open. The next investigation should use a retained binary pair with processor
residency evidence before considering changes to dispatch or Vec.

#### Local correctness and limits

Across selected runs, 27 compiler cases, two Bytecode cases, seven Runtime
unit cases, one Core integration case and three SDK cases passed. The MIR
and Exec checks separately exercised the new result rules and affected
passes. Cancellation-enabled execution adds a second configuration of the
SDK cleanup case.

The [cold-branch fixture](../crates/kagari-compiler/tests/fixtures/compact-never.kgr)
checks the semicolon case without optimization, Debug slot reuse and Release
fusion with a surviving or deleted call. MIR tests reject malformed result
and continuation edits. Source lowering tests check specialization limits,
implicit bridges, SSA roots, static interpolation, host places and struct
updates. The independent Bytecode tests reject destinations and missing
trap continuations for Never calls and awaits. Runtime coverage includes
ordinary, indirect and Native faults, a real pending await, saved watches
and reload. The source-free Core scenario passed before and after KBC
serialization. A stripped probe rejected absent providers. The Native
installation test separately rejected a mismatched Unit provider.

Selected SDK checks include the authored language export suite, old async
bodies calling current targets after reload and Never effects/cleanup with
cancellation off and on. Built the CLI and checked all four affected Kagari
fixtures with LF formatting. Structure, Rust formatting, workspace all-target
Clippy with warnings denied and diff checks passed locally. Full workspace,
platform and backend test matrices remain CI-only.

Initial integration failures identified stale test assumptions. The Result
projection now includes the transitive imports of Core ops and option.
Interpolation uses the foundation snapshot, checks the static Default table
by identity alongside real iteration and ordering tables, and installs Core
providers for execution. Hash bridge tests install the portable provider set.
The negative schema witness selects mutable `shared::Data.x` instead of
modifying the first layout, which could already be immutable. All affected
assertions ran against the corrected inputs. The generator initially reported
stale Core bytes and passed after regenerating both image pairs.

The existing Compact admission limits on user-defined callable adapters and
vtables with associated outputs remain. The [unused adapter fixture](../crates/kagari/tests/fixtures/language/never/never_survives_trait_dispatch_and_callable_adapters.kgr)
fails at closure creation on both CLIs. Boxing an ordinary function as
`Fn<(), Output = !>` now passes MIR verification and reaches the same Compact
closed-method restriction as the i32 control. The MIR bridge test covers
forwarding and its terminator. General adapter execution remains outside IP17.

### IP18 suspension at Await

**Scope and decision (2026-12-12).** The fourth review found that calling
`child(x)` and awaiting its result both received continuation records. The
factory returns a cold Future synchronously. Only `Await` can enter its body,
leaving the parent at the same instruction. If the child waits, the parent and
child both need masks at their respective awaits. A ready result needs no
snapshot. Direct, closure and interface targets cannot enter a resume body.

[Rust 1.90 coroutine lowering](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/coroutine.rs)
computes which locals cross suspension points and moves them into the coroutine
layout. Kagari shares that selection rule. Its source-free verifier derives
reference masks from checked bytecode, while the VM owns a dynamic chain,
separate debugger demand and GC roots. No generated resume state machine or
additional product metadata is needed.

- [Structure](../crates/kagari-bytecode/src/verify/structure.rs) records Await
  starts in the existing instruction walk. [Liveness](../crates/kagari-bytecode/src/verify/liveness.rs)
  skips the entire backward analysis for empty site lists. It consumes ordered
  sites without a separate opcode scan or stored per-block site ranges. Calls
  still propagate inputs, destination kills and watches. Definite assignment,
  outgoing windows, origins, tail analysis and verification limits remain.
- [Future placement](../crates/kagari-runtime/src/vm/call.rs) makes adjacent
  local ranges contiguous in both banks. [Capture](../crates/kagari-runtime/src/vm/parking.rs)
  checks that invariant and the static-initializer exclusion during the frame
  walk. It replaces each frame's two buffers with one scalar prefix and one
  sparse reference list per chain. The temporary edge slice supports a shared
  program graph check and aggregate rooting after optional watch filtering.
  Keep per-frame leases for mixed revisions, a separate awaited root, maximum
  restore capacity for wider callers and actual top lengths for the resumed VM.
  The [runtime contract](architecture/runtime.md#owned-task-driving) and
  [derived-data contract](spec/bytecode.md#async-execution-contract) own the details.

**Matched probe.** Baseline `f83691e00` and IP18 on Windows 11, i9-12900K,
Rust/Cargo 1.100.0 x86_64 MSVC. Build once with `kg build main.kgr -o main.kbc`
for `fn main() -> i32 { 42 }`. Both versions admitted the same 940,364 bytes
including bundled libraries (129 functions, 1,836 instructions, 41 direct,
24 closure, 96 native calls, zero awaits). A temporary test read the shared
verification work budget before reload evidence verification. Count retained
bytes as `size_of::<ParkLiveness>()` plus both masks per site, excluding the
unchanged outer function table and allocator overhead.

| Measure | Baseline | IP18 |
|---|---:|---:|
| Function verification work units | 36,047 | 20,339 |
| Sites | 65 | 0 |
| Mask payload bytes | 1,040 | 0 |
| Site bytes including masks | 3,640 | 0 |

Build the library with `cargo build --release --locked -p kagari-bytecode`
(default features and build parallelism, reused build and OS caches). Link a
single-threaded probe with `rustc --edition=2024 -O`. Use
seven alternating process pairs, three warmups then eleven samples per process.
For verification, clone the input before timing `VerifiedCompactProgram::new`.
For loading, time `CompactArtifact::from_bytes` on pre-read bytes. Exclude
builds, file IO and result destruction. Median process medians were 35.30 →
34.98 ms and 51.23 → 51.19 ms respectively. Paired candidate/baseline ratios
had medians 1.004 and 1.023, with improvements in only 2/7 and 3/7 pairs.
No reliable speedup is established. This measures admission only. Runtime
capture, linking and execution were outside the timing probe.

**Local acceptance.** Bytecode tests covered wide and dead awaits, distinct
masks for two awaits in one block, loop joins,
staged arguments, overwritten call results, watches and source-free closure
evidence. Compiler coverage sampled dual-bank resume emission. Runtime sampled
linked PCs, nested scalar/reference watches across GC, Host filtering,
cancellation, join cleanup, capacity failure, wider callers and old leases
calling new implementations. Structure, formatting, workspace all-target
Clippy and diff checks passed. Full workspace tests and exhaustive backend,
feature and platform matrices remain CI-only. Scalar staging and earlier
performance gates remain independent.

### IP19 outgoing window consumption

**Scope and decision (2026-12-12).** A single cold 240-element array literal
makes every hot one-element construction pay for clearing 240 scalar slots.
Keep frame sizing, initialization and error paths unchanged. Remove the scalar
fill at [publication](../crates/kagari-runtime/src/vm/aggregate.rs) for all
window-consuming constructors. [Verification](../crates/kagari-bytecode/src/verify/flow.rs)
owns whole-window invalidation and exact writes. [Runtime](architecture/runtime.md#values-and-roots)
owns the actual edges. This matches existing [call restoration](../crates/kagari-runtime/src/vm/call.rs).
The OpenJDK 21 [interpreter frame scanner](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/runtime/frame.cpp#L876-L885)
uses an oop map to select references in mixed storage. Kagari already separates
banks and scans all active reference slots. Keep full reference retirement,
including unused staged inputs. No extra liveness map or dirty range is needed.

Arrays (including the intermediate array for `StrConcatN`), structs, enums,
tuples, reporting errors, closures and cold Futures share this publication.
[Projected JIT effects](../crates/kagari-runtime/src/vm/jit/effect.rs) delegate
construction to the same dispatch path. No wire, ABI or verifier changes.

**Acceptance.** Require a measured improvement on the cold-wide case and keep
the narrow control within the existing 1.05 median paired execution limit.
Frame capacity, setup data and retained storage are unchanged. Compare the same
stripped artifacts on both sides with ordinary Release builds.

**Matched interpreter measurement.** Compare `7c19fb2c8` with IP19 on Windows 11,
i9-12900K, Rust/Cargo 1.100.0 x86_64 MSVC. Use `kg build wN.kgr -o wN.kbc` once
per width and inspect both artifacts. In `sample(n: i32)`, return element zero
of a literal with N copies of `n` if `n < 0`. Otherwise sum `a[0]` for a fresh
`a = [i]` each iteration of a `while` loop over 0 through 49,999. The entry
calls `sample` with 0 through 39, returning 1 on any sum other than 1,249,975,000
and 0 on success. Both bodies had nine scalar locals and a hot one-element
`MakeArrayScalar`. The wider cold arm added 239 stores per iteration in the old
implementation, or 3.824 GB of logical writes per entry. This is a count from
the cleared ranges, not measured memory traffic.

Freeze each build with `cargo build --release --locked -p kagari-cli --bin kg`,
default parallelism and features, reused build and OS caches. Link an identical
`rustc --edition=2024 -O` probe against each build's libraries. Use one thread,
ordinary scheduling, default portable providers with output installed, no JIT
or automatic cancellation. Decode and link the same KBCs before timing and keep
one runtime per width. Alternate width order by cycle and pair index. Time one
`run_entry` per width per cycle and assert a zero i32 result after each timer.
Use seven sequential pairs alternating binary order, three warmups and eleven
samples per process. No builds or tests ran during timing.

| Scalar outgoing slots | Baseline ms | IP19 ms | Paired median ratio [min, max] |
|---|---:|---:|---:|
| 1 | 78.705 | 75.434 | 0.953 [0.936, 0.971] |
| 240 | 93.211 | 74.429 | 0.795 [0.736, 0.814] |

Times are medians of process medians. Both rows improved in seven of seven
pairs. The within-process wide/narrow median ratio changed from 1.188 to 0.994.
Both execution gates passed for this probe. Separate fresh CLI diagnostics
(`kg run --no-jit`, one warmup per case, twelve balanced four-case rounds)
gave median ratios 1.002 and 0.921 respectively including startup and loading.
Only the warmed probe checked the returned scalar directly. These results do
not establish JIT speedups or close earlier performance gates.

**Validation.** The former aggregate test failed on its physical-zero assertion.
It now overwrites consumed scalar staging with all ones and checks results.
A forced GC observes an extra staged reference before and after `Packet::Empty`.
The closure reservation test also failed with the original publication code.
With cancellation disabled its interrupted call commits a delta of two. The
next invocation must return 27, or 25 when cancellation prevented entry.
The failed-admission checks still compare both banks and the frame exactly.

```sh
cargo test --locked --no-fail-fast -p kagari-bytecode -p kagari-runtime --lib -- \
  empty_construction_consumes_staged_inputs call_requires_the_exact_slot \
  a_window_write_must_dominate await_rejects_a_join \
  compiled_aggregates_preserve_member_order tuples_reconstruct_only \
  compiled_arrays_share_mutation authored_interpolation_roots_the_exact \
  authored_try_preserves_the_original mutable_reference_capture_and_reference_user \
  closure_call_cancellation_and_reservation generated_futures_keep_both \
  resume_on_empty_scratch parked_watch_reads_saved_pc ref_calls_restore_banks \
  jit_root_windows_survive
cargo test --locked -p kagari-runtime --lib --no-fail-fast -- \
  compiled_aggregates_preserve_member_order closure_call_cancellation_and_reservation
cargo test --locked -p kagari-runtime --features cancellation --lib \
  closure_call_cancellation_and_reservation
cargo test --locked -p kagari --features jit,stdlib --test compact_jit \
  --no-fail-fast -- native_result_propagation_keeps_the_original_constructor_location \
  reference_micro_workloads_and_their_hot_callees_enter_natively \
  j05_dynamic_and_string_micro_workloads_take_the_jit_path
```

Four verifier cases, twelve Runtime cases, the cancellation-enabled closure
rerun and three actual Cranelift cases passed after the test corrections.
These sample invalidation, construction and GC, closure handoff, watch and
resume state, plus native array, aggregate, Result and dynamic workloads.
Structure, formatting, workspace all-target Clippy and diff checks passed.
Full workspace tests and exhaustive feature, backend and platform matrices
remain CI-only.

### IP20 VM data production

**Local decision, 2026-12-26.** Retain the matched benchmark and a
[product store test](../crates/kagari-runtime/src/vm/tests/products.rs).
Remove both experimental record paths and the private text experiment.
[Record registration remains on hold](host-bulk-data-exchange-design.md#bx03-implementation-stages).
The VM still pays for wide temporaries and byte iteration. IP12, IP13
and cross-platform acceptance remain separate.

#### Evidence and limits

In the [UI replay](host-bulk-data-exchange-design.md#ui-baseline) a VM
frame of 10,001 nodes took 22.34 ms packed vs 4.94 ms for merged labels.
A separate fixed-frame probe resubmitted the completed arrays through
the same callback, validating and copying into an owned tree. It took
0.41 ms vs 35.21 ms with generation in that run. Investigate production
before changing the loan. The demo packs words today. The record costs
below apply only to the prospective typed producer.

- [Matched producers](../benchmarks/README.md#ui-record-production) add
  10,001 managed temporaries for complete records and 5,002 more for
  2,501 parent updates on VM. The latter read a snapshot and construct a
  replacement. The total increase is 3,840,768 charged bytes per frame.
  The inline stride stays 68 bytes. JIT showed no corresponding increase.
- Copying 5,000 labels with [Bytes](../library/core/alloc/string.kgr)
  adds 5,000 VM allocations and 160,000 charged bytes for either form.
  In another fixed-frame run the VM took 31.65 ms normally, 22.18 ms
  reusing text, 29.91 ms skipping six overwritten defaults and 28.21 ms
  bypassing the container wrappers and route branch. These are separate
  changes. None isolates a single opcode or proves a general speedup.

Both fixed-frame probes used the UI source on demos `704c01a66` plus BX01
with SDK `77b2e111e`, Windows x64 MSVC, i9-12900K, Rust 1.101.0,
warm release dependencies, LTO off, default build parallelism and one VM
at a time. Reproduce on a temporary copy at rows 5,000, offset 0, limit
1,250. Rotate treatments and compare every owned frame with `stress_label`
outside timing. In three processes compare normal submission with calling
`finish_packet` again on a primed frame (3 warmups, 31 samples). For
the second probe prime independent actors and vary only the byte loop,
default writes or container forwarding (three rounds of 3 warmups and
21 samples). Report the median of medians within each probe. Fixed text
reuse and missing defaults are diagnostic only.

#### IP20 validation

Use the two [ui_records commands](../benchmarks/README.md#ui-record-production)
for timing and allocation diagnostics separately. For each record
experiment use seven pairs of frozen release executables, alternating
which starts first. Set the PowerShell launcher's processor affinity
to 64 (logical CPU 6). Child affinity was inherited by default and
was not independently read back. Pass `--reverse` to both on pairs 3, 4 and
7 (one-based). Check every exit status and compare every `UI_RECORDS_KBC`
export byte for byte. Each pair uses three warmups and eleven samples per
route, with separate actors and changing input. Verify source and stripped
layouts, backend entry, byte counts on each invocation and final words
and used bytes against Rust outside timing. Cross both sizes with complete
parents or backfill and UTF-8 copying on or off. Report the median and
range of paired ratios of process medians. Export and load are individual
observations per process. Apply [performance acceptance](#verification-and-performance-acceptance)
without favorable reruns. The headless UI trace is a separate integration
check. Full workspace tests and platform matrices stay in CI.

#### IP20 execution notes

**IP20.1 · Keep the controls.** Used `77b2e111e` with the same local
Sema lint edit and [producer harness](../benchmarks/README.md#ui-record-production)
on both sides. Same Windows x64 machine, Rust 1.101.0 MSVC, release fat
LTO, default features and build parallelism, warm artifacts. Required
at least 10% lower paired median VM time for the 10,001-node typed update
path with UTF-8 off and independently for 5,000 changing short and mixed
labels. Limit other execution controls and VM load to 1.05×. Allow no new
frame slots, retained bytes per instruction or per-frame staging allocations.

The dev diagnostic reproduces 15,003 extra managed objects on the
typed update path. For instruction counts append a temporary entry to
the queue source calling `reserve(10001u64, true)` and
`produce(0, 1250, true, true, copy)`. Export, load and drive that entry
with `drive_observed`. Without the byte loop, including reserve, this
executes 12,503 `MakeStruct`, 12,502 `ArraySetRef` and 17,504 direct
calls. Enabling the loop adds 5,000 constructions, 39,920 direct calls
and 24,920 byte writes. Both return 24,920. These observer counts
describe logical execution. Use separate unobserved allocation counters
to distinguish eliminated heap work. A temporary linked-body probe
confirmed both pairs on the stripped input (word PCs 23/25 and 54/56).
Each uses direct construction with zero roots and 17 scalars, an inline
product destination, no component conversion at either instruction,
result slot 1 dead after the store and a frame of 3 refs and 37 scalars.
The probe was removed before timing.

**IP20.2 · Drop both record paths.** Following the narrow idea of
[HotSpot JDK 21 scalar replacement](https://docs.oracle.com/en/java/javase/21/vm/java-hotspot-virtual-machine-performance-enhancements.html),
consume a verified, direct scalar span at the adjacent product store
when its constructor result is dead afterwards. Keep the store independently
executable on other edges. Preserve the managed path for observation,
live results and unsupported layouts. The VM needs valid roots at each
observable instruction and has no speculative deoptimization. Both
prototypes kept the existing [three-scalar transport limit](../crates/kagari-exec/src/layout/transport.rs).

The first added a dispatch arm. Its words regression also affected paths
that never execute that arm. The second moved selection into the existing
constructor effect with a prepared site flag and a different continuation.
Both used identical 23,419-byte stripped inputs. Ratios below compare
each candidate with the same frozen original in its own seven pairs.

| Time, candidate / original | Dispatch [range] | Constructor [range] |
| --- | --- | --- |
| VM typed, updates, no byte loop | 0.9801 [0.8187, 1.1891] | 0.9475 [0.9302, 0.9870] |
| VM words, updates, no byte loop | 1.2319 [1.2105, 1.2942] | 1.1434 [1.1258, 1.1547] |
| VM typed, updates, UTF-8 | 1.0539 [1.0008, 1.7327] | 1.0102 [0.9703, 1.1225] |
| VM words, updates, UTF-8 | 1.2220 [1.1458, 1.8728] | 1.1274 [1.1013, 1.4093] |
| VM typed, 513 nodes, updates, UTF-8 | 0.9380 [0.8979, 1.0758] | 0.9160 [0.9010, 0.9687] |
| JIT typed, updates, UTF-8 | 1.0105 [0.9273, 1.0425] | 0.9772 [0.9379, 0.9972] |
| Export | 1.0196 [0.7051, 1.3413] | 0.9778 [0.9235, 0.9986] |
| VM load | 1.0000 [0.8182, 3.6111] | 1.0000 [0.7600, 1.0588] |

Execution rows use 10,001 nodes unless marked. Single loads rounded to
0.1 ms are noisy. Both candidates removed 12,502 objects and 3,200,512
charged bytes per typed frame. With updates and UTF-8 the dev counters
fell from 27,503 to 15,001 objects, 4,160,768 to 960,256 bytes and three
collections to zero. The 2,501 parent snapshots remained. Neither met
the isolated target. All eight VM word controls on the second candidate
regressed by 12–16% despite no eligible stores. This implicates shared
execution or generated code layout, with the precise cause unresolved.
A cold preparation pass alone cannot account for a per-frame regression.
Stop before more dispatch changes. Small grouped and escaping values
would require separate timing before retention. The failed gates already
rule out either path.

The prototypes exercised independent stripped store entry, live-result
fallback, observation under GC and a trapping store. Keep only the
distinct regression where an out-of-bounds product update must report
the store PC, keep the completed RHS effect and leave the row intact.
A subsequent valid update must work. Existing primitive-array coverage
cannot detect a lost effect during record construction.

**IP20.3 · Drop the per-label Native copy.** A temporary Core-only
experiment on `77b2e111e` delegated a String method to private
`write_text(dst, at, self, 0, self.len())`. Regenerate the Core image in
isolation with the `generate_standard_image` example. In one release
executable rotate the starting label on each invocation, writing 256
or 5,000 labels at offset five in a 262,160-byte array. Cycle through
`A`, `JOB-405`, `West`, `91%`, `Ready`, `Active`, `Red` or seven UTF-8
labels (灯, 绘制, A🧭, é, UI-界面, 𝄞文字, ϴ). Compare the returned end and
all bytes including sentinel prefix and suffix with a Rust oracle outside
timing. Use the same machine, launcher affinity, profile and seven-pair
ordering as IP20.2. All 14 runs used one executable and re-exported
the same source. Only the 19,209-byte length was checked across runs.
The byte-for-byte export check applies to the record experiments.

| Backend | 5,000 labels | Loop µs | Copy µs | Paired copy/loop [range] |
| --- | --- | ---: | ---: | --- |
| VM | ASCII | 3,420.1 | 754.2 | 0.2211 [0.2163, 0.3800] |
| VM | Mixed | 4,052.5 | 746.8 | 0.1875 [0.1578, 0.2927] |
| JIT | ASCII | 25.7 | 854.7 | 35.0287 [30.8804, 56.8726] |
| JIT | Mixed | 29.1 | 865.1 | 29.9733 [28.3189, 47.3069] |

The 256-label ratios were 0.2342 and 0.1986 on VM, 29.1333 and
26.1176 on JIT. Median VM loads were 1.695 and 1.745 ms, JIT 44.63
and 44.24 ms. Separate dev diagnostics with `jit-dump,gc-stats` and
cancellation showed the copy removed 5,000 VM cursors (160,000 bytes)
but added 5,000 Native calls on JIT where the loop allocated nothing.
Default and cancellation-enabled checks covered empty, exact-fit
256 KiB, overflow, short range without mutation, shared cursor progress,
cancellation and recovery. The large case tested behavior only. Both
reviewers agreed that this fails the JIT control for short labels. Keep
the original UI loop and private binding. Revisit only with a concrete
way to avoid the per-label transition or a different measured workload.

**IP20.4 · Skip VM specialization.** On the original pinned UI SDK,
use four independent actors with `stress_bulk(5000, 0, limit)` and one
callback. With the same launcher affinity and one process, prime each
actor, then run three rotated rounds of three warmups and eleven samples.
Check every frame against `stress_label` outside timing. Same Windows UI build settings
as above. Median of round medians in µs follows.

| Nodes | Original | Extra forwarding | Repeated field | Omit defaults |
| ---: | ---: | ---: | ---: | ---: |
| 513 | 830.9 | 865.0 | 822.1 | 803.0 |
| 10,001 | 16,535.8 | 17,286.2 | 16,493.5 | 15,771.8 |

- Add a forwarding helper inside each container branch of `begin`, `style`
  and `end`, keeping the same branches and writes. The additional 771 or
  15,003 source calls cost about 4–5%. This identifies no redundant VM check.
- Replace the stable local in packet construction with repeated `p.words`
  accesses. Source occurrences do not prove dynamic loads. There was no
  consistent penalty justifying a field cache.
- Omit six immediately overwritten style defaults per row (3,078 or 60,006
  writes). This works on the queue. In ordinary UI, `space()` emits a row
  without `style` and could inherit stale data on reuse. Keep the defaults.

Two sizes of one queue supply a small control and a scale check. They do
not establish a common removable cost on a second workload. Stop here.

**IP20.5 · Keep packed BX01.** In the seven original-image runs paired
with the second candidate, the full producer with parent updates and
UTF-8 had these within-process comparisons. Both arms produce the same
final fields and text. Times exclude Host consumption.

| Backend | Nodes | Words µs | Records µs | Paired records / words [range] |
| --- | ---: | ---: | ---: | --- |
| VM | 513 | 383.7 | 502.6 | 1.3099 [1.2090, 1.3579] |
| VM | 10,001 | 7,610.2 | 8,901.1 | 1.1635 [1.1508, 1.1785] |
| JIT | 513 | 36.1 | 36.6 | 1.0053 [0.9972, 1.0194] |
| JIT | 10,001 | 719.6 | 722.7 | 1.0050 [0.9760, 1.0405] |

Replay `kagari-ui --bulk --bench` with unchanged scripts on the clean
`77b2e111e` pin and separately with the constructor candidate via Cargo
patches checked by `cargo tree`. One release run per SDK with LTO off
and the same launcher affinity.
Both passed all traces and budget recovery, with 11 matching digest
lines across Gallery (350 steps), Studio (700) and queues (160, 120, 64).
On the 10,001-node queue the original and candidate bulk VM medians
were 17.749 and 17.900 ms. Standalone Host decode measured 0.181 and
0.180 ms, GPUI element construction 3.339 and 3.299 ms. These are
separate observations. No layout, presentation or UI speedup claim.

Two reviewers cross-checked each stage, including the 28 identical record
exports and the final paired ratios. Four focused tests passed for product
effects, roots and existing alias controls.

```text
cargo test --locked -p kagari-runtime --lib --no-fail-fast -- vm::tests::products vm::tests::arrays_strings::compiled_arrays_share_mutation_and_failed_stores_leave_aliases_unchanged
```

Both Kagari fixtures passed `kg fmt --check`. Structure, workspace
formatting, all-target Clippy and diff checks passed locally.

### Numeric execution review

**Scope, 2026-12-13.** Review of `a36acfd2d` and an isolated experiment.
Map and Vec implementation work is deferred. This first review preceded the [production change](#typed-numeric-execution). In the 7 original, 11 source-form and 29 micro rows, 39 had
no observed Compact `CallNative`. With 12 differential and 10 numeric
controls the count is 58 of 69. Count the outer drive separately from
timing. These counts exclude host entry and any nested drive.

#### What executes

For `x += step` with two registers the [emitter](../crates/kagari-compiler/src/bytecode/compact_emit/function/numeric.rs)
checks exact input, RHS and output types. For i64 it emits `AddI64`.
For u64 it emits `NumericBinary` with an extension. The
[contract](../crates/kagari-bytecode/src/word/numeric.rs) already identifies
checked u64 addition. [Linking](../crates/kagari-runtime/src/code.rs)
places that evaluation in a per-body table and its index in the prepared
instruction. The distinction survives compilation and verification.

- The [dispatch loop](../crates/kagari-runtime/src/vm/dispatch.rs) executes
  signed addition directly. Other operations at that revision
  read the site and call [ScalarOperation::evaluate](../crates/kagari-exec/src/numeric_exec/payload/operation.rs).
  The former `payload/shared.rs` adapter at `a36acfd2d`
  derives width and signedness, expands carriers to i128 and validates
  domains. [Integer evaluation](../crates/kagari-types/src/integer.rs)
  selects the operation. [Fixed arithmetic](../crates/kagari-types/src/arithmetic.rs)
  checks bounds and selects a native-width checked primitive. This is
  repeated selection and representation work. There is no script type
  lookup, host call or heap boxing required for these scalar additions.
- The mixed i32 recurrence still performs division, XOR and two shifts
  through `NumericBinary`, plus an identity `as i32` through
  the then separate conversion helper per
  iteration. Conversion checks the source even on identity. For u64
  all seven arithmetic and bit operations take the generic route.
- [PUC Lua 5.4.9](https://www.lua.org/source/5.4/lvm.c.html#luaV_execute)
  uses register, constant and immediate operands. The integer case
  checks tagged values, computes in the handler and skips the following
  metamethod instruction on success. Borrow direct execution and operand
  selection. Keep Kagari's [checked arithmetic](spec/value-semantics.md)
  and shift rules. Lua's [integer operators](https://www.lua.org/manual/5.4/manual.html#3.4.1)
  have different overflow and division semantics.

#### Measurement and attribution

Windows 11 build 26300, i9-12900K, Rust/Cargo 1.100.0 x64 MSVC, workspace
Release defaults, Cargo default parallelism. Build with
`cargo build --release --locked -p kagari-lua-benchmark --bin kagari-lua-benchmark --message-format=json`.
Reuse the Release libraries with a temporary Rust 2024 driver at opt-level
3 and MSVC `/MAP`. Standard source, Std, JIT and Windows AOT build features,
vendored mlua 0.12.2 / Lua 5.4.9. Interpreter only, automatic cancellation
off. Export Release source, serialize, decode and link once per process.
Exclude build, compilation, verification, link and binding from timing.
Run the existing matrix with
`uv run python scripts/benchmark_lua.py --numeric-matrix --interpreter-only --runs 7`
as context. Its Lua numeric-for loop differs from Kagari's while.

For matched controls use while on both sides, 20,000 iterations, checked
results against an independent recurrence. Use fresh single-thread processes
on logical CPU 2, nine processes per image or arm, three rotated blocks
per process with reversed case order on alternate processes. Alternate
engine order per sample, three warmups then eleven samples. Take medians
of samples, then blocks, then processes. Ratios are medians of within-process
ratios. Count instructions and Lua hook events separately with a main wrapper.
The setup and exit contribute O(1) events. The following are stock library
measurements in ns per iteration.

| Loop body | Kagari | Lua | Ratio | Compact / Lua events per iteration |
|---|---:|---:|---:|---:|
| Four i64 additions | 11.29 | 11.24 | 1.00 | 5 / 7 |
| Four u64 additions | 39.62 | 11.24 | 3.52 | 5 / 7 |
| i32 recurrence without bits | 27.76 | 12.63 | 2.20 | 8 / 8 |
| i32 recurrence with bits | 66.04 | 18.85 | 3.49 | 13 / 11 |
| u64 recurrence with bits | 97.09 | 18.64 | 5.16 | 15 / 11 |
| i16 recurrence with bits | 101.91 | 18.85 | 5.42 | 15 / 11 |
| u64 index calculation | 59.44 | 12.15 | 4.89 | 11 / 8 |

Use one or four dependent additions of a parameter equal to one to a
zero accumulator, with an i32 counter. Return 20,000 or 80,000. Subtract
one from four within each process and divide by three. Marginal costs in
ns were 2.31 (i32), 2.32 (i64), 9.59 (u32), 9.41 (u64) against 2.32–2.36
in Lua. These include dispatch. The difference survives identical Kagari
instruction counts.

For the [numeric loop](../benchmarks/src/numeric.rs) use
the integer recurrence from 1 with no bits, XOR 5 only, left then right
shift by one only, or both. Sum the converted states. All inputs remain
in range. The i32 XOR increment was 9.65 vs 2.23 ns and half the shift
pair increment 13.59 vs 2.12 ns, including operand loads. Index calculation
uses the [array control](../benchmarks/suites/matched/cost_breakdown.kgr)
with 20,000 iterations, checksum 200,160,000. It never accesses an array.

**Separate sampling.** Profile stock arithmetic, byte_state and the
original numeric exports for six seconds each after warmup. Sample the
main thread PC with 0.28–0.62 ms requested jitter. Attribute exclusive
samples using PE unwind ranges and the MSVC map. Count only identified
evaluate, shared integer/shift/float, integer_operation and convert
bodies. Leave external code and unassigned samples in the denominator.

| Workload | Samples | Main dispatch including inlined work | Named numeric functions |
|---|---:|---:|---:|
| arithmetic | 3,790 | 99.9% | 0.0% |
| i32 | 3,737 | 45.3% | 52.7% |
| u64 | 3,795 | 46.6% | 51.5% |
| i16 | 3,422 | 44.0% | 54.1% |
| f64 | 3,843 | 64.1% | 24.5% |
| byte_state | 3,783 | 63.5% | 29.3% |

In byte_state, array_access and try_array_access together accounted for
219 samples (5.8%). Array work in the loop remains unattributed. These
fractions describe sampled locations, not recoverable time. In
`llvm-objdump -d --x86-asm-syntax=intel`, signed addition uses add and
jo. The numeric wrapper was inlined, but the call to evaluate returns
through memory and tests a tag. Integer and shift adapters call
integer_operation and contain double-width shifts. Actual integer division
uses div or idiv at the selected width. The machine code does not support
attributing the gap to universal software i128 division.

#### Isolated checked execution experiment

In a disposable copy, extend the two prepared f64 cases with exact u32/u64
add, i32 XOR and i32 left/right shifts with u32 counts. Select at link
only in a single binary. For the control arm use the existing site table.
Read the same registers, preserve complete carrier validation, checked
addition, shift count errors, signed right shift, PC and write-on-success
order. No constant folding, new wire instructions or removed checks.
The trial assembly uses add and jb, or a count check followed by shl/sar.
The isolated cold Release build took 122 s. Alternate arm order across
nine process pairs using the protocol above. Times are ns per iteration.

| Body | Table | Direct | Paired direct/table [range] | Direct/Lua |
|---|---:|---:|---:|---:|
| Four u32 additions | 42.05 | 11.93 | 0.284 [0.275, 0.287] | 1.13 |
| Four u64 additions | 41.55 | 11.66 | 0.283 [0.276, 0.290] | 1.13 |
| i32 recurrence with bits | 67.09 | 39.90 | 0.597 [0.581, 0.602] | 2.03 |
| u64 recurrence with bits | 98.33 | 89.71 | 0.912 [0.890, 0.929] | 4.60 |
| u64 index calculation | 66.80 | 32.81 | 0.490 [0.470, 0.507] | 2.70 |
| i32 recurrence without bits | 29.22 | 29.10 | 0.994 [0.961, 1.030] | 2.24 |

All five affected rows above improved in all nine pairs. The u32 shift-only
recurrence, which only specializes the addition, was inconclusive at
1.012 [0.879, 1.068]. Unchanged i16 mixed time was 0.997 of control.
The extra code affects both arms. The two dispatch bodies in the stock
profiling and trial images span 14,516 and 16,029 bytes respectively.
These are separate links and harnesses. The paired test isolates route
selection within the trial, not the footprint or performance of a final
production build. Do not extrapolate isolated addition to overall parity.

All 32 controls checked every result. Separate decoded calls tested the
five operations with five values per input (125 calls per arm). Rust
checked operations supplied result or failure expectations. Both arms
matched on 18 overflow and 20 invalid-shift faults including source span
and PC, then completed a valid call. No malformed carriers, compiled backends,
debug stepping, full regressions or CI were tested in this experiment.

#### Recommended boundary

1. Keep exact numeric contracts and verification in Bytecode. Let the
   Runtime linker translate the verified operation once into a typed
   execution choice in the existing [prepared payload](../crates/kagari-bytecode/src/word/read.rs).
   Keep the original opcode and word PC visible to observation, JIT/AOT
   projection, diagnostics and reload. The choice belongs to the linked
   body and expires with it. Reuse existing direct integer instructions.
2. Replace the ad hoc f64 sentinels and scattered operation exceptions
   with one internal selection model for measured families. Do not ship
   the probe's sentinel list, environment switch, or a separate primitive
   catalog. Keep exact-width primitives and trap definitions with Types
   and Exec. Execute common checked cases directly from live operands.
   Keep uncommon combinations on the shared path. Remove a site entry
   only when its complete operation is represented. Measure body size,
   alternative dispatch layouts and unrelated calls before expanding.
3. Separately test compiler removal of proven identity conversions and
   constant loads. Preserve source validation, watch scopes, checked
   overflow, operand evaluation and trap locations. The residual i32
   control still has generic division and conversion. Attribute these
   before more specialization. Float conversion, remainder and narrow
   integers need independent evidence. No change to GC, Native, container
   storage or unchecked slot access is required for this investigation.

Before adoption, compare distinct stock and candidate binaries under the
existing paired guards, include branch, call, collection and float controls,
and exercise [numeric origins and carriers](../crates/kagari-runtime/src/vm/tests/numeric.rs),
verification, observation, cancellation, reload and compiled projections.

### Typed numeric execution

**Scope, 2026-12-13.** Five steps following the [review](#numeric-execution-review).
Target the measured cost of checked scalar operations and redundant casts.
Retain the existing 1.05 execution guard for every workload. Leave Native,
Map and Vec implementations, observation policy and the wire format alone.
The [runtime contract](architecture/runtime/scalar-execution.md) owns the result.

1. **Linking.** Bytecode supplies one typed operation. Runtime retains a
   dense table per body with a tagged payload in the existing 12-byte
   prepared record. See the [linker](../crates/kagari-runtime/src/code/numeric.rs).
   This preserves word PCs and keeps old bodies self-contained. Compiled
   projection consumes the same operation, including unary negation.
   There is no second VM evaluation enum or per-pair tag list.
2. **Integer execution.** The VM reads the live operands once and publishes
   the fault PC before returning an error. Exec checks full carriers and
   calls the Types primitive at the exact width. Bit operations on canonical
   inputs preserve extension for AND, OR and XOR. NOT restores it. Shifts
   validate the independent count type and reject negative or oversized
   counts before truncation. Ordered comparisons preserve unordered IEEE
   cases. As in the Lua handler discussed above, arithmetic stays close to
   operand fetch. Kagari still traps on checked overflow.
3. **Conversions and MIR.** Replace pair-specific conversions with source
   validation and target extension. Constant propagation tracks cast inputs
   and wraps at each exact width. For example, `511i32 as i8 as u64`
   produces `u64::MAX`. Forward only identities after a proven canonical
   numeric producer. Keep observable moves and different semantic types.
   Do not hoist loads that carry statement stops.
4. **Float and remaining operations.** Select arithmetic directly at f32
   or f64 precision, with no fusion. Cast integers once into the destination
   precision. Types owns saturation and NaN handling. Register division
   and remainder share checked primitives with constant evaluation. Keep
   the checked immediate i32 remainder. Cranelift lowers the same typed
   choices to native operations and preserves zero and overflow traps.
5. **Integrated measurement.** Compare the ordinary interpreter images
   separately from instruction counts, sampling and disassembly.

#### Candidate selection

The first full run improved the numeric matrix but failed `float_f64_loop`
at 1.0661 [1.0476, 1.0692]. The former f64 sentinel shortcut had bypassed
both a table read and a nested operation switch. Disassembly showed a
second jump table after precision selection. Representing the five float
operations directly in the shared enum brought this guard to 1.0409 in the
second run. That run failed `struct_field_flat_rw` at 1.0679 [0.3743,
1.2149]. This control uses direct i32 addition and field accesses, with
no changed numeric escape in the loop. The wide range and changed dispatch
layout do not establish a field access defect. The two trial dispatch
bodies occupied 17,849 and 17,874 bytes in the matched harness.

Review exposed a separate source of unnecessary code in that loop.
Selecting width before distinguishing bit operations repeated work across
eight arithmetic arms. The model also admitted two encodings of shifts.
Split carrier-wise bit operations from exact-width checked arithmetic at
admission. Only shifts carry a count domain. This removes duplicate shift
handling in Exec and Cranelift. The matched dispatch dropped to 17,481
bytes, but two controls still missed. The field recurrence took 1.0794
[1.0378, 1.1248] and the floating loop 1.0840 [1.0642, 1.3743].
The field path still calls the same outlined handler, with different
register allocation. Code layout is a plausible contributor. This is
not an isolated measurement of register pressure.

The repeated floating regression across all three images justified
keeping operand-independent selection for multiply and add in the prepared
word. Encode the operation and precision for both widths under a high-bit
tag. Other sites still use the bounded table index. Only the linker owns
this distinction. There is no second arithmetic implementation. This keeps
the table load out of the floating recurrence at the cost of another
branch on indexed operations. The matched dispatch now spans 18,182
bytes. Report the full new comparison, without substituting earlier rows.

#### Protocol

Use the machine, toolchain, features, default Cargo parallelism and Release
build command under [measurement](#measurement-and-attribution). The
baseline executable predates the edits at `a36acfd2d`. Reuse the Cargo
cache for the candidate (36.66 s build). Keep both binaries fixed. Run
each with `--interpreter-only` alone and with one of `--source-forms`,
`--numeric-matrix`, `--cost-breakdown` or `--micro-ops`. Pin to logical
CPU 2. Alternate old/new order over seven fresh process pairs per suite,
toggling initial engine order and case order every two pairs via `--reverse`. Use three warmups
and eleven samples per process. Check matching results across both builds
and engines. Use execute ns divided by batch, excluding setup and compilation.
Report the median of process medians in microseconds and the median of
within-pair ratios. The Lua ratio uses Lua measured in the same process.
A ratio need not equal the quotient of the displayed medians.

#### Execution results

All checksums matched. All 69 paired medians stayed below 1.05. Of these,
58 decreased, 26 fell by at least 5% and 34 decreased in all seven pairs.
Each numeric matrix case improved in all seven. The largest remaining
non-collection gaps include `result_chain` (17.94 times Lua) and
`option_chain` (5.08). These results do not attribute their causes.

| Workload | Old µs | New µs | Lua µs | New/old [min, max] | New/Lua |
|:--|--:|--:|--:|--:|--:|
| `arithmetic` | 351.7 | 344.5 | 331.7 | 0.9829 [0.9669, 1.0115] | 1.044 |
| `arrays` | 355.5 | 334.7 | 66.7 | 0.9483 [0.8975, 0.9723] | 5.018 |
| `maps` | 814.2 | 851.2 | 67.9 | 1.0454 [1.0279, 1.1113] | 12.472 |
| `forms_byte_state` | 651.3 | 463.7 | 109.8 | 0.7145 [0.7066, 0.739] | 4.235 |
| `forms_field` | 160.7 | 161.8 | 94.3 | 1.0068 [0.9822, 1.0266] | 1.716 |
| `numeric_f32` | 903.0 | 577.8 | 259.9 | 0.6407 [0.6245, 0.6456] | 2.23 |
| `numeric_f64` | 746.9 | 531.4 | 257.5 | 0.7166 [0.6878, 0.7334] | 2.064 |
| `numeric_i16` | 2040.1 | 969.7 | 336.0 | 0.4753 [0.4725, 0.4851] | 2.882 |
| `numeric_i32` | 1337.8 | 646.6 | 337.0 | 0.4841 [0.4733, 0.4872] | 1.904 |
| `numeric_i64` | 1864.7 | 850.4 | 341.1 | 0.4562 [0.4227, 0.469] | 2.486 |
| `numeric_i8` | 2019.0 | 964.3 | 336.6 | 0.4776 [0.458, 0.4936] | 2.86 |
| `numeric_u16` | 1952.0 | 933.0 | 339.6 | 0.4821 [0.4725, 0.4907] | 2.737 |
| `numeric_u32` | 1956.0 | 928.5 | 336.1 | 0.4777 [0.4619, 0.4899] | 2.763 |
| `numeric_u64` | 1982.4 | 919.6 | 342.6 | 0.4678 [0.3491, 0.4799] | 2.678 |
| `numeric_u8` | 1608.3 | 954.3 | 341.7 | 0.5935 [0.5666, 0.6007] | 2.795 |
| `cost_array_control` | 296.1 | 149.3 | 53.6 | 0.5024 [0.4988, 0.5104] | 2.785 |
| `cost_array_read` | 329.2 | 186.4 | 62.2 | 0.5648 [0.5543, 0.5741] | 3.006 |
| `cost_array_write_read` | 351.9 | 210.6 | 70.7 | 0.5909 [0.5729, 0.6059] | 2.975 |
| `cost_numeric_bits` | 223.7 | 166.4 | 68.0 | 0.7434 [0.7394, 0.7527] | 2.447 |
| `cost_numeric_casts` | 157.0 | 153.9 | 58.2 | 0.9802 [0.9778, 0.9834] | 2.648 |
| `call_multi_arg_ref` | 1846.4 | 1864.2 | 994.3 | 1.0127 [1.0068, 1.0181] | 1.873 |
| `float_f64_loop` | 588.1 | 574.8 | 381.9 | 0.9794 [0.9517, 1.0224] | 1.514 |
| `option_chain` | 11459.7 | 11091.0 | 2180.3 | 0.9618 [0.9427, 0.9879] | 5.076 |
| `result_chain` | 40572.6 | 40465.0 | 2236.7 | 0.9703 [0.837, 1.0222] | 17.944 |
| `struct_field_flat_rw` | 1808.0 | 1842.3 | 877.0 | 1.0195 [1.0083, 1.0309] | 2.111 |
| `struct_field_rw` | 2254.6 | 2340.1 | 998.7 | 1.0422 [1.0025, 1.0509] | 2.364 |

Four controls slowed in all seven pairs. Map took 4.54% longer, nested
and flat field access 4.22% and 1.95%, and the multi-argument reference
call 1.27%. Keep them as guards. No container implementation changed.
The index-only control nearly halved without touching an array. A faster
array workload therefore cannot be credited entirely to storage.

The unchanged Lua engine also varied across binaries. For example, the
Lua Map median was 74.0 µs in the old binary and 67.9 µs in the new one.
Use the paired Kagari times for change attribution. The ratios to Lua
describe this particular build. The original seven cases separately
totaled 1,830.7 vs 1,838.5 ms for source to artifact, 357.4 vs 349.8 ms
for preparation and 57.5 vs 60.3 ms for linking (medians of suite totals).
These are noisy single setups per process. No retained-memory improvement
or startup gain is claimed.

In a separate three-process check of the 32 matched controls above,
using the same three-block protocol, four i64 additions took 11.65 vs
11.24 ns per iteration (1.01 paired). Four u64 additions took 16.97 vs
11.45 ns (1.48). Marginal i64 was 2.41 vs 2.34 ns and u64 was 4.00 vs
2.43 ns. The remaining indirect site read and width selection make
unsigned addition a different path from direct i64. The mixed i32
recurrence took 32.38 vs 19.50 ns and u64 took 46.00 vs 19.55 ns.
These exploratory controls are separate from the seven-pair gate.

#### Attribution after linking

Repeat the six-second sampling and separate observation procedure above.
The dispatch column includes all inlined arithmetic. External addresses
stay in the denominator. These are physical PC samples and do not measure
exclusive opcode costs.

| Workload | Samples | In dispatch | Old → new Compact instructions |
|:--|--:|--:|--:|
| arithmetic | 3,669 | 99.9% | 150,009 → 150,009 |
| i32 | 3,751 | 99.9% | 260,013 → 240,013 |
| u64 | 3,720 | 99.9% | 300,012 → 300,012 |
| i16 | 3,541 | 99.9% | 300,012 → 300,012 |
| f64 | 3,532 | 91.1% | 200,012 → 200,012 |
| byte_state | 3,544 | 85.1% | 130,011 → 130,011 |

The i32 loop dropped exactly 20,000 identity conversions. The u64 loop
still has 140,000 binary escapes, 100,001 constant loads and 20,000
conversions. Its time reduction at unchanged instruction count isolates
a cheaper execution path. The former separate numeric evaluator and
integer adapter calls disappeared from the dispatch disassembly. The
Release image has checked native-width arithmetic, shifts, div/idiv and
separate scalar floating multiply and add instructions. Floating remainder
still calls fmod/fmodf. The main dispatch grew from 14,516 to 18,182 bytes.
Inlining moves samples into dispatch and does not remove arithmetic costs.

Counting separately with `--micro-ops --interpreter-only --micro-counts=DIR`
showed 250,024 Compact events vs 300,026 Lua events for the floating loop.
Neither field micro emitted a numeric escape in its loop. In
`result_chain`, 2,500,150 Compact events include 75,003 `MakeResultErr`,
25,001 `MakeErrResidual` and 25,001 `ForwardErrOrigin`, with no outer
`CallNative`. Investigate error construction and origin propagation with
`option_chain` as a control before changing either path. Counts do not
assign time to these operations.

The two array access helpers took 443 byte_state samples (12.5%).
For field, 1,794 of 3,219 samples (55.7%) landed in dispatch. Map recorded
4,001 outer Native calls, with 430 of 2,791 samples in dispatch (15.4%).
The field and Map controls do not isolate the source of small regressions.
Keep the layout and unrelated execution guards on further work. The measurements do
not justify additional inline tags or unchecked operand access.

#### Focused verification

The decoded five-operation boundary check above matched all 125 expected
outcomes. The 18 overflow and 20 invalid-shift reports matched the baseline
byte for byte including source span and PC. The following valid call passed.

The semantic and Types tests check source rules and casts. Exec exercises
the width matrix, distinct shift count types, invalid carriers before
arithmetic errors, high shift counts and a u64 just beyond an f32 midpoint.
The MIR witness distinguishes narrowing followed by widening from one
conversion. The decoded runtime fixture now also checks that only the
optimized mask loses its redundant cast. It keeps result, trap, PC, span,
cleanup and non-fusion checks. The old sentinel-number assertion is retired.
Bytecode, Cranelift, cancellation and debugger tests sample projection,
native execution, publication, observation and reload.

```sh
cargo test --locked --no-fail-fast -p kagari-types -p kagari-exec -p kagari-bytecode -p \
  kagari-mir -p kagari-runtime -p kagari-sema -p kagari-codegen-cranelift --lib -- \
  float_cast_boundaries_match_rust \
  integer_casts_preserve_wrapping_and_unsigned_precision numeric_exec::payload::tests \
  numeric_escape_words_keep_typed_subops_out_of_wide_lanes \
  jit_projection_uses_shared_numeric_domains_for_narrow_and_specialized_ops \
  folded_casts_use_the_semantic_width_before_changing_carriers \
  a_backedge_revokes_a_provisional_constant_and_revisits_executable_arguments \
  compiled_numeric_escapes_preserve_exact_carriers_and_failure_origins \
  induction_overflow_keeps_the_index_and_taken_edge_polls_after_the_write \
  compact_debugger_steps_across_roots_and_observes_an_old_await_after_reload \
  compact_object_defines_sparse_exports_and_measures_native_text \
  compact_jit_uses_the_host_abi_and_leaves_output_untouched_on_fault \
  jit_projection_retains_verified_bank_order_bits_and_word_pcs \
  compact_jit_checked_i32_immediates_keep_the_fault_pc_without_polling
cargo test --locked -p kagari-runtime --features cancellation --lib -- \
  finite_execution_observes_cancellation_only_at_enabled_boundaries \
  induction_overflow_keeps_the_index_and_taken_edge_polls_after_the_write
cargo test --locked -p kagari --features jit,stdlib --test compact_jit -- \
  scalar_integer_ops_preserve_width_signedness_and_trap_sites \
  scalar_float_ops_preserve_ieee_values_and_conversion_boundaries
```

All 16 selected library cases, two cancellation-enabled cases and two
actual JIT cases passed. The fixture passed `kg fmt` and `kg fmt --check`.
Review of the changed modules and macros found no new re-export, unsafe
access or size exception. Structure (1,638 Rust files), workspace format,
workspace all-target Clippy with warnings denied and diff checks passed.
Full workspace tests and exhaustive feature, platform and backend matrices
remain CI-only. This closes the five numeric steps locally. The separate
IP12 lifecycle gate remains open.

### Numeric dispatch experiments

**2026-12-13, isolated prototypes only.** Use the preceding working tree as
stock. The question is whether a checked interpreter can beat PUC Lua on
matched expressions and whether those gains transfer to the ordinary suite.
No production execution change follows from these measurements.

[Lua 5.4 code generation](https://www.lua.org/source/5.4/lcode.c.html#codearith)
selects register, constant or immediate operands. Its
[VM](https://www.lua.org/source/5.4/lvm.c.html#luaV_execute) skips the
metamethod instruction on a successful arithmetic fast path. Inspected
5.4.9 in lua-src 551.0.2. Kagari already knows exact types at verification.
It must retain checked arithmetic, exact failure origins and completed
writes. For example, `(x * 2) / 2` can fail at the multiplication even
when the mathematical result fits. The experiment runs both operations
and commits the product before the division. Timed integer inputs stay
in a nonnegative common range. Lua's wrapping integers and floor division
do not implement Kagari's full contract.

**Experiment design.** In two disposable builds, use the
same five arms. Stock is a separate binary. In each trial image, select
one of four cumulative modes at link time after admission.

1. Table retains existing execution in the changed image as a layout control.
2. Typed gives 20 exact operations a direct dispatch key. They cover i32
   division, xor and shifts, u32/u64 add, multiply, divide, remainder,
   xor, shifts with u32 counts and conversions to i32. Reuse the checked
   scalar evaluator with a known operation. Signed addition was already direct.
3. Literal groups an adjacent constant load with a matching right operand
   (multiply, divide, xor, left shift and unsigned remainder/add).
4. Grouped also recognizes two adds updating the same destination with a
   common distinct right operand, or load + multiply/divide and load +
   left/right shift where both operations use that same loaded value and
   the second reads the first result. Every original entry remains
   executable. Step/observe uses original opcodes. No call, poll or
   control transfer is crossed. Keep scalar bounds checks, intermediate
   stores and the failing instruction's word PC.

The 12-byte prototype encoded a 6-bit action above the length bits and
read following records inside groups. The 16-byte prototype stored an
independent key, signed byte literal, span and auxiliary destination.
A load's spare fields hold the consumer registers. Require exact literal
round-trip, dataflow and an encodable third destination. Other cases
keep shorter or original execution. The extra fields are per prepared
word, with no wire change. Both experiments use 46 extra cases as a probe
of the opportunity. They change encoding, eligibility, code placement and
operand fetching together. These data cannot isolate record width alone.

**Method.** Windows 11 build 26300, i9-12900K, logical CPU 2 for sequential
timing, Rust/Cargo 1.100.0 x86_64 MSVC, default jobs and features, release,
locked offline dependencies, mlua 0.12.2 with PUC Lua 5.4.9. Interpreter
only, cancellation disabled, warm execution. Separate isolated build
times were about 121 s cold and 26 s incremental per model. Exclude
compilation, preparation, linking and observation from execution.
Repeat the [matched controls](#numeric-execution-review) with 32 cases,
20,000 iterations, three rotated blocks, three warmups and 11 checked
samples per engine alternating order. Rotate and reverse the five process
arms over ten rounds. Take sample medians then block and round medians,
forming Lua ratios inside blocks before aggregation. Times are ns per
loop iteration including control. Ranges span rounds.

| Matched while loop | Stock | 16 B table | Typed | Literal | Grouped | Lua | Grouped / Lua [range] | Wins |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| i32 one add | 4.47 | 4.09 | 4.11 | 4.11 | 4.09 | 4.15 | 0.986 [0.939, 1.006] | 9/10 |
| i32 four adds | 11.29 | 10.73 | 10.73 | 10.73 | 7.28 | 11.24 | 0.647 [0.625, 0.652] | 10/10 |
| i64 four adds | 11.24 | 10.90 | 10.89 | 10.89 | 7.22 | 11.24 | 0.639 [0.606, 0.650] | 10/10 |
| u32 four adds | 18.13 | 17.17 | 10.71 | 10.70 | 7.42 | 11.24 | 0.661 [0.658, 0.664] | 10/10 |
| u64 four adds | 16.35 | 15.53 | 10.60 | 10.60 | 7.22 | 11.24 | 0.643 [0.640, 0.653] | 10/10 |
| i32 arithmetic + xor + shifts | 31.76 | 30.98 | 26.68 | 21.28 | 17.46 | 18.78 | 0.936 [0.915, 0.962] | 10/10 |
| u32 arithmetic + xor + shifts | 46.30 | 46.34 | 32.70 | 25.28 | 23.96 | 18.53 | 1.299 [1.231, 1.326] | 0/10 |
| u64 arithmetic + xor + shifts | 45.27 | 43.66 | 32.87 | 23.30 | 19.09 | 18.32 | 1.041 [0.998, 1.059] | 1/10 |

Four adds visit five dispatches including loop control, reduced to three
by pairing. In the 16-byte image u64 drops from 15.53 to 10.60 ns with
the same five dispatches. The next gain requires repeated add shapes.
Single-add ratios across the four types span 0.966–1.029. The mixed i32
loop visits 12, 12, 9 and 7 dispatches across the four modes. The same
counts are 15, 15, 10 and 8 for u64 and 15, 15, 11 and 10 for u32. In
u32 a `MoveScalar` supplies the shift count from an existing slot, so
the literal rule misses. These are predicted normal-path dispatches from
linked records, separate from observer events. The i32 arithmetic-only
loop still takes 1.168× Lua. Mixed i16 and u8 take 2.480× and 2.402×.
No general per-operation advantage is established.

The 12-byte trial took 11.30 → 12.68 → 12.54 → 12.56 → 12.87 ns for four
i32 adds and 16.45 → 14.91 → 12.33 → 12.38 → 12.70 for u64. Mixed i32
took 31.75 → 33.495 → 30.43 → 31.175 → 31.525. Fewer dispatches alone
did not pay. In release disassembly the compact trial extracts the tag
with a shift and conditionally selects the key. The 16-byte form indexes
by a shift of four and loads the key at offset 11. Grouped u64 add still
has two carry checks and an intermediate store. The measured
`drive_until_boundary` machine-code ranges are 18,182 bytes stock,
37,856 compact and 33,717 with inline operands. Prepared record storage
grows by one third in the latter (31 words use 496 instead of 372 bytes).
This is not a measurement of total runtime memory or cache misses.

**Transfer and regression decision.** Compare separate ordinary release
images using the [existing procedure](#verification-and-performance-acceptance)
for the original, source forms, numeric matrix, cost breakdown and micro
ops groups. Compare stock with the fully enabled 16-byte model in seven
alternating pairs per suite, reversing workload order every other pair
of rounds. Check all 11 execution checksums per engine against both images.
The [numeric matrix](../benchmarks/src/numeric.rs) uses a
Lua numeric `for` and a Kagari `while`. Keep that comparison separate from
matched `while` loops. Times below are µs per workload. Ratios use paired
medians, including the candidate image's own Lua for the final column.

| Case | Stock | Grouped | Lua | Grouped / stock [range] | Grouped / Lua |
| --- | ---: | ---: | ---: | ---: | ---: |
| `numeric_i32` | 645.4 | 363.6 | 349.6 | 0.554 [0.550, 0.592] | 1.030 |
| `numeric_u32` | 941.8 | 490.1 | 348.3 | 0.519 [0.506, 0.527] | 1.404 |
| `numeric_u64` | 926.3 | 393.5 | 351.7 | 0.426 [0.414, 0.434] | 1.114 |
| `numeric_i64` | 864.9 | 848.2 | 349.4 | 0.973 [0.955, 1.022] | 2.428 |
| `numeric_f64` | 539.1 | 549.2 | 277.9 | 1.024 [0.992, 1.041] | 1.987 |
| `string_eq_equal_length` | 953.7 | 1007.0 | 955.6 | 1.0559 [1.0457, 1.0713] | 1.063 |
| `struct_field_flat_rw` | 1879.7 | 2015.6 | 1013.8 | 1.0686 [1.0561, 1.1272] | 2.019 |

All checksums agreed. **Reject the prototype.** 67 of 69 execution medians
met the 1.05 guard. The last two rows slowed in all seven pairs. Relinking
the [string](../benchmarks/suites/matched/micro_ops/values.kgr)
and [field](../benchmarks/suites/matched/micro_ops/data.kgr)
fixtures with traceable function names and 50,003 iterations showed zero
specialized actions in either loop or the string wrapper. The field
checksum's final multiply is outside the loop. This implicates changes
affecting ordinary dispatch or binary layout. It does not isolate code
placement, branch prediction or cache pressure. Lua itself varies between
images. Use paired Kagari times to assess regressions. For the original
seven, median source-to-artifact, preparation and link totals in ms were
1810.4 / 343.1 / 57.9 stock and 1794.6 / 348.2 / 57.8 grouped. No startup
claim follows from these single setups per process.

**Semantic checks.** The 32 observer reports were byte-identical to stock
in both grouped models. The 16-byte model passed 377 boundary calls in
each mode and a subsequent successful call. Compare values against Rust
checked operations and all 152 formatted faults including locations
against stock. Link traces confirm paired i32/i64/u32/u64 adds and
i32/u64 multiply/divide triples, including a second-add overflow,
multiplication overflow and a zero divisor in the last operation.
No exhaustive alias, debug, cancellation, reload or backend claim.
An early disposable generator selected a nested match and failed to
compile. Restricting replacement to the main opcode match fixed that
before measurements. No production Rust files changed in this study.

**Direction.** Keep the verified operation and original PC authoritative.
Try a bounded set of typed register and immediate forms at preparation,
first for unsigned addition and the measured i32 mix. Have the compiler
own constant provenance, including reused scalar slots. Runtime owns the
derived form for the linked body's lifetime and uses the existing checked
evaluator for other shapes. Preserve normal entry and observation at
every original PC. Evaluate this independently of grouping and guard
ordinary dispatch size and the two failed controls. Defer fusion until
there is a bounded representation with measured gains across real
expressions. Do not ship the 46-case catalog, enlarge every record by
default or generalize these wins to i64 mixed, narrow or float workloads.

### Bounded numeric operands

**2026-12-13.** Start from the typed working tree above. Hold the word
record at 12 bytes and the wire contract fixed. Compare a single family
of prepared numeric keys with the prior float-only selection before
considering constants or grouping. Use the existing matched harness and
seven-pair suite. Require at least 10% lower paired time for four u32 and
u64 additions and improvement for the i32 mix, no execution median over
1.05, no additional per-body storage and at most 10% growth of the matched
dispatch code. Check the original seven setup totals for regression over
5%. Use the original numeric fault, debugger and cancellation boundaries.

**Selection.** The [Lua comparison above](#numeric-dispatch-experiments)
motivates specializing the operation independently of the operand source.
Retain the verified opcode and all lane reads. In Runtime, assign private
direct keys to the existing four floating operations, checked unsigned
32/64-bit add, i32 division, i32 xor and signed i32 shifts by u32. Use a
single declaration to pair each key with its exact Exec operation for both
preparation and evaluation. A high-bit index names a body-local operation
for everything else. No additional dispatch arms in the main opcode match,
new heap objects, unchecked lane access or wire format changes. This avoids
the 46 extra cases and the dependence on neighboring instructions in the
prior experiment. Original call selection, polls and step points remain
unchanged.

**Controlled comparison.** Same host, release features, toolchain, CPU,
locked dependencies, warm matched controls, observation procedure and
suite settings as the two-layout experiment. Freeze both ordinary and
matched stock executables before building the candidate. The release
benchmark rebuild with warm dependencies took 30.37 s. Alternate two
processes for ten matched rounds. Times are ns per iteration. Aggregate
Kagari changes within process pairs. Keep the corresponding Lua controls
visible in each image.

| Matched case | Stock | Candidate | Candidate / stock [range] | Lua stock image | Lua candidate image |
| --- | ---: | ---: | ---: | ---: | ---: |
| i32 four adds | 11.33 | 11.33 | 1.004 [0.984, 1.023] | 11.28 | 7.99 |
| u32 four adds | 18.39 | 12.55 | 0.684 [0.650, 0.763] | 11.26 | 8.02 |
| u64 four adds | 16.58 | 12.00 | 0.726 [0.707, 0.780] | 11.24 | 8.01 |
| i32 mixed | 32.21 | 29.87 | 0.933 [0.775, 0.960] | 19.43 | 17.51 |

All three targeted cases improved in ten of ten pairs. The unsigned
loops retain five dispatches. The i32 mix retains twelve. Disassembly
shows a key range check and small jump table after loading the live
operands. u64 then uses add and carry control. u32 checks the high halves
before a 32-bit add and carry check. Shifts check full counts against 31
before SHL or SAR. The indexed path still fetches its checked operation.
The matched dispatch grew from 18,182 to 19,083 bytes (+5.0%). The ordinary
image grew from 26,223,616 to 26,224,640 bytes. A directly linked site
no longer needs its three-byte table element. Allocator savings depend on
the body. The matched linker maps identify the same mlua-sys object for
`luaV_execute` at different addresses. The large Lua timing change with
unchanged source makes comparisons across separately linked images
sensitive to layout. No isolated attribution to alignment or predictor
state follows.

**Rejected flat key table.** 68/69 execution medians passed. The equal-length
string and flat field cases were 1.0046 and 0.9900. The f64 recurrence
slowed in all seven pairs to 1.0576 [1.0209, 1.0751]. Its multiply and
add alternate through the new indirect table where the previous code
tested two bits. Restore a separate floating family while retaining
direct integer keys in the same word. No branch-prediction causality is
assumed. Apply the same gates to the revised image.

Total original-suite setup was 1.0073 paired. The link phase alone was
1.0596, including a 59.8 to 96.1 ms pair. An independent diagnostic of
nine alternating original-suite process pairs with `--check --interpreter-only`
gave 1.0136 [0.8905, 1.1790] for link totals. Keep the original result.
Neither measurement is precise enough to claim a link improvement.

**Split selection.** The separate floating tests in assembly restored
branch selection for multiply/add, but LLVM now outlined integer binary
evaluation and validation. The matched dispatch shrank to 18,056 bytes
with a 1,271-byte helper for binary operations. The indexed route calls
it and both paths materialize results on the stack. Mixed u32 and u64
lost all ten matched pairs (1.0780 and 1.0869). Eight of ten ordinary
numeric medians exceeded the guard including i64 at 1.1523. Stop this
image after the numeric group. Do not use incomplete micro data. Check
one further model retaining these two leaves within the shared evaluator,
with unchanged gates. Do not add tags for the regressed domains.

**Checked evaluator boundary.** Inspection of the intermediate image
with Exec alone inlined found eight calls to the Types width primitives,
including a stored and reloaded u64 result. This moved the same boundary
one layer deeper. Extend inlining through those arithmetic primitives
without changing their contracts. The final matched loop has no calls
to the integer evaluation, validation or width helpers. It checks for
a float key before the six-way integer jump. The u64 path is an add
with a carry branch, and the i32 division checks zero and signed
overflow before IDIV. No unchecked memory access or duplicate arithmetic.
Matched code spans 19,118 bytes (+5.15% from stock). Ordinary executable
size is 26,225,664 bytes (+2,048). A warm release rebuild took 33.00 s.
The same ten-round matched procedure gave the following ns per iteration.

| Matched case | Stock | Candidate | Candidate / stock [range] | Candidate Lua | Candidate / Lua |
| --- | ---: | ---: | ---: | ---: | ---: |
| u32 four adds | 18.12 | 12.37 | 0.685 [0.676, 0.698] | 9.96 | 1.248 |
| u64 four adds | 16.36 | 12.06 | 0.737 [0.720, 0.743] | 10.32 | 1.171 |
| i32 mixed | 31.94 | 29.76 | 0.933 [0.923, 0.945] | 19.23 | 1.538 |
| u32 mixed | 46.37 | 43.60 | 0.940 [0.912, 0.945] | 19.32 | 2.255 |
| u64 mixed | 45.67 | 42.86 | 0.942 [0.923, 0.949] | 19.24 | 2.227 |

All five improved in 10/10 stock pairs. None beat Lua in this image.
The original seven setup total ratio was 0.9871. Source-to-artifact,
preparation and link paired ratios were 0.9839, 1.0132 and 0.9651.
Link totals were 56.6 vs 55.0 ms. These are process-level diagnostics.

**Retain the bounded model.** All 69 ordinary checksum comparisons and
median execution guards passed in seven process pairs. Numeric matrix
results below use µs per run with the suite's original loop shapes.

| Case | Stock | Candidate | Lua | Candidate / stock [range] | Candidate / Lua |
| --- | ---: | ---: | ---: | ---: | ---: |
| `numeric_i32` | 645.2 | 595.8 | 346.2 | 0.9273 [0.9176, 0.9510] | 1.721 |
| `numeric_u32` | 928.1 | 883.3 | 339.1 | 0.9508 [0.9258, 0.9786] | 2.595 |
| `numeric_u64` | 917.0 | 862.7 | 337.7 | 0.9403 [0.9118, 0.9697] | 2.543 |
| `float_f64_loop` | 571.8 | 572.4 | 433.4 | 0.9990 [0.9903, 1.0159] | 1.319 |
| `string_eq_equal_length` | 939.3 | 947.6 | 919.8 | 1.0052 [0.9811, 1.0197] | 1.031 |
| `struct_field_flat_rw` | 1858.2 | 1879.4 | 972.0 | 1.0145 [0.9937, 1.0274] | 1.919 |
| `array_i32_rw` | 1306.9 | 1351.4 | 624.0 | 1.0336 [1.0236, 1.0629] | 2.182 |

Keep the array case, enum construction/match (1.0222) and numeric casts
(1.0214) in future guards. All three slowed in seven of seven pairs.
The first two did not change their storage representation. These runs
cannot distinguish instruction layout changes from other effects.

**Verification.** Extend the existing decoded numeric fixture with a
u32 sum, a cast, signed shifts by a u32 count and xor. This exercises
direct and indexed selections in the same function. Check sign extension
after shifting through the sign bit, overflow before an invalid count,
the shift fault when addition succeeds, both origins and idle cleanup at
both optimization levels. The 377-call probe and subsequent valid call
passed. All 152 formatted faults and all 32 observer reports matched stock
byte for byte. Local tests passed (six default and two with cancellation).

```sh
cargo test --locked --no-fail-fast -p kagari-runtime -p kagari-exec -p kagari-types --lib -- \
  numeric_exec::payload::tests float_cast_boundaries_match_rust \
  compiled_numeric_escapes_preserve_exact_carriers_and_failure_origins \
  compact_debugger_steps_across_roots_and_observes_an_old_await_after_reload
cargo test --locked -p kagari-runtime --features cancellation --lib -- \
  finite_execution_observes_cancellation_only_at_enabled_boundaries \
  induction_overflow_keeps_the_index_and_taken_edge_polls_after_the_write
```

Fixture format and check, structure (1,638 Rust files), workspace format,
all-target workspace Clippy with warnings denied and diff checks passed.
Reviewed the link-local declaration macro, module paths and effective
size. No re-export, visibility expansion, unsafe access or exception added.
No change to compiled projection. Full workspace tests and exhaustive
feature, backend and platform coverage remain CI-only.

**Follow-up.** The [immediate operand study](#integer-immediate-operands)
checks how much of the mixed loop can be removed by accounting for
all uses of a shared literal before physical slot allocation. The
direct-key change itself does not group operations or look ahead.

#### Cost of successful overflow checks

**2026-12-13.** Use the exact bounded-model matched executable above
(SHA-256 prefix `9c3ce2199721e90d`) on the same i9-12900K, logical CPU 2,
Windows 11, Rust/Cargo 1.100.0 x86_64 MSVC, default jobs and features,
release, warm interpreter only. Run 12 paired rounds with the same 32
controls, three rotated blocks, 20,000 iterations per execution, three
warmups and eleven alternating samples per engine. Check every result.
The cases below never overflow. Include loop control in the timing.
Separate compilation and linking from execution. Take medians over
samples, blocks, then paired process differences. Percentages use paired
ratios. No measurement of fault construction, unwinding, JIT or AOT.

**Fixed layout.** Inspect the linked dispatcher with llvm-objdump. Compare
six copies of the fixed-input benchmark, balancing order with a six-row
Williams design and its reverse. Preserve instruction addresses, register
allocation and all bank bounds checks. Compare the original with five
independent contrasts.

* Remove only overflow branches for executed adds and multiplies, retaining
  the checked loop update. Use equal-size padding on fallthrough and an
  unconditional transfer on success when necessary.
* Also omit the signed minimum / negative-one checks for i32 division
  and remainder. Keep all zero-divisor and shift-count handling.
* Remove only the counter overflow branch in `ForLoopI32`.
* Combine expression and counter changes. This is the main contrast.
* Separately keep overflow checks and omit only canonical carrier tests
  on direct u32 addition and i32 division, xor and shifts. This does not
  remove validation on indexed operations.

The changes apply only to the measured hot instructions in disposable
benchmark copies. Padding consumes decode space. For u64 addition the
successful conditional transfer became a padded unconditional jump. For
u32 addition the result packing remained in place. This estimates the
marginal effect of those checks in this layout. It cannot give a universal
cycle count or predict what the optimizer would do with a different
arithmetic contract.

| Case | Checked ns | Combined ns | Paired ns saved [range] | Paired % saved | Faster pairs |
| --- | ---: | ---: | ---: | ---: | ---: |
| i32 four adds | 11.31 | 11.38 | -0.073 [-0.095, 0.085] | -0.64 | 3/12 |
| i64 four adds | 11.20 | 11.24 | -0.035 [-0.170, 0.120] | -0.31 | 1/12 |
| u32 four adds | 12.37 | 12.34 | 0.025 [-0.030, 0.450] | 0.20 | 9/12 |
| u64 four adds | 12.05 | 12.36 | -0.325 [-0.705, -0.170] | -2.70 | 0/12 |
| i32 arithmetic only | 20.14 | 19.85 | 0.153 [-0.155, 0.505] | 0.76 | 11/12 |
| i32 mixed | 29.77 | 29.81 | -0.068 [-0.340, 0.475] | -0.23 | 4/12 |
| u32 mixed | 43.71 | 43.65 | 0.085 [-0.690, 0.620] | 0.19 | 6/12 |
| u64 mixed | 42.91 | 42.84 | 0.000 [-0.350, 0.845] | 0.00 | 6/12 |

For four u32 adds, omitting only carrier checks saved 0.208 ns per
iteration (1.68%, 12/12 pairs). That tests the high halves of both
operands before a 32-bit operation. It is distinct from checking the carry
after addition. Even this clearer difference represents about 0.052 ns
per add in this recurrence. In contrast, the i32 mixed loop took 29.77 ns
against 19.41 ns for Lua in the checked image. Eliminating the overflow
branches did not recover the roughly 10 ns gap.

**Independent rebuild.** Build a disposable workspace copy with
`cargo build --release --locked --offline -p kagari-lua-benchmark --bin kagari-lua-benchmark`
(cold, 106 s). Only the interpreter's direct integer add/subtract/multiply,
counted increments and Exec integer binary add/subtract/multiply use Rust
wrapping arithmetic. Keep division/remainder, operand checks, shift counts
and all other behavior used by these inputs. Run the same matched harness
and an unchanged checked executable in 12 new alternating pairs. All 32
observer reports were byte-identical and every checksum matched. Times
below include the effects of recompilation.

| Case | Checked ns | Wrapping ns | Paired ns saved [range] | Paired % saved | Faster pairs |
| --- | ---: | ---: | ---: | ---: | ---: |
| i32 four adds | 11.30 | 11.24 | 0.063 [-0.095, 0.485] | 0.55 | 8/12 |
| i64 four adds | 11.21 | 11.27 | -0.050 [-0.175, 0.115] | -0.45 | 2/12 |
| u32 four adds | 12.45 | 11.79 | 0.610 [0.560, 0.890] | 4.90 | 12/12 |
| u64 four adds | 12.07 | 11.81 | 0.263 [0.200, 0.755] | 2.17 | 12/12 |
| i32 arithmetic only | 20.28 | 19.65 | 0.435 [0.160, 0.825] | 2.15 | 12/12 |
| i32 mixed | 29.83 | 29.28 | 0.530 [0.185, 0.790] | 1.78 | 12/12 |
| u32 mixed | 43.76 | 46.28 | -2.508 [-3.250, 23.735] | -5.75 | 1/12 |
| u64 mixed | 42.83 | 44.33 | -1.530 [-2.500, -0.675] | -3.57 | 0/12 |

The recompiled dispatcher shrank from 19,118 to 18,267 bytes. In the
checked u32 handler, assembly computes the sum with LEA, separately sets
carry with ADD, branches, then packs and extracts the result. The wrapping
handler retains high-half checks but uses one ADD and a move. Code layout
and register choices also changed. The u32 mixed outlier is retained.
The checked i32 mixed control in this comparison took 29.83 ns vs 19.27 ns
for its Lua control. The 0.53 ns saving is about 5% of that gap, including
code generation effects. Retain checked semantics. The evidence supports
work on instruction count and operand representation ahead of a change
to overflow policy. No production code or execution policy changed.

### Integer immediate operands

**2026-12-13.** P2/P3 follow the [bounded model](#bounded-numeric-operands).
Use the Lua 5.4.9 operand-selection precedent above. Kagari must prove the
constant's domain, retain each arithmetic origin and respect verified
slots, including source-free execution and compiled projection. Avoid
a per-operation opcode catalog. Release emission can remove a literal
or a copy only when all uses consume it as a right operand. Keep
distinct instructions for each operation. No new grouping in Runtime.
Preserve existing wire tags and version identifiers.

Freeze the preceding working images. Require fewer dispatches and at
least 5% lower paired execution time for mixed i32/u32/u64, all 69
ordinary guards at most 1.05, no larger prepared record and no more
than 5% growth of original suite setup totals. Keep the same host,
profiles, cache policy, procedure and code size checks as above.

**Ownership.** [SSA verification](../crates/kagari-mir/src/verify/ssa.rs)
already proves single definitions. The [release selector](../crates/kagari-compiler/src/bytecode/compact_emit/fusion.rs)
records exact integer literals with the existing typed constant checks.
Keep the original value live if a copy is replaced and another use
remains. The existing liveness iterator consumes the same selection
as emission. Remove only adjacent definitions with fully accounted
uses in the same scope. Exclude uses in tails, at edges or outside the
eligible run. Preserve source PCs at the consumers in the resulting
program. Keep direct register i64 add/subtract and short i32 forms.

[NumericBinaryImm](../crates/kagari-bytecode/src/word.rs) adds a single
binary form at 0x6a. It reuses the exact type descriptor, checked Exec
operation, prepared keys and compiled lowering. Bytecode owns signed
byte admission against the integer RHS type. Evidence includes the
signed value and descriptor. Runtime sign-extends C in the existing
12-byte record. JIT uses the projected integer carrier. The interpreter
and JIT preserve shift widths, overflow checks and separate origins.
No new operation combinations in the interpreter. See the
[execution contract](architecture/runtime/scalar-execution.md).

**First comparison.** The three-way choice of a register, signed byte
or zero reduced matched i32/u32/u64 mixed time by 23.2% / 15.3% / 15.4%
but failed one of the 69 ordinary guards. Flat field access rose from
1,885.0 to 1,988.5 µs with a paired ratio of 1.0539 [1.0238, 1.0785].
Both executions counted 500,046 instructions with the same opcode
histogram, including no numeric escapes. These operations still share
the dispatch function. In the matched executable that function changed
from 19,118 to 18,706 bytes, with a stack reservation of 0x248 instead
of 0x258 and different register assignments. Layout sensitivity is
plausible. The measurements do not isolate a particular machine cost.

The [lane contract](../crates/kagari-bytecode/src/word/form.rs) already
requires zero in C for unary operations and conversions. Only a register
binary needs a slot read. Use the signed low byte for every other
numeric escape. The matched machine code compares once against 0x5a,
then either reads a slot or sign-extends CL. The dispatcher is 18,674
bytes and the two candidates give identical matched observer reports.
Repeat the full comparison against the same frozen stock.

**Measurements.** Same warm release procedure as the bounded study on
Windows 11 build 26300, i9-12900K CPU 2, Rust/Cargo 1.100.0 x86_64
MSVC, default parallelism and features, locked offline builds, interpreter
only, cancellation disabled, mlua 0.12.2 and PUC Lua 5.4.9. With warm
dependencies the release rebuild took 34.19 s. Execution samples exclude
compilation. Rotate the 32 matched loops across three blocks with three warmups and eleven
alternating samples, 20,000 iterations each. Take medians per block
then per process and paired ratios over ten alternating process pairs.
Count observer events separately. Values below are ns per iteration.
Lua uses the candidate binary. Ratios use within-pair data.

| Mixed while | Dispatches | Stock | Candidate | Lua | Candidate / stock [range] | Candidate / Lua |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| i32 | 12 → 9 | 29.79 | 22.96 | 20.10 | 0.770 [0.760, 0.779] | 1.140 |
| u32 | 15 → 10 | 43.65 | 39.89 | 19.96 | 0.913 [0.907, 0.916] | 1.998 |
| u64 | 15 → 10 | 42.82 | 38.82 | 19.79 | 0.906 [0.897, 0.913] | 1.964 |

Each target improved in 10/10 pairs. In i32 the same 2 feeds multiply
and divide and the same 1 feeds both shifts. The new forms remove
three loads for i32, four loads and a copy for u32 and five loads for
u64. Each arithmetic operation still executes. The stock image's Lua
controls took 19.32 / 19.12 / 19.16 ns. The Lua timing changes across
linked images even with the same sources. Compare Kagari versions
directly for attribution. Register-only four-add controls changed by
less than 1% in each integer domain tested, with candidate times of
11.30 / 11.23 / 12.41 / 11.98 ns for i32 / i64 / u32 / u64.

**Ordinary matrix.** Seven alternating process pairs with three warmups
and eleven checked execution samples per engine. The Lua numeric for
loop here differs from the matched while above. Times in µs per workload.

| Case | Stock | Candidate | Lua | Candidate / stock [range] | Candidate / Lua |
| --- | ---: | ---: | ---: | ---: | ---: |
| numeric_i32 | 596.1 | 458.4 | 336.9 | 0.766 [0.757, 0.783] | 1.357 |
| numeric_u32 | 883.5 | 798.1 | 338.2 | 0.902 [0.898, 0.922] | 2.367 |
| numeric_u64 | 864.0 | 781.1 | 343.5 | 0.907 [0.898, 0.927] | 2.294 |

All eight integer cases improved by median. Each of the three targets
improved in all seven pairs. The ordinary image decreased from 26,225,664
to 26,217,472 bytes. The median paired original-suite setup ratio was
1.0307. Source-to-artifact, preparation and linking medians in ms were
1773.0 / 353.2 / 57.7 and 1798.6 / 352.6 / 55.7.

All 69 paired execution medians met the 1.05 guard. Flat field access
was 0.9917 [0.9741, 1.0590], with four faster pairs. This clears the
guard without establishing a field improvement. The largest regression
was array read at 1.0265 [1.0195, 1.0366]. Keep the two-way operand
choice even though its unsigned gains were smaller than in the first
candidate. No change to field access or the array implementation.

**Remaining cost.** Lua executes 11 instructions per matched mixed
iteration. The i32 loop needs nine. Its immediate operations use
direct i32 forms or direct keys. The unsigned loops need ten, including
conversion for accumulation. Of their seven immediate operations, only
addition has a direct key. Multiply, divide, remainder, xor and both
shifts still index the body's operation table, as does conversion.
For u32 the base loop costs 23.68 ns vs 12.72 for Lua. Adding the shift
pair to the base gives 35.38 vs 17.68 ns. These are separate loops with
different dispatch sequences. Their difference does not isolate the
cost of any single lookup. Measure the indexed evaluator and integer
conversion before considering wider specialization or grouping.

**Validation.** Fourteen focused tests passed. The bytecode cases
check a widened destination and source with a signed byte, reject
invalid immediate domains, and preserve shift faults for execution.
Compiler cases check signed update evidence, short operands, origins
and live-through slots. Runtime and backend tests cover checked
numeric execution, narrow induction overflow, debugger stepping,
cancellation, compiled projection, object generation and JIT entry.
For `((value * 2u64) / 2u64) >> 1u32` both interpreter and actual JIT
return the expected value below the boundary and trap at the first
of three immediate PCs on overflow. The matched harness also round-trips
serialized artifacts without source inputs to the loader. Fixture format,
structure, workspace formatting, workspace Clippy with warnings denied
and diff checks passed. Full workspace tests and platform matrices remain
CI scope.

### Interpreter parity review after integer immediates (2026-12-13)

**Exploration at `5c0a775a8`.** Arithmetic starts the authorized P0–P5 work below.
Preserve the original Err stack.
Defer Native adapters and collection changes, including any Map intrinsic.

**Comparison set.** From the 47 original, forms and micro workloads set
aside `entry` (embedding) and seven with Native work: `arrays` (Vec),
`maps`, `forms_native`, `forms_host_callback`, `forms_string_constants`,
`forms_string_calls` and `string_concat`. The last three use
[String.len](../library/core/alloc/string.kgr). Keep builtin arrays,
`forms_byte_state` (no CallNative in 115,011 events), string equality
and `array_ref_rw_host` (unused Host schema). Keep all workloads as
regression controls. Of these 39 interpreter comparisons, 25 exceeded
twice Lua time and 15 exceeded three times. Median ratio 2.43. Only
short-lived struct and enum construction (0.76 and 0.82) and enum
construct-and-match (0.986 [0.960, 0.998]) were faster by median.
This gives no general GC or language-wide speed estimate.

Apple M1 Max, macOS 26.6.2 arm64, Rust/Cargo 1.100.0, workspace Release,
default Cargo parallelism, source/jit/stdlib, default cancellation off,
mlua 0.12.2 with vendored PUC Lua 5.4.9. Run
`uv run python scripts/benchmark_lua.py --runs 7` separately with no selector,
`--source-forms`, `--micro-ops`, `--cost-breakdown` and `--numeric-matrix`.
First build cold (61.0 s), later cached builds (17.7–18.7 s), same binary.
Exclude builds and setup. Seven fresh single-thread processes per suite
ran sequentially with three warmups and eleven checked samples per route.
Take medians of within-process interpreter/Lua ratios. JIT rotated separately
in the first three suites. Cost and numeric rows are diagnostics outside
the 39. Freeze interpreter-only pairs for future changes as specified below.

Count separately with the release runner using `--interpreter-only` and
`--micro-ops --micro-counts=<existing-directory>`, or `--profile=<name>`
with the applicable suite. For sampling use `--micro-ops --profile=<name>`
and `sample PID 5 1` after PROFILE_READY in the ten-second window.
Fractions are inclusive main-thread stack samples. Nested fractions overlap.
Inlining obscures attribution. Samples do not measure removable time.
Compact events and Lua hooks are different logical units.

**Arithmetic.** Two [cost cases](../benchmarks/suites/matched/cost_breakdown.kgr)
run the same recurrence with different loop predicates.

| Loop | Compact events | Lua hooks | VM µs | Lua µs | VM/Lua |
| --- | ---: | ---: | ---: | ---: | ---: |
| `call_inline`, i < 5000 | 25,010 | 40,006 | 84.1 | 77.4 | 1.087 |
| `numeric_control`, i != 5000 | 55,011 | 35,005 | 186.0 | 77.1 | 2.410 |
| Original `arithmetic`, 50,000 iterations | 150,009 | 250,007 | 496.2 | 379.3 | 1.309 |

Both cost loops have the same multiply, add and remainder immediates.
The first uses ForLoopI32. The second executes EqI32, NumericUnary,
JumpIfFalse, explicit increment, moves and a back edge. The
[selector](../crates/kagari-compiler/src/bytecode/compact_emit/fusion/loops.rs)
recognizes a specific less-than tail. Investigate branch polarity, induction
and value placement in checked MIR and Compact. [Rust 1.100.0](https://github.com/rust-lang/rust/blob/1.100.0/compiler/rustc_mir_transform/src/simplify.rs)
separates CFG simplification from instruction selection.
[Lua 5.4.9](https://www.lua.org/source/5.4/lcode.c.html#negatecondition)
can invert a conditional jump without computing a boolean. Preserve actual
predicates, effects, checked updates, fault PCs, watch scopes and cancellation.
Starting above the bound distinguishes != from <. Keep both fixtures
unchanged. The contrast alone establishes no causal speedup.

The original arithmetic loop already dispatches only three operations per
iteration. Measure common dispatch separately from indexed arithmetic and
conversions. The [linker](../crates/kagari-runtime/src/code.rs) repeats each
prepared record over its wire words. ARM64 disassembly of `drive_until_boundary`
shows a length load and add for fallthrough, indexed record access and a
jump table. [Lua's fetch](https://www.lua.org/source/5.4/lvm.c.html#luaV_execute)
advances one word and handlers skip auxiliary words. Test the cursor dependency
before changing representation. Account for memory and translation to
authoritative word PCs for observation, calls, parking and faults. The
[grouped prototype](#numeric-dispatch-experiments) regressed unrelated field
and string paths. Avoid repeating that catalog. Use `byte_state` (4.715×,
eight conversions and three array accesses per iteration) to test transfer.

**Calls and access.** One vs five scalar arguments took 2.07× vs 3.07×
Lua time. Compact executed 6 vs 14 events per iteration including one
load and outgoing move per argument. Fibonacci executed 32,837 scalar
moves and 21,891 outgoing moves in 186,075 events. Investigate whether
the [emitter](../crates/kagari-compiler/src/bytecode/compact_emit/function.rs)
can place final values directly into a verified argument window. Respect
once-only evaluation, nested calls, alias mutation and failed admission.

[Lua 5.4.9 calls](https://www.lua.org/source/5.4/ldo.c.html#luaD_precall)
use the existing argument window and [closures](https://www.lua.org/source/5.4/lobject.h.html#LClosure)
hold a prototype and upvalues. Kagari already overlaps argument windows.
[Generated closures](../crates/kagari-runtime/src/heap/callables.rs)
retain exact code through a weak-key table. [Invocation](../crates/kagari-runtime/src/vm/closures.rs)
checks lineage, signature and capture layout. Stateless closure admission
covered 2,662/4,006 samples (4.93× Lua overall), including 1,036 in
planning and 445 in callable lookup. Polymorphic interface script
admission covered 981/4,023 samples (3.32× overall). Compare the same
callee body across routes. Separate selection from common frame placement
and commit. Determine which facts creation and checked ingress can certify
for the retained body. Named and interface calls still select current code.
Preserve limits, roots, rollback and leases. Avoid repeating G11 in-loop
interface admission or assuming a cheaper lookup suffices.

Flat fields took 3.08× with 1,795/4,052 samples under try_struct_field.
Scalar arrays took 3.09× with 950/4,034 under try_array_access.
Separate loop work from verified bank/offset handling and dynamic bounds,
generation and storage checks. Keep dynamic protections intact.

**Propagation and diagnostics.** Option (6.60×) and Result (18.74×) both
constructed 175,010 enums and made 175,011 direct calls. Option construction
via construct_tail covered 788/4,004 samples. Measure temporary control
flow values and calls separately from diagnostic work. [General value layout](value-layout-design.md#result-propagation-and-adapters)
owns any representation migration.

In 50,003 iterations, 25,001 failures produced 75,003 MakeResultErr,
25,001 MakeErrResidual and 25,001 ForwardErrOrigin.
At this baseline Core constructed two replacements whose fresh traces were
overwritten. Capture in the former `vm/result.rs` covered 1,186/3,998 samples,
transfer 613 and pruning 252. The subsequent forwarding trial preserved
From conversion, independent traps and fresh capture on explicit reconstruction.

[HotSpot 21 GA](https://github.com/openjdk/jdk/blob/jdk-21-ga/src/hotspot/share/classfile/javaClasses.cpp#L1956-L2086)
stores method, version and bytecode positions with class and name references.
[Throwable](https://github.com/openjdk/jdk/blob/jdk-21-ga/src/java.base/share/classes/java/lang/Throwable.java#L814-L826)
materializes stack elements on demand. For Kagari, keep the [bounded
original stack](spec/error-reporting.md) with immutable version-specific
diagnostic metadata independent of executable leases and script roots.
Resolve presentation on inspection, even after reload. Measure capture,
forwarding, inspection and reclamation separately. Compare handled and
stored errors, same-type and converting propagation, and the Option control.

### P0–P5 interpreter investigation (2026-12-13)

The user authorized sequential experiments and commits for the measured
designs. Work through P0 arithmetic and control flow, P1 execution records,
P2 calls and frames, P3 builtin object and array access, then P4 enum
transport and P5 full original-stack diagnostics together. Keep changes
with their existing owners. Remove rejected candidates before the next
experiment. Record measured limits even when a candidate is withdrawn.
Exclude Native, Vec/Map, JIT and AOT optimization. Keep all affected
backend, source-free, GC, reload and debug contracts.

Aim for parity or better on comparable loops. Where semantics differ
(e.g. checked numeric domains or original error stacks), require efficient
execution against a predeclared same-semantics baseline, with Lua as
context. Use the paired gates below. Retain a design only with a concrete
mechanism and a measured gain. Recheck the integrated image against the
starting point before reporting the campaign.

#### P0 — Scalar loop conditions

First isolate the control-flow difference in the cost rows above. Target
at least 10% lower paired interpreter time on numeric_control, casts and
bits with fewer dispatches, at least five faster pairs per target and
the usual 1.05 guards across original, forms, cost and micro. Check a
matched positive loop and unsafe counterexamples. Keep setup totals for
the original suite within 1.05 and avoid increasing runtime record size.
Inspect the checked MIR before selecting a transformation. Keep the
ordinal, cancellation and evaluation obligations above.

The Release MIR contains builtin equality followed by boolean negation.
The selector can consume a private negation and use the original branch
polarity. The bytecode owns the signed width and exact predicate, including
the JIT projection. A checked step from `MAX-2` by two skips `MAX-1` and
must attempt the next step, which traps at the update. Both engines now
exercise that witness, a zero-trip guard and a reachable sentinel. Back
edges still poll only after committing a successful step.

Selecting only this induction tail changed dispatch counts from
55,011/65,011/65,011 to 25,012/65,011/35,012 (control/casts/bits).
The casts body binds `byte`. Inspection of the sealed Release MIR showed
the increment in lexical scope 4 and the copied guard in scope 3.
Preserve this boundary as in the G8 audit. A forward i32 comparison
can consume its own single-use negation and adjacent private operand
copy within scope 3. The increment and polling jump remain separate.
The final counts were 25,010/50,009/35,010. No record layout, ABI
identifier, benchmark fixture, numeric check or cancellation policy changed.
The cost suite's source comment predates this selection. Its casts delta
now includes different control flow and cannot isolate conversion cost.

| Workload | Baseline → candidate µs | Paired ratio [min, max] | Candidate / Lua |
| --- | ---: | ---: | ---: |
| cost_numeric_control | 184.21 → 84.12 | 0.457 [0.454, 0.462] | 1.103 |
| cost_numeric_casts | 232.42 → 179.71 | 0.773 [0.770, 0.784] | 2.342 |
| cost_numeric_bits | 220.29 → 120.42 | 0.547 [0.546, 0.548] | 1.550 |
| cost_call_inline | 83.17 → 83.88 | 1.009 [0.967, 1.013] | 1.096 |
| branches | 1,211.21 → 1,043.04 | 0.861 [0.851, 0.881] | 1.284 |
| arithmetic | 504.62 → 497.71 | 0.987 [0.967, 0.996] | 1.291 |

All three targets improved in seven of seven pairs. The two matched
recurrences now have similar execution time. The original arithmetic
body already had a fused tail. Its small change does not establish
an arithmetic speedup from the new predicates. Original setup was
1.004 [0.999, 1.008]. The interpreter still trails Lua on both original
arithmetic and branches. Investigate the dispatch dependency in P1.

**Accepted.** All 59 execution medians (7 original, 11 forms, 12 cost,
29 micro) met their gates. This includes Native regression controls.
The small entry route ranged from 0.797 to 1.245 despite a 0.913 median,
so it supplies no reliable speedup claim. The micro `option_chain` and
`result_chain` ratios to Lua remain 6.12 and 17.95 respectively. No
diagnostic work was removed.

Reproduce using the environment above, `--interpreter-only` and the
benchmark procedure, once per original, forms, cost and micro selector.
Freeze the clean docs-only revision `01dd4f697` (18.2 s cached build,
same code as `5c0a775a8`). The candidate used the same workspace Release
profile and a cached 17.3 s build after a separate count build. Reuse
the SHA-checked executable across selectors. Use
`scripts/check_benchmark.py` with `--target cost_numeric_control=0.90`,
`--target cost_numeric_casts=0.90` and `--target cost_numeric_bits=0.90`
for cost. Sum all original Kagari non-execution phases per process
before dividing matched setup totals. Separately use
`--cost-breakdown --profile=cost_numeric_casts` and the other two names
on each executable for counts.

Focused local validation exercised wire framing, admission, liveness,
watch boundaries, update and poll origins, checked overflow and both
execution backends. The following checks passed (18 library tests plus
one dual-backend integration, 1,638 Rust files, zero structural violations).
No visibility expansion outside the owning contracts, new re-exports,
source imports in executable code or new size exceptions. Workspace tests
and platform, feature and backend matrices remain CI-only.

```text
cargo test --no-fail-fast -p kagari-bytecode -p kagari-runtime -p kagari-compiler --features kagari-runtime/cancellation --lib -- switch_compare_and_induction source_free_product_preserves pending_fusion_formats loop fused_branches_require induction_overflow bytecode::compact_emit::tests::branches
cargo test -p kagari --features jit --test compact_jit scalar_cfg_reaches_switch_arms_returns_and_loop_exits
target/debug/kg fmt --check crates/kagari/tests/fixtures/embedding/jit/scalar-cfg.kgr
uv run --locked scripts/check_structure.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
git diff --check
```

#### P1 — Execution cursor

[Ertl and Paysan, EuroForth 2024](https://www.complang.tuwien.ac.at/anton/euroforth/ef24/papers/ertl-ip-updates.pdf)
show that the instruction-pointer dependency can be critical on some
Gforth programs. Their code-copying implementation differs from Kagari's
safe indexed dispatch. Lua's signed offsets and extra words likewise do
not justify dropping our original word PCs.

First isolate the loaded length on the fallthrough path. Compare one
record per instruction with the word-indexed baseline. Let the linked
body own conversion to and from the execution index. Only the dispatch
loop may hold that index. Frames, effect handlers, observation, faults,
parking and published origins keep verified word PCs. Include wide
branches, mixed scalar and effect instructions, and call re-entry. A
probe must preserve checked indexing and all observation boundaries.
Keep the probe out of production if its maps exceed the memory gate.

Use the accepted P0 code as control. Require median paired ratios at
most 0.95 on both original arithmetic and cost_numeric_control, each
faster in five or more pairs. Inspect branches, calls and forms_byte_state
for transfer. Stop a losing probe at its first failed suite. Keep the
usual 1.05 guard on execution and original total setup, unchanged frame
size, and no more than 5% growth in retained instruction records and PC
maps across original bodies. Measure retained bytes separately if timing
qualifies. Do not change call ownership or relax cancellation, debug,
wire or safety contracts.

**Withheld.** All three trials used the above environment and paired
procedure against the clean P0 image `f0a03b838` (SHA-256 prefix
`8965cb4165`, identical to the measured P0 candidate). Use
`--interpreter-only`, seven pairs, `--cost-breakdown` or the original
suite and the two 0.95 targets above. Cached candidate builds took
19.4, 19.2 and 19.5 seconds respectively. Checksums passed on measured
suites. The following ratios are candidate / P0.

1. A dense cursor alongside the published word PC decoupled fetch from
   the instruction length. Mapping each word to a u32 ordinal improved
   numeric_control to 0.790 [0.788, 0.791] and call_inline to 0.774
   [0.764, 0.777], both faster than Lua. Script calls regressed to
   1.052 [1.037, 1.075]. Entry and return translated word PCs, including
   two dependent translations on return. A separate original `--check`
   build counted 688 linked bodies, 8,808 decoded instructions and
   11,567 words. Even excluding headers, 12 bytes per instruction plus
   four per word exceeded the old 12 bytes per word by 9.5%.
2. Making executable ordinal zero the entry, advancing the caller's
   ordinal on return and sizing the map to each body (u16 or u32)
   brought script calls to 0.988 [0.982, 1.003], numeric_control to
   0.809 [0.808, 0.811] and arithmetic to 0.857 [0.825, 0.873].
   All cost gates passed. Original setup was 1.001 [0.994, 1.007].
   The original entry gate failed at 1.220 [0.719, 1.240].
3. Centralizing cursor construction, using known entry positions on
   outer admission and handing the fetched record to effects removed
   redundant translations. Original arithmetic was 0.858 [0.848, 0.866],
   branches 0.875 [0.872, 0.926], calls 0.948 [0.944, 0.961] and setup
   1.005 [0.992, 1.015]. Entry failed at 1.175 [0.677, 1.210].

Entry is a 1,000-invocation batch. In both latter trials P0 took 75–79 ns
in forward processes and 103–107 ns in reversed processes. The candidates
lost all four forward and won all three reverse pairs. Order correlates
with the split but does not prove its cause. Retain the gate and the
word-indexed production model. No favorable reruns, forms/micro claims,
retained-memory acceptance or correctness signoff for these discarded
probes. Consider the dense approach again only with an independently
justified change in frame admission or transfer ownership.

#### P2 — Arguments and frame admission

First target the five-scalar direct call. Inspect the stripped micro
artifact with the matching Release `kg inspect`. Five LoadImmI followed
by five MoveToOutScalar execute 250,015 moves over 50,003 iterations,
700,050 events in total. These values have one use, no intervening call
and no lexical transition. Use the existing typed constant pool as
the source of exact type evidence for an outgoing write. An integer
immediate alone gets its type from a local and cannot provide this
evidence. Follow the Lua window comparison above while preserving the
independent Kagari window proof. Limit placement to a contiguous suffix
of private scalar literals in direct-call order. Keep the original
literal positions, earlier argument snapshots and all call boundaries.
No changes to Native calls, reference staging or the frame layout.

Compare against the unchanged P0 image. Require at least 10% lower paired
median on call_multi_arg_scalar, five faster pairs, fewer dispatches,
no extra frame slots or new retained tables. Allow up to 5% growth in
the stripped target artifact for pool entries. Require the 1.05 guards
on all four suites and original aggregate setup. Stop after a failing
suite. Validate outgoing type and slot rejection, actual scalar and
managed compiled staging, and the interpreter. Separately evaluate
entry and frame admission after this trial.

#### Entry timing control for P1 and later comparisons

The first P2 argument trial also failed only entry in the original suite,
1.214 [0.735, 1.240]. The entry body returns `40 + 2` and has no call
arguments. Repeating the original seven-pair protocol with the identical
P0 executable at both paths reproduced the failure. A short baseline
path (`target/parity/p0`) and a copy with the Release runner's absolute
path length gave 1.222 [0.736, 1.265]. All four forward pairs lost and
all three reversed pairs won. P0 against itself cannot demonstrate an
implementation regression. The mechanism below the launch path (e.g.
alignment) remains unproven.

Use a second A/A control with byte-identical copies in the same directory,
two-byte names for both, and require every original guard including entry
and setup to pass before any corrected comparison. If it passes, use
that convention for every subsequent comparison, including the final
integrated run. Re-evaluate the final cursor model after argument placement.
Record all failures above. Keep the exact same workload, route ordering,
three warmups, eleven samples, seven alternating pairs and 1.05 limits.
Do not pool the confounded pairs into the matched series or select the
better timing. A failed matched comparison remains a failure.

Matched A/A passed. Entry was 1.000 [0.973, 1.037], all seven original
ratios were between 0.998 and 1.003 and setup was 0.996 [0.989, 1.005].
For reproduction, freeze the baseline at a two-byte name next to the
copied candidate, verify each SHA-256 and supply the latter as the driver
build result. Use the unmodified repository run_suite, report validation
and benchmark_results.compare. Release builds remain separate from timing.

**Argument placement withheld on P0.** The matched-path trial used the
same candidate SHA-256 prefix `26e923dfe5` as the initial trial, a
cached 21.6 s Release build. Entry passed at 1.001 [0.994, 1.041] and
original setup at 1.002 [0.994, 1.009]. All original and forms gates
passed. Stop at cost_array_write_read 1.057 [1.038, 1.065], slower
in every pair. Its identical 60,011 events by opcode include no
outgoing scalar writes. No causal attribution to the new window
selection is possible from those counts. Dispatch layout and data
access remain possible contributors.

On the exact same images, outside acceptance timing, the five-scalar
case dropped from 700,050 events to 450,035 with 5 instead of 10 scalar
locals and the same five outgoing slots. The stripped artifact decreased
from 862,741 to 862,065 bytes. A single 10 s
`--interpreter-only --micro-ops --profile=call_multi_arg_scalar` window
per image saw 3,845 then 5,269 completed runs. This motivates revisiting
placement after a change to the execution model. It supplies no paired
micro acceptance or release speed claim.

The discarded trial used LoadConst for scalar window destinations,
requiring canonical scalar type, bounds and the same path-sensitive proof
as MoveToOutScalar. It retained literal origins and handled both compiled
staging modes. Focused bytecode and compiler tests (7), compact JIT (3),
structure, fmt, workspace Clippy and diff checks passed. No code or wire
contract change retained. CI was not run.

**Final matched cursor review.** Rebuilt the third P1 candidate with
identical SHA-256 prefix `9a624a5955` on unchanged P0 code. Equal-length
paths resolved the entry discrepancy (0.957 [0.949, 1.001]). Setup was
0.999 [0.993, 1.015]. Arithmetic reached 0.858 [0.838, 0.868] and
1.101 times Lua. Branches reached 0.891 [0.870, 0.906], calls 0.946
[0.930, 0.960]. Stop at forms_byte_state, 1.075 [1.056, 1.083] in
contrast to forms_direct at 0.812 [0.810, 0.828]. The split cursor
removes a fetch dependency but keeps a second live position and maps
every explicit back edge. The checked conversion/array body did not
benefit. Relative contributions remain unmeasured. Withdraw the model,
including the map, and keep the word-indexed P0 control for frames.

#### P2 — Closure call admission

Repeated calls through the same immutable receiver currently hash the
weak key, check lineage and compare the same signature on every admission.
[OpenJDK 21 GA compiled inline caches](https://github.com/openjdk/jdk/blob/jdk-21-ga/src/hotspot/share/code/compiledIC.hpp#L30-L56)
associate a receiver class with a target. Different closures of a single
Kagari function type can select different bodies and epochs. Experiment
with a single actor-local weak resolution for a verified receiver slot,
exact caller body, exact receiver object and non-recycled active image ID.
Only the call with this complete identity can reuse the proof. Invalidate
before any sweep can recycle an address. No captured data or executable
lease may be retained by the proof. Reacquire both capture slices, enforce
shape, stack and cancellation checks on use. Retained, observed and
reentrant calls keep their existing resolution and handoff.

Target at least 10% lower paired median on each of stateless, captured
read and captured cell, with five faster pairs each, at most 48 bytes of
fixed actor storage, no per-site allocations and unchanged object and
frame sizes. Require 1.05 on all four suites and aggregate original setup
with the matched-path procedure. Inspect GC invalidation, receiver changes,
reload, captured mutation, faults and reservation failure.

**Single weak key withdrawn.** The cached 19.14 s build `47937aec3e`
failed matched entry at 1.267 [0.823, 1.334], with opposite directions
by --reverse (forward 76–79 to 99–102 ns, reversed 103–107 to 87–89 ns).
All other original rows passed, aggregate setup 1.010. Adding inline
state changed the heap footprint even on actors with no closures.
It is unclear whether that explains the split. Stop paired timing.
One separate ten-second profile per image and case saw 2,537 → 5,278,
2,456 → 4,670 and 1,934 → 3,029 runs respectively. These diagnostics
support further work on resolution. No accepted speedup.

**Generated receiver ownership trial.** Put the last successful signature
proof on the existing weak generated-callable record instead. This gives
alternating closures independent proofs. Retain the hash lookup. The
immutable lease itself must match the active image and supplies the
exact target. Compare caller body and verified source slot in that image.
Named calls still resolve fully. Sweeping a dead key drops the proof
with its lease. No additional per-actor state or allocations. Limit
additional storage to eight bytes per generated map entry on arm64,
unchanged GC object, frame and prepared code. Keep every timing and
correctness gate above. Investigate entry admission independently.

The first implementation (`4e6173c290`, cached 19.34 s build) achieved
0.897/0.890/0.897 respectively, seven wins each. Setup 1.007, entry
1.008. Reject on struct_field_rw, just over 1.05 before rounding
[1.028, 1.075], all seven slower. This case does not execute closure
admission. No field implementation change or causal explanation for
the timing shift has been established.

The prototype routed named values to general frame admission on a map
miss and repeated the generated lookup when installing a proof. Both
are avoidable. Evaluate the actual single-lookup design separately,
under the same time and space gates. Decode the named tag first and
keep its existing active frame route. Check a borrowed generated entry
in place. Only a successful canonical signature and lineage check on
that exact lease can authorize subsequent reuse. Keep capture checks,
ordinary reservations and retained calls independent of this proof.

**Retain the per-generated receiver proof.** The single lookup image
`76dcbbc4a2` (cached 19.67 s build) passed all 59 execution gates,
entry 1.011 and original setup 1.012. Stateless 0.873 [0.843, 0.904],
captured read 0.866 [0.844, 0.880], cell 0.879 [0.849, 0.908], each
seven of seven faster. Still 4.08, 3.70 and 4.14 times Lua. The cost
suite closure call took 0.869. The generated entry value grew from
16 to 24 bytes (temporary arm64 size assertions). Hashing, capture
binding, GC root retirement, stack capacity and checked script dispatch
remain per-call costs. No claim about creation-heavy workloads or many
distinct invoking slots.

The validated lease pins an immutable body. For example, a call from
slot 2 in body 3 can reuse that receiver's signature proof on the next
iteration while seeing the new cell contents. A different image, receiver
or source requires independent validation. Keep frame placement and
clearing with CallHandoff and ReservedCall. Active placement uses the
outgoing base for an empty bank, and committed references must clear
both the prefix gap and stale locals. A retained lease or growth still
uses full reservation. Synchronous embedding repeats entry resolution
for type, scratch and admission. That is a once-per-invocation cost,
outside the repeated script call target. Defer embedding changes.

Six focused runtime tests with cancellation passed including the expanded
weak-key lifecycle, alternating named and generated values, reload,
reentry, quota, reservation and mutation cases. Structure, formatting,
workspace Clippy and diff checks passed. Full matrices remain for CI.

#### P3 — Checked builtin fields and indexed tails

[Lua 5.4.9 fastgeti](https://www.lua.org/source/5.4/lvm.h.html#luaV_fastgeti)
checks the table and array part and returns the slot to the [GETI handler](https://www.lua.org/source/5.4/lvm.c.html#luaV_execute).
Kagari has neither a hash fallback nor a nil sentinel for an absent index.
Its verifier fixes the operation and physical bank. The site supplies the
field offset, while an array has a runtime index. Both transfer one element
between a rooted tail and a frame bank. Keep dynamic layout, bounds and
ownership checks. A failure must leave both operands intact and report the
same word PC. Host validation on edge writes stays with the general effect.

Try one non-allocating transfer shared by struct fields and indexed arrays.
Specialize before constructing the reflection-level Returned value and
before expanding a failure into a Fault. Retain a single checked tail
access per bank through heap primitives, including for general reads.
A scalar assignment from a previously computed RHS must use the current
receiver even when another alias changed it. Do not cache addresses.
Maintain the ordinary diagnostic retry on failure.

Target at least 5% lower paired median on both struct_field_flat_rw and
array_i32_rw, at least five faster pairs each, unchanged prepared records
and allocations, no regressions above 1.05 on any of the 59 execution rows
or original setup. Use matched paths against the latest retained image.
Check mutation order, negative and excessive indices, reference liveness,
wrong tags, Host storage refusal and reflection.

**Retain the shared checked transfer.** Against the frozen P2 image,
`fe1ef8818f` (cached 19.50 s build) passed all 59 rows. Original setup
0.997 [0.993, 1.001]. No extension to the site, frame or GC object.
The existing verified opcode supplies the physical bank. Keep typed
reads shared with general and reflective operations and call the same
checked scalar heap setter. No new raw pointer arithmetic. Only the
already admitted, nonallocating operations use this route.

| Execution | Paired time [min, max] | Faster pairs | VM/Lua |
| --- | --- | ---: | ---: |
| Flat field read/write | 0.744 [0.731, 0.762] | 7 | 2.00 |
| Nested field read/write | 0.729 [0.699, 0.741] | 7 | 2.33 |
| Source field | 0.761 [0.750, 0.766] | 7 | 1.66 |
| i32 array | 0.910 [0.909, 0.933] | 7 | 2.62 |
| Reference array | 0.919 [0.902, 0.946] | 7 | 2.73 |
| Reference array, Host registered | 0.937 [0.909, 0.947] | 7 | 3.07 |
| Byte state | 0.948 [0.925, 0.967] | 7 | 4.35 |

The read-only cost row at 1.007 [0.978, 1.009] is essentially flat
while the mixed row is 0.929 [0.906, 0.959]. General loop work, signed
index admission, layout checks and edge-write policy remain. The
measurements do not isolate individual check costs.

Eight focused runtime tests passed covering array aliases and failed
stores, both tail banks, tag faults, reference liveness through calls,
Host rejection, compound assignment order and reflected access.
Structure, formatting, workspace Clippy and diff checks passed.
Full feature and platform matrices remain for CI.

#### P4 — Enum match and propagation control flow

The P0 instrumented Option chain has 225,012 TestEnumVariant operations,
275,015 conditional false jumps and 100,007 payload loads in 2,125,135
events. The corresponding construction and call counts are 175,010 and
175,011. [Lua 5.4.9 conditional jumps](https://www.lua.org/source/5.4/lvm.c.html#donextjump)
consume the following jump with the test. Here both Compact operations
remain valid independent entry points. Try resolving the two verified
successor word PCs on the test site when the immediately following
branch uses its exact destination. Still write the bool and check the
ordinal. An alternate edge entering the branch observes its actual input.
Keep standalone steps under observation, all back-edge polls and all
JIT and artifact PCs. This does not change enum representation, carrier
identity or the script implementation of Try.

Require at least 3% lower median time on enum_match and option_chain,
five wins each and the 1.05 execution and original setup guards. No
increase in site size, prepared instruction size or retained table count.
Verify both ordinals, bad payload access, tracing and actual propagation.

**Withdraw the paired jump.** Cached 19.53 s build `72d2efb5df`.
All other guards passed, setup 1.007. Both targets lost every pair:
enum_match 1.030 [1.018, 1.058], option_chain 1.026 [1.014, 1.041].
Result 1.003 [0.991, 1.014]. The site still writes the boolean and
loads an optional successor pair before advancing the cursor. A compiler
transformation would need to prove exclusive use and eliminate the
intermediate itself. The measured interpreter shortcut offers no gain.
No runtime change retained from this trial.

**Checked enum payloads.** Separate the control decision from value
transport. P3 now has one checked nonallocating transfer. A linked enum
payload has the same bank and offset proof and a dynamic expected tag.
Keep checking this tag on every read, including when control flow happened
to test it earlier. Extend the same transfer to these reads with no new
mechanism or representation. Wrong variants must take the ordinary effect
path without touching the destination. Retain the same 0.97 targets on
enum_match and option_chain and the same five-pair, 1.05 and size gates.

**Withdraw the dynamic tag model.** Cached 19.41 s build `99b48ec170`
passed original, setup 1.002, but forms_field took 1.187 [1.164, 1.188],
all seven slower. Stop there. Outside acceptance, ten-second windows
for P3 and this trial produced 2,294 → 2,379 enum matches and 767 → 791
Option chains. The shared check lost the statically known struct tag.
This is a real change on the regressed path. Isolate that cost by
specializing only the verified field kind at dispatch. The reference
and scalar transfers, layout check and diagnostic retry stay shared.
Keep the same two 0.97 targets and guards. Stop this line after the
static trial, including if just one locality regression remains.

**Static field kind withheld.** The cached 19.70 s build `7d458d616b`
restored forms_field to 1.001 [1.000, 1.013]. Setup 1.001. The enum
match reached 0.945 [0.929, 0.949]. All guards passed, including
result_chain 0.974 [0.951, 0.986]. Option improved in every pair but
only reached 0.975 [0.958, 0.993], missing the 0.97 target. Withdraw
the code. Even the checked payload path affects only 100,007 of
2,125,135 events in the Option chain. It leaves all allocation, carrier
transport and Try call obligations. The representation problem belongs
to the existing enum layout design. None of these probes grants
permission to erase heap identity, observation or call boundaries.
The rejected P4 builds ran ordinary checked workloads, with no claim
of test or CI acceptance. P3 stays the baseline for propagation.

#### P5 — Direct construction of a propagated failure

The checked Core branch and from_residual bodies create replacement
Errs and transfer immediately. Their payloads and already-materialized
traces are never observed before overwrite in the authored program.
[Rust 1.100.0 Result](https://github.com/rust-lang/rust/blob/1.100.0/library/core/src/result.rs)
does the conversion in FromResidual and returns a new error. Kagari
also carries the original diagnostic. Keep conversion and control flow
in Core. Give each of its two private constructors the exact original
Result and the already-evaluated error payload, with a verified local
bank and exact native application. The destination type is fixed by the
reserved signature. Build one reporting object with the original optional
trace from the start. Only the original needs a dynamic ordinal check.
User-authored Err and independent conversion traps keep their own PCs.
Drop the now-unnecessary ability to mutate published origins. Keep weak
keys, GC polling, quota failures, Host rejection and rooted operands through
publication. Compiled effects must marshal scalar payloads as well.

For example, an i32 error crossing one converting question mark should
capture at its constructor once, allocate the residual and converted
objects with that same trace, and still run From exactly once. Do not
special-case function names or look ahead through debug steps. Invalidate
old products with the affected private Core signature. No published ABI
change. Target 25,001 fresh captures instead of 75,003 in result_chain
with both 25,001 propagation steps retained, at least 20% lower paired
median, five wins and all 1.05 guards as above. Verify wrong original,
payload bank/type, reserved import, source-free execution, managed and
scalar payloads, absent metadata, GC/reload and compiled calls.

The count run with `--interpreter-only --micro-ops --micro-counts`
reached 2,425,147 events, down from 2,500,150 in the P0 instrumented
snapshot. The exact reporting constructors fell from 75,003 to 25,001.
Each propagation operation still ran 25,001 times. Direct calls stayed
at 175,011 and ordinary MakeEnum at 100,007. The created objects are
still individually allocated and reclaimable. The seven matched micro
pairs (`148117f4e5`, cached 30.09 s Release build, against P3) gave
result_chain 0.629 [0.619, 0.640], all faster, 39.97 to 25.38 ms.
Option 0.997 [0.962, 1.001]. All 29 micro gates passed. The 11.20
ratio to Lua still includes checked calls, allocation and full
diagnostics. It is not an isolated cost of tracing.

**Retain direct propagation.** All 59 timing gates passed, entry 1.002,
original setup 0.998 [0.988, 1.018]. Only the prepared payload bank bit
is new. Compact instruction length, import authority, checked allocation,
weak-key table value and frame size remain unchanged. The verifier checks
the exact payload type in the selected bank. Its reserved native signature
also determines that bank for canonical update evidence.

**Contract validation.** The first runtime run rejected the stale
embedded Core native schema in all six selected tests. Regenerated
the Core pair, then both Core and Std, via
`cargo run --locked -p kagari --features stdlib --example generate_standard_image`
with `-- --core-only`, then without the flag, then `-- --check`.
All four files are required by the change. An initial fixture migration
also supplied a constant payload in the retained closure. This failed
the assertion that an ordinary inner call sees the replacement value
50. Now the fixture takes the actual payload from the current Result.
Kept the reload and cumulative-demand assertions.

Passing selections after those repairs: one wire test, two compiler
tests including independent reserved authority and typed operand rejection,
six runtime tests and the required-JIT constructor case. The runtime
selection includes a previously unused converting fixture, checking
a managed input converted once to a scalar, explicit reconstruction
and an overflow in From at its own location. The source-free entry
exercise uses a managed String and checks the detached payload after GC.
The lifecycle test observes a fresh destination sharing the original
trace after each propagation. Missing origins remain absent. Formatted
all three changed Kagari sources and checked them individually with
`kg fmt --check`. Structure, fmt, workspace Clippy and diff checks passed.
Full workspace and platform matrices are CI-only.

**Lifecycle probe protocol.** Separately from Release timing, use the
runtime's test profile (dev opt-level 1 with assertions) on the same
machine, toolchain and default features. A temporary focused lib test
uses the source-free round trip of
[compact-result.kgr](../crates/kagari-compiler/tests/fixtures/compact-result.kgr).
In a dedicated VM call origin(true) or propagate(true) 8,192 times per
batch and hold every returned root. Resolve traces outside the timer,
collect with roots held and check 8,192 live keys. Time two traversal
passes calling black-boxed frames() separately. Release all handles
and time an idle collection, verifying zero remaining keys. One warm
batch, medians of seven batches, single test, cached builds excluded.
This measures API access without formatting, whole calls including
root publication and a full GC after dropping handles. Sub-nanosecond
access estimates are near the loop floor.

| Image | Operation | Execute ns | First ns | Repeat ns | Sweep ns |
| --- | --- | ---: | ---: | ---: | ---: |
| P3 | origin | 237 | 0.71 | 0.71 | 46.9 |
| P3 | propagate | 1,288 | 0.73 | 0.72 | 60.0 |
| Direct | origin | 243 | 0.71 | 0.70 | 47.5 |
| Direct | propagate | 886 | 0.71 | 0.70 | 61.9 |

#### P5 — Detached constructor frames and lazy presentation

Use the OpenJDK 21 mechanisms referenced above for the original capture.
The interpreted PC is already the final word offset. Capture the image
ID, epoch, PC, tail-elision flag and a single shared reference to that
version's method metadata per physical frame. Keep the existing limit
and omission count. Move the existing origin table out of the executable
body into this immutable bundle. Bound document URIs when linking.
Only method identities, PC origins and bounded document labels with
fingerprints may survive through these references. No generated code,
constants, providers, source text, object roots or full document manifests.
Materialize the public frames once on demand, including binary searches
and source anchors. Share the result across observers. Formatting remains
a consumer responsibility. This trades retained method maps and a second
frame array on inspected failures for less work on every fresh Err.

Require at most 32 bytes per captured frame on arm64, zero per-frame
allocations while capturing and no duplicated origin tables. Target at
least 5% lower paired median time on result_chain after the previous
retained work, five wins and all 1.05 guards. Check reload before first
inspection, GC and address reuse, stripped diagnostics, conversion,
async paths and actual compiled effects. Separate first inspection and
repeat inspection from the uninspected execution timing.

**Single bundle withheld.** Cached 19.22 s build `44f4f540f5` took
0.837 [0.825, 0.841] on result_chain, all seven faster. Event counts
were unchanged. Stop after micro because call_one_arg_scalar took
1.094 [1.061, 1.111], all seven slower. This workload never resolves
an error. Replacing the prepared identity and origin slice with a
single shared pointer changes the stride and offsets of every prepared
function, including parameters used by frame admission. Neither these
timings nor identical opcode counts isolate layout from the other
code-generation changes. Do not pad for a favorable address.

The first runtime build exposed stale identity and frame reads in
linked-body consumers and some wrongly qualified CompactFunction test
accesses. Keep the wire body separate. Updated the debugger, JIT origin
check, driver, reentry, async pairs and their direct tests to consume
the actual selected method metadata. Thirteen focused runtime tests
passed, including a delayed first lookup after reload and GC, plus
the required-JIT propagation case. Structure, formatting, workspace
Clippy and diff checks passed. No CI matrix run.

The lifecycle protocol above gave these medians. The raw frame was 32
bytes in a temporary arm64 compile-time assertion. Capture reserves
one frame vector and clones one immutable symbol reference per frame.
It neither looks up the PC nor allocates a URI during capture.
First inspection allocates one array of resolved frames. Repeated
inspection reads the OnceLock. Both arrays survive while an inspected
trace is retained, and a live trace can retain an old method's PC
table and shared bounded document index after code retirement.

| Operation | Execute ns | First ns | Repeat ns | Sweep ns |
| --- | ---: | ---: | ---: | ---: |
| origin | 211 | 29.3 | 1.21 | 47.0 |
| propagate | 811 | 39.7 | 1.20 | 50.5 |

**Separate method version and PC map.** Keep the immutable origins as
a shared slice in the prepared body, available to debugger and JIT
checks without the extra metadata indirection. Associate image ID,
epoch and document labels with the versioned function identity at
link time. A raw frame now clones that identity and the PC map.
This restores the former one-pointer identity and two-word origin
slice budget while moving the repeated version stamps out of the stack
walk. No admission logic changes. Allocate the same non-reusable ID
before linking the bodies. Failed links may leave a gap. Only publication
establishes an active image. Keep the same 32-byte capture, five-win,
0.95 result_chain and 1.05 control gates against the direct P5 image.

**Retain detached versions and PC maps.** Cached 19.14 s build
`872ec19fea` passed all 59 paired execution gates and original setup
1.000 [0.999, 1.004]. Result 0.829 [0.823, 0.849], 7/7 faster, 25.43
to 21.17 ms, 9.37 times Lua. Option 0.994 [0.980, 0.999]. Single scalar
call 1.006 [0.977, 1.064]. No claim that layout explains all variance.
The 2,425,147 Result events and 25,001 fresh captures are unchanged.
A temporary arm64 assertion confirmed 32 bytes per raw physical frame.
One shared reference for the version and one for the map per frame.
The same lifecycle protocol found the following medians.

| Operation | Execute ns | First ns | Repeat ns | Sweep ns |
| --- | ---: | ---: | ---: | ---: |
| origin | 209 | 32.0 | 1.21 | 47.4 |
| propagate | 798 | 41.7 | 1.31 | 53.3 |

At `2c9c24583`, source resolution moved to the first inspection. After
inspection both the bounded raw records and the public array live with the
trace. [P1](architecture/runtime.md#constructor-diagnostics) retains this
mechanism for explicit captures only, with the same tail-elision and omission
rules. The lifetime of method maps
and the image's bounded document labels can exceed that of the executable.
No Rust or script objects from an activation are retained by diagnostics.

One initial build also incorrectly changed references to the unrelated
reload export table. Restored its original access before testing.
Sixteen runtime cases passed, including debugger origins, async and
retained frames, native reentry, reload before first stack inspection,
GC and managed payloads. Required-JIT propagation passed separately.
Structure, fmt, workspace Clippy and diff checks passed. No full CI run.

#### Integrated comparison

Use all four matched suites against the original frozen image, including
all 59 guards and setup, even if an earlier suite fails. Preserve all
ratios including regressions. Record the 39 interpreter comparisons
separately. Run seven unpaired interpreter/Lua processes for the numeric
matrix and fixed migration as additional context. No JIT performance claim.

**2026-12-13 final image.** Same M1 Max, arm64 macOS, Rust 1.100.0,
workspace Release, default parallelism, source/jit/stdlib and interpreter
execution configuration as above. Reused the clean baseline code
`5c0a775a8` (doc-only freeze `01dd4f697`, SHA-256 prefix `da834ada9f`)
and accepted image `2c9c24583` (`872ec19fea`). Cached builds 18.2 s and
19.14 s excluded. Matched executable path lengths, seven alternating
pairs per suite with three warmups and eleven samples per route. Use the
P0 reproduction selectors with the matched-path correction and 1.05
guards. For context use `--interpreter-only --runs 7` separately with
`--numeric-matrix` and `--shared-generic-migration=fixed`. The numeric
matrix uses diagnostic summaries and cannot establish acceptance.
Checksums matched the starting inventory on all 70 workloads.

All 59 paired execution rows passed, including Native controls. Worst
median was cost_array_read 1.032 [0.999, 1.033]. Original combined
setup 1.004 [0.991, 1.013]. Among the 39 interpreter comparisons,
37 median ratios fell and the median of the individual paired time
ratios was 0.893. Small changes are uncertain. The two above one
were forms_direct 1.008 [1.005, 1.011] and nested_loop 1.004
[0.983, 1.009]. The median same-process VM/Lua ratio was 2.044
versus 2.435 in the initial snapshot. That comparison of summaries
is descriptive. It does not estimate a combined application speedup.
There are now 21 above twice Lua and nine above three times. The same
three leads remain: short-lived struct 0.655, short-lived enum 0.764,
enum construction with match 0.851.

| Case | Final / starting VM [min, max] | Final VM / Lua |
| --- | --- | ---: |
| Arithmetic | 0.989 [0.976, 1.180] | 1.299 |
| Numeric control diagnostic | 0.458 [0.445, 0.459] | 1.105 |
| Branches | 0.878 [0.815, 0.903] | 1.296 |
| Calls | 0.943 [0.919, 0.957] | 1.659 |
| Captured read | 0.813 [0.812, 0.815] | 3.691 |
| Flat fields | 0.662 [0.649, 0.710] | 2.240 |
| Scalar array | 0.861 [0.827, 0.870] | 2.619 |
| Enum match | 0.835 [0.805, 0.841] | 2.600 |
| Option chain | 0.933 [0.911, 0.940] | 6.041 |
| Result chain | 0.509 [0.496, 0.515] | 9.345 |

The retained changes cover control selection, generated receiver
validation, checked bank transfers and original failure diagnostics.
The arithmetic body itself won only four pairs. The denser cursor,
argument placement and enum-specific trials all remain withdrawn.
In particular the integrated enum and Option gains cannot be attributed
to those rejected trials. Direct dispatch, poly-interface admission,
numeric conversion and actual Try carrier allocation still cost time.
The measured 41.38 to 20.98 ms Result reduction preserves the original
stack. It does not justify removing checked conversions or suppressing
diagnostics for handled values. Dedicated enum representation work
remains with [general value layout](value-layout-design.md). No Native, Vec/Map,
machine backend or language-wide performance conclusion follows.

Final integration sampling with runtime cancellation enabled passed
eight tests across induction, operand selection, retained closures,
reservation failure, array/field mutations, conversion and constructor
provenance. The generator's combined Core and Std check passed again.
The four local implementation checks passed on the retained image.
Full workspace tests and exhaustive backend and platform matrices
remain CI-only. This closes the bounded P0–P5 trials, with the remaining
costs above, independently of the larger interpreter plan.

### P0 propagation experiments after P5 (2026-12-13)

**Measured prototypes, not a production cutover.** On `3aeabfefb`, removing
intermediate protocol calls and objects nearly halved both chain times without
changing enum layout or dropping the original Result trace. The third experiment
removed diagnostics only to isolate their cost. All prototypes were restored
before the independent P1 implementation below.

- **A** (`a7727d63b4`): unchanged compiler and Runtime. Freeze before editing.
- **B** (`0c96851d45`): in [propagation lowering](../crates/kagari-compiler/src/source/lower/expr/propagation.rs#L15-L82),
  after evaluating the operand once, require the same complete operand and
  enclosing return type and the exact Core Option or Result declaration. Use
  [their ordered variants](../crates/kagari-types/src/language/schema.rs#L81-L93):
  test variant zero, project field zero on success, return the original value
  on failure. Leave all other cases, including converting Result, on the
  protocol path. These are separate workloads in the same build. Both still
  allocate the producer and successful return objects. No register ABI change.
- **C** (`0fc87a3283`): B plus fresh Err construction (`vm/result.rs:18–32`
  at `3aeabfefb`) with `TailAllocation::Ordinary(tag)` instead of capturing and
  attaching a trace. Preserve allocation, polling, tag, payload and publication.
  This removes stack walking, metadata ownership and weak-table registration
  together, including their downstream cleanup; it does not isolate stack
  walking alone. The two chain artifacts were byte-identical between B and C.

**Method.** Windows 11 build 26300, i9-12900K, Rust 1.100.0, workspace Release,
default Cargo parallelism, cached dependencies, `kagari-lua-benchmark` default
features, interpreter only, vendored PUC Lua 5.4.9. Builds excluded (A/B/C:
32.38/23.00/23.59 s). Use `uv run python scripts/benchmark_lua.py --micro-ops
--interpreter-only --freeze-baseline <image>` and `--baseline-executable <image>`
instead of freeze for each comparison. A temporary launcher passed prebuilt
SHA-256-checked images at equal-length paths in one directory to the same
runner and pinned measurements to logical CPU 2, not builds. Seven alternating
process pairs per comparison, three warmups and eleven samples per route.
Check all 29 micro rows, target ratio <=0.95 with at least five faster pairs,
other rows <=1.05. Report separate process medians and median of paired ratios;
do not divide medians or chain separate comparisons. Setup excluded: median
source-to-artifact times across these chain rows were 271–283 ms, not an
execution cost. This is not the preceding M1 comparison.

| Experiment, 50,003 iterations | Before → after (ms) | Paired ratio [range] | Faster | VM/Lua before → after |
| --- | ---: | ---: | ---: | ---: |
| B/A, Option | 10.546 → 5.425 | 0.514 [0.483, 0.540] | 7/7 | 4.87 → 2.51 |
| B/A, Result | 19.819 → 10.824 | 0.539 [0.528, 0.622] | 7/7 | 8.79 → 4.89 |
| C/B, Result | 11.019 → 5.758 | 0.523 [0.513, 0.530] | 7/7 | 4.90 → 2.29 |
| C/B, Option control | 5.543 → 5.535 | 1.005 [0.969, 1.012] | 3/7 | 2.52 → 2.26 |

Both comparisons passed the micro timing gates. Worst other ratios were
1.008 and 1.044 respectively. Lua also moved, so use paired VM times for
attribution. Outside timing, run the frozen executables with `--interpreter-only
--micro-ops --micro-counts=DIR`. The [original inputs](../benchmarks/suites/matched/micro_ops/data.kgr#L120-L176)
returned 75,006 and −100,001. Option events fell from 2,125,135 to 1,250,088;
Result from 2,425,147 to 1,375,093. Each went from 175,011 to 100,007 direct
calls and 175,010 to 75,005 enum constructions. B kept all 25,001 original
`MakeResultErr` operations and removed both sets of 25,001 propagation
constructors. B/C opcode counts matched. These are not byte or GC counts.

**Failure-rate sensitivity, separate diagnostic.** In a temporary two-chain
runner replace `(i & 1) == 0` in both fixture strings with `(i & 1) < 2` or
`(i & 1) < 0` before compilation. Check both engines against 150,009 on all
success, 0 (Option) or −350,021 (Result) on all failure. Same environment and
sampling, seven alternating ABC/CBA triplets per condition. Separate cached
builds excluded (22.37/22.76/22.18 s). Do not pool with the original fixtures.

| Input | A / B / C (ms) | B/A [range] | C/B [range] |
| --- | ---: | ---: | ---: |
| All Some | 9.729 / 6.493 / 6.499 | 0.667 [0.649, 0.674] | 1.005 [0.987, 1.023] |
| All Ok | 9.784 / 6.671 / 6.538 | 0.683 [0.659, 0.691] | 0.992 [0.968, 1.019] |
| All None | 10.995 / 4.375 / 4.366 | 0.398 [0.392, 0.407] | 0.998 [0.975, 1.098] |
| All Err | 28.677 / 17.729 / 5.020 | 0.616 [0.595, 0.681] | 0.282 [0.267, 0.296] |

**Decision.** Prioritize direct propagation before changing value transport.
The benefit persists without failures. Do not infer a reason to discard
original diagnostics on rare errors from the alternating case. B alone is
not a valid general optimization: nominal identity does not make selected
[protocol calls](spec/builtins.md#propagation-protocols) non-replaceable.
Decide whether exact Core propagation is a language intrinsic or requires a
[reload proof](spec/module-activation.md#live-installations-and-call-selection).
Define depth, cancellation, stepping and allocation-failure observability at
eliminated calls. Preserve explicit Try and custom conversions, including
once-only effects, traps, and the original error location.

At `3aeabfefb` the prototype failed two Runtime assertions
(`cargo test -p kagari-runtime --lib -- vm::tests::result::`): no residual
transfers, hence no site for the wrong-ordinal injection.
The [required-JIT test](../crates/kagari/tests/compact_jit/reference_calls.rs)
(`cargo test -p kagari --features jit,stdlib --test compact_jit -- native_result_propagation`)
observed two entries instead of four before its trace assertions. Keep those
protocol checks on an explicit protocol witness if adopting direct lowering,
and separately verify direct returns with retained traces. No checks were
weakened. After restoring all sources, the five selected Runtime cases and
source-free composition and required-JIT cases passed. No backend timings,
full CI, register-return trial or change to the diagnostic contract.

### Plain Result and standard propagation

**2026-12-13, P0–P5 implemented within the small-enum scope; performance gate open.**
For `read()?` returning `Err(e)`, the old runtime captured at construction
and transferred that trace through two replacement objects even if the caller
immediately handled the error. [Core](../library/core/core/result.kgr) now
constructs ordinary variants. The selected `From` still runs once on failure;
a trap there points at the conversion. Neither a wrapper type nor a global
trace mode is required. A host that wants the current stack must ask for it
while the frames exist. This is an intentional contract change, not a claim
that every application can dispense with diagnostics.

- **P0 — Contract.** [Returned errors](spec/error-reporting.md) have no
  hidden state. An outer Core Err remains a successful VM return. The host
  receives the typed payload with an independent lease for references; the
  CLI prints it and exits 1. Execution faults and task provenance are separate.
- **P1 — Remove implicit capture.** Delete the reporting bit, both private
  Core helpers, three opcodes, dispatch, weak table and GC maintenance.
  `MakeEnum` covers both variants; ordinary verification, dynamic ordinal
  checks, GC polling and roots still apply. Regenerate Core and Std images;
  discard stale products without an ABI bump or compatibility reader.
  [Native capture](../crates/kagari-runtime/src/vm/native.rs) reuses detached
  versioned symbols and lazy resolution independently of the heap. No change
  to [propagation lowering](../crates/kagari-compiler/src/source/lower/expr/propagation.rs)
  or register transport in this measurement.
- **P2 — Direct standard `?`.** [Sema](../crates/kagari-sema/src/typeck/body/standard.rs)
  checks protocol obligations and records the actual control flow, member IDs
  and remaining calls. [Lowering](../crates/kagari-compiler/src/source/lower/expr/propagation.rs)
  evaluates once and tests the variant. An identical failed carrier returns as
  is; a changed success type rebuilds the target failure. A non-identity `From`
  runs once on failure, retaining normal selection and trap location. The
  [contract](spec/builtins.md#propagation-protocols) removes protocol frames,
  steps, polls and allocation sites, not custom Try or explicit calls.
- **P3 — Explicit script backtrace.** [Std](../library/std/std/debug.kgr) saves
  text only on request. [Rendering](../crates/kagari-stdlib/src/debug.rs) is
  bounded to 128 physical frames and 64 KiB with UTF-8-safe truncation. There
  is no new GC kind, Result state, dependency on a trace provider for ordinary
  errors, or lifetime link from the saved text to an old executable.
- **P4 — One managed word.** [Storage](../crates/kagari-runtime/src/heap/storage.rs)
  distinguishes aligned pointers, null and reference-free enum immediates.
  Use the existing Ref bank rather than rewriting 42 bank decisions from `Ty`
  without complete layouts, duplicating reload-sensitive callees or adding a
  caller/producer fusion proof. `Some(-1)` and `Some(u32::MAX)` need distinct
  raw scalar projections: one additional sign bit avoids a type lookup. A
  16-bit ordinal and separate presence bit leave null reserved. The layout is
  [chosen per verified application](../crates/kagari-runtime/src/code/aggregate.rs)
  at link, never by inspecting the active payload. All variants must be empty
  or contain one Unit, bool or integer through 32 bits. A wide, nested or
  reference field anywhere keeps the application boxed, as do 32-bit targets.
  The [managed bank](architecture/runtime.md#values-and-roots) stays one pointer
  wide. No wire, host ABI, scalar return convention or EL niche change.
- **P5 — Native and collections.** Typed and generic Option publication,
  prepared nominal access, DTOs with evidence and Core range bounds use this
  layout. `HashMap.get` and cursor pulls need no collection-specific codec.
  A boxed Result with a fieldless enum error can hold that error inline, but
  the outer Result remains boxed. A DTO missing executable layout evidence
  also boxes. Rooted host values retain their leases, not bare tagged words.
  The active variant is read independently of the allocation decision: e.g.
  `try_join` can forward an existing Err under a tuple success type.

**Reference mechanisms.** Go 1.25.5 [`errors.New`](https://github.com/golang/go/blob/go1.25.5/src/errors/errors.go#L64-L71)
stores text; [`runtime.Callers`](https://github.com/golang/go/blob/go1.25.5/src/runtime/extern.go#L325-L343)
explicitly captures PCs for later frame resolution. Rust 1.100.0
[`Result`](https://github.com/rust-lang/rust/blob/1.100.0/library/core/src/result.rs#L558-L568)
contains the variant payload and [converts the residual](https://github.com/rust-lang/rust/blob/1.100.0/library/core/src/result.rs#L2188-L2193)
without a hidden trace. Adopt the separation, not Go interfaces or Rust's
value ABI. As in the OpenJDK 21 comparison above, capture and resolution are
separate. Kagari needs selected image/epoch, word PC and immutable metadata
across reload, not machine PCs, executable leases or roots for script values.

**Independent P1 measurement.** Frozen `3aeabfefb` vs this change (SHA-256
prefixes `3fb54770b73c` / `c6488f22dbd8`). Windows 11 build 26300, i9-12900K,
Rust/Cargo 1.100.0, cached dependencies, workspace Release, default features
and Cargo parallelism, interpreter only, vendored PUC Lua 5.4.9. Use the
preceding `--micro-ops --interpreter-only` freeze/compare procedure: prebuilt
images in one directory with equal-length paths, logical CPU 2 for execution
only, seven alternating pairs, three warmups and eleven samples per process.
Builds 21.67 / 31.91 s excluded. For Result, source-to-artifact 289.42 / 281.85,
prepare 48.57 / 50.16 and link 8.07 / 8.07 ms are separate from execution.
All checksums passed. Predeclared Result target: paired median <=0.95 and at
least five wins; other 28 rows <=1.05. Medians below are independent; ratios
are medians of the paired VM times, not quotients of the columns.

| 50,003 iterations | Before → after (ms) | Paired ratio [range] | Faster |
| --- | ---: | ---: | ---: |
| `result_chain` | 19.3338 → 11.9545 | 0.6194 [0.604, 0.738] | 7/7 |
| `option_chain` | 10.5876 → 10.8268 | 1.0265 [0.997, 1.101] | 1/7 |
| `array_ref_rw` | 1.1312 → 1.2372 | **1.0834** [0.774, 1.118] | 1/7 |
| `struct_field_flat_rw` | 1.2040 → 1.2825 | **1.0596** [1.010, 1.077] | 0/7 |
| `struct_field_rw` | 1.4591 → 1.5368 | **1.0510** [1.042, 1.063] | 0/7 |
| `array_ref_rw_host` | 1.2774 → 1.3456 | 1.0498 [1.042, 1.068] | 0/7 |

Result fell 38.06% despite 2,425,147 → 2,450,148 Compact events. It still
executes 175,011 direct calls and 175,010 enum constructions. Option stayed
at 2,125,135 events with the same call/construction counts. VM/Lua changed
from 8.70 to 4.84 for Result and 4.84 to 4.49 for Option. Lua itself slowed
(e.g. paired 1.110 on Result and 1.238 on `array_ref_rw`); these ratios do
not establish an Option speedup or explain the VM regressions.

**Three failed guards, cause unresolved.** Outside timing, `--micro-counts=DIR`
showed identical opcode counts on all 28 controls, including 350,058 events
for reference arrays, 450,043 for flat fields and 500,049 for nested fields.
For the frozen Win64 binaries, locate candidate `drive_from` via matching
CodeView/PDB GUID and `llvm-pdbutil dump -publics`, match its unique 64-byte
prefix at a baseline `.pdata` function start, then follow its first call.
`llvm-objdump -d` over the unwind ranges gave matching instruction sequences
(disregarding external targets and RIP-relative addresses, comparing local
branch offsets) for `drive_until_boundary` (17,837 bytes), `try_struct_field`
(290), `try_array_access` (197) and their shared `try_transfer` (545).
The latter three are identified by call sites, operands and opcode tests,
not private PDB names. Their addresses changed. This is not evidence of new
spills or bank checks, nor proof of identical cache or branch behavior.

`ArraySetRef` takes [effect dispatch](../crates/kagari-runtime/src/vm/dispatch/effects.rs)
50,003 times, not the read/scalar-write helper. That function changed
(1,915 → 1,763 disassembled instructions; stack subtraction 440 → 424 bytes).
Following its two jump tables for opcode `0x4a` still shows the checked
reference store; total function size is not dynamic work. It cannot by itself
explain both field controls.

**Identical-image control.** Repeat the same 29-row procedure with two
byte-identical copies of the frozen baseline at equal-length paths, no build.
Across seven pairs the median ratios were 1.0066 for `array_ref_rw`, 1.0057
for flat fields, 1.0089 for nested fields, 1.0026 for Result and 1.0080 for
Option. All 29 medians were between 0.9896 and 1.0174. Run order and path
variation did not reproduce the three failures in this control; this is not
a confidence bound or evidence that layout alone explains them. Before
accepting P1, compare matched builds under a second link layout and sample
the store and field paths separately. Do not tune padding or remove dynamic
edge checks.

**Local coverage.** Selected type, Sema, Exec, MIR, bytecode and compiler
checks cover declaration shapes, Never and ordinary construction. Runtime
checks include conversion and trap location, wrong-variant projection,
GC/lease lifetime, Native capture across reload, DTO/Serde and async sibling
cleanup. Source-free composition, actual required JIT and CLI payload/trap
cases passed. Both generated image pairs were refreshed and checked. Fixture
formatting, structure, Rust formatting, workspace all-target Clippy and diff
checks passed. No AOT timing or full workspace/backend matrix; exhaustive
acceptance belongs to CI. P1 remains open independently of those checks.

**P2–P5 measurements (2026-12-13).** Same Windows machine, toolchain,
workspace Release, default features and parallelism as above, warm dependency
cache. Executable SHA-256 prefixes P1 `2af8cb7e9bb6`, P2 including P3
`347727de8af8`, P4/P5 `4065963ec9a5`. Use the micro procedure below with
`--micro-ops --kagari-only --precompile`, freezing each baseline and comparing
with `--baseline-executable`. Seven alternating pairs, three warmups and eleven
samples per process; 50,003 iterations per chain, alternating success/failure.
No Lua timing. Each paired ratio is the median of within-pair ratios; time
columns are separate medians. All measured checksums passed.

| Comparison | Workload | VM ms before → after | Paired ratio [min, max] |
| --- | --- | ---: | ---: |
| P1 → P2/P3, unpinned | Option | 10.8605 → 5.3883 | 0.4996 [0.4855, 0.5019] |
| P1 → P2/P3, unpinned | Result | 12.1326 → 5.8026 | 0.4783 [0.4692, 0.5152] |
| P2/P3 → P4/P5, CPU 2 | Option | 5.4237 → 4.4125 | 0.8187 [0.8095, 0.8246] |
| P2/P3 → P4/P5, CPU 2 | Result | 5.8802 → 4.8048 | 0.8267 [0.6969, 0.8507] |
| P2/P3 → P4/P5, CPU 2 | short-lived user enum | 3.4975 → 2.8475 | 0.8056 [0.7952, 0.8444] |
| P1 → P4/P5, CPU 2 | Option | 10.7065 → 4.4094 | 0.4106 [0.4028, 0.4220] |
| P1 → P4/P5, CPU 2 | Result | 11.9422 → 4.7581 | 0.3984 [0.3861, 0.4774] |

The first five-row run included reference array and both field controls
(0.9999, 1.0305, 1.0589); build 21.59 s, precompile 3.79 s. The first
unpinned P2 → P4/P5 full run (build 15.37 s, precompile 11.14 s) gave chain
ratios 0.8353 and 0.8741 but `string_concat` 1.0569 and some control pairs
outside 0.5–1.9. Repeat both full comparisons with Windows process affinity
mask 4 on the Python launcher, inherited by children. The final Release rebuild
took 21.20 s. Against P2, cached build 0.59 s, precompile 8.96 s, cumulative
prepare/link/VM 20.74/3.39/9.95 s; against P1, 0.62 s, 8.77 s and
20.24/3.31/10.62 s. Setup is not execution.
Pinning reduces but does not eliminate outliers. Do not multiply ratios across
runs. Both chain rows won 7/7 in each pinned comparison.

`check_benchmark.py` with `--target result_chain=0.95 --target option_chain=0.95`
passed **29/29 against both baselines** on the final binary. The earlier
`301fa858b31a` (before correcting DTO reads) passed vs P2 but missed
`tail_recursion` vs P1, 14.4 → 15.4 µs (1.0625). The final run was 14.4 →
15.1 µs (1.0486 [1.0345, 1.0764]) vs P1 and 0.9742 vs P2. This control has
no enum and is close to the limit; do not attribute the change to DTOs. The
P1 → current reference array/flat/nested field ratios were
0.9850/0.9616/0.9790; these do **not** establish recovery
against pre-P1. Neither chain timing proves a particular allocation count.

**Native probe, not a suite row.** Same pinned P2 and P4/P5 executables,
alternation, warmups and samples. Build each input once with `kg build`; load
the identical KBC on both sides using the micro timing loop and its 75,006
checksum. Each entry creates a `HashMap<i32,i32>`, inserts `(1, 3)` and sums
25,002 matches. Hit: get 1, Some(v) → v, None → 0. Miss: get 2, Some(v) →
v + 1, None → 3. Hit 5.7669 → 4.1822 ms (0.8553 [0.5473, 1.2942], 6/7);
miss 3.6538 → 3.3036 ms (0.9164 [0.5155, 1.2142], 5/7). The prior binary
also improved both medians (0.8315 and 0.9515). These noisy probes include
map setup, lookup and script loop; not isolated Native costs or suite gates.

**Local integration.** Verified emitted control flow, converted failure and
trap site, custom protocols, reload, async joins, GC roots, finite quotas,
Native hit/miss, cursor commit with cancellation, stripped artifacts and DTOs.
`cargo test --locked -p kagari-stdlib --lib -- hash_nc03_failed_probes hash_nc03_reload_selects`
initially failed with `Heap(InvalidSlot)`: DTO snapshot checked logical length
but read a physical tail. Moving scalar projection to the shared logical element
reader fixed both existing witnesses; DTO, stripped and JIT checks passed again.
A wide inactive success field keeps the Err allocation-failure witness boxed.
Three slot/edge tests passed under nightly Miri with strict provenance on
`x86_64-unknown-linux-gnu`. Required JIT checks exercise both standard and
explicit propagation; an x64 Windows `kg build --aot`/`kg run --aot` probe
propagated an i32 Err(-37) and exited 1. The standalone Native enum provider
check, Std Backtrace checks, Core/Std image regeneration and `--check` passed.
No exhaustive platform/backend matrix or full workspace tests locally; CI owns
those, including 32-bit fallback. Timing acceptance remains open as above.

### Micro benchmark turnaround (2026-12-13)

The previous 29-row, seven-pair run spent 113.96 of 165.38 process seconds
compiling 406 entries, 20.48 verifying and 3.42 linking. This was not VM
execution time. [Focused micro runs](../benchmarks/README.md#fast-interpreter-micro-runs)
now select exact names or groups, optionally skip Lua and compile KBC once
per candidate invocation. The frozen executable owns its report and KBC
hashes; use only a covered subset, the same routes and the same setup mode.
The driver checks artifact bytes before and after measurement. No shared
cross-version cache, persistent actor or worker: every process verifies and
links its own input, and warmups and samples keep the Rust checksums.
The source setup path remains distinct. Short or focused runs do not close
full regression gates.

A separate Cargo invalidation cost surfaced during the first comparison:
`cargo build --release --locked -p kagari-lua-benchmark --bin kagari-lua-benchmark -vv`
reported a missing `kagari-hir/tests/fixtures/ui` and rebuilt HIR and its
consumers in 24.54 s with no source change. `52500e4c0` moved the fixtures
and `rstest` discovery to Sema. Move the directory watch to that owner,
not a dummy HIR path. Two consecutive builds then took 24.37 and 0.48 s
with identical executable hashes. The initial pre-fix comparison had
different executable hashes and is not an identical-image control.

**Local process budget, not a VM speedup.** Windows 11 build 26300, i9-12900K,
Rust/Cargo 1.100.0, workspace Release and default features/parallelism, warm
Cargo cache, ordinary OS scheduling (no affinity override), sequential processes.
On `3aeabfefb` plus Plain Result and these harness changes, both A/A pairs of
images had SHA-256 prefix `2af8cb7e9bb6`. Use the README freeze/compare
commands with `--only result_chain,option_chain` and seven pairs, first without
`--precompile` on both sides, then with it. The latter selected two entries
from a full freeze. Three warmups and eleven measured samples per process.
The following excludes the one-time freeze and Python orchestration.

| VM only | Cargo build | Candidate KBC generation | 14 measurement processes | Source compilations after freeze |
| --- | ---: | ---: | ---: | ---: |
| Per-process source | 0.595 s | — | 18.641 s | 28 |
| Precompiled | 1.116 s | 1.027 s | 10.499 s | 2 |

The two KBCs matched the frozen bytes. Their 28 reads took 0.012 s total;
verification and linking still took 1.905 and 0.342 s. System noise was
substantial: even on identical images precompiled `result_chain` yielded
0.903 [0.637, 1.192]. Do not attribute that ratio to runtime changes or
use it to explain away P1's three failed guards. Measure stability separately.

Selected validation: all 29 VM entries on freeze, the seven-pair focused
checker, a two-pair aggregate group including Host registration, the enum
VM/Lua checksum route, and rejection before timing of an Option KBC renamed
as Result. Python runner/evidence and profiler tests, Sema UI inventory and
bare cases, structure, formatting, workspace Clippy and diff checks passed.
No full workspace or native matrix locally; those remain CI-owned.

## Verification and performance acceptance

Follow the [benchmark procedure](../benchmarks/README.md#beforeafter-workflow)
without changing algorithms, sizes, result checks or semantic policies. Freeze old/new
ordinary images with the same harness, lockfile, features, profile and toolchain.
Use the fixed seven alternating process pairs, three warmups and eleven samples;
report paired ratios/ranges and investigate uncertainty without favorable reruns.
No builds, tests, allocation instrumentation or sampling overlap ordinary timing.

Use the existing 1.05 execution regression limit unless a stricter bound is declared
before the phase. Predeclare targeted benefit and setup/retained-memory limits from
IP08 evidence; no numerical gain is invented by this document. A <=1.05 result alone
is not acceptance of an optimization with no demonstrated targeted benefit. If a
required gate fails, disclose it and diagnose the model before further local tuning.

Local correctness selects a small existing contract set for the affected boundary:

- Calls: argument/result admission, depth, frame isolation, overflow/trap cleanup,
  managed roots, synchronous reentry and generation-pinned generic/interface reload.
- Instructions: checked numeric domains, once-only evaluation and trap order,
  debugger logical positions, cancellation and sliced/owned resumption.
- Collections: bounds, alias guards, structural revisions, custom Hash/Eq reentry,
  failure atomicity, enum provenance and source-free executable validation.

Record exact selected commands and rationale in the ledger before each implementation
checkpoint. Reuse passing evidence for unaffected code and avoid redundant smoke tests.
Run repository structure, format, workspace all-target Clippy and diff checks for
implementation acceptance. Full-workspace tests and the complete feature/backend/
platform matrix remain CI-only; focused local checks cannot establish that acceptance.
Documentation-only preparation needs link/content/diff checks, not workspace builds.

## Progress and decision ledger

- [x] IP08: baseline, attribution and predeclared scoped gates.
- [x] IP09: shared internal call admission/return model and evaluation.
- [x] IP10: instruction/operand decision and justified local implementation.
- [x] IP11: collection candidates evaluated/rejected; enum work deferred.
- [ ] IP12: integrated evaluation, acceptance report and documentation handoff.
- [ ] IP13: first checkpoint (IE01, IE12, IE04, IE03) measured; the remaining
  checklist items wait on their decisions or owners.

### IP08 — 2026-10-17

Activated by the user's goal-mode/phase-commit authorization. The investigation
remains recorded at [its measurement owner](performance-baseline.md#interpreter-attribution-windows-2026-10-17).
Before production edits, froze the ordinary release image with the original,
source-form and owned-execution-control suites:

```text
uv run python scripts/benchmark_lua.py --interpreter-only --freeze-baseline target/interpreter-ip08/before
uv run python scripts/benchmark_lua.py --source-forms --interpreter-only --freeze-baseline target/interpreter-ip08/before
uv run python scripts/benchmark_lua.py --execution-controls --interpreter-only --freeze-baseline target/interpreter-ip08/before
```

Image SHA-256: `2a6605f8368310cae43e4981c66a55d7df376dc088b4f66a432574c9bcf5286c`.
Lockfile SHA-256: `1a18e39bd7312c9ca332af0ebeb81aabb3aca293256f75c85b028a3873b7ba06`.
Revision, machine, release profile, features and default build parallelism match the
Windows investigation. These are one-process freezes, not optimization acceptance.
All checksums passed. Source-form timing was visibly variable, including Lua;
P/E-core placement and desktop load are uncontrolled. Keep these reports and use
fresh seven-pair comparisons; do not replace inconvenient baseline samples.

The source/assembly/protocol evidence above supports bounded work, not a complete
CPU cost partition. WPR/xperf are installed, but no process-isolated stack recording
was established; no machine-wide tracing was started. Current CPU shares and hardware
counter attribution remain unavailable. This limits the justified migration size.
The proof inventory above also blocks removing initialization checks or assuming
arbitrary in-range PCs satisfy verified control flow.

#### Predeclared implementation decisions and gates

- **IP09:** consolidate existing admission into a private owner. Inspect candidate
  membership and heap ownership in one managed-value traversal, retaining the original
  candidate-first error order and reporting heap failure only after cancellation,
  arity/environment and execution-borrow admission. No safepoint/callback/mutation may
  intervene. Reuse one storage borrow for nested return retirement/publication,
  preserving late destination validation and the allocating adaptation boundary.
  Target `calls <= 0.98` candidate/baseline; recursion and source-form controls must
  remain `<= 1.05`. No new stack ABI, retained cache or frame field.
- **IP10:** first test ordinary cross-crate `#[inline]` on the existing cancellation
  check (Rust's inline attribute is a code-generation hint, not a semantic change).
  The release assembly currently calls this tiny Acquire-load predicate at each
  original boundary. Target `arithmetic <= 0.98`; branches and call controls `<= 1.05`;
  confirm the outlined call disappears. Poll positions/order remain identical.
  This is a local code-generation correction, **not** a completed instruction-model
  redesign. Debug-location/local transport, complete bytecode proof, numeric-kernel
  ABI replacement and fusion are explicitly deferred for inadequate attribution.
- **IP11:** one scoped map membership/update transaction and one sealed Vec
  admission/commit owner, through existing storage. Target `maps <= 0.98` and
  `arrays <= 0.98` respectively, with the other controls `<= 1.05`. Evaluate these
  independently if either misses. Standard Entry is a model, not permission for
  infallible growth before the existing fallible reserve/accounting gate. Preserve
  custom-key behavior, SDK conversion revalidation and every existing poll. Enum
  in-region handling is deferred: no separate CPU attribution justifies extending
  the effect/root proof in this checkpoint.
- Each retained candidate must reduce its intended source/assembly work, pass its
  target and preserve all selected semantic contracts. A miss triggers diagnosis
  and rejection or an explicit bounded scope decision, not stacked local tuning.
- For all phases: unchanged workloads/toolchain/features; seven alternating pairs;
  other measured execution rows `<= 1.05`. Diagnostic setup median (total setup
  per process) `<= 1.10`, ordinary executable size `<= 1.02` per phase. These local
  changes add no preparation product or retained descriptor; explain any unexpected
  setup/size failure rather than claiming it passed. No new steady-state per-call
  allocation; unchanged window/layout representation and bounded reuse. Final owned
  controls must release all roots/depth and diagnostic teardown must have zero net
  requested bytes; requested bytes are not RSS or an OOM-failure proof.

#### Selected correctness commands

IP09 runs the runtime storage/frame owners plus representative VM frame, trap,
reload and reentry contracts; it does not sweep the VM package:

```text
cargo test -p kagari-runtime --lib frame::values::tests::
cargo test -p kagari-runtime --lib frame::execution_frames::
cargo test -p kagari-runtime --lib deterministic_frames_
cargo test -p kagari-runtime --lib traps_release_frame_roots_and_call_depth
cargo test -p kagari-runtime --lib generic_interface_and_retained_closure_keep_their_environment_after_reload
cargo test -p kagari-runtime --lib host_reentry_cannot_swallow_root_termination_and_releases_borrows
cargo test -p kagari-runtime --lib async_owned_drive_contract
```

IP10 reuses passing unaffected call evidence and selects cancellation boundaries:

```text
cargo test -p kagari-base --lib cancellation
cargo test -p kagari-runtime --lib cancellation_after_a_host_effect_releases_frames_and_preserves_the_effect
cargo test -p kagari-runtime --lib cancellation_at_observed_boundaries_cleans_callback_scopes
```

IP11 selects map accounting/revision, custom-key reentry, Vec alias/bounds and SDK
callback mutation contracts:

```text
cargo test -p kagari-runtime --lib hash_map_replaces_duplicates_and_accounts_units
cargo test -p kagari-runtime --lib collection_revisions_distinguish_replacements_from_structural_writes
cargo test -p kagari-runtime --lib custom_hash_handles_use_selected_calls_with_gc_reentry_and_trap_cleanup
cargo test -p kagari-runtime --lib custom_key_factories_pin_selected_operations_through_reentry_and_reload
cargo test -p kagari-runtime --lib vector_primitives_preserve_element_access_aliases_and_bounds
cargo test -p kagari-runtime --lib callback_alias_writes_and_nested_edits_are_rejected_without_changing_slots
```

Run the required structure/format/workspace Clippy/diff checks at implementation
checkpoints. Full workspace tests and the exhaustive backend/platform matrix remain
CI-only. IP12 compares all unchanged original/source-form workloads and the owned
lifecycle controls to the frozen IP08 image. No new build errors are known at IP08;
existing compiler/CI follow-ups stay with the roadmap.

### IP09 — 2026-10-17

Implemented one private admission owner, replacing the split stack/constructor
orchestration. Candidate membership and heap identity share a managed traversal;
heap failure remains deferred, and later candidate/window errors keep their original
precedence. Physical/domain admission and argument copy remain separate. Returns
retain one bank borrow across retirement/publication, with allocation-capable adapters
outside it and destination validation after retirement. No persistent fields, ABI,
cache, allocation site or window representation were added.

All selected commands above passed: 7 storage tests, 14 frame tests (including two
new distinct precedence/atomicity contracts), and 7 VM tests. The manual release
window-timing test remains deliberately ignored during correctness testing; it is
not a skipped contract test. Structure (1,287 files, no exceptions), format,
workspace all-target Clippy with denied warnings and diff checks passed. Manual
review covered production imports, ownership, private visibility and cleanup order.

Seven-pair ordinary comparisons against IP08 passed all checksums and checker gates:

| Workload | Median candidate/baseline | Pair range |
| --- | ---: | ---: |
| calls | 0.97725 | 0.94334-1.05190 |
| fibonacci | 0.99459 | 0.93119-1.02001 |
| forms_helper | 0.96473 | 0.93203-1.04881 |
| forms_string_calls | 0.98224 | 0.93124-1.01391 |

The other ten source-form controls span 0.99543-1.03757, all within 1.05. Total
setup paired medians were 0.99096 (calls), 0.99829 (recursion), 1.00036 (forms).
Executable size stayed 26,843,136 bytes; image SHA-256 is
`f94306166c22b46cd0d1be9ae43984c6ef6b5428aede1adb4f52eea9974c6752`.
Reports were produced at 11:28:48, 11:30:45 and 11:32:21 UTC. Reproduction uses the
existing driver with `--workload calls`, `--workload fibonacci` or `--source-forms`,
`--baseline-executable target/interpreter-ip08/before`, then the checker (calls adds
`--target calls=0.98`). The measured target passes narrowly; the wide ranges do not
prove a statistically stable 2% gain. Independent helper movement and removed work
support retaining the bounded owner correction, not claiming recursion improved.
Final integrated allocation/lifecycle diagnostics remain IP12 work; no new allocation
or retained-state mechanism was introduced. CI and Lua parity remain unverified/unmet.

### IP10 — 2026-10-17

Selected the predeclared local code-generation correction, not a representation
migration: ordinary `#[inline]` on `CancellationToken::check`. Its Acquire load,
result, identity/subscriptions and all consumers' poll locations are unchanged.
Rust 1.90's [inline attribute contract](https://doc.rust-lang.org/1.90.0/reference/attributes/codegen.html#the-inline-attribute)
is a hint; actual release-object inspection establishes this compiler's result.
The unbounded scalar slice previously had two cancellation-check call relocations;
now it has none and directly reads/tests the cancellation flag. Other operand
bounds/initialization checks and the common numeric kernels remain unchanged.
Broad local/debug transport, complete bytecode initialization proof, numeric ABI
and fusion remain deferred for the reasons in IP08, not silently counted as delivered.

Froze the accepted IP09 ordinary executable and original/forms reports before the
edit using the IP08 freeze commands with `target/interpreter-ip09/before`.
Seven-pair comparisons against that image passed all checksums and checker gates:

| Workload | Median candidate/baseline | Pair range | Total setup ratio |
| --- | ---: | ---: | ---: |
| arithmetic | 0.83496 | 0.81809-0.85699 | 0.99491 |
| branches | 0.85936 | 0.83999-0.87411 | 1.00385 |
| calls | 0.94873 | 0.90982-0.98592 | 0.99891 |

Reports started at 11:38:33, 11:40:51 and 11:42:27 UTC. Reproduce with the existing
paired driver, `--workload arithmetic`, `branches` or `calls`, IP09's baseline image,
and the checker (`--target arithmetic=0.98`). These are local measured improvements
in complete workloads, not isolated poll costs or a general speed guarantee.
Image size fell from 26,843,136 to 26,782,208 bytes (0.99773); SHA-256:
`a350af02b023ad7795db07ed573cb96ad6361f1d2f7ce8d6c47207e4e8663ca9`.
No storage, allocation or preparation model changed.

The selected common subscription test and both VM cancellation/effect/cleanup tests
passed. Required structure, format, workspace all-target Clippy and diff checks
passed. IP09 evidence still covers unaffected admission, roots/reentry and reload;
complete CI and integrated IP12 acceptance remain outstanding.

### IP11 — first candidate diagnosis, 2026-10-17

The combined map/Vec candidate passed the eight selected collection tests (including
new storage abandonment/key-retention contracts), structure, formatting, workspace
Clippy and diff checks. Performance acceptance **failed**, despite passing checksums:
seven pairs against IP10 gave maps 0.97634 (0.94243-1.02052), arrays 0.98290
(0.93066-0.99940), and forms_interface 1.07466 (1.04050-1.09801). Reports started
11:53:49, 11:55:51 and 11:57:26 UTC. The arrays target was 0.98 and the interface
regression limit 1.05; neither is reclassified as a pass.

Architectural diagnosis: the sealed Vec path already retains its checked late write
and cursor publication; this candidate removes only repeated nominal/contract and
mutation checks. That bounded saving did not meet the workload target. Interface
calls do not execute map insertion or Vec assignment, so source inspection cannot
attribute their regression to extra semantic work on that route. Code-generation/
layout interaction or machine effects remain unpartitioned; no CPU share is claimed.
Do not add more shortcuts or loosen thresholds. Reject the independent Vec candidate
and restore its three files, then evaluate the map-only transaction as the already
predeclared independent branch. The earlier failed report remains evidence. The
map-only candidate must independently pass maps, arrays and forms gates before
retention; if its controls still fail, reject it rather than tune unrelated calls.

The independent map-only evaluation also **missed** its target: maps 0.98530
(0.95087-1.01100). Arrays 0.98599 passed the 1.05 regression gate (range
0.94364-1.63870); interface 1.00075 and all source-form median controls passed.
The very wide arrays/direct pair ranges further limit small-gain interpretation.
Reports started 11:59:55, 12:01:54 and 12:03:30 UTC. Reject this candidate too;
all seven production/test files are restored to the accepted IP10 state. There is
no retained IP11 implementation and no claimed collection speedup.

The prototype used a scoped occupied/vacant storage decision: std Entry only with
spare capacity; full-table vacant selection postponed fallible reserve until after
mutation/accounting admission. Occupied full-table selection still needed two
lookups, so this was never a universal one-probe insertion. This adapts Rust 1.90
[HashMap::entry](https://github.com/rust-lang/rust/blob/1.90.0/library/std/src/collections/hash/map.rs)
and hashbrown 0.15.4
[rustc_entry](https://github.com/rust-lang/hashbrown/blob/v0.15.4/src/rustc_entry.rs):
unconditional Entry or pre-reserve can introduce infallible growth or make replacing
an existing key fail allocation. The transaction is architecturally coherent, but
its measured benefit does not justify retaining the additional variants/complexity
under this checkpoint's gate. Custom-key reentry, SDK conversion gaps and final
checked Vec assignment remain required. Allocation-failure injection was not added;
passing tests were not an OOM-failure proof. Enum in-region work remains deferred,
without changing ordinary enum/Option representation. Future collection work needs
new attribution, not another near-threshold rerun of these candidates.

IP12 now evaluates only retained IP09/IP10 against the original IP08 baseline,
including original/forms and owned lifecycle suites. Run ordinary timing before
separate `diagnostics` feature builds; never mix their execution measurements.

### IP12 — integrated run and bounded noise diagnosis

Seven-pair original/forms comparisons against IP08 passed all checksums and all
1.05 execution regression gates (reports 12:06:15 and 12:17:02 UTC). The lifecycle
report at 12:18:53 UTC **failed** three explicit post-retirement collection rows:
forward cancel 1.09524, forward complete 1.21053, random cancel 1.06061. All admission
and retirement rows passed. These failures remain part of the acceptance record.
For example forward-complete process medians were baseline 4.0 us versus candidate
4.6 us; its paired range was 0.39048-1.60000. Uncontrolled placement/background
activity is plausible, not established as the cause. Collection/storage algorithms
and retained layouts were not changed; runtime GC still checks borrowing/execution
before tracing after all owned executions have retired.

Before another measurement, queried Windows GetSystemCpuSetInformation: group 0,
logical CPUs 0-15 have EfficiencyClass 1 (paired cores), CPUs 16-23 class 0. Declare
one separate diagnostic experiment: pin only the Python benchmark parent and its
workers to logical CPU 0 with process affinity mask 1, then run the **unchanged**
owned lifecycle suite for the standard seven alternating pairs/3 warmups/11 samples.
No priority/power-policy/system-wide setting changes, harness edits, extra samples,
new estimator or relaxed 1.05 gate. Cargo settings/default target stay unchanged;
its ordinary executable is already built. Record this constrained result separately
and disclose conflict with unrestricted-scheduler evidence, not select a favorable
rerun. If failures persist, leave IP12 acceptance explicitly outstanding rather
than stack unrelated optimization. Then run separate diagnostic original/forms/
owned-control counts, including zero-net teardown and reuse-plateau assertions.

The declared affinity experiment at 12:21:32 UTC passed the original three failed
rows but **failed** random-complete collection at 1.0512820513 (range
0.82222-1.22500), over the exact 1.05 gate. All admission/retirement rows passed.
Both reports remain evidence; no more unchanged-candidate acceptance reruns or
unrelated code changes were made. The source-level collection algorithm is unchanged,
but that does not establish noise as the cause. IP12's required lifecycle performance
acceptance is **outstanding**, not waived. Next work belongs to this same gate:
attribution of collection work/retained shape versus microsecond-scale uncertainty,
not an additional optimization phase or speculative fix.

Separate diagnostic-feature builds passed original/forms checksums and all eight
owned control cases. Original warm diagnostic rows exactly match the pre-edit
investigation. Calls/recursion remain seven Rust allocation requests with no heap
objects/GC, 360,090/1,182,132 initialized bytes, zero moved bytes. Helper remains
seven requests; interface/shared identity eleven, one object each, zero new warm
preparation/environment/application. All lifecycle cases passed three-cycle reuse
plateau and zero-net requested bytes after complete runtime teardown. No RSS or
allocator-failure guarantee is inferred. Restored the default-feature ordinary
release executable after diagnostics.

Integrated ordinary/source-form workload gates and setup/size gates passed. Full
results, reproducible commands, all failed experiments, diagnostic limits and the
retained model now live in the lasting
[measurement record](performance-baseline.md#interpreter-follow-up-evaluation-windows-2026-10-17).
Architecture owns the retained admission/return contract. The final source has no
retained IP11 changes; IP09/IP10 focused tests, structure/format/workspace Clippy
and manual ownership/import/LOC review remain passing evidence for unchanged code.
Documentation links/whitespace and final diff are checked at this handoff. Full
workspace/backend/platform CI was not run; Lua parity is unmet at 2.20-41.07x across
the 16 matched workloads. Keep this plan because a required gate remains unresolved;
do not remove it as a completed ledger.

### Current-revision attribution refresh, 2026-10-27

The user requested another per-workload Kagari/Lua analysis. The
[current measurement record](performance-baseline.md#bo08-kagarilua-cost-attribution-windows-2026-10-27)
retains the fresh original/forms/numeric observations and independent instruction,
object/collection counts at `03246d94`, on Windows 10 / i7-10700F. This is analysis,
not an IP12 candidate/baseline rerun or authorization of another phase. IP12 and
BO04 failed lifecycle gates remain unresolved; no thresholds or acceptance changed.

BO placement has reduced arithmetic to 300,011 instructions and direct to 40,008
(Lua 250,007 / 40,006). UP02 current-call selection now routes all native imports
through explicit native frames, so old in-region Vec/String attribution no longer
describes their selected path. Each interface invocation also allocates an admitted
MethodComputation record independently of warm semantic application caching; the
5,000-call rows collect about 4.9 times per workload. Current string windows allocate
zero script objects, while arrays/maps allocate 1 / 2,001 and collect 2 / 6 times.
These facts supersede applying the older warm/no-application and native-boundary
counts to HEAD, not the historical evidence itself.

Review must first distinguish current selection/admission and computation lifetime
from useful native/body work, preserving reload, candidate, trace/depth, root,
reentry and cancellation contracts. The [SC06 comparison](performance-baseline.md#sc06-script-collections-windows-x64)
supersedes the earlier collection measurements. Rejected IP11 candidates
remain rejected. Scalar polling/initialization/kernel costs lack current assembly
attribution, and high unresolved PDB sample rates prohibit invented CPU shares.
No runtime source or tests changed in this refresh.

The same follow-up inspected direct's actual fifteen-instruction bytecode. One
producer-to-home Move executes 5,000 times because the result also feeds the next
sum and the existing redirect rule requires a single-use temporary. Entry fallthrough
jump, shared-zero initialization and return transport offer only once-per-call
savings. The [direct listing](performance-baseline.md#direct-bytecode-inspection-2026-10-27)
records the candidate, successful-commit/debug-origin constraints and illustrative
work counts; no optimization was implemented or performance gate rerun.

### IP13 — first checkpoint, 2026-12-09

The user reviewed the [remediation checklist](interpreter-remediation-checklist.md)
and authorized implementation. The agreed scope was IE01, IE12, IE03 and IE04,
with `calls` and `fibonacci` compared to the checklist's model and a miss read
as a missing cause rather than a reason to continue. D2-D5 were left for the
discussion. D6 was not decided; this plan is used because it owns the call and
instruction model and the checklist allows no second queue.

**Target.** The model's `calls` 0.28 and `fibonacci` 0.19 of `be1b772cb`.

**Result.** The [measurement record](performance-baseline.md#ip13-compact-dispatch-and-call-protocol-windows-2026-12-09)
holds all nineteen original and source-form workloads: `calls` 0.43,
`fibonacci` 0.46, `arithmetic` 0.49, `branches` 0.56, and no workload slower
than the baseline. `calls` is at Lua time on this box and `fibonacci` at 2.34
times Lua.

**Follow-up evidence on the committed runtime.** The [29-case matched micro-op
baseline](../benchmarks/README.md#post-ip13-micro-op-baseline)
adds independent Compact opcode observations and uninstrumented PUC Lua 5.4.9
pairs without replacing the original workloads. It separates argument staging,
closure and Cell access, Host-checked reference stores, and fresh allocation.
The largest gaps are `Result`/`Option` propagation; fresh struct/enum allocation
is faster than the matched Lua table operations. Do not treat those opposite
results as contradictory GC evidence or use the micro data as a before/after
IP13 speedup. No runtime changes or additional IP decisions were authorized by that
measurement. The subsequent user-authorized follow-up is recorded below.

**Diagnosis of the miss.** The four items as the checklist states them measured
`calls` 0.90 and `fibonacci` 0.94. Instruction-pointer samples showed that the
item-level edits had left the mechanisms around them; each was removed and
measured:

- A `Result<_, Fault>` discarded on the ordinary path is a call, because the
  recursive drop glue of `Fault` is never inlined. Hot checkpoints test
  `poll_pending()` first.
- The four capacity comparisons of one admission were one vectorized array
  comparison over freshly written slots. They are scalar again.
- The handoff moved three structs through the stack per call. A direct call and
  a return to a caller register now switch frames in the loop.
- The loop decoded every lane of every record before every arm and reached each
  bank through `self` and `scratch` on every access. The record is read by
  reference, and a hoist of the bank slices out of the loop made four workloads
  slower, so it is not there.

**What this changes for later items.**

- The model's `decoded` row promised 0.82 on `fibonacci` from pre-decoding
  alone. Production reached that only after the loop stopped decoding every
  lane for every opcode; the by-reference record then took 14-17% more off the
  restructured shape.
- The model's `minimal` row omits the entry `Poll`, the three frame-PC
  publications and the scalar zero-fill per call. Those remain and belong to
  IE06 (D2), this phase and IE05 (D3).
- One edit inside `drive_from` is not measurable on its own. Identical binaries
  agree within 1%, yet forced inlining gained 3-10% and the bank hoist lost
  7-12%; attribute with samples before the next edit.

**Rejected or reverted.** Forced inlining of the handoff helpers; the
per-instruction bank-slice hoist; skipping the callee's entry `Poll` from the
call fast path, below 1% and inside D2's area; `Vec::resize` for the scalar
zero-fill, slower than element pushes.

**Preserved.** Poll positions and origins; frame, byte and lease limits and
their fault kinds; the `ReturnTo::Static` retry; certified self-tail reuse;
lease retention for older-image frames; PC publication before observation,
parking and faults; word-PC identity for locations, origins, watches and parks.
No check was removed: every fast path falls back to the general handoff on the
first condition it does not meet, and the admission record is compared with
the storage and the byte limit on every use.

**Selected correctness and acceptance commands.** The runtime library owns the
call, return, frame, lease, self-tail, debugger, cancellation, parking and
resume contracts and gained the admission-record test; the bytecode library
owns record resolution; `core_calls`, the SDK integration suites (source-free
artifact, conversions, async tasks) and the CLI fixtures sample execution end
to end.

```text
uv run --locked scripts/check_structure.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
git diff --check
cargo test -p kagari-bytecode
cargo test -p kagari-runtime --no-fail-fast
uv run --locked python scripts/check_features.py --emit-mixed
cargo test -p kagari --no-fail-fast
cargo test -p kagari-cli --no-fail-fast
```

All passed on 2026-12-09: structure (1,450 files, no violations), format,
workspace Clippy, diff; bytecode 93 and 2 tests; runtime 245, 15 and 2 with two
pre-existing ignores; SDK 45, 39, 24, 2, 7 and 9 with one pre-existing ignore.
The SDK's `artifact_features` needs the emitted fixture first and failed four
tests before it existed. The CLI suite has one failure unrelated to this phase:
`symbolic_file_and_directory_links_keep_their_relationship` needs a symlink
privilege this machine does not grant (OS error 1314); the other 80 pass.

**Not run.** Full-workspace tests, the feature, backend and platform matrix,
and CI. No allocation or retained-memory diagnostics were built.

**Carried limits.** `forms_byte_state` is 2% above the first implementation
while 8% below the baseline; unattributed. The loop head is about 29% of the
`fibonacci` samples, and the cursor grows by a loaded length, a serial L1 load
per instruction.

**Open before the next checkpoint.** Decisions D2 (IE06), D3 (IE05), D4
(IE15/IE16) and D5 (IE13). Whether a frame PC should address dense records,
which shortens that chain to an add and touches every word-PC consumer. The
ownership of IE08–IE14. The original 4.5 instructions per `fibonacci` call
was an isolated model that omitted required entry work; it is not a target for
codegen alone.

### IP13 follow-up — guarded roofline and single-mechanism experiments

The user authorized IE08–IE11, verifier-preserving IE02, IE14, and diagnostic
work on recursive `Fault` destruction, but not decisions D2–D5, raw bank
access or changes to cancellation, Host, reload or observation contracts. The
[structural and sampling table](performance-baseline.md#ip13-follow-up-matched-interpreter-roofline-windows-2026-12-09)
classifies all 39 rows above 1.3× Lua. Static schedules without a measured
floor or exact watch/poll proof are not implementation acceptance. The data
supports investigating several owners rather than one generic dispatch fix.

The sequential macOS run uses the [frozen 45-row baseline and pre-edit evidence](performance-baseline.md#ip13-g1g13-interpreter-experiments-macos-2026-12-10).
G1 tests only bounded dense `PreparedSwitch` selection, preserving default
and signed offsets, scalar identity, cancel checkpoints and word PCs. The
primary target is `switch_dispatch` at ≤0.970 with 7/7 faster or non-crossing
paired evidence, and all 45 execution guards must stay at ≤1.050. Check
`cargo test -p kagari-runtime --lib switch --no-fail-fast`,
`cargo test -p kagari-bytecode --lib switch_cases_use_exact_types_and_targets`,
and the four local gates before retention. The change requires no unsafe
access. Unchanged fixture checksums, exact bytecode and Release ARM64 shape
are verified independently of the timing gate.

- **G1 / IE19 withdrawn.** `switch_dispatch` measured 1.0210 (0/7 faster);
  the other 44 guard medians passed. The dense path removed the two search
  rounds, the stack frame and bytecode stayed the same, and the follow-up
  sample redistributed weight to the scalar branch and poll. The [assembly,
  sample and pair data](performance-baseline.md#g1--ie19-outcome-withdrawn)
  retain the finding. No runtime code from the trial remains.
- **G2 / IE20a predeclared.** Require both `string_eq_same_ref` and
  `string_eq_different_length` at ≤0.970 and 7/7 wins or non-crossing
  paired evidence. Include all 45 execution guards, including the
  equal-length controls. Validate both slots before early return and
  preserve the long comparison and loop polls. If accepted, run
  `cargo test -p kagari-runtime --lib string_equality_validates_both_operands`,
  `cargo test -p kagari-runtime --lib utf8_comparison_checks_cancellation_before_the_differing_chunk`,
  `cargo test -p kagari-runtime --lib vm::tests::arrays_strings`, and
  the four local quality gates. This changes no unsafe access.
- **G2 / IE20a retained.** Both shortcuts passed with non-crossing ranges
  (0.8542 and 0.7765, each 7/7 faster), as did all 45 guard medians and
  local correctness/quality gates. The [paired evidence and assembly](performance-baseline.md#g2--ie20a-paired-experiment-retained)
  record the preserved equal-length fallback and its 1.0368 guard ratio.
- **G2 / IE20b predeclared.** This separate experiment drops only the
  three redundant display copies and allocations on `string_concat`.
  Retain validation, the 1 MiB limit, the 4 KiB and due-collection
  checkpoints, and write the output only after those checks. Require
  `string_concat` ≤0.970, 7/7 wins or non-crossing paired evidence, and
  all 45 guard medians ≤1.050. If accepted, run
  `cargo test -p kagari-runtime --lib vm::tests::interpolation`,
  `cargo test -p kagari-runtime --lib vm::tests::arrays_strings`,
  `cargo test -p kagari-runtime --lib vm::strings::tests`, and the four
  quality gates. Verify exact alias edges in the existing interpolation
  lifecycle test while keeping its value, poll, error and cleanup assertions.
- **G2 / IE20b retained.** `string_concat` measured 0.6329 (7/7 faster and
  non-crossing), all 45 guards passed, and every selected correctness and
  quality check passed. The [paired evidence and assembly](performance-baseline.md#g2--ie20b-paired-displaystring-experiment-retained)
  record the smaller handler, complete guard results and preserved polls.
- **G3 / IE08 slice 2 predeclared.** The [macOS evidence](performance-baseline.md#g3--ie08-slice-2-adjacent-producer-destinations-before-editing)
  identifies three and two recurring copies in the nested and flat field
  loops. Both `struct_field_rw` and `struct_field_flat_rw` must reach ≤0.970
  with 7/7 wins or non-crossing evidence, and all remaining rows must pass
  the 1.050 execution guard. The Release emitter selects only an adjacent
  checked producer with an exact ordinary local result and keeps the
  observed-statement, same-block use, Cell and outgoing-window boundaries.
  If accepted, run `cargo test -p kagari-compiler --lib field_writes`,
  `cargo test -p kagari-compiler --lib compact_emit::tests::arrays`,
  `cargo test -p kagari-compiler --lib compact_emit::tests::interpolation`,
  `cargo test -p kagari-runtime --lib vm::tests::interpolation`,
  `cargo test -p kagari-runtime --lib vm::tests::arrays_strings`,
  `cargo test -p kagari-runtime --lib compact_debugger_restores_a_shadowed_watch_only_reference_across_await`,
  and the four workspace checks.
- **G3 / IE08 slice 2 retained.** `struct_field_rw` and
  `struct_field_flat_rw` reached 0.9227 and 0.9504 with 7/7 wins and
  non-crossing ranges. The [gate results](performance-baseline.md#g3--ie08-slice-2-paired-producer-destination-experiment-retained)
  record all 45 passing medians, reduced moves and unchanged VM frames.
  The closure and Result opcode changes prompted their focused Runtime
  filters. All 23 selected tests and the four local checks pass.
- **G4 / IE08 slice 3 skipped.** The [Release MIR and sampling audit](performance-baseline.md#g4--ie08-slice-3-zero-write-local-reads-skipped)
  finds one hot cross-block load in the named targets. Its estimated
  contribution is 1.3% on `enum_match`. No zero-write reload after calls
  appears in the profiled bodies. The closure targets spend their inclusive
  time in the call path, owned by G12. No runtime or compiler change and no
  timed candidate for this step.
- **G5 / IE10 slice 2 predeclared.** Select shared checked kernels at link
  for exact integer, shift, comparison and remaining F64 sites, preserving
  the existing inline F64 add/mul path. [Measured attribution](performance-baseline.md#g5--ie10-slice-2-checked-numeric-kernels-before-editing)
  selects `forms_byte_state` as the primary target (≤0.970 and 7/7 wins or
  non-crossing ranges). All 45 guard medians including `float_f64_loop`
  must be ≤1.050. Reject stack growth or new hot spills in `drive_from`.
  If accepted, run `cargo test -p kagari-runtime --lib vm::tests::numeric`,
  `cargo test -p kagari-exec --lib numeric`, the benchmark driver
  `--numeric-matrix --check --runs 1` and all four local quality checks.
- **G5 / IE10 slice 2 withdrawn.** The [paired and machine-code results](performance-baseline.md#g5--ie10-slice-2-checked-kernel-trial-withdrawn)
  show 0.7235 with 4/7 wins and order-sensitive crossing ranges. The new
  16-byte prepared-site argument also introduces a hot stack store despite
  a stable frame. All 45 median guards pass. The candidate code was removed
  at the failed primary gate.
- **G6 / IE11 proof recorded before implementation.** The [complete
  producer inventory and pre-edit evidence](performance-baseline.md#g6--ie11-canonical-carrier-proof-before-editing)
  cover interpreter producers and Host/Native ingress. Select only strict
  bit-preserving integer widenings at Release and restrict the verifier
  change to the ordinary local scalar move. `forms_byte_state` is the
  primary ≤0.970 target with 7/7 wins or a non-crossing range. All 45 median
  guards stay ≤1.050. Run `cargo test -p kagari-bytecode --lib numeric_cases`,
  `cargo test -p kagari-runtime --lib vm::tests::numeric`, a checked numeric
  matrix and the four local gates if the experiment passes.
- **G6 / IE11 withdrawn.** The [experiment](performance-baseline.md#g6--ie11-widening-move-trial-withdrawn)
  changes 25,000 conversions to local moves with unchanged VM machinery.
  All 45 median guards pass, but the primary 0.6753 median comes from 5/7
  wins and a range ending at 1.2206. The production code was removed and
  the existing-representation proof retained.
- **G7 / IE09 slice 2 skipped.** The [same-wire audit](performance-baseline.md#g7--ie09-slice-2-shared-constants-skipped)
  finds the shared Fibonacci branch literal, but the removable RHS path
  is 0.58% of sampled execution. Other hot uses already have their immediate
  encoding or do not fit an existing opcode. No production change or paired
  candidate was made.
- **G8 / IE14 skipped.** The [Release watch-scope audit and samples](performance-baseline.md#g8--ie14-induction-fusion-skipped)
  confirm that both target latches split update and condition scopes at a
  live watch interval boundary. The existing one-scope `ForLoopI32` already
  serves both `nested_loop` latches. No production change or paired candidate
  was made.
- **G9 / IE20c pre-edit model.** [Mac samples](performance-baseline.md#g9--ie20c-small-dynamic-string-storage-pre-edit-evidence)
  isolate the joined string's individual allocation and free stacks. The
  experiment keeps the existing heap/page as owner and reserves one
  unpublished slot across the join's collecting polls. OpenJDK 25
  [makes TLABs parsable with filler objects](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/gc/shared/threadLocalAllocBuffer.cpp)
  at GC boundaries. Kagari's exclusive actor collector already sweeps
  small objects using page bitmaps, so it can preserve a private slot
  through a bitmap reservation without exposing an unfinished object to
  the tracer, Host, or VM locals. Keep the original individual writer for
  large joins and immortal literals.
- **G9 / IE20c retained for joins.** The [paired guard, instruction and
  assembly evidence](performance-baseline.md#g9--ie20c-page-backed-string-joins-retained)
  records 0.5488 against the frozen image (7/7 faster and disjoint), or
  0.8752 after normalization to the previous retained image's frozen
  ratio. All 45 guards passed. The activated small reservation remains
  private to a non-reentrant join and rolls back on an unsuccessful fill.
  Keep exact-layout allocation for bounded actors where the class stride
  would change the admitted size, and keep individual storage in other
  producers. No general string-construction migration is scheduled here.
- **G10 / IE03 pre-edit model.** The [certified-tail audit](performance-baseline.md#g10--ie03-certified-tail-restart-pre-edit-evidence)
  measures the duplicate prepared-table and current-body paths on
  `tail_recursion`. Keep the certificate at the verified word's prepared
  record, with the original call/entry polls and argument copy. Use the
  normal direct admission for observed calls, retained frames and body or
  destination mismatches. Fibonacci's two recursive calls are ordinary
  calls and serve as dispatch guards.
- **G10 / IE03 retained.** [Seven frozen-Mac pairs](performance-baseline.md#g10--ie03-prepared-self-tail-restart-retained)
  give 0.6282 on `tail_recursion`, all faster with disjoint process-median
  ranges, and 45 passing execution guards. The shared call path retains
  shape and fault admission for observed and retained frames. The
  unobserved same-image restart keeps its bases and skips both searches.
  The measured elapsed-time benefit is larger than the sampled PC-local
  contribution of the removed work.
- **G11 / IE17 table flattening skipped and frame trial withdrawn.**
  The [same-view samples and ARM64 trial](performance-baseline.md#g11--ie17-in-loop-interface-admission-withdrawn)
  put lookup below 2% on both witnesses, so the table stayed intact.
  The script-frame candidate reached 0.8632 and 0.5849 with all 45
  timing guards passing, but grew the common dispatch frame by 112
  bytes and introduced stack traffic. The assembly gate rejected the
  patch and production code was restored.
- **G12 / IE21 retained.** The [closure admission experiment](performance-baseline.md#g12--ie21-guarded-closure-frame-switch-retained)
  keeps a single validator for named and generated closures and one
  checked prefix bind. On cached admission success the loop resumes
  from the existing top frame. Retained leases, observation and a
  failed fast attempt use ordinary admission. All four targets and
  45 execution guards passed, with no growth of the dispatch stack.
- **G13a / IE02 checked struct fields retained.** [Mac pairs and assembly](performance-baseline.md#g13a--ie02-checked-struct-field-dispatch-retained)
  show 0.7855, 0.7863 and 0.4807 for the nested, flat and source-form
  field workloads, with all 45 guards passing. Checked field accesses
  share the ordinary implementation and resume directly on success.
  Faults take the full effect route. Reference writes retain the
  original Host check.
- **G13b / IE02 checked scalar arrays retained.** [Mac pairs and assembly](performance-baseline.md#g13b--ie02-checked-scalar-array-dispatch-retained)
  show 0.8612 on `array_i32_rw`, 7/7 faster, and all 45 guards
  passing. The same array checks serve both paths, with full effect
  dispatch on failure and existing Host checks on reference writes.
- **G13c / IE02 checked enum tags retained.** The [enum trial](performance-baseline.md#g13c--ie02-checked-enum-tag-dispatch-retained)
  shows 0.9634 on `enum_match`, 7/7 faster, and 45 passing guards.
  Runtime shares the checked ordinal operation. Payload access and
  the full tag fault path retain the original effect admission.
- **G13d / IE02 checked reference array reads retained.** The [read-only
  array comparison](performance-baseline.md#g13d--ie02-checked-reference-array-reads-retained)
  gives 0.9458 on `array_ref_rw` and 0.9472 on the Host-registered
  workload, both 7/7 faster. All 45 guards passed. The reference
  write, Host validation and Native call machinery keep their exact
  ARM64 instructions.

- **Retained IE10 slice:** exact link-selected `f64` add/mul, no wire change,
  record growth, new unchecked access or integer/widening guard removal. The
  [paired data](performance-baseline.md#ie10-experiment-1--link-selected-f64-add-and-multiply-retained)
  records 0.718 median paired time (7/7 improvements), 45 passing execution
  guard rows, separate linkage and process RSS, and distinct instructions in
  Release assembly. All timings are on the i9 fixture baseline, not the earlier
  i7 comparison. The remaining float loop is ~1.53× Lua.
- **Rejected IE09 slice:** absorbing an adjacent sole-use i32 literal move
  into existing immediate arithmetic cut 10,945 executed instructions on
  Fibonacci but gave only 1.9% paired median benefit, below the predeclared
  3% threshold. The [data](performance-baseline.md#ie09-experiment-2--absorb-adjacent-literal-move-rejected)
  includes the original guards and link diagnostics; remaining guards and RSS
  were not run after rejection. No prototype code remains. Release already
  coalesces some locals; a literal to an outgoing window needs separate verifier
  admission. The full 7/2 Fibonacci body is not a codegen-only promise.
- **Rejected IE02 scalar Cell slice:** direct checked scalar Cell access gave
  0.926 paired median time on the micro and 0.886 on forms (both 7/7 faster).
  Host reference array writes regressed to 1.092 (7/7 slower), exceeding the
  1.05 guard; the dispatch change was withdrawn. The [paired data and assembly
  evidence](performance-baseline.md#ie02-experiment-3--checked-scalar-cell-dispatch-rejected)
  separate the local gain from the guard failure; the cause of the latter is
  not isolated. Do not extend that patch to aggregate or array arms.
- **Retained IE08 reference-local slice:** Release reuses the exact local slot
  for same-block reads whose uses precede the next write to the local. Keep
  standalone expression observations, dedicated watch slots, and `None`/
  `Debug` placement. The [paired data](performance-baseline.md#ie08-experiment-4--coalesce-stable-reference-local-reads-retained)
  show that only `MoveRef` counts changed in the 29 micros. The five-reference
  call is at 0.620 and the reference array at 0.934 (both 7/7 faster); all 45
  execution rows pass. The outgoing-window and frame protocol did not change.
- **IE14:** a disposable scope probe confirmed the latch rejection on
  `byte_state` and `switch_dispatch`. Counter reads alone are not the blocker;
  `nested_loop` already has both fused tails. Do not merge distinct update and
  condition watch scopes merely to select `ForLoop`.
- **Rejected compact Fault trial:** the [layout, assembly and paired evidence](performance-baseline.md#ip13-experiment-5--move-fault-diagnostics-off-the-hot-return-path-rejected)
  confirms 32 → 16 bytes and removal of the recursive missed-inline reason for
  `Fault` itself. MSVC still uses a return buffer, and four Native-heavy forms
  regress by 8.0%–10.9% despite the faster field cases. No representation or
  constructor change remains. Isolate the Native success-path result join
  before retrying this design; do not infer register return from type size.
- **Mac G1–G13 campaign complete.** The [final 45-row
  report](performance-baseline.md#final-macos-match-against-lua-549)
  records the retained image and all remaining execution costs above
  1.5×. Each checked access family was measured separately. The
  [G13 stop boundary](interpreter-remediation-checklist.md#44-explicit-stop-boundary--do-not-execute-inside-this-goal)
  retains the open contract decisions and the other deferred runtime work.

Local validation for the retained change: source-free numeric None/Release
checks (including rounded multiply then add, NaN, signed zeros and existing
fault origins), bytecode numeric verification, runtime control, closure,
async/reload/debugger and public inspection witnesses, four local quality gates
and the benchmark driver tests. No new unsafe access requiring Miri. This
checkpoint does not complete the remaining schedules, isolated timing floors,
sampling or optimization across all workloads; full-workspace tests and CI
remain unrun.
