# Deferred reload and JIT reviews

## Interpreter specialization

Defer version-dependent interpreter inlining to [shared optimization](../native-execution.md#na05-shared-optimization-and-interpreter-acceptance). This refactor adds no interpreter cache. A parked frame keeps its original resume point and locals across drives. Dropping a cached entry cannot undo an inline copy already saved in a continuation. Keep ordinary calls across that boundary unless the resumed path can use the new drive's bindings without replay.

## JIT hotspot detection

Design hotspot detection, thresholds and recompilation timing together in the JIT optimization pipeline. This review does not block the reload refactor. Keep the outer host call as the boundary for adopting newly published code, including across synchronous reentry.

Investigate the reported Tiered slowdown separately from warmup. For A calling B in a loop, compare Eager with Tiered warming A first or B first, then repeat after replacing B. Verify actual native execution across successive host calls before timing steady state. Keep Eager and Tiered performance policy and new optimizations separate. Keep [selection independence](../../../crates/kagari-runtime/src/compact/jit/tier/tests.rs) as a correctness control.

## Competing closure selections

When a new handler competes for an occupied short tag, the instance
keeps per-object metadata. Its [extra public transfer](../../performance/runtime.md#same-endpoint-after-10000-edits)
persists for its lifetime. Evaluate dispatch improvements separately,
preserving exact descriptors, GC roots and generation checks. Check
the mixed and clean actor controls after both one and 10,000 edits.

## Function dispatch

Keep `VectorSync` in [BindingPages](../../../crates/kagari-runtime/src/code/slots.rs) for this refactor. This review does not block implementation or acceptance. Ordinary calls greatly outnumber reloads, so prioritize a short, fast lookup path in the [VM](../../../crates/kagari-runtime/src/vm/call.rs).
Compare the current tree with flat and grouped copy-on-write page directories on real call-heavy workloads with JIT off. Measure warm call latency and tick throughput without edits. Report single-slot update cost and retained memory separately at scale. Accept a higher update cost for a demonstrated execution gain within the existing [scale targets](../native-execution.md#large-project-acceptance).

Keep OSR, a generic optimization cache, changes to the HIR and MIR pipeline, immediate reclamation on closure collection and extra cancellation plumbing outside this work.
