# Candidate: recoverable native segments and nursery alternatives

**Research only.** RS is neither the production architecture nor a second
implementation sequence. The [next-machine protocol](../native-workloads.md#research-protocol-for-the-next-machine)
governs the comparison. Retain [W6](../native-workloads.md#w6-generational-and-incremental-gc)
unless an alternative pays for its own costs. No stage, numerical prediction,
GC or ABI change is approved by this note. The [scorecard](../native-execution.md#scorecard)
uses wrapping arithmetic. The Mac `dda6749e2` comparison used checked arithmetic.

## What could justify a change

The [Windows run](../../performance/native-workloads.md#windows-awfy-and-the-redesign-decision)
missed five paired gates. Giving Storage and Havlak Java parity still leaves
1.460× overall. Even with the proposed improvements to the five misses,
the illustrative micro group stays at 1.401×. The old 1.13× projection,
1.08–1.20 range and 1.143× scenario are **not measurements**. The last
scenario is withdrawn. No instruction count proves an elapsed-time ceiling.

Compare the current compiler on W6, a smaller revision retaining bank
publication (A), then a walkable native segment (C) on the **same** collector.
Isolate optimizer changes after selecting the recovery boundary. Compare
nonmoving line reuse, age policy and motion independently. Neither an
improved allocator nor better inlining requires the other. Include held-out
persistent graphs, large replacements and many actors. Reject changes
that rely on reducing checks or omitting charging, cold code or old work.

## Compiler candidates on W6

* Use the final typed graph to propagate effects conservatively across
  recursive groups. Specialize proven closure receivers, then rerun alias,
  range, escape, scalar replacement and loop simplification on the joined
  graph. Preserve a checked residual call. No universal inlining: measure
  growth, compile work and spills. Most [traversal refusals](../native-workloads.md#ji4-closure-construction-at-the-first-use)
  were not first blocked by recovery.
* Test merging Bounce's scalar at the join without moving either store.
  A `val` reference does not make GC header flags or the referenced bytes
  immutable. Require disjointness on **all** accesses before assigning alias
  classes; no speculation above tagging, bounds, initialization or permission
  checks. Do not carry a derived address across a safepoint. Keep reference
  forwarding inside a transfer-free region unless the owner and live root
  are independently available.
* Separate JSON string placement from copying, UTF-8, cancellation, helper
  transfers and reference protection through conversion. Compare scalar
  array construction and repeat paths with real fills and barriers. Refill
  and page attachment must respect unswept state, credit, ownership and
  failed allocation. Keep Rust panic containment and pointer renewal.
  A page multiplier replacing division did not establish a consistent gain.
* Recheck Option/String, reference alternatives and temporary CD results
  against the installed layout, not a guessed width. Check inactive cases,
  equality, tag collisions, erased uses, Host opacity and independent
  materialization. A layout change requires all codecs, field offsets,
  alignment, ARM64 segments, AOT and external data consumers to agree.
  No automatic struct repacking or Host view follows from native lowering.
* Keep arbitrary Rust callbacks behind validated authority, loans, polling,
  panic and sticky-error boundaries. Only [audited scalar leaves](../native-execution.md#scalar-call-contract)
  have their narrower contract. A borrowed receiver does not grant
  collection or reentry. No Host buffer hoist without [BX04 evidence](../host-bulk-exchange.md#bx04-jit-access-to-external-buffers).

## Recoverable native segment

The walk below is a research alternative to the [contiguous shadow slots](native-call-abi.md#3-runtime-transitions-and-root-ownership).
Its machine-map gates apply only to that alternative. Compare both on W6
before considering a change to the selected design.

This candidate must first meet the independent [non-leaf recovery gate](../native-execution.md#design-required-before-general-non-leaf-expansion).
Changing local initialization alone has a different [ABI gate](../native-execution.md#delayed-initialization-abi-gate).
Current publication remains mandatory until the execution and JIT contracts
and all consumers migrate together.

For example, consider `parent[i] = build(next_length())`. Suppose the
length calculation advances a random seed and an allocation inside
`build` runs out of space. The seed has already advanced. The collector
needs the parent and other live references. The allocator needs the
evaluated length and layout. The continuation needs the original checked
destination or the data to rederive it. A debugger may need both logical
functions. No consumer requires a second evaluation of `next_length`.
A byte offset into a movable payload is usable only with its live base
and a still-valid access proof. Preserve the original order of checks.

**Ownership.** Keep the [verified program](../../spec/execution.md#common-executable-contract)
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
[patch rules](../../spec/jit.md#optimization-dependencies-across-patches),
including absorbed callees, provider effects and stack bounds. Avoid
per-call version checks where the [turn snapshot](../../spec/module-activation.md#selected-code-and-adoption)
proves stability. Synchronous Host reentry sees that same adoption.
A resumed old body keeps its own code but selects the newly adopted
ordinary callees. Check saved target identity before using a specialized
closure path. A guard miss uses the already evaluated arguments.

**Derive the optimized body before assigning storage.** Propagate collection,
reentry, mutation and failure effects to a fixed point over recursive groups.
Treat unknown calls conservatively. Profiles can guide expansion, not prove
safety. Recompute effects, live roots, fault origins, storage and maps after
expansion. Retain real calls when growth, compile work or register pressure
outweigh the benefit.

Use one entry/exit anchor per uninterrupted native segment. Nested Host
calls create new segments, including reentry into a different image. A
walker must bound every step, recover the actual SP and continuation PC
and stop at the right anchor. Validate final frame sizes, stack probes,
Windows x64 home areas, arm64 return-address handling, omitted frames and
tail calls; do not assume `FP + 16` identifies a caller. Reject unsupported
configurations before entry. Maintain exact leases, inline scope origins,
tail-elision diagnostics, exclusions, Guard depth and `max_stack_bytes`.
Map and code lifetime must agree across adoption and active readers.

[Cranelift user maps](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/cranelift/codegen/src/ir/user_stack_maps.rs)
describe explicit stack slots, not a walker or a register-save protocol.
Apply the [root handoff gate](../native-execution.md#root-handoff-before-frame-retirement)
independently of motion: a last-use argument can be absent from its caller
map, and a return PC does not identify the next suspended frame.
The frontend spiller may cover calls to noncollecting helpers too.
[Wasmtime's anchors](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/crates/wasmtime/src/runtime/vm/traphandlers/backtrace.rs)
illustrate segmented walking, not Kagari's ownership rules. At a local
allocation miss spill on the cold edge if sufficient. At a call that can
collect in a descendant the parent must already be recoverable **before**
the call. This cost is hot. A register root requires an exact saved context
and writeback. Rebuild aliases and derived pointers from canonical relocated
values. A map cannot reconstruct a lost value or a dead borrow.

### Migration and rejection gates

1. Before implementation amend [optimized synchronous calls](../../spec/execution.md#optimized-synchronous-calls)
   and the [native ABI](../../spec/jit.md#runtime-abi-and-safepoints) to allow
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
   RSS, pause tails and the [embedding controls](../../performance/native-workloads.md#execution-outside-awfy).
4. Gate motion separately. Prove every writable root and payload visitor
   before enabling it. Verify adversarial promotion, reference equality,
   handle generation, old-to-young mutation, collection failure, panic
   and finalization. Reject motion if the net saving cannot pay for
   spill, scan, forwarding, fixup, peak reserve and old work. Retain
   the native contract independently of that outcome.

**Additional constraints on motion.** Reload updated shadow homes and
rebuild derived addresses. An LLVM statepoint alternative requires its own
[relocation lowering](https://llvm.org/docs/Statepoints.html#base-derived-pointers).

- Separate bump allocation from object relocation. Compare reservation
  and fill on the same flat stream and full tree. Test collection frequency,
  survivors, old work, pause distributions and retained bytes separately
  on Havlak and multiple actors. Keep [actual storage charges](../../spec/runtime.md#collection-pressure-and-failure)
  including padding and cards. A 72-byte young array promoted into a
  128-byte old slot needs 56 more charged bytes. A logical-size charge
  changes this contract. Reserve for live Eden overflow as well as aged
  survivors before any irreversible forwarding.
- Keeping young survivors changes the [one-survival rule](../../spec/runtime.md#collection-pressure-and-failure).
  A handle held through two Minors can still name a young object after
  [the recent interval clears](../../../crates/kagari-runtime/src/heap/roots.rs).
  Rescan it or retain its location and price that work. A flush at Remark
  alone misses [Start followed directly by Finish](../../../crates/kagari-runtime/src/heap/collection.rs).
  Even zero promotion does not suppress the [volume trigger](../../../crates/kagari-runtime/src/heap/collection.rs)
  for reclaiming abandoned old graphs. Resolve these cases before choosing
  a nursery policy.
- Keep [field reuse](../../../crates/kagari-codegen/src/compact/graph/memory.rs)
  separate. Bounce can test merging a scalar from both predecessors
  without moving either committed store or changing overflow behavior.
  If the collector moves objects, even a `val` reference field in an old
  object can be rewritten during evacuation. [Cranelift readonly](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/cranelift/codegen/src/ir/memflags.rs)
  requires a guarantee about the physical bytes after the load.

## Moving-root gate

RS-C0 is a prerequisite to any motion, not a follow-up. Audit every holder
through allocation, polls, callbacks, cancellation and suspension. An immutable
trace or correct reachability count cannot establish writable coverage.

| Owner | Required before motion |
| --- | --- |
| VM, native and AOT frames | Retire dead homes, enumerate all live copies, including pending parents, protected outputs and partial windows. Reload updated slots after every moving stop. |
| Actor and Host roots | Update statics, handles, scoped and Guard roots in place. Preserve generation, weak release, identity, pending external owners and post-release reuse. Forbid motion during loans. |
| Parked work and helpers | Audit cold Futures, pending awaits, joins, queued calls and parked chains. Eliminate cached raw words across polls, root intermediates and reacquire addresses. No Rust stack reference survives suspension. |
| Heap and Native payloads | Visit writable payload edges even in pinned objects. Keep address-sensitive or unvisitable storage stable and reject motion if outgoing edges cannot be repaired. Track promoted parent edges and every affected card. |
| Weak and identity tables | Reserve rekey capacity before forwarding. Repair surviving closure, Future, origin and literal references, drop dead weak entries, retain correct younger cohorts and finalize exactly once. |

Check cursor arithmetic, alignment, object and card charges, reserved tails,
peak promotion space and a non-failing commit or proven rollback **before**
the first forwarding write. Never reuse live header bits (`LARGE`, mark,
immortal or inline tags) for age. Do not infer age from placement. Preserve
old-to-old marking barriers during Mark, direct finish, aborted marking,
weak processing and sweep. A young-only address test is insufficient.
Exercise failed metadata growth after a committed store without replay.

Keep one-survival promotion as the production control. A longer survivor
residence needs its own contract: a parent can promote while a newer child
stays young, without a new store. Expose that edge, renew recent roots and
retain age/mark state across every old-cycle transition. Include evictions,
old debt and peak committed memory. A full walk is an oracle, not a free
replacement for remembered edges. The [offline controls](../../performance/native-workloads.md#offline-models)
do not implement this system.
