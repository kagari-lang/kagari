# Separate hot reload from JIT compilation

## Status and links

Active implementation plan. [Activation](../spec/module-activation.md), [JIT](../spec/jit.md), [AOT](../spec/aot.md) and [runtime publication](../architecture/runtime/reload.md) describe shipped behavior. [JIT cache and compilation](reload-and-jit/native-cache.md) defines the native data structures. [Native execution](native-execution.md) owns performance gates.

## Goal and non-goals

The interpreter selects a function and its execution context. The JIT may accelerate that selection. Deleting every optional machine entry must leave correct execution available from verified Compact alone.

One outer host call or scheduler drive freezes the program and machine code it can see. Synchronous reentry shares that view. Preserve SDK APIs, host authority, source-free verification, required native entries and AOT behavior. Hotspot policy and dispatch tuning remain [deferred](#deferred-review).

## Key decisions and invariants

### 1. Interpreter ownership

See [exact selections](../architecture/runtime/reload.md#exact-old-bodies-current-ordinary-calls).

### 2. Prepare and replace

See [preparation and publication](../architecture/runtime/reload.md#preparing-a-change).

#### Optimization dependencies

The linker reports what changed. Each optimized output records which mutable facts it used. The linker never walks a call graph to find optimized callers.

| Draft field | From verified edits |
| --- | --- |
| `retired` | Displaced definitions, e.g. `(41, 9)`. Saved selections remain valid. |
| `facts` | Emit `Binding(slot)` for each changed target or slot property such as transport, e.g. `Binding(70)`. Emit `Receivers(view)` for changed receiver sets including affected ancestor views. Use stable [ViewId](../../crates/kagari-runtime/src/code/interfaces.rs) keys with `Hash` across wire reordering. |

Collect `ChangedFacts` only for a consumer that needs invalidation. Here that is the [JIT cache](reload-and-jit/native-cache.md#dependencies-and-invalidation), even when empty during preparation. The plain interpreter allocates no change set. All modes still perform [incremental verification](../spec/bytecode/patches.md#incremental-verification).

**What can be shared?** A fold such as `2 + 3` depends only on the checked body. Verified Compact can carry it permanently. If A calls replaceable B by slot with conservative effects, replacing B leaves A's bytecode valid. If native A inlines B or relies on B never collecting, only that output needs invalidation. A future interpreter optimization consuming the same fact would have its own lifetime and dependencies.

Never bake a mutable assumption into portable bytecode or a shared `PreparedFunc`. Keep the ordinary call unless the optimization is confined to a valid view or can check its assumption before the first dependent operation and take the checked fallback on failure. Preserve polls, traps and completed effects. Never restart an admitted frame.

### 3. Publish and adopt

See [the execution view](../architecture/runtime/reload.md#actor-entry-and-the-published-epoch)
and [call selection](../spec/module-activation.md#live-installations-and-call-selection).

### 4. Shared JIT execution

```text
SharedProgram → Published → Revision ──→ ProgramImage
                                └─────→ JitCache.latest
                                              ↓
Runtime 1 → ExecutionView ────────────→ JitSnapshot ←── ExecutionView ← Runtime 2
```

Resolve the body first. Borrow its optional [cached entry](reload-and-jit/native-cache.md#ownership-and-lookup) by `BodyId` from the frozen snapshot. If absent or ineligible, interpret before effects where permitted. The worker compiles from checked definitions, publishes once, and shares the result across actors. A patch removes affected entries from the successor. A [maintenance pass](reload-and-jit/native-cache.md#deferred-reclamation) may later remove unreachable entries. Neither operation changes a running call.

#### Example with two live runtimes

Let `A(x) = damage(x) * 2` be a saved closure. Its first optimized version inlines `damage`. Both runtimes start with revision 1 and empty snapshot S0.

| Event | Runtime 1 | Runtime 2 |
| --- | --- | --- |
| Worker publishes S1 with A during a call | Finishes on S0, including reentry. | Next drive can use S1 with its own heap. |
| Both have adopted S1 | A(5) returns 30. | Shares the same code allocation. |
| Slot 70 changes from +10 to +20 during Runtime 1's call | Finishes that call with 30. | Next drive adopts revision 2 and filtered S2. The saved A returns 50 through the VM. |
| Worker recompiles A against revision 2 and publishes S3 | Next drive can adopt revision 2 and S3 directly. | Next drive can use the same rebuilt A. Both return 50. |

A fixed v1 actor still gets 30. On v2 the saved named value for `damage` returns 25. If v3 changes the factory to multiply by 3, a fresh closure returns 75 and the saved one still returns 50. These results must agree with JIT disabled.

**Precedents.** [Lua's closure traversal](https://www.lua.org/source/5.4/lgc.c.html#traverseLclosure) retains the prototype. [Erlang](https://www.erlang.org/doc/system/code_loading.html) separates local and external calls. Kagari uses lexical edges and ordinary slots even inside one module and permits multiple live generations.

### Deferred review

See [separate review items](proposals/reload-followups.md).

## Remaining steps and acceptance

3. **RJ03 · Native ownership.** Unify eager and demand projection from verified definitions. Preserve general and required entry contracts.
4. **RJ04 · Invalidation.** Check final private consumers, cycles, receiver changes and unaffected slots.
5. **RJ05 · Sharing and reclamation.** Repeat the interpreter cases with JIT enabled, separate actor heaps and both publication orders. Check actual native entries for eligible synchronous calls. Async resumes stay interpreted. Pass the [cache acceptance cases](reload-and-jit/native-cache.md#remaining-steps-and-acceptance).
6. **RJ06 · Verify recovery.** Compare direct v3, v1 → v2 → v3 and 10,000 updates ending at v3 for equivalent work. Include fresh and retained handlers. Separate first call, recovery time, warm throughput, transitions, peak and retained bytes. Break out projections, indexes and native allocations on the [100k control](../performance/runtime.md#ten-thousand-corrections). Preserve unaffected hot entries and apply the [reload ratios](native-execution.md#hot-reload-acceptance) and [scale controls](native-execution.md#large-project-acceptance). Update history alone must not permanently degrade optimization.
