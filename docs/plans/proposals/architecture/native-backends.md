# 12 · Native ABI, transitions and backends

## Status and links

**Candidate design, not a change to the shipped ABI.** Source baseline `abde5a652`.
[Overview](../architecture-overview.md) · [Current native execution](../../../architecture/native.md) ·
[Backend contract](../../../spec/codegen-backend.md) · [JIT](../../../spec/jit.md) · [AOT](../../../spec/aot.md)

**Decision to test:** share a per-use physical contract, not a machine builder.
Require the producer to reconcile that contract with the code it actually delivers.
Runtime admits a small immutable result, not the producer's analysis or linker.
[11](native-optimizer.md) owns transformations; [native calls](../native-call-abi.md)
own the selected but deferred transfer protocol. [07](execution-engine.md) and
[07a](execution-data-model.md) own execution order and live storage. Until joint
cutover, [complete pending publication](../../../spec/execution.md#optimized-synchronous-calls)
remains mandatory. No change to the Native or LLVM work order.

## Goal and non-goals

A parser keeps `parse()` alive across `plugin()` in `emit(parse(), plugin())`.
A missing private target can turn `plugin` into an interpreted call that grows
both banks, collects, commits a write and fails. Changing only the call opcode
loses the first result's protection. Restarting the parser repeats input and the
write. Plan the real exit before placement; preserve the write, report the fault
and skip `emit`. A tool deploying the same program should need no compiler.

Scope: synchronous Cranelift JIT, Reloadable Cranelift AOT and Static LLVM AOT.
No portable native IR, public C interface, native sandbox, mandatory compilation,
deoptimization, suspended machine stacks or assumption of equal coverage.

## Key decisions and invariants

### 1. Three producers, three different proof boundaries

| Route today | Evidence available | What it cannot establish |
| --- | --- | --- |
| [Cranelift JIT](../../../../crates/kagari-codegen-cranelift/src/jit/compact.rs) | [Plan](../../../../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs) chooses local edges and reachable imports. C adapters and private `Fast` cores have distinct bounds. `reserve_children` adds the largest reserved **core** before `finalize_definitions`; addresses follow finalization. | Scheduled edges and [veneer reach](../../../../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs) are not a post-fixup inventory. A public adapter's address or size is not the private target. |
| [Cranelift object](../../../../crates/kagari-codegen-cranelift/src/object.rs) | SDK specializes eligible Core uses. Independent workers must cover every projected row, reject external text relocations and emit standalone context calls. One publisher orders the sparse table. [Product::link](../../../../crates/kagari/src/program/aot.rs) hashes the DLL and keeps object bounds. | No linked JIT graph and no LLVM-style text reconciliation. A matching digest cannot justify adding cross-object private edges. |
| [LLVM module](../../../../crates/kagari-codegen-llvm/src/lib.rs) | `Unsupported::Interpret` rolls back unsupported bodies before tools run. [Win64 reconciliation](../../../../crates/kagari-codegen-llvm/src/win64.rs) matches selected exports, fixed frames, stack reports, unwind extents, constants, probes and surviving local calls. | [COFF references](../../../../crates/kagari-codegen-llvm/src/win64/text.rs) do not enumerate indirect context calls or identify their live inputs. The trusted lowering still owes those. Static prohibits updates, not callbacks or interpreted children. |

Two source findings motivate the split, not performance claims:

- Both offline graphs are `Rebindable`. [Object extraction](../../../../crates/kagari-codegen/src/compact/graph.rs)
  releases analysis and passes `has_polls`; [standalone lowering](../../../../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs)
  starts with default guards. [LLVM](../../../../crates/kagari-codegen-llvm/src/function.rs)
  reads `facts.guards`. A dominating unsigned `i < a.len()` can reach
  [`checked_index`](../../../../crates/kagari-codegen/src/compact/physical/access.rs)
  with different evidence. This does **not** prove an extra machine branch.
- [Schedule and Function::offline](../../../../crates/kagari-codegen/src/compact/physical/call.rs)
  tie cycles to frame exposure and can make a whole caller physical for one
  missing core. Then [LLVM direct](../../../../crates/kagari-codegen-llvm/src/function/abi.rs)
  routes even hot scalar `step` through Runtime if cold `explain` lacks a core.
  Separate eligibility per edge, but keep the existing conservative route until
  a mixed caller pays for its adapter, exits and actual stack peak.

### 2. One handoff with three lifetimes

Candidate internal shapes, not three serialized copies. Extend `Schedule`,
`Handoff` and [Exec image storage](../../../../crates/kagari-exec/src/jit/image.rs).
Use owner-local indices and slices into flat tables; names below denote roles.

```text
Codegen, until lowering of this variant
  FunctionPlan { input, variant, signature, uses, consumed_facts }
  Use { origin, arm, route, inputs, result, live, exits, stack_rule }
  Route = Exact(core) | Guarded(test, hit, miss) | Runtime(operation)
  StackRule = Include(target) | Check(binding) | Audited(helper)
Target, until final link and reconciliation
  Fragment { symbol, role, extent, local_peak, transfers }
  Transfer { use_id, offset, kind, destination, held_bytes, check_witness }
Exec, with the code allocation
  Entry { variant, ingress, signature, peak, sites, dependencies }
  Site { origin, operation, transport, exposure, continuation, cleanup }
```

- **Plan.** Input means a checked wire body in one request, not a stable slot.
  Variant separates general/current, core and adapter. A use distinguishes
  copies, arms and slow exits even at the same word. Refer to final SSA values,
  exact [08 transport](object-and-value-model.md), ordered handoff and successor
  obligations, not target registers. Record the consumed facts even for a fold
  with no residual call. No mutable installation or provider selection in Codegen.
- **Evidence.** A fragment is a physical code range, not necessarily a Script
  frame. Include generated adapters, veneers, probes, libcalls and cold stubs.
  Map synthetic transfers to a checked purpose and owner, not an invented word.
  The target owns the convention, spills, fixups and check witness. Drop raw
  reports, offset joins and reverse stack edges after checking, not at actor exit.
- **Product.** Keep only callable endpoints with their bounds, signatures,
  Runtime-visible sites and assumptions. Use [Exec](../../../../crates/kagari-exec/src/jit.rs)
  indices for layouts, origins and shared inline chains. No compiler values,
  register numbers or mutable cursors. A private target need not be public.
  Keep its metadata reachable from its callers. Keep diagnostic ranges separate:
  optional profiler positions cannot be the only record of a required site.
- **Binding.** Installation freezes artifact-local identities and requirements,
  not invocation environments. At ingress or checked dispatch resolve the actual
  variant, leased selection, descriptors, provider and type environment against
  those requirements. An unchanged [v1 factory](linking-and-code-management.md)
  invoked under v2 captures v1 code with v2 descriptors; under v3 its ordinary
  calls use v3 slots. Resolve [07a's `SiteKey`](execution-data-model.md#3-segment-starts-not-per-call-links)
  from that ingress and pinned view, never the latest slot. A private import
  names its definition in that artifact, not a public dispatch row. Use a real
  boundary if the binding cannot be recovered.

### 3. Freeze the actual route before placing values

1. Start with [checked final bodies](../../../../crates/kagari-codegen/src/compact/graph.rs)
   and the backend's supported operations, contracts and binding mode. Keep
   [sparse request coordinates](../../../spec/codegen-backend.md#preparation-installation-and-execution):
   only the prefix below `target_end` can publish JIT roots. Imports can supply
   private implementations or facts. Missing coverage is not malformed input.
2. Resolve alternatives against actual target availability. Include every guard
   miss, helper and failure successor. A declined core removes that candidate;
   recompute affected callers through recursive groups until stable. Only remove
   choices in this pass; no speculative re-promotion loop. If the work budget
   expires, use a separately checked conservative plan or decline optional work.
   Never let a stale emitted caller survive a changed callee contract.
3. Apply the [ABI's effect and liveness rules](../native-call-abi.md#1-decisions-at-each-transfer)
   to this graph. Keep collection, inspection, failure and stack cuts distinct.
   A recursive scalar search can require a check but no roots. A leaf with a
   collecting miss can need roots without any private child. Derive the site
   and consumed dependency slices now; recheck rewritten outputs, not Sema.
4. Lower using [Emit](../../../../crates/kagari-codegen/src/compact/physical.rs)
   and [Memory](../../../../crates/kagari-codegen/src/compact/physical/memory.rs).
   Share exact index, commit and barrier order (a queued array can dirty another
   card). Keep [placement costs](../../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/roots/placement.rs)
   local. Export a proven per-use guard only if its inputs and lifetime survive
   the handoff. Do not copy the analysis graph into the object worker queue.

**Reject a universal builder prerequisite** for [CG03](../shared-codegen.md).
A mock can check ordering, not a frame. Don't mechanically translate memory
hints: [LLVM](../../../../crates/kagari-codegen-llvm/src/function/memory.rs) gives
`Unaligned` and `Elements` the same TBAA class. Alignment, disjointness and
stability over reentry are different facts. At each stop require initialized
homes on every predecessor, visible bank writes, fresh bases and reloaded live
references on every resumable successor. Check failure/cleanup paths too.
Prove this in the trusted lowering and transformed control flow; neither an
address range nor a root count proves initialization or alias safety.

### 4. Close the evidence after layout

Use [JITLink's post-fixup distinction](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.8/llvm/include/llvm/ExecutionEngine/JITLink/JITLink.h#L1871-L1889):
assigned addresses still precede stub elimination and applied relocations.
[LLVM stack maps](https://llvm.org/docs/StackMaps.html) locate requested values
but do not check ID uniqueness or supply language identity. Use neither debug
info nor a copied plan as independent evidence. No new map walker.

- Freeze identity-sensitive boundaries after shared expansion. For LLVM use
  `noinline` and `notail` where necessary, disable folding of distinct entries
  and check the result. These switches alone cannot prevent duplication or
  prove correspondence. Preserve today's allowed scalar core elimination when
  no physical identity is owed. Otherwise require a validated transformation
  mapping, rebuilding affected uses and proofs, or decline that optimization.
- Join each required use to its final implementation and each actual transfer
  back to a use or audited synthetic operation. Distinguish a proved empty set
  from absent evidence. Check section ownership, non-overlap, extent, offset,
  instruction kind, relocation addend, exact entry (including adapter vs core),
  signature and site operand. Reject orphan, duplicate, interior and unresolved
  targets. Multiple physical copies need distinct sites when observable.
  For example, pair a slow callback's final call offset with its explicit site
  operand and the successor that tests status before reading the result. A
  missing status branch cannot be excused by an intact relocation. Where bytes
  alone cannot recover data flow, require the emitter's checked path through
  lowering and a preservation guarantee for each later pass, or refuse the route.
- **JIT:** retain placement labels and relocation records through finalization;
  reconcile the final target or a bounded transparent veneer before constructing
  the unsafe image. For indirect edges require a dominating check of the same
  pinned endpoint and full contract, including cursor mask, with no reload of
  the target between check and branch. Unknown inserted call or opaque fixup:
  no new private route. Check x64 and arm64 independently.
- **Reloadable AOT:** keep standalone calls through the context, stable sparse
  publication and Core requirements. Before expanding coverage require an
  object-to-linked-range check including table relocations, code and constants.
  Do not borrow LLVM's unwind assumptions or infer local binding from co-location.
- **Static AOT:** keep the pinned [LLVM toolchain](../../llvm-aot.md#toolchain-and-target),
  exact output consumption and linked DAG walk. Preserve callback identification
  in lowering; no new indirect private edge, unchecked cycle, dynamic frame or
  unaudited helper. A changed linked call requires new site *and* stack evidence.

For a fixed frame let `local(f)` be deepest local reach from caller pre-call SP,
including transient probes and safe exits. `held(e)` is the distance from that
same SP to the next pre-call SP, including outgoing space. On the final graph:

```text
peak(f) = max(local(f), max over included edges e of held(e) + peak(target(e)))
```

Count each linkage once. Fold audited helper reach into local cost, excluding
only the separately reserved Runtime margin. A checked edge cuts the recurrence
only with [pre-prologue proof](../native-call-abi.md#2-private-calls-and-physical-stack-admission)
including SP drift and the refusal path. Resolve its endpoint and bound after
layout. Reject remaining cycles by iterative leaf removal, counting repeated
edges. Checked arithmetic throughout. A conservative `local` in place of `held`
is safe if it covers the whole adjustment; a transient probe need not stay live.
[Cranelift](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/cranelift/codegen/src/machinst/abi.rs#L2424-L2445)
also accounts for setup before the next check. An IR entry test can be too late.

**Baseline to beat.** Today [invocation](../../../../crates/kagari-runtime/src/vm/jit.rs)
converts spare headroom to machine credit using the larger of the image's
largest frame and eligible export peak. [Packed lanes](../../../../crates/kagari-exec/src/jit.rs)
also encode storage and permission. With 64 KiB usable after reserves and a
128 KiB unrelated frame, that division buys no pending child, even a 1 KiB one.
Test a per-endpoint check against that case and a uniform tiny recursion where
extra checks may lose. Don't remove permission checks or charge machine bytes
against Scratch. Keep the conservative baseline until the replacement is proved.

### 5. Admit and retire one coherent product

| Boundary | Checks and action |
| --- | --- |
| Preparation | Unsupported optional coverage can leave a hole **before** freezing. Preserve Cranelift object's all-projected requirement. Corrupt evidence, overflow in required bounds or failed finalization reject the product, not just a row. Cancellation discards staging. Never downgrade invalid output to `Unsupported`. |
| JIT installation | Extend [image validation](../../../../crates/kagari-runtime/src/compact/jit.rs): check coordinates, variants, private destinations, sites, layouts and dependency references. Recheck destination predecessor and publication budget at commit. Publish code, selectors, bounds, reverse dependencies and cutoff together or none. `require_jit_entry` governs preparation. |
| AOT deployment | [SDK](../../../../crates/kagari/src/aot/compact.rs) checks policy, exact KBC and mode-bound image digests; [Bytecode](../../../../crates/kagari-bytecode/src/native/bundle.rs) checks sparse coordinates and eligibility before opening. Resolve every export, authorize all imports and filter Core-dependent rows before [required coverage](../../../../crates/kagari-runtime/src/code/aot.rs). `AllowFallback` never rescues a malformed bundle. |
| Invocation | [Runtime](../../../../crates/kagari-runtime/src/vm/jit.rs) freezes visibility, checks exclusions, retained eligibility, sticky failure, dynamic authority, Scratch and actual thread headroom. Use one selected address/bound pair. Reprobe on reentry. Observation without machine capability and AOT scheduling stay interpreted where permitted. |

**Deployment choice.** Keep `aot-load` compiler-free with defaults disabled.
At cutover extend the [manifest](../../../../crates/kagari-exec/src/native_bundle.rs)
with indispensable address-free site/contract slices. Require one trusted
producer association after final link: **exact checked bytecode identity,
effective cancellation, target, Runtime/helper ABI and build contract, update
mode, canonical sparse rows, site and contract slices, exact native image**.
Before opening, match the entire tuple, not independent file matches or a
pairing inferred from candidate declarations. Specify this before implementation.
Preflight counts, ranges, words and owners; retain the DLL's Core flag. Resolve
pointers only under lease. Correspondence does not establish producer trust:
unsafe loading still requires trusted code, bounds, dependencies and immutable
paths through release. No compiler or machine reconciler in the host.

**Miss versus fault.** A private miss may pass evaluated inputs to normal
admission. A fitting general implementation can replace an oversized current
one before entry. Missing optional code permits VM import only for compatible
inputs. If selected machine alternatives all fail headroom, report native
exhaustion, not VM fallback. No replay after entry. Static rejects all updates;
`RequireEntry` rejects scheduler entry and bytecode successors, not interpreted
internal callees. Reloadable fallback preserves exact old bodies and current
ordinary calls without starting a JIT.

**Invalidation is not release.** Like [HotSpot registration](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/ci/ciEnv.cpp#L1038-L1046),
check dependencies again at installation. Follow [06](linking-and-code-management.md)
for races: discard predecessor work if the patch wins. If publication wins,
include its consumers in invalidation. Follow private evidence in that image,
not the public row for the same body. Adding inspection under `A → B → C`
can revoke A even with identical types and zero roots. Pin code, site slices,
layouts and providers through last cleanup. Remove stale selectors immediately
from the successor; refund shared text/tables once after the last reader,
including sibling views and retained DLL bodies. No per-call ownership graph.

### 6. Independent control and its limits

Standalone Rust model (`backend_admission.rs`):

```text
rustc --edition 2024 --test -D warnings benchmarks/tools/backend_admission.rs -o target/backend_admission_tests.exe
target/backend_admission_tests.exe
```

A separate byte interpreter follows `E8 rel32`, simulates SP and returns without
plan, reports or peak solver. All 1,024 forward graphs × two layouts × five
entries agree at exact fit and refuse one byte short. A 40-byte caller probing
4,096 and calling an 8,232-byte child peaks at **8,288** including linkage.
Swapping calls preserves the peak. Swapping the directory rows too can make
both displacements agree; check a non-relocated `mov` immediate against the
frozen fragment ordinal independently. Real emitters need comparable identity
from trusted placement through fixups, not literal markers in deployed code.

Same-shape builds returning **41** and **42** each match their producer tuple;
neither mixed bytecode/image pair does. This models exact equality only, not
how the trusted association is conveyed. Synthetic sites and a closed grammar:
no native execution, PE parsing, real probes, branches, checked recursion,
helper margin calibration, GC, ABI or performance proof.

## Remaining steps and acceptance

1. **Prove without changing routing.** Compare derived obligations against
   [private calls](../../../../crates/kagari-codegen-cranelift/src/jit/compact/tests/calls.rs),
   [sparse COFF](../../../../crates/kagari-codegen-cranelift/src/object/tests.rs) and
   [linked LLVM frames](../../../../benchmarks/examples/llvm_ir/tests/windows.rs).
   Mutate one relocation, site, cursor mask, unwind extent or bound at a time.
   Require rejection at its owner with no partial publication. Add real shallow
   stack, large cold frame, checked recursion and stale-worker controls.
2. **Cut over by contract, not by emitter convenience.** Amend affected specs,
   invalidate disposable products and migrate all participating consumers under
   the [ABI gates](../native-call-abi.md#remaining-steps-and-acceptance). Replace
   pending PCs, credit and publish/finish together, never dual-publish. Preserve
   [pending cases](../../../../crates/kagari/tests/compact_jit/pending.rs) and the
   [14 KiB package oracle](../../../../crates/kagari/src/aot/compact/tests.rs): fail
   at `consume` for 2048, then 42 for 1024 on the same actor. Require real
   compiler-free Windows DLL runs, nested GC, both entry policies, retained
   closures and [last-reader refund](../../../../crates/kagari-runtime/src/compact/jit/tier/tests/publication.rs).
   Ignored LLVM tests, IR and cross-link alone do not close deployment.
3. **Price optional changes separately.** Hold stripped input, checks, collector
   and inlining fixed. Vary guarded walk vs wrong receiver, cold sibling coverage
   and retained-loop recovery independently. Count final checks, actual routes,
   spills, stack refusal, publication traffic and text/site bytes per variant.
   Keep general/rebound recovery: [reclamation](../../../performance/runtime.md#native-compilation-targets)
   moved first use from 23.45 to 46.95 µs despite similar warm times; that was
   not a deletion trial. [Offline release](../../../performance/scale/backend-startup.md#offline-handoff)
   freed 3.94 MiB immediately, not at process peak. Bound stack solving to linear
   work and scratch in emitted fragments plus edges after indexing; measure
   sorting, link, load, first call, warm, edit tails and residual bytes separately.
   Reject shifted cost or individual cliffs under the [Native scorecard](../../native-execution.md#scorecard)
   and [scale gates](../../native-execution.md#large-project-acceptance).
