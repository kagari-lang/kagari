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

**Pressure counterexample.** A fills the budget, B changes and invalidates
A, then only C runs. Reclaiming just the requesting root C cannot free A.
Test dropping A from the successor during invalidation if it is an active,
optional Tiered worker row left with general code alone. Remove its exports
and reverse memberships and reopen sampling at commit. Preserve old views,
valid rebound, detached exact entries, Eager and required code. Measure the
first call and retained closures. If successful, delete worker self-eviction
but keep bounded detached cleanup. No LRU or per-call sweep.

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
