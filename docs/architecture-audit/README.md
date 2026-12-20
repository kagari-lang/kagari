# Architecture audit from concrete types to execution

The review compares the H0 baseline `688ad383c` with `main` at `2a9b5244a`,
after incremental reload and HR7. The [roadmap](../implementation-roadmap.md#cross-layer-audit-follow-ups)
owns scheduling. The [explorer](../../tools/architecture-viewer/README.md#project-coverage-plan)
stays at P2 on its separate `a792f802e` snapshot.

## Priorities on main

### Address source reload scaling in HIR

The [mixed package investigation](../performance-baseline.md#mixed-package-scaling-and-import-resolution)
found a separate whole-catalog scan in import visibility. At 500k it
took 10.24 s within a 10.71 s isolated import solve. [01](../implementation-roadmap.md#incremental-build-follow-ups)
replaced the per-query scan with [a solver-local index](../../crates/kagari-hir/src/imports/resolve.rs#L30-L86).
Source reuse still rebuilds the graph. Path dependency enumeration and
snapshot reuse remain under 03. The A01.1 compiler scheduling finding
remains retired.

### Fix directory growth first

[A05.1](a05.md) still applies. [Header::read](../../crates/kagari-bytecode/src/wire/archive/header.rs#L179-L197)
reserves `count` full function records before reading the first identity.
[Input::count](../../crates/kagari-bytecode/src/wire/io.rs#L156-L185) proves
only that at least one byte remains per record. A truncated directory
can therefore request the full reservation even if the first entry fails.
Keep the count for forward references. Follow the existing list reader's
small, fallible initial reservation and grow after decoding each record.
Check a valid large directory, early truncation, allocation refusal and
cancellation. The allocation path is confirmed by inspection. Allocation
failure was not induced.

### Finish the Compact storage plan across its consumers

[A06.1–3](a06.md), [A11.2](a11.md) and [X3](cross-layer.md) belong to
[one existing plan](../native-execution-architecture-design.md#compact-verifier-storage-after-hot-reload).
The four paired outcomes in [the reproduction guide](evidence.md) repeated
on main, both directly and from encoded input. Await used a separate
Future provider. The values below describe these fixtures only.

| Storage | What happened on main | Required change before removing the guard |
| --- | --- | --- |
| 16 MiB expanded operands | 2,046 Switch uses passed. Use 2,047 failed even though every arm went to the same successor. | Share ordered layouts and offsets through dispatch. Resolve relative targets at each site and bound actual edge processing. |
| 64 MiB retained park records | 16,200 Await sites passed. 16,384 failed with a 32,768-slot reference bank. | Share equal sets and bound reconstruction and distinct dense results. Keep mandatory and debugger-only sets separate. |
| 32 MiB backward scratch | The current forward bitmap charge covers the same block count and at least the same width. This is a deduction, with no independent failure observed. | Bound live rows, predecessors and revisits before relaxing forward admission. |
| 32 MiB forward state | 8,191 blocks with 32,768 references passed. 8,192 failed without an Await. Reducing the bank to 32,704 passed. | Release linear-path state and bound dense joins **and downstream root solving**. |
| 32 MiB Watch scratch | Changing slot stride from 2 to 64 dropped all 2,560 watches. Both programs still verified and kept the return origin. | Index word changes, including alias and zero transitions. Bound seeks and keep product-wide optional fallback. |

The successful wide inputs produced local root maps using
[ProjectionFacts::prepare](../../crates/kagari-bytecode/src/native/jit.rs#L67-L113)
with JIT off and no mounted image. The [root solver](../../crates/kagari-bytecode/src/verify/roots.rs#L44-L111)
queues work one word at a time but allocates every block and word together.
For the rejected input, the lanes alone would occupy
`8,192 × 512 × 16 = 64 MiB`. This is a layout calculation. The rejected
input stopped before root preparation. Full loads and
[patches](../../crates/kagari-bytecode/src/patch.rs#L210-L226) need the same protection.

### Remove the hidden package ceilings at their owner

[A11.1](a11.md) remains independent of Compact. Default
[acquisition](../../crates/kagari-package/src/graph.rs#L20-L36) allows more
than the [source environment](../../crates/kagari-source/src/package.rs).
Constructing 4,096 independent packages succeeded and 4,097 returned
`PackageLimitExceeded`. With only two packages, 16,384 aliases succeeded
and 16,385 returned `EdgeLimitExceeded`. These probes stopped at environment
construction. Review fresh construction, lookup projection, owner insertion
and default imports together. Count actual inserted edges with checked
arithmetic, make growth fallible where supported and poll long walks.
Preserve explicit caller policies, closed endpoints, conflicts and cycle
checks. Compare a shallow star and many aliases to one package on both
fresh and incremental paths.

## Smaller changes with a narrow proof

| Evidence on main | Change to evaluate | Boundary and check |
| --- | --- | --- |
| [A02.1](a02.md) · [FunctionLowerer::new](../../crates/kagari-compiler/src/source/lower/state.rs#L151-L199) | Request each authored parameter's physical type once instead of three times and its semantic type once instead of twice. | Keep both loops and their error order. Count planner calls and compare generic parameters, captures and invalid types. |
| [A04.1–2](a04.md) · [Struct emission](../../crates/kagari-compiler/src/bytecode/compact_emit/function.rs#L694-L726) and [closures](../../crates/kagari-compiler/src/bytecode/compact_emit/function/closures.rs#L55-L94) | Reuse verified initializer coverage for the same layout and borrow the closure signature suffix. Compare scatter with sorting separately. | Preserve source evaluation order, declaration order, capture carriers, bank placement and independent Compact admission. Check a reversed initializer and captured cells. |
| [A08.1](a08.md) · [Artifact entry](../../crates/kagari-runtime/src/vm.rs#L479-L558) | HR7 shares sizing and execution. Result lookup still resolves the slot via `body_index` before `run_current` calls `direct_target` again. Use one prepared target within this adoption. | Compare returned types, early fault locations and cancellation. Never carry it across a callback or adoption. |
| [A09.2](a09.md) · [Task admission and resume](../../crates/kagari-runtime/src/vm/driver.rs) | Pass the checked root slot to cold preparation and the computed chain requirements to immediate [restore](../../crates/kagari-runtime/src/vm/parking.rs#L111-L145). | Keep the typed root alive, later claim, current image comparison, stack checks and fallible reserve. Compare deep chains across adoptions and failed dispatch cleanup. |
| [A11.3](a11.md) · [URI handoff](../../crates/kagari-runtime/src/code/preparation.rs#L37-L56) | Drop repeated [clipping](../../crates/kagari-runtime/src/code/symbols.rs#L28-L42) only for documents that passed [admission](../../crates/kagari-bytecode/src/verify/origins.rs#L28-L41). | Direct and wire probes kept a multibyte URI at 4,096 bytes and discarded the manifest at 4,097. Verify linked labels on complete and patch paths first. |

## Changes that need evidence or consumer migration

- **Compiler and MIR** · [A01.2–3](a01.md), [A02.2–3](a02.md) and
  [A03](a03.md). Count closed-type and parent conversions before changing
  substitutions. Keep canonical multi-binding order. Coordinate instruction,
  span and scope moves at the block owner when touching these edits. For
  [point facts](../../crates/kagari-mir/src/verify/analysis.rs#L371-L392),
  compare deriving logical roots from liveness and frame types with saving
  a second set. Include the public accessor, trace and tests. Measure
  pre-edit lifetimes and dominance work separately. Preserve malformed
  input rejection, final verification and physical root maps.
- **Archive and Native** · [A05.2–3](a05.md), [A06.4](a06.md) and
  [A10.2–3](a10.md). Count inspection-only strings and relocation walks.
  Partial relocation cannot prove a complete scan. Measure [group input
  clones](../../crates/kagari-bytecode/src/verify/groups/assign.rs#L58-L85)
  for all-external placements and [graph copies](../../crates/kagari-codegen/src/compact/graph.rs#L302-L348)
  for unchanged bodies. Check standalone Cranelift poll and guard reuse
  against the exact final body. Keep rollback, distinct placements, fallback
  and independent object admission.
- **Runtime** · [A08.2](a08.md), [A09.1](a09.md) and [A12](a12.md).
  Measure actual Native selection and array codec lookups. At
  [parking](../../crates/kagari-runtime/src/vm/parking.rs#L257-L286),
  count Host graph visits for exact Watch aliases. Only a completed
  decision for one root within a single capture could be shared. Overlapping
  graphs can have different borrow eligibility. Preserve each saved index.
  Compare [Buffer prefix](../../crates/kagari-runtime/src/vm/native/buffer.rs#L259-L299)
  occupancy by chunk with per-element reads after the storage owner settles.
  Check out-of-range precedence, a hole inside capacity, cancellation and
  reacquisition after GC. For [array emission](../../crates/kagari-compiler/src/bytecode/compact_emit/function/arrays.rs#L214-L249),
  prove exact slot assignment before simplifying semantic comparisons.
- **Other limits** · [A11](a11.md) is a selected historical inventory.
  Revisit Host contract prefix accounting and dictionary amplification
  with measured growth at the decoder. Keep representation and arithmetic
  bounds, recursion and convergence controls, Host policy, stack headroom,
  cancellation and specified faults. Optional optimization budgets can
  decline work. Mandatory verification must report failure.

## Superseded findings

| Original claim | Current implementation and residual scope |
| --- | --- |
| [A01.1](a01.md) · three whole-module sweeps per round | [Scheduling](../../crates/kagari-compiler/src/source/program/scheduler.rs#L164-L274) now passes processed owners to [discovery](../../crates/kagari-compiler/src/source/program/discovery.rs#L145-L170). Cold initialization and header changes still have their own costs. |
| [A07.1–3](a07.md) · full successor preparation, duplicate identity tables and a separate Native call scan | [Reload](../architecture/runtime/reload.md) shares exact units and prepares supplied bodies. [Slots](../../crates/kagari-runtime/src/code/slots.rs) use the installed directory or fixed catalog. [Relocation](../../crates/kagari-runtime/src/code/native.rs#L185-L198) records Native member exposure. Keep publication and authority checks. |
| [A10.1](a10.md) and X6 · an image-sized vector per tier request | [Selection](../../crates/kagari-runtime/src/compact/jit/tier/selection.rs#L66-L157) checks the root first, builds local inputs and records original addresses. Keep stale checks at publication. Initial image preparation and high fan-out are separate measurements. |
| A03.4 and A05.4 · documentation drift | [MIR compaction](../architecture.md#bounded-flow-debug-availability-and-mir-deletion) now describes cancellation. The [layout example](../architecture.md#simpler-ownership-and-resource-limits) describes shared operand types. |

## Validation scope

Seven focused library tests passed at `2a9b5244a` across Source, Bytecode,
Compiler and Runtime. They cover lookup limits and conflicting defaults,
archive cancellation, two Await/Watch cases, converging worklist demands
and dense JIT selection with recycled addresses. The paired probes above
reuse the [H0 inputs](evidence.md) with current JIT-disabled projection.
A temporary driver linked the current workspace test-profile libraries
on Windows x64. The URI replay used a multibyte final character.
The backward implication is analytical. No throughput, peak RSS, full
workspace or other platform result is inferred.

## Reading the baseline

The [cross-layer traces](cross-layer.md), [original evidence](evidence.md)
and chapters below describe H0, with an explicit H1 comparison. Historical
source and design links pin that revision so removed files and line ranges
remain meaningful. For offline reading use `git show 688ad383c:<path>`.
The older priority labels apply to that revision.

## Review map

Four batches covered ten subsystems and two cross-cutting questions.
Each chapter pairs an implementation flowchart with a data relationship
diagram. The two overview diagrams connect the chapters. The last column
identifies the step that makes the route harder to follow.

| Batch | Chapter | Where the reader has to switch context |
| --- | --- | --- |
| 1 | [A01 · Concrete types and specialization](a01.md) | Local demand queues feed module sweeps. Deduplication and recursive growth have different owners. |
| 1 | [A02 · MIR construction](a02.md) | One parameter crosses the planner five times. Operations and origins travel separately. |
| 1 | [A03 · MIR verification and optimization](a03.md) | Point facts outlive some consumers. Changes to edges invalidate a different set of facts from value edits. |
| 2 | [A04 · Compact emission](a04.md) | Source evaluation order, layout order and bank placement meet in aggregate staging. |
| 2 | [A05 · Files and relocation](a05.md) | The same record bytes acquire different targets through supplier maps. Inspection work leaks into loading. |
| 2 | [A06 · Compact verification](a06.md) | Scratch, saved output and an optional diagnostic index fail in different ways. |
| 3 | [A07 · Installation and publication](a07.md) | Local IDs become stable slots. A valid draft can lose a publication race. |
| 3 | [A08 · Synchronous VM](a08.md) | Ordinary selection, retained execution, stack checks and Host reentry have different lifetimes. |
| 3 | [A09 · Futures and GC](a09.md) | A suspended caller retains code. A resumed inner call may select a newer body. Watch-only reachability adds separate retention decisions. |
| 4 | [A10 · Native SSA, JIT and AOT](a10.md) | Batch membership, compilation dependencies, physical placement and publication diverge. |
| 4 | [A11 · Resource limits](a11.md) | Similar constants govern validity, optional work, representation and explicit Host policy. This is a selected inventory. |
| 4 | [A12 · Array and Buffer proofs](a12.md) | Capacity can be known while occupancy remains mutable. Allocation can trigger collection between inspection and copying. |
