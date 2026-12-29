# Native compilation and JIT lifetime

## Status and links

Active. [JIT](../spec/jit.md), [AOT](../spec/aot.md) and
[reload](../architecture/runtime/reload.md) describe current behavior.
Rust sketches omit unrelated fields.

## Goal and non-goals

**Let the VM choose the function. Let the JIT accelerate that choice.**
An optional code cache can be empty. Clearing it must preserve results,
effects, traps and which code each call selects. A required native entry
must be available before accepting its installation.

1. The outer host call or scheduler drive fixes one revision and native
   snapshot through synchronous reentry. A saved closure, Future or frame
   keeps its selected body and environment. Its ordinary inner calls use
   this drive's bindings. No switching an active frame or replaying effects.
2. One background request targets one function. Its context includes the
   callees needed for optimization within the existing work bounds. Eager
   and offline compilation can request many targets at once.
3. A valid optimized hit needs only identity and admission checks. Keep
   locks, weak upgrades, retries and dependency walks off this path.
   A general fallback can still sample demand for a missing optimization.

Keep hotspot detection, new optimization algorithms, [physical lowering](proposals/shared-codegen.md),
interpreter optimization and [other deferred work](proposals/reload-followups.md)
separate. No OSR, new cancellation protocol or generic optimization cache.

## Design and invariants

### 1. Compile only what the target needs

A and D call B, B calls C. Today a hot A can claim cold B and C in the
[worker](../../crates/kagari-runtime/src/compact/jit/tier/selection.rs).
Even private inputs reach the [Cranelift definition loop](../../crates/kagari-codegen-cranelift/src/jit/compact.rs).
Publishing only A saves little if the backend still generates every definition.

| Decision in A | Machine code needed for B in this request | What can invalidate A |
| --- | --- | --- |
| Fully inline B | B's operations inside A | B's binding and any further facts absorbed into A |
| Keep a linked private call to B | A reachable private copy with its stack and dependency evidence | B's binding and assumptions used by that copy, including C if specialized |
| Use an ordinary checked call | None | No dependency on B's implementation if no B-specific fact was used |

