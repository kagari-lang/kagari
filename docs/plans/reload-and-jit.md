# Separate hot reload from JIT compilation

## Status and links

Active implementation plan. [Activation](../spec/module-activation.md), [JIT](../spec/jit.md), [AOT](../spec/aot.md) and [runtime publication](../architecture/runtime/reload.md) describe shipped behavior. [Cache ownership](../architecture/runtime/reload.md#native-entry-lifetime) describes the native data structures. [Native execution](native-execution.md) owns performance gates.

## Goal and non-goals

The interpreter selects a function and its execution context. The JIT may accelerate that selection. Deleting every optional machine entry must leave correct execution available from verified Compact alone.

One outer host call or scheduler drive freezes the program and machine code it can see. Synchronous reentry shares that view. Preserve SDK APIs, host authority, source-free verification, required native entries and AOT behavior. Hotspot policy and dispatch tuning remain [deferred](#deferred-review).

## Key decisions and invariants

### 1. Interpreter ownership

See [exact selections](../architecture/runtime/reload.md#exact-old-bodies-current-ordinary-calls).

### 2. Prepare and replace

See [preparation and publication](../architecture/runtime/reload.md#preparing-a-change).

#### Optimization dependencies

See [final consumers](../architecture/runtime/reload.md#final-optimization-consumers)
and the [JIT contract](../spec/jit.md#optimization-dependencies-across-patches).

### 3. Publish and adopt

See [the execution view](../architecture/runtime/reload.md#actor-entry-and-the-published-epoch)
and [call selection](../spec/module-activation.md#live-installations-and-call-selection).

### 4. Shared JIT execution

See [the worker and publication protocol](../architecture/runtime/reload.md#native-entry-lifetime).

### Deferred review

See [separate review items](proposals/reload-followups.md).

## Remaining steps and acceptance

- **RJ06 · Verify recovery.** Compare direct v3, v1 → v2 → v3 and 10,000 updates ending at v3 for equivalent work. Include fresh and retained handlers. Separate first call, recovery time, warm throughput, transitions, peak and retained bytes. Break out projections, indexes and native allocations on the [100k control](../performance/runtime.md#ten-thousand-corrections). Preserve unaffected hot entries and apply the [reload ratios](native-execution.md#hot-reload-acceptance) and [scale controls](native-execution.md#large-project-acceptance). Update history alone must not permanently degrade optimization.
