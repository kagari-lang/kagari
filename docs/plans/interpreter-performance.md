# Interpreter performance: open gates and stop conditions

## Status and authority

**IP12 is blocked.** IP13 reached its bounded stop, not general parity.
IP20 rejected both record fast paths and the text experiment. None of
these decisions closes BO04, BO08, cross-platform or full CI acceptance.
Use the [roadmap](../implementation-roadmap.md) for sequencing. This is not a
standing authorization to retry withdrawn changes. [Execution](../spec/execution.md),
[VM calls](../architecture/runtime/calls.md) and [scalar execution](../architecture/runtime/scalar-execution.md)
own current behavior. Measurements describe the named images only.

## IP12 — Integrated evaluation and handoff

The [integrated run](../performance/interpreter.md#ip12-lifecycle) passed ordinary
and source-form execution, setup and size checks. Matched interpreter time
was still 2.20–41.07× Lua. Unrestricted post-retirement collection failed
forward cancel, forward complete and random cancel. Pinning moved the miss
to random complete (**1.0512820513**, limit **1.05**). Keep both reports.
Admission and retirement passed; diagnostic teardown and reuse checks do
not waive elapsed-time failures. No change to the collector algorithm
was identified. Neither scheduler noise nor an intrinsic GC regression
has been established.

Before changing code, separate actual trace/sweep work and retained shape
from timer resolution, placement and background variation. Match the same
root populations, completion/cancellation orders, preparation and complete
teardown. Check the plateau and zero net requested bytes independently.
Predeclare how a new observation resolves the discrepancy. Do not rerun
the same candidate for acceptance, relax the limit or substitute a newer
collector, scalar loop, BO result or hot dispatch suite for the missing gate.

## IP13 — Compact dispatch and call protocol

The [measured alternatives](../performance/interpreter.md#dispatch-and-calls)
test a specific principle: resolve framing and operand facts at preparation,
not once per dispatch. Lua 5.4.9 [precall](https://github.com/lua/lua/blob/v5.4.9/ldo.c#L614-L643)
and [return](https://github.com/lua/lua/blob/v5.4.9/lvm.c#L1681-L1697)
reuse frame records. In Kagari a same-image transfer still needs checked
bank extents, exact origins, leases, roots and the original failure order.
Capacity reuse ends when the backing or applicable byte limit changes.
Prove the successful path and retain a checked handoff for growth, older
images, observation, reentry, suspension and traps. A raw bank pointer must
not survive any transition that can move its owner.

Require a measured benefit on calls, Fibonacci, direct, helper and interface
routes without losing the other guards. Compare actual executed events,
release assembly, frame and image bytes, preparation and steady timing.
Preserve the full original/forms/micro workload set for the historical
comparison, including the Host reference-array control. A prototype can
pass elapsed gates and fail on recurring spills. Do not infer a speedup
from fewer opcodes, lower sample weight or an isolated model.

### Decisions D2–D5

These were open when the G1–G13 campaign stopped. They are **not** an
implementation queue. Later policy changes must be distinguished from
permission to perform the original experiments.

- **D2 · IE06, entry Poll.** The proposal moved the debugger entry event
  to the first executable instruction, with one fewer stop. IP15 later
  retired the opcode under the [execution policy](../spec/execution.md#opt-in-execution-cancellation).
  Do not reintroduce it or treat this as approval to elide debugger entry,
  step or Watch behavior. Test first executable PC and exact fault location.
- **D3 · IE05, scalar initialization.** No removal of zero-fill based on
  assigned locals alone. Inventory all readers, including unwritten gaps,
  whole-bank copies, watch ranges, Native handoff, parking, restore and
  unwind. Prove initialization before any typed read or snapshot, including
  on error, or keep initialization. Do not conflate this with reference
  clearing. IE07 needs separate reference-heavy live-top attribution.
- **D4 · IE15/16, closure target and signature.** A layout change needs
  a heap and sweep design, charged size, precise capture tracing and lease
  release. Removing a signature comparison requires a complete proof across
  constructors, verification, raw ingress, reload and retained images even
  with a direct target. Keep identity, generation, capture arity and current
  named-call selection. Do not intern signatures across lineages on the
  strength of the rejected A3b comparison.
- **D5 · IE13, sealed reads.** Replacing a sealed `[T]` read or `String.len`
  call by a poll-free instruction removes a call checkpoint. A back edge
  does not preserve that event. Require a policy decision, exact official
  binding (not just receiver type), custom `Index` fallback, reference
  publication, UTF-8 byte length, checked bounds, blame and cancellation
  tests. An installed adapter shortcut does not grant a wire change.

### Stop boundary

Stop after G13. A dense record PC requires a coordinated migration of
locations, origin, branch, debugger and parked PCs. Do not retry compact
`Fault` before isolating successful `NativeOutput` spills. A proposed
single-register Win64 representation must fit eight bytes, preserve a
nonallocating allocation-failure path and pass strict-provenance Miri.
`Option`, `Result` and diagnostic policy belong to independent designs;
startup, GC mark indexing, structural epochs, multi-actor publication and
Host setters require separate workloads and approval. See [startup and
Host controls](../performance/startup.md) and [publication](../performance/runtime.md).

## Execution and numeric controls

IP14 changed driving to run until real suspension or completion, not
transfer slicing. IP15 separated allocation-driven GC from opt-in execution
cancellation. Preserve finite Native operation checkpoints and terminal
arbitration; an old combined-poll ablation is not permission to drop them.
IP16's direct checked remainder superseded IP13's constant multiplier.
For IP17–19 changes check normal completion versus `Never` in concrete
MIR, exact Await save/restore, and logical argument consumption separately
from root retirement. Exercise malformed source-free operands, suspended
chains, cold Future ownership, stale handles and synchronous reentry.

Keep typed numeric selection and bounded register/immediate experiments
within the verified domain. Sign, width, checked overflow, IEEE behavior,
shift bounds, read-before-write and precise source traps survive lowering.
Use the [numeric and entry controls](../performance/interpreter.md#dispatch-controls)
before retrying cursor, argument, conversion or enum changes.

### Plain Result and standard propagation

Ordinary `Err` is a value, not an implicit stack capture. Preserve the
selected `From` exactly once, its own trap site, and explicit stack capture
while frames exist. Do not restore diagnostic allocation from older P5
trials. Direct lowering and small managed-slot enums passed both pinned
comparisons. The three [pre-P1 regressions](../performance/interpreter.md#propagation)
remain unexplained; matching P1 does not resolve them. Keep DTO logical
fields distinct from physical tails, rooted inactive alternatives and
32-bit fallback coverage.

## IP20 VM data production

**Local decision, 26 December 2026.** Keep [packed BX01](host-bulk-exchange.md#ui-baseline)
and hold BX03.2 record registration. The [matched producers](../performance/records.md)
separate packet generation from Host validation and copying. Removing
12,502 temporaries missed the typed VM target and slowed packed words.
A per-label copy helped VM but lost badly on JIT. Neither result is a
universal verdict about value structs. The ordinary UI can omit `style`;
removing overwritten defaults on a queue could expose stale data there.

Retain the [product store test](../../crates/kagari-runtime/src/vm/tests/products.rs):
a failing indexed update reports the store PC, keeps the RHS effect and
leaves the row unchanged; a subsequent valid update works. Before any new
specialization require another workload with the same removable cost, or a
concrete way to avoid the per-label transition. Keep the 513-node control,
10,001-node target, actual JIT and packed words. No further VM or Core
specialization follows from this replay.

### IP20 validation

Use the [record protocol](../performance/records.md#ip20-validation). Require
at least 10% lower paired median VM time on the full typed update without
UTF-8 and independently on changing short and mixed labels. Limit VM load
and other execution to 1.05×; no added frame slots, retained bytes per
instruction or staging allocations. Check every packet independently.

## Verification and performance acceptance

Follow the [benchmark procedure](../../benchmarks/README.md#beforeafter-workflow)
without changing algorithms, sizes, result checks or semantic policies. Freeze old/new
ordinary images with the same harness, lockfile, features, profile and toolchain.
Use the fixed seven alternating process pairs, three warmups and eleven samples;
report paired ratios/ranges and investigate uncertainty without favorable reruns.
No builds, tests, allocation instrumentation or sampling overlap ordinary timing.

Use the existing 1.05 execution regression limit unless a stricter bound is declared
before the phase. Predeclare targeted benefit and setup/retained-memory limits from
IP08 evidence; no numerical gain is invented by this document. A ≤1.05 result alone
is not acceptance of an optimization with no demonstrated targeted benefit. If a
required gate fails, disclose it and diagnose the model before further local tuning.

Local correctness selects a small existing contract set for the affected boundary:

- Calls: argument/result admission, depth, frame isolation, overflow/trap cleanup,
  managed roots, synchronous reentry and generation-pinned generic/interface reload.
- Instructions: checked numeric domains, once-only evaluation and trap order,
  debugger logical positions, cancellation and owned resumption after Await.
- Collections: bounds, alias guards, structural revisions, custom Hash/Eq reentry,
  failure atomicity, enum provenance and source-free executable validation.

Also exercise actual native entry separately from fallback, stripped
admission, retained closures and Futures, cancellation and debugger
observation. Keep the affected local set focused. Full workspace tests
and exhaustive platform/backend/feature matrices belong to CI. Report
implementation, local correctness, unresolved timings, Lua comparison
and CI separately.
