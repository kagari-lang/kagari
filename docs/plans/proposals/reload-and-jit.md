# Separate hot reload from JIT compilation

## Status and links

Design proposal only. [Activation](../../spec/module-activation.md), [JIT](../../spec/jit.md), [AOT](../../spec/aot.md) and [runtime publication](../../architecture/runtime/reload.md) describe shipped behavior. [JIT cache and compilation](reload-and-jit/native-cache.md) defines the proposed native data structures. [Native execution](../native-execution.md) owns performance gates.

## Goal and non-goals

The interpreter selects a function and its execution context. The JIT may accelerate that selection. Deleting every optional machine entry must leave correct execution available from verified Compact alone.

One outer host call or scheduler drive freezes the program and machine code it can see. Synchronous reentry shares that view. Preserve SDK APIs, host authority, source-free verification, required native entries and AOT behavior. Hotspot policy and dispatch tuning remain [deferred](#deferred-review).

## Key decisions and invariants

### 1. Interpreter ownership

```text
ordinary call     FunctionRef → adopted ProgramImage.active_funcs → BodyRef
saved computation Selection  → original BodyRef + original Descriptors
lexical child     BodyRef    → defining Unit or one of its lexical children

Every ordinary call inside a saved computation also uses the first path.
```

| Identity | Meaning | Across a patch |
| --- | --- | --- |
| `FunctionRef` | Stable ordinary slot in one installation | A replacement keeps the slot. A lexical child needs none. |
| `BodyId` | Defining image ID and original body ordinal within that image | Only supplied definitions get new identities. Unchanged definitions keep theirs. |
| `Selection` | Exact body plus the descriptors under which it was selected | Survives suspension and escape independently of the active routing table. |

The Rust sketches omit imports, visibility and unchanged helpers. Store the defining image ID once per unit. Preserve original sparse body ordinals across unit partitioning. The link assigns a fresh image ID even to competing drafts with the same proposed epoch.

```rust
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct BodyId {
    image: u64,
    local: u32,
}

struct Unit {
    defining_image: u64,
    local: Box<[(BodyIndex, PreparedFunc)]>,
    children: Option<Box<Children>>,
}

struct Children {
    rows: Vec<(BodyIndex, Arc<Unit>)>,
    next: Option<Box<Children>>,
}

#[derive(Clone)]
struct BodyRef {
    unit: Arc<Unit>,
    local: BodyIndex,
}

#[derive(Clone)]
struct Selection {
    body: BodyRef,
    descriptors: Arc<Descriptors>,
}

struct NamedEntry {
    lineage_id: u64,
    slot: FunctionRef,
    introduced_in: u64,
}

#[derive(Clone)]
struct ActiveSlot {
    target: BodyRef,
    introduced_in: u64,
    labels: Option<Arc<Labels>>,
    named_callable: bool,
    uniform_transport: bool,
}

#[derive(Clone)]
struct BindingPages(VectorSync<Vec<ActiveSlot>>);

struct ProgramImage {
    descriptors: Arc<Descriptors>,
    active_funcs: BindingPages,
    interfaces: InterfaceTables,
    statics: VectorSync<StaticDescriptor<Selection>>,
    literals: StringLiteralPool,
    host: HostInstallation,
    natives: NativeDispatch,
    overflow: OverflowPolicy,
    entry: Option<FunctionRef>,
}
```

- Keep [lexical units](../../../crates/kagari-runtime/src/code/units.rs) and sorted sparse ordinals. Collapse cycles. `Children.next` is empty until iterative destruction. An ordinary edge owns no callee. A module-sized owner would [pin unrelated helpers](../../../crates/kagari-runtime/src/vm/tests/closures.rs).
- `PreparedFunc` supplies checked concrete code, capture layout, literals, maps and origins. Keep the verified inputs for later projection with the definition. Remove the [machine backpointer](../../../crates/kagari-runtime/src/code.rs) for optional JIT code. `Descriptors` supplies execution lineage, generation and layouts. Preserve applied types and provider bindings in the checked body and existing invocation payloads. Actor values, captures and live Host authority stay outside the image. Never store the dispatch root in a closure.
- Each turn borrows the actor's adopted image. Direct, recursive, named-value, interface and Native callback calls use its checked slots. Validate external handles against lineage, slot existence and introduction before lookup. Interface boxes use the selected application, ancestor adjustment and method ordinal even when wire rows move.

```rust
impl ProgramImage {
    fn ordinary(&self, slot: FunctionRef) -> Option<&BodyRef> {
        Some(&self.active_funcs.get(slot.index())?.target)
    }
}

impl BodyRef {
    fn id(&self) -> BodyId {
        BodyId {
            image: self.unit.defining_image,
            local: self.local.index(),
        }
    }
}
```

For a verified lexical operand, resolve the child ordinal in the caller's unit or its child table. Pair that `BodyRef` with the caller's descriptors and inherit checked substitutions. An ordinary call uses the turn's descriptors. Escaping closures, cold Futures, admitted queued work and parked frames own the resulting `Selection`. Keep synchronous frames [compact](../../../crates/kagari-runtime/src/vm.rs) by borrowing the turn or indexing retained owners. Acquire ownership before suspension, escape or a safepoint that can drop the last owner.

A v1 factory reused in v2 can create a v2 selection. Its lexical child created under v3 retains v2 descriptors while its ordinary calls select v3.

### 2. Prepare and replace

```rust
struct Revision {
    image: ProgramImage,
    compiled: CompiledCode,
}

enum CompiledCode {
    Bytecode,
    Jit(JitCache),
    Aot(Option<AotMount>),
}

#[derive(Clone)]
struct Published {
    revision: Arc<Revision>,
    reload: Arc<LineageReloadState>,
}

struct Draft {
    base_image_id: u64,
    next: Published,
    changes: Option<ChangedFacts>,
}

struct ChangedFacts {
    retired: Vec<BodyId>,
    facts: Vec<Dependency>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Dependency {
    Binding(FunctionRef),
    Receivers(ViewId),
}

struct SharedProgram {
    publication: Mutex<Published>,
    published_epoch: AtomicU64,
}
```

`Revision` pairs an immutable program with its execution backend. With JIT off there is no compilation queue or native directory. Keep AOT mounts and any required adapters alive under the [AOT contract](../../spec/aot.md). Native address maps and closure tags used for faults, exports or guarded calls belong to the relevant backend. A reusable address cannot identify a function across revisions.

The publisher alone owns link and replay state. A fixed runtime holds its captured revision. A live runtime also subscribes to publication. An initial link creates `Published` directly. Each update creates a private, single-use `Draft`. No successor needs a predecessor chain.

**Prepare.** Under the [SDK coordinator](../../../crates/kagari/src/program/reload.rs), capture replay inputs and the committed pair under the publication mutex. Release both locks before verification. A stripped patch needs only the Runtime base.

Use [patch verification and linking](../../../crates/kagari-runtime/src/code/patch.rs) for both inputs. Check predecessor, authority, contracts and retained demands. Allocate the image ID and checked next epoch. Before projection carry every replaced slot's existing `named_callable` demand into [argument layout selection](../../../crates/kagari-bytecode/src/verify/groups/analysis.rs). A saved v1 function value can still call B even when v2 never takes B's address. Link supplied bodies into units.

```rust
impl BindingPages {
    fn replace(
        &mut self,
        slot: FunctionRef,
        target: BodyRef,
        labels: Option<Arc<Labels>>,
        same_transport: bool,
    ) -> Result<(), LinkError> {
        let row = self
            .get_mut(slot.index())
            .ok_or(LinkError::MissingReplacement(slot))?;
        row.target = target;
        row.labels = labels;
        row.uniform_transport &= same_transport;
        Ok(())
    }
}
```

Clone the binding pages once per draft. Slot writes take no token. Reuse the existing [admission checks](../../spec/bytecode/patches.md#incremental-verification) during long traversals and the final token check before commit.

Use the verifier's slot map. Replace existing rows, preserving `introduced_in` and clearing omitted labels. Compute `same_transport` from checked old and new physical layouts. Append additions in slot order with the new image ID as introduction. Finally set `named_callable` for all checked named uses in one pass, including unchanged targets.

**Trace.** Replace `damage(x) = x + 10` by `x + 20`. The linker calls `pages.replace(FunctionRef::new(70), target, new_labels, same_transport)?` with the new body `(42, 0)`. [BindingPages](../../../crates/kagari-runtime/src/code/slots.rs) uses 64 rows per page. First write copies the shared radix path and page 1. Only row 6 changes target. Further edits reuse that private page.

```text
committed v1 ── page 0 ─────────── shared ───────── page 0 ── draft v2
             └─ page 1 [6] → (41, 9)    (42, 0) ← [6] page 1 ─┘
                slot 70, introduction 41 unchanged on both sides
```

Install the private pages in `next.revision.image.active_funcs`. Build descriptors, interfaces, static recipes, labels and directory from the same verified edits. No shared slot or old body is mutated.

#### Optimization dependencies

The linker reports what changed. Each optimized output records which mutable facts it used. The linker never walks a call graph to find optimized callers.

| Draft field | From verified edits |
| --- | --- |
| `retired` | Displaced definitions, e.g. `(41, 9)`. Saved selections remain valid. |
| `facts` | Emit `Binding(slot)` for each changed target or slot property such as transport, e.g. `Binding(70)`. Emit `Receivers(view)` for changed receiver sets including affected ancestor views. Use stable [ViewId](../../../crates/kagari-runtime/src/code/interfaces.rs) keys with `Hash` across wire reordering. |

Collect `ChangedFacts` only for a consumer that needs invalidation. Here that is the [JIT cache](reload-and-jit/native-cache.md#dependencies-and-invalidation), even when empty during preparation. The plain interpreter allocates no change set. All modes still perform [incremental verification](../../spec/bytecode/patches.md#incremental-verification).

**What can be shared?** A fold such as `2 + 3` depends only on the checked body. Verified Compact can carry it permanently. If A calls replaceable B by slot with conservative effects, replacing B leaves A's bytecode valid. If native A inlines B or relies on B never collecting, only that output needs invalidation. A future interpreter optimization consuming the same fact would have its own lifetime and dependencies.

Never bake a mutable assumption into portable bytecode or a shared `PreparedFunc`. Keep the ordinary call unless the optimization is confined to a valid view or can check its assumption before the first dependent operation and take the checked fallback on failure. Preserve polls, traps and completed effects. Never restart an admitted frame.

### 3. Publish and adopt

**Commit.** A worker can finish while the draft is being prepared. The [writer protocol](reload-and-jit/native-cache.md#publication-order) filters the latest matching JIT snapshot just before commit. Keep the existing [stage and switch](../../../crates/kagari-runtime/src/vm/publication.rs) ordering. The interpreter skips native staging entirely.

1. Finish required compilation before commit. When the SDK maintains source replay, take its coordinator before entering Runtime and hold it through the replay update. Runtime never requests this lock.
2. Stage outside the publication mutex. In JIT mode hold the installation writer guard from reading the base snapshot through the switch.
3. Under the publication mutex match the installation and `draft.base_image_id`, [recheck authority](../../spec/module-activation.md#live-installations-and-call-selection) and check cancellation one last time. Rejection leaves the published pair and replay unchanged.
4. Switch the JIT destination if present, replace `Published` and store the new epoch with Release. These operations cannot fail or call user code. Release Runtime locks before dropping old owners.
5. On success advance replay for source or clear it for binary, then release the SDK coordinator. Concurrent source preparation can only see a matching pair. Cancellation cannot undo a completed commit.

**Adopt.** At outer entry a live actor reads the epoch with Acquire. On change, briefly lock publication to clone the revision. Reserve any missing static cells and roots before committing the actor's view. Failure leaves lengths and view unchanged. Preserve Ready and Failed cells. An actor skipping v2 still installs its cold recipe at v3 with v2 descriptors and v3 ordinary calls.

```rust
struct ExecutionView {
    revision: Arc<Revision>,
    native: Option<NativeView>,
}

struct NativeView {
    observed_clock: u64,
    snapshot: Arc<JitSnapshot>,
}
```

The actor captures the [machine snapshot](reload-and-jit/native-cache.md#publication-order) from that same revision. Reuse the view across unchanged drives. Keep it through all nested calls and synchronous host reentry. The heap, stacks, statics, captures and host state remain actor-local.

**Release.** A saved closure keeps its lexical unit and descriptors. It can outlive the old `damage` implementation because its ordinary call owns only a slot. After the last exact owner, lexical edge and old view disappear, the old unit can drop even if stale machine code remains cached. Attach [literal tables](../../../crates/kagari-runtime/src/heap/strings.rs) before exposing raw slots. Escaped strings survive GC independently. Check [type-only retention](../../review.md#r13--type-and-layout-provenance-retains-retired-code) separately.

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

#### Interpreter specialization

Defer version-dependent interpreter inlining to [shared optimization](../native-execution.md#na05-shared-optimization-and-interpreter-acceptance). This refactor adds no interpreter cache. A parked frame keeps its original resume point and locals across drives. Dropping a cached entry cannot undo an inline copy already saved in a continuation. Keep ordinary calls across that boundary unless the resumed path can use the new drive's bindings without replay.

#### JIT hotspot detection

Design hotspot detection, thresholds and recompilation timing together in the JIT optimization pipeline. This review does not block the reload refactor. Keep the outer host call as the boundary for adopting newly published code, including across synchronous reentry.

Investigate the reported Tiered slowdown separately from warmup. For A calling B in a loop, compare Eager with Tiered warming A first or B first, then repeat after replacing B. Verify actual native execution across successive host calls before timing steady state. Check whether [batch selection](../../../crates/kagari-runtime/src/compact/jit/tier/selection.rs) leaves an already compiled B out of A's optimization context and changes inlining.

#### Function dispatch

Keep `VectorSync` in [BindingPages](../../../crates/kagari-runtime/src/code/slots.rs) for this refactor. This review does not block implementation or acceptance. Ordinary calls greatly outnumber reloads, so prioritize a short, fast lookup path in the [VM](../../../crates/kagari-runtime/src/vm/call.rs).
Compare the current tree with flat and grouped copy-on-write page directories on real call-heavy workloads with JIT off. Measure warm call latency and tick throughput without edits. Report single-slot update cost and retained memory separately at scale. Accept a higher update cost for a demonstrated execution gain within the existing [scale targets](../native-execution.md#large-project-acceptance).

## Remaining steps and acceptance

1. **Interpreter first.** Replace [multi-mode leases](../../../crates/kagari-runtime/src/code/lease.rs) with turn-based resolution and exact selections. With JIT off check the numeric example, skipped adoption, failed static reservation, reentry, cold and parked Futures, exact helpers and [queued calls](../../spec/module-activation.md#selected-code-and-adoption). On stripped input cover cycles, shared children and deep iterative release. Verify weak expiry, escaped strings and the [skipped static recipe](../../../crates/kagari-runtime/src/vm/tests/statics.rs).
   In the [Future test](../../../crates/kagari-runtime/src/vm/tests/async_execution.rs), the parked task returns `135` (v4 helper adds 30 to 5, v1 continuation adds 100). A stale helper gives `115`. Replacing the continuation too gives `335`. The cold task must report `Overflow` at the v1 source location. Keep this unoptimized oracle and repeat it when testing future interpreter specialization.
2. **Publish and share.** Reject a [sibling draft](../../../crates/kagari-runtime/src/vm/tests/patch.rs). Verify that an old box and a saved closure both return 325 after [interface reordering](../../../crates/kagari-runtime/src/vm/tests/interfaces.rs). Repeat the interpreter cases with JIT enabled, separate actor heaps and both publication orders. Check actual native entries for eligible synchronous calls. Async resumes stay interpreted. Pass the [cache acceptance cases](reload-and-jit/native-cache.md#remaining-steps-and-acceptance).
3. **Verify recovery.** Compare direct v3, v1 → v2 → v3 and 10,000 updates ending at v3 for equivalent work. Include fresh and retained handlers. Separate first call, recovery time, warm throughput, transitions, peak and retained bytes. Break out projections, indexes and native allocations on the [100k control](../../performance/runtime.md#ten-thousand-corrections). Preserve unaffected hot entries and apply the [reload ratios](../native-execution.md#hot-reload-acceptance) and [scale controls](../native-execution.md#large-project-acceptance). Update history alone must not permanently degrade optimization.