An independent compilation of B leaves A alone. Replacing B invalidates the
first two forms of A. D stays valid with an ordinary call and no changed
assumptions. Replacing C must reach A through specialized private B even
without a public B. See [HotSpot's method task](https://github.com/openjdk/jdk/blob/master/src/hotspot/share/compiler/compileTask.hpp)
and [RyuJIT's fallback to the original call](https://github.com/dotnet/runtime/blob/main/src/coreclr/jit/fginline.cpp).

| Request | Targets | Additional context |
| --- | --- | --- |
| Offline AOT build | Eligible artifact definitions | Verified artifact, subject to the producer's binding and ABI rules |
| Eager initial link | Eligible definitions in the linked input | Same checked input |
| Eager patch | New and replaced definitions in the patch | Compatible unchanged definitions imported by the linker |
| Tiered demand or background recovery, including Eager | One requested body | Bounded reachable inputs, whether cold or installed |

Keep [Graph::optimized](../../crates/kagari-codegen/src/compact/graph.rs).
Cranelift JIT can invalidate `Binding::Current` assumptions. Both offline
producers currently use `Rebindable`. Preserve compiler-free deployment,
Static patch rejection and Reloadable fallback. Only `target_end` is new
in [CompileInput](../../crates/kagari-runtime/src/compact/jit.rs).

```rust
struct CompileInput<'a> {
    bodies: &'a [Option<JitBody>],
    target_end: usize,
    slots: usize,
    required: Option<FunctionRef>,
}
```

* Only `0..target_end` can publish. Count holes without filling them.
  Check the range, preserve origin maps and validate required entry mapping
  within it. All populated inputs remain visible for analysis.
* [Eager](../../crates/kagari-runtime/src/code/compiled.rs) uses the original
  range before appending imports. A worker puts the root first and passes
  `1`. Pass the same boundary through `JitPreparation::prepare`, the
  [SDK adapter](../../crates/kagari/src/engine/jit.rs), [compile_jit](../../crates/kagari-codegen/src/compact.rs),
  validation and `CompileResult.published`. No second ID list.
* With equal facts, binding, settings and budgets, expect equivalent Eager
  and Tiered decisions for A. If they differ, locate the first difference
  in inputs, graph rewrites, call plans or entry selection.

1. Optimize with the existing graph budgets. An unavailable context edge
   keeps its checked call. Never infer a closed receiver set from a partial
   graph. A failed optional inline leaves the original call intact.
2. In [Cranelift planning](../../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs),
   compute reachability after `Schedule::derive` and before `declare_core`.
   Start at eligible targets and follow scheduled private calls transitively,
   visiting each local body once. Without private calls only the targets
   remain. Apply the same selection to declarations, definitions and stack
   reservations, preserving the schedule's order. Include required adapters
   and general paths. A context body used only for analysis or fully absorbed
   by its callers needs no separate definition. Keep original indices,
   origins and [constant tables](../../crates/kagari-codegen-cranelift/src/jit/compact/column.rs)
   for absorbed operations such as a large Select from B inside A.
3. Keep image rows and ABI evidence for reachable private callees. Only
   targets install or export entries. Preserve closure capture layout even
   on a private handoff. In the existing validation loop require a real
   image entry for `Private(B)`. Binding, receiver and inline-origin references
   need valid inputs but may name a body with no entry. Keep transitive
   stack, root, generation and [dependency checks](../../crates/kagari-runtime/src/compact/jit/tier/index.rs).
   No second reachability walk at installation.

### 2. Look up one row and release actual allocations

Keep `FunctionRef → BodyRef` in the VM, `BodyId → CachedEntry` and
`Dependency → Set<BodyId>` in the shared JIT snapshot. Runtime instances
borrow this view. A machine address can be reused and cannot identify a body.

```rust
struct MachineCode {
    batch: Arc<CompileResult>,       // owns executable memory and origin maps
    local: usize,
}

struct CachedEntry {
    code: MachineCode,               // general and current may alias
    current: Option<Box<[Dependency]>>,
    address: u32,
    recovery: Option<Box<Recovery>>,
    rebound: Option<Box<Rebound>>,   // only for a proven saved loop
}
```

* **Hit.** [Entry selection](../../crates/kagari-runtime/src/vm/jit.rs)
  uses the same frozen route at reservation and entry. Recheck the actual
  stack, exclusions and execution authority before entry.
  `Some([])` means current code is valid with no mutable assumptions.
  `None` revokes it. One [JitEntry](../../crates/kagari-exec/src/jit/image.rs)
  can use one implementation for both routes when their guarantees agree.
* **Miss.** Interpret before entry if permitted. Submit eligible demand
  without waiting. A retired fixed view cannot submit to the new revision.
* **Edit.** Serialize the cursor switch with worker publication. Apply the
  patch to the latest snapshot, including intervening worker results. Revoke
  proofs reached from changed bindings, receiver sets and retired definitions,
  including predicted closures without slots. Keep unaffected proofs. Restore
  the admitted Eager general entry from recovery when a worker overlay loses
  its proof. Keep omitted inputs as optimization hints, never execution proof.
* **Release.** A worker allocation owns one target plus its private code.
  Delete sibling scans and joint restoration. Eager allocations still share
  storage. Charge each allocation once and account for directory growth.
  Refund after the last reader. Drop owners outside publication locks.

**Pressure counterexample.** A fills the budget, B changes and invalidates
A, then only C runs. Reclaiming just the requesting root C cannot free A.
Test dropping A from the successor during invalidation if it is an active,
optional Tiered worker row left with general code alone. Remove its exports
and reverse memberships and reopen sampling at commit. Preserve old views,
valid rebound, detached exact entries, Eager and required code. Measure the
first call and retained closures. If successful, delete worker self-eviction
but keep bounded detached cleanup. No LRU or per-call sweep.

| Route | Decision and counterexample |
| --- | --- |
| Current | Keep optimized code while its facts hold. A containing old B cannot execute after B changes in the newly adopted view. |
| General | Keep the callable route for rebinding, stack limits and required admission. Alias current when safe. Any distinct general code is emitted before invalidation. |
| Rebound | Keep a separate proof for a hot saved loop when current lacks retained authority. Share the compiler and queue. |

A saved v1 loop calling a v2 factory must keep v1 captures and trap origins
while allocations in the factory use v2 descriptors. Retained code cannot
publish adopted private child frames. A current entry needs the backend's
retained-use proof even if the body ID matches. Keep exact selection and
detached general support when a retired address is reused.

The [retained-loop test](../../crates/kagari/tests/compact_jit/tiered.rs)
counts ten physical entries on the all-native cold path and requires two
when warm. General leaf calls alone cannot meet that bound. Keep
[loop specialization](native-execution.md#na05-hot-retained-loop-binding).
In [retained selection](../../crates/kagari-runtime/src/compact/jit/tier/retained.rs)
replace the preliminary slot set with a flag for an ordinary call. Keep
all eligibility checks and charge distinct callees in the existing target
map. The public sibling limit has no role in private loop selection.

### 3. Schedule one request, derive the rest

```rust
enum Demand {
    Ordinary,
    Exact,       // can still arrive after retirement
    RebindLoop,  // exact loop with a general entry
}

struct CompileRequest {
    target: Weak<Cursor>,
    root: Weak<Body>,
    demand: Demand,
    waiting: Arc<AtomicUsize>, // existing bounded queue accounting
}
```

Replace two booleans with the legal requests. Keep the bounded queue and
its ordering. Delete `Selection.selected: Vec<_>`, secondary sampling,
publication limits for siblings and their joint retries. Complete only the
weak root. Retain root and context work limits. Ordinary calls can sample B.

1. On dequeue, check membership or exact liveness in the latest destination.
   An evicted root has no row. Preserve its recovery marker while recovery
   excludes independently admitted lexical loops that cold selection accepts.
   Assemble owned inputs and release the revision before compilation.
   A fixed old view cannot consume the last sample needed by a live requester.
2. Validate the result, move origins and release scratch. Under the cursor
   guard recheck the destination even for interface-only edits. Check detached
   liveness, proofs and budgets before swapping the snapshot. Never publish
   an empty result to wake retries.

| Outcome | Next action |
| --- | --- |
| Busy queue, stale destination or cancellation | Publish nothing. Restore eligibility for live demand without marking the body unsupported. |
| Backend declines A with removable context | Allow one smaller A on fresh demand even without a publication. B stays independently eligible. |
| Temporary refusal after that attempt or missing inputs | Suppress repeats until a relevant publication. Only a proven permanent rejection of a complete input can stop sampling. |
| Only a frozen reader blocks admission | Keep the full context. Recheck measured space on later demand, including after a refund without a patch. |
| Full result cannot fit alongside resident code | Reclaim eligible stale rows first. A smaller optional root can still run with checked calls. Remember actual pressure for that destination and generation. |
| Required link or patch fails | Reject the candidate atomically. Keep the prior installation. |

Use the existing revision-scoped `Retry::Alone` on the next demand for a
context refusal or resident pressure. Avoid a second compile in the same
job. Never shrink on invalid evidence, cancellation, stale publication or
an ordinary inline refusal. An invalid backend result fails validation.

If an unrelated edit frees space, reduced A must be able to regain B.
Keep `Entries.isolated` for real splits until semantic publication. Reopen
omitted-input hints when the omitted input changes. Preserve complete
unrelated rows and the [recovery controls](../../crates/kagari-runtime/src/compact/jit/tier/tests/publication.rs)
for queued, refused, waiting and installed cuts.

### 4. Build compiler data only when needed

[Measurements](../performance/runtime.md#reload-recovery) separate
47,710,777 bytes requested projecting 100,016 bodies from an estimated
64,825,773 bytes of extra linked Tiered heap including directories and
sampling. Neither figure predicts the savings. Measure both again.

Today [projection](../../crates/kagari-bytecode/src/native/jit.rs)
uses verified flow, group layouts and a closure candidate index before
[linking](../../crates/kagari-runtime/src/code/preparation.rs) consumes
those inputs. Removing `Body.input: JitBody` alone loses information.

```rust
// Tiered experiment. Body is the JIT-side handle, owned by the snapshot.
struct Body {
    id: BodyId,
    address: u32,
    owner: Weak<Unit>,
    slot: Option<FunctionRef>,
    sample: Sampling,
    hot: Option<Box<Sampling>>,
    export_leaf: Option<LeafExport>, // needed even during unlink
}
```

* **Link.** Keep eligibility, loop facts, relocation, closure tags and
  distinct VM and native roots. Reuse verified receiver, parameter-bank and
  grouped-result layouts for [patch imports](../../crates/kagari-runtime/src/compact/jit/tier/selection.rs).
  Keep any missing facts with the defining unit. Preserve the exact slot or
  closure signature and tag through [leaf removal](../../crates/kagari-runtime/src/compact/jit/tier/index.rs),
  even after scratch and owner disappear. Never reproject under a writer lock.
* **Admission.** Preserve link errors. Only unsupported projection allows
  a normal miss. For [rejection diagnostics](../spec/jit.md) reuse full
  projection so uncalled bodies still report their opcode and PC when relevant.
  Keep Eager and offline preparation unchanged.
* **Demand.** Upgrade weak owners only while copying bounded checked input.
  Resolve ordinary calls in the adopted view and lexical edges in the defining
  unit. Preserve the full candidate-set evidence or keep dynamic dispatch.
  Bound work before allocating projection scratch, then charge actual SSA,
  switches and dispatch arms. No whole-program scan or retained verifier
  product. Use the existing projector without reverse translating VM code.
* **Decision.** Compare eligibility, SSA, roots, calls, traps and rejections
  against the current projector. Count retained facts, detached owners,
  peak scratch and repeated compilation CPU. Keep today's projection if
  the trial needs two projectors, a second verifier or another code cache.

## Experiments and deletion criteria

Keep thresholds, backend options, inputs and hardware fixed. Compare each
step with its predecessor and the unmodified baseline. Keep a successful
earlier change if a later experiment fails.

| Step | Change and deletion | Evidence required |
| --- | --- | --- |
| 1 | Expose the target range with today's target policy. | Fully inlined B keeps its large Select table and origin without a definition. Private B → C still invalidates A. Reject a missing private destination. |
| 2 | One worker target. Remove sibling coordination and duplicate loop counting. | [Cold and warm B](../../crates/kagari-runtime/src/compact/jit/tier/tests.rs) give A identical inputs and one target. Race patch and worker both ways. Assert actual native neighbors and results independently of batch size. |
| 3 | Test dropping invalidated optional rows at patch time. | Dormant A releases space for C after the last reader. A declined with B succeeds alone without a patch. Check stale work, cancellation, second Eager recovery and retained loop entries and traps. |
| 4 | Trial Tiered projection on a scalar caller and a managed closure. | Patch only A importing B, revoke B's leaf after scratch release, report an uncalled rejection. Require source-free equivalence, smaller retained heap and no repeatable startup, warm or recovery regression. |

Run A-first and B-first, a large non-inlined B, recursion, interface additions
and edits to B or C. Compare stripped VM results with Eager and Tiered.
Verify real entries and compare optimized calls before timing. Separate
link time, compilation CPU, first call, recovery and steady throughput.
Preserve compiler-free AOT and run the [scale checks](native-execution.md#large-project-acceptance)
and [reload controls](../performance/runtime.md#reload-recovery) including
one and 10,000 edits, several Runtimes and retained versus fresh handlers
[within 1.20×](native-execution.md#hot-reload-acceptance). Keep same-actor
tag contention separate. If many private copies of B dominate, measure
ordinary calls before considering a new cache.

Update the affected JIT request contract and owning tests when implementing
each accepted change. Keep production code free of experiment switches.
