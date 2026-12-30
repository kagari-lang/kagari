# 12 · Native ABI, transitions and backends

## Status and links

**Candidate design, not a change to the shipped ABI.** [Measurement A](../../../performance/architecture/native.md#ranked-experiments).
[Overview](../architecture-overview.md) · [Current native execution](../../../architecture/native.md) ·
[Backend contract](../../../spec/codegen-backend.md) · [JIT](../../../spec/jit.md) · [AOT](../../../spec/aot.md)

Test a per-use contract against actual emitted code, not a shared builder.
[11](native-optimizer.md) owns transformations; [native calls](../native-call-abi.md)
own the deferred protocol. [07](execution-engine.md) and [07a](execution-data-model.md)
own execution order and storage. [Full pending publication](../../../spec/execution.md#optimized-synchronous-calls)
remains mandatory until joint cutover. No change to Native or LLVM work order.

## Goal and non-goals

Preserve roots, effects and fault order across synchronous Cranelift JIT,
Reloadable Cranelift AOT and Static LLVM AOT. No portable native IR, public
ABI, sandbox, deoptimization, suspended stacks or assumed coverage parity.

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
but do not check ID uniqueness or supply language identity; on Win64 LLVM's
callee-saved `rbp` layout also violates Cranelift's FP-chain formula, so LLVM
AOT keeps its independent fixed-frame path rather than sharing a physical stack
walker with Cranelift JIT. Use neither debug info nor a copied plan as
independent evidence.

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
- **JIT:** retain placement labels, mandatory site inventory and relocation
  records through finalization; reconcile the final target or a bounded
  transparent veneer before constructing the unsafe image. For indirect edges
  require a dominating check of the same pinned endpoint and full signature
  contract (no v1 cursor-mask variants), with no reload of the target between
  check and branch. Unknown inserted call or opaque fixup: no new private route.
  Check x64 and arm64 independently.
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
layout. Reject residual cycles by iterative leaf removal, counting repeated
edges with checked arithmetic. After indexing, bound stack solving work and
scratch to **O(fragments + edges)**. Measure sorting and linking time and peak
scratch separately. Conservative `local` may replace `held` if it covers the
whole adjustment; a transient probe need not stay live.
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

**Miss versus fault.** Follow [07](execution-engine.md): retry only before entry with
compatible evaluated inputs. All selected machine routes failing headroom means
native exhaustion. Static rejects updates; `RequireEntry` rejects scheduler entry
and bytecode successors, not interpreted callees. Reloadable fallback keeps
exact old bodies and current ordinary calls without starting a JIT.

**Invalidation is not release.** Like [HotSpot registration](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/ci/ciEnv.cpp#L1038-L1046),
recheck dependencies at installation. Follow [06](linking-and-code-management.md) for
publication races and last-reader refunds. Adding inspection under `A → B → C`
can revoke A even with identical types and zero roots. Remove stale selectors
from the successor; pin code, sites, layouts and providers through cleanup.

### Trial design

Compare [both JSON sites](execution-engine.md#trial-json-token-exits) in Cranelift JIT. The
[32.6% publication and 28.7% Native groups](../../../performance/architecture/native.md#independent-stacks-on-the-ordinary-worker) are samples, not savings.
Fix signatures, stack checks, staging and [short hits](../../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/text.rs).

**C is forbidden through production invocation.** [Execution](../../../spec/execution.md#optimized-synchronous-calls)
and [Exec's unsafe entry contract](../../../../crates/kagari-exec/src/jit.rs#L1835-L1852) require full
publication. Use a non-deployable harness with a distinct unsafe entry, callback
contract and [collector root provider](execution-data-model.md#token-stop), never a flag on
`JitCode::invoke` or a production image. Without those proofs run A/B only.

| Arm | Same evaluated slice and allocating miss |
| --- | --- |
| A · shipped | [Invocation::helper](../../../../crates/kagari-runtime/src/vm/jit.rs) materializes any pending chain, then [call_from_jit](../../../../crates/kagari-runtime/src/vm/jit/call.rs) uses the linked operation and ordinary banks. |
| B · adapter control | Keep full publication. Use a bounded Runtime view (leased site, receiver home, two offsets, result home) over published storage. Share the installed checks, range, builder, copy and exit logic with C. Price B−A separately. |
| C · publication only | Before consuming pending state, resolve [11's final maps](native-optimizer.md#slice-exit-proof) along the actual PC chain. Use the same view over [07a's dense roots](execution-data-model.md#token-stop). Compare C−B within matched routes. |

C excludes inspection, reentry, implicit top-frame access, pending Guard cleanup,
original bank growth and unproved [return reloads](native-optimizer.md#slice-exit-proof).
Unsupported chain or optional reserve miss: choose full before transfer. Reject
malformed evidence. [Faults](execution-engine.md#trial-json-token-exits) restore exact sites without replay.

**Private success.** Take and reset both `inputs` descriptors; retire the whole
outgoing window including surplus roots and staging. Preserve private depth,
root offset and initialized ancestor PCs. Restore the [shared prefix](../../../../crates/kagari-exec/src/jit.rs#L1436-L1495)
to the last published frame (`JitBanks.pending = 0`, renewed bases and heap
access). Children always report `renewed_capacity = INACTIVE`, even if Scratch
still looks like the outer frame. Never reset private depth or finish an
unpublished child. Test immediate private return and a [zero-input call](../../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/operands.rs#L158-L169)
that writes no descriptor, publishes the right chain once, then returns.

### 6. Independent control and its limits

[Topic 12](../../../../benchmarks/tools/backend_admission.rs) independently interprets synthetic `E8 rel32`.
Swapping calls **and** rows can preserve displacements and peak; require frozen
identity and reject mixed 41/42 products. No GC, machine probe or deployment proof.

## Remaining steps and acceptance

1. **Prove without changing routing.** Compare derived obligations against
   [private calls](../../../../crates/kagari-codegen-cranelift/src/jit/compact/tests/calls.rs),
   [sparse COFF](../../../../crates/kagari-codegen-cranelift/src/object/tests.rs) and
   [linked LLVM frames](../../../../benchmarks/examples/llvm_ir/tests/windows.rs).
   Mutate one relocation, site, signature, unwind extent or bound at a time.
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
3. **Price before cutover.** Same KBC, wrapper, inputs, inlining, checks, heap
   and allocation policy. Alternate fresh Release pairs plus A/A. Separate
   build, verify, eager link, first unobserved result, warm 30+11 and post-edit
   recovery. [JSON went from 1,019 Runtime entries to 2](../../../performance/architecture/native.md#a-third-unobserved-call-after-two-calls).
   In separate diagnostics scope the requested invocation even without a private
   wrapper proof. Split by actual variant, depth (including zero), hit/miss and
   site. Count lookup/argument work, publishes/finishes, saved registers, slots
   copied/reloaded/scanned, construction bytes, polls and collections. Check
   later route changes, stack peak, text/maps, scratch and tails. Require actual
   C exits at **positive pending depth at both sites**, not just wrapper entries
   or depth-zero hits. Reject attribution if provider work or routing differs.
   C must beat **both B and A** repeatedly beyond A/A noise. Require parity on held-out
   string clients, Richards and CD; reject [scorecard](../../native-execution.md#scorecard) cost shifts.
