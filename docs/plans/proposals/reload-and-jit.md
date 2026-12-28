# Separate hot reload from JIT compilation

## Status and links

Proposed internal Rust design. [Activation](../../spec/module-activation.md), [JIT](../../spec/jit.md), [AOT](../../spec/aot.md) and the [publication walkthrough](../../architecture/runtime/reload.md) own current behavior. [Native execution](../native-execution.md) owns performance gates.

## Goal and non-goals

Runtime selects a computation with the interpreter alone. An optional JIT can discard and rebuild machine code without changing that selection. Preserve SDK APIs, patch authority, Compact encoding, verified transport, execution modes and the existing optimizer.

The Rust excerpts specify private types and method bodies in their respective modules. They use repository types and omit imports, visibility and unrelated methods.

## Key decisions and invariants

### 1. Interpreter ownership

Use the existing `FunctionRef` for a linked named slot. A concrete body is identified by live unit identity and its local `BodyIndex`. The two indices belong to different domains even when both contain 70.

```rust
struct Unit {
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
- `PreparedFunc` supplies checked concrete code, capture layout, literals, maps and origins. `Descriptors` supplies execution lineage, generation and layouts. Preserve applied types and provider bindings in the checked body and existing invocation payloads. Actor values, captures and live Host authority stay outside the image. Never store the dispatch root in a closure.
- Each turn borrows the actor's adopted image. Direct, recursive, named-value, interface and Native callback calls use its checked slots. Validate external handles against lineage, slot existence and introduction before lookup. Interface boxes use the selected application, ancestor adjustment and method ordinal even when wire rows move.

```rust
impl ProgramImage {
    fn ordinary(&self, slot: FunctionRef) -> Option<&BodyRef> {
        Some(&self.active_funcs.get(slot.index())?.target)
    }
}

impl BodyRef {
    fn capture(&self, child: BodyIndex, descriptors: &Arc<Descriptors>) -> Option<Selection> {
        let unit = if self.unit.body(child).is_some() {
            &self.unit
        } else {
            self.unit.child(child)?
        };
        let body = Self {
            unit: Arc::clone(unit),
            local: child,
        };
        Some(Selection {
            body,
            descriptors: Arc::clone(descriptors),
        })
    }
}
```

Only verified lexical operands call `capture` with the caller's descriptors. An ordinary call uses the turn's descriptors. A lexical child inherits checked substitutions. Escaping closures, cold Futures, admitted queued work and parked frames own the resulting `Selection`. Keep synchronous frames [compact](../../../crates/kagari-runtime/src/vm.rs) by borrowing the turn or indexing retained owners. Acquire ownership before suspension, escape or a safepoint that can drop the last owner.

A v1 factory reused in v2 can create a v2 selection. Its lexical child created under v3 retains v2 descriptors while its ordinary calls select v3.

### 2. Prepare, replace and publish

```rust
struct Revision {
    image: ProgramImage,
    compiled: CompiledCode,
    addresses: Option<Addresses>,
    closure_tags: Option<ClosureTags>,
}

#[derive(Clone)]
struct Published {
    revision: Arc<Revision>,
    reload: Arc<LineageReloadState>,
}

struct Draft {
    base_image_id: u64,
    next: Published,
}

struct SharedProgram {
    publication: Mutex<Published>,
    published_epoch: AtomicU64,
}
```

`Revision` pairs execution inputs for adoption. Bytecode uses `CompiledCode::Bytecode` with no native directories. An actor adopts an `Arc<Revision>` and keeps its own heap, statics and tasks. The publisher owns the installation directory. Split `StagedProgram` into committed data and a private single-use draft. An initial link creates `Published` directly. No successor owns its predecessor.

**Prepare.** Under the [SDK coordinator](../../../crates/kagari/src/program/reload.rs), pin replay inputs and clone the committed pair under the publication mutex. Release both locks before verification. A stripped patch pins only the Runtime base.

Use [patch verification and linking](../../../crates/kagari-runtime/src/code/patch.rs) for source and stripped edits. Verify predecessor, authority, contracts and retained demands. Allocate a fresh unique image ID and checked next epoch. Link supplied bodies into units. Use the verifier's slot map. A local child has no named slot. An addition appends a checked row via `push` with the new image ID as introduction. For replacements update only the draft's binding pages.

```rust
struct Replacement {
    slot: FunctionRef,
    target: BodyRef,
    labels: Option<Arc<Labels>>,
    newly_named: bool,
    same_transport: bool,
}

impl BindingPages {
    fn replace(&mut self, edit: Replacement) -> Result<(), LinkError> {
        let row = self
            .get_mut(edit.slot.index())
            .ok_or(LinkError::MissingReplacement(edit.slot))?;
        row.target = edit.target;
        row.labels = edit.labels;
        row.named_callable |= edit.newly_named;
        row.uniform_transport &= edit.same_transport;
        Ok(())
    }
}
```

Clone the binding pages once per draft. Slot writes take no token. Reuse the existing [admission checks](../../spec/bytecode/patches.md#incremental-verification) during long traversals and the final token check before commit.

Stream replacements from the linker, then append additions in slot order. The linker derives both flags from checked named uses and old/new physical transport equality, never from producer hints. Add the internal missing-slot error above. Preserve `introduced_in`, clear omitted labels and process any new named uses of unchanged slots too.

Set `revision.image.active_funcs` to the result. Build descriptors, static recipes, interface tables, directory and backend from the same verified change. A failed stage drops its private pages. Only the linker may call `finish_draft` with the pinned base.

```rust
fn finish_draft(base: &Published, revision: Revision, reload: LineageReloadState) -> Draft {
    Draft {
        base_image_id: base.revision.image.descriptors.image_id,
        next: Published {
            revision: Arc::new(revision),
            reload: Arc::new(reload),
        },
    }
}
```

**Trace.** Replace `damage(x) = x + 10` by `x + 20`. Its stable slot is 70 and its new patch-local ordinal is 0. [BindingPages](../../../crates/kagari-runtime/src/code/slots.rs) uses 64 rows per page. First write copies the shared radix path and page 1. Only row 6 changes target. The old target remains in v1. Further edits reuse that private page.

```rust
let edit = Replacement {
    slot: FunctionRef::new(70),
    target: BodyRef {
        unit: Arc::clone(&units[0]),
        local: BodyIndex::new(0),
    },
    labels: new_labels,
    newly_named: false,
    same_transport: true,
};
let mut pages = base.revision.image.active_funcs.clone();
pages.replace(edit)?;
```

This in-function example assumes the verified row and transport proof above. Production derives the ordinal and flags while linking. No shared slot or old body is mutated.

```text
committed v1 ── page 0 ─────────── shared ───────── page 0 ── draft v2
             └─ page 1 [6] → (U1, 9)    (U2, 0) ← [6] page 1 ─┘
                slot 70, introduction 41 unchanged on both sides
```

**Publish once.** Stage native work against the matching base outside the publication mutex. The proposed `stage_native<'a>(&self, base_id: u64, next: &'a Revision, cancel: &CancellationToken) -> Result<Option<Commit<'a>>, Fault>` wraps the existing [stage and switch](../../../crates/kagari-runtime/src/vm/publication.rs) protocol and returns `Ok(None)` for VM execution. Keep a separate owner for the staged guard so the candidate can move. SDK replay advances on a source commit and clears on a binary commit under the SDK coordinator. A rejected draft leaves it unchanged.

```rust
impl SharedProgram {
    fn changed(&self, active: &Revision) -> Option<Arc<Revision>> {
        let epoch = self.published_epoch.load(Ordering::Acquire);
        (epoch != active.image.descriptors.epoch).then(|| Arc::clone(&self.lock().revision))
    }

    fn publish(&self, draft: Draft, cancel: &CancellationToken) -> Result<(), Fault> {
        let next = Arc::clone(&draft.next.revision);
        let mut staged = self.stage_native(draft.base_image_id, &next, cancel)?;
        let mut live = self.lock();
        if live.revision.image.descriptors.image_id != draft.base_image_id {
            return Err(Fault::StaleImage);
        }
        cancel.check().map_err(|_| Fault::Cancelled)?;
        if let Some(change) = &mut staged {
            change.switch();
        }
        let old = mem::replace(&mut *live, draft.next);
        self.published_epoch
            .store(next.image.descriptors.epoch, Ordering::Release);
        drop(live);
        if let Some(change) = staged {
            change.finish();
        }
        drop(old);
        Ok(())
    }
}
```

Comparing the globally unique image ID rejects stale and foreign drafts. Epoch is only a fast-path signal. After the last check the switch cannot fail or run user code. No cancellation rolls back a completed commit.

**Adopt.** At outer entry or scheduler drive a live actor reads the epoch with Acquire and captures a changed revision under the mutex. Reserve missing static cells and roots before changing lengths or view. Keep Ready and Failed cells. Skipping v2 still installs its cold recipe at v3 with v2 descriptors and v3 ordinary calls. Fixed actors retain their revision. Synchronous Host reentry shares the turn.

**Results.** After adoption a saved `|x| damage(x) * 2` returns 50 for input 5. A saved named value for `damage` returns 25. If a second edit changes the factory to `* 3`, a fresh closure returns 75. A fixed v1 actor gets 30 from its own closure. Two drafts based on v1 can both propose epoch 2. Publishing one makes the other's base ID stale.

**Release.** The old `damage` unit can die when the last v1 view, exact owner and incoming lexical edge disappear, even while the saved closure lives. Attach [literal tables](../../../crates/kagari-runtime/src/heap/strings.rs) before exposing raw slots. Escaped strings survive GC independently. Check [type-only retention](../../review.md#r13--type-and-layout-provenance-retains-retired-code) separately.

### 3. Shared machine code and actor adoption

Actors of one installation share executable pages. Each [Runtime](../../../crates/kagari/src/program.rs) owns its heap, stack, static cells and Host state. The worker publishes once. Each actor pulls a view at its next outer call or scheduler drive. No actor registry, per-actor notification or machine-code copy is needed.

```text
Engine queue → worker → validate and merge under the installation cursor
                                          │
Revision → CompiledCode → JIT state → latest snapshot
                                          │
Actor A → NativeView ──────────────► Arc<Snapshot> ◄──── NativeView ← Actor B
                                          └─ entry → Arc<Batch> → JitImage → code pages
```

The [Rust cache design](reload-and-jit/native-cache.md) defines the entry keys, owners, dependencies and request states. Keep one worker and bounded queue per engine. The installation's cursor orders final merges with semantic commits. Each revision's JIT backend holds its own `Arc<JitCache>`. There is no per-actor machine-code cache.

| Signal or owner | What changes |
| --- | --- |
| `SharedProgram.published_epoch` | A semantic commit can change ordinary call selection. |
| `Queue.published` | The engine clock advances after a successful worker publication. |
| `JitCache.latest: Mutex<Arc<Snapshot>>` | A revision's latest directory contains the eligible bindings, reverse dependencies and visibility cutoff. |
| `ActorNative.view: Option<NativeView>` | An actor caches the observed engine clock and frozen snapshot under its adopted revision. |

#### From a compilation request to a shared entry

1. **Capture.** After successful static adoption, read the queue clock with Acquire before reading the revision's snapshot. On first use, revision change or clock mismatch, clone the snapshot Arc under its short lock and save the earlier observation. A racing advance remains detectable. Otherwise reuse the view without locking or cloning. A fixed actor still checks the clock for its pinned revision. Another installation can advance the clock while this snapshot's cutoff stays zero.
2. **Admit.** Freeze the revision and snapshot through the entire drive and synchronous reentry. [Look up the selected body](reload-and-jit/native-cache.md#identity-and-lookup) with the frame's actual permissions. On an optional miss, use a valid general entry or the VM before effects. Preserve eager preparation and required-entry errors. Unsupported suspension stays interpreted.
3. **Execute.** Each [native invocation](../../../crates/kagari-runtime/src/vm/jit.rs) receives the actor's own `JitVmCtx`, arguments and result storage. Shared code never embeds actor addresses or captures. Inner calls use the frozen view without polling either publication clock.
4. **Compile.** When the JIT [requests compilation](reload-and-jit/native-cache.md#compilation-requests), the worker compiles the exact root with its lexical children and the destination's ordinary bindings. A saved closure takes the same path. Rebuild mutable assumptions from checked, unspecialized input.
5. **Install.** [Validate and publish](reload-and-jit/native-cache.md#installation-order) the new snapshot before advancing the engine clock. No change to the semantic epoch is required.
6. **Reload.** Apply [reverse invalidation](reload-and-jit/native-cache.md#optimization-dependencies) to the latest directory, including any worker merge that won the race. If the patch won, reject stale worker results. Allow running jobs to finish. Keep unrelated entries and the prior turn's view. [Code owners](reload-and-jit/native-cache.md#entries-and-lifetime) remain charged through last use.

#### Two-actor acceptance trace

| Event | Actor A | Actor B |
| --- | --- | --- |
| Both start on revision 1, snapshot S0. The JIT requests compilation of `damage` during A's call. | Interprets the miss. | Finishes its drive on S0. |
| Worker publishes S1 with `damage` while A is still running. | Reentry still uses S0. | Next drive can use S1 with B's own heap. |
| A starts another drive before any edit. | Can enter the same S1 batch with A's heap. | No second compilation or code copy. |
| A patch replaces `damage` while A is running. | Finishes on revision 1 and S1. | Next live drive adopts revision 2 and its filtered snapshot even if the worker clock is unchanged. |
| A fresh demand triggers recompilation. | After adoption, uses the new body even during fallback. | Both actors can share the replacement entry on subsequent drives. |

Assert distinct actor-local effects, one shared allocation for the same entry, no mid-drive change and release after the last owner drops.

### 4. What this removes

| Current source of complexity | Replacement and deletion condition |
| --- | --- |
| [Root, Unit and Selected](../../../crates/kagari-runtime/src/code/lease.rs) share one interface. Only a root may resolve ordinary slots. | Give ordinary resolution to the turn and exact ownership to the selection. Remove storage-mode branching once every consumer uses the right owner. |
| [Detached and retained selection](../../../crates/kagari-runtime/src/compact/jit/tier/retained.rs) reconstruct different graphs after address reuse. | Start with the exact root in all cases. Remove special graph builders, template tracking and separate retry branches as their inputs, liveness and retry behavior move to the shared selector on the existing queue. |
| [Native entry selection](../../../crates/kagari-runtime/src/vm/jit.rs) separately looks for a rebound loop. | Make applicability a property of an entry in the frozen view. Delete rebound-only lookup after admission, roots, origins and stack parity. |
| [Cranelift general entries](../../../crates/kagari-codegen-cranelift/src/jit/compact.rs) cover several independent constraints. | Keep required routes. Consider omitting an optional duplicate only where pre-entry interpretation preserves behavior and measured performance. |

Keep paged bindings, checked transport adapters, short tags, local native addresses and exact allocation accounting where their independent users remain. None determines which ordinary implementation the program selects.

**Precedents.** [Lua's closure traversal](https://www.lua.org/source/5.4/lgc.c.html#traverseLclosure) keeps the code prototype reachable. [Erlang](https://www.erlang.org/doc/system/code_loading.html) distinguishes local and external calls. Kagari uses lexical edges and ordinary slots even inside a module and permits multiple live generations. [Julia's invalidation analysis](https://julialang.org/blog/2020/08/invalidations/) illustrates the latency cost of invalidating unrelated work. Kagari freezes the turn and changes eligibility at the next boundary.

### Deferred review

#### JIT hotspot detection

Design hotspot detection, thresholds and recompilation timing together in the JIT optimization pipeline. This review does not block the reload refactor. Keep the outer host call as the boundary for adopting newly published code, including across synchronous reentry.

Investigate the reported Tiered slowdown separately from warmup. For A calling B in a loop, compare Eager with Tiered warming A first or B first, then repeat after replacing B. Verify actual native execution across successive host calls before timing steady state. Check whether [batch selection](../../../crates/kagari-runtime/src/compact/jit/tier/selection.rs) leaves an already compiled B out of A's optimization context and changes inlining.

#### Function dispatch

Keep `VectorSync` in [BindingPages](../../../crates/kagari-runtime/src/code/slots.rs) for this refactor. This review does not block implementation or acceptance. Ordinary calls greatly outnumber reloads, so prioritize a short, fast lookup path in the [VM](../../../crates/kagari-runtime/src/vm/call.rs).
Compare the current tree with flat and grouped copy-on-write page directories on real call-heavy workloads with JIT off. Measure warm call latency and tick throughput without edits. Report single-slot update cost and retained memory separately at scale. Accept a higher update cost for a demonstrated execution gain within the existing [scale targets](../native-execution.md#large-project-acceptance).

## Remaining steps and acceptance

1. **Interpreter first.** Refactor selection and ownership with JIT off. Check the numeric oracle, skipped adoption, failed static reservation, synchronous reentry, parked and cold Futures, exact helpers and [queued work](../../spec/module-activation.md#selected-code-and-adoption). On stripped input verify shared children, cycles and deep release. Track weak expirations independently of results and resident bytes. Reject a [sibling draft handle](../../../crates/kagari-runtime/src/vm/tests/patch.rs) and check that both the old box and saved closure return 325 after [interface table reorder](../../../crates/kagari-runtime/src/vm/tests/interfaces.rs). Check the escaped string after collection and the [skipped static recipe](../../../crates/kagari-runtime/src/vm/tests/statics.rs).
2. **Unify compilation and admission.** Repeat against the VM oracle with actual native entry counts. Cover changed effects, interface additions, mixed-origin traps, GC and cancellation, both worker/patch orders, stale work after tag reuse and last-owner budget release. Make B change x from 1 to 2 and collect. The saved caller must observe 1 then 2. Request two different entry capabilities on one root and race the last worker advance against actor capture. Extend the [worker controls](../../../crates/kagari-runtime/src/compact/jit/tier/tests.rs) and [closure tests](../../../crates/kagari-runtime/src/vm/tests/async_execution/closure_reload.rs). Delete the superseded routes when their cases pass.
3. **Verify recovery.** Compare direct v3, v1 → v2 → v3 and 10,000 updates ending at v3 with equivalent input, actor state and final computation. Pair a retained handler with an equivalent fresh one. Record first call, time to native recovery, warm cost, transitions, peak and retained bytes separately. Break out projected inputs, indexes and machine allocations on the [100k control](../../performance/runtime.md#ten-thousand-corrections). Check that collecting a saved closure releases its specialization even with the new view alive, and repeat with release order reversed. Preserve unchanged hot entries. Apply the [reload ratios](../native-execution.md#hot-reload-acceptance) and [scale controls](../native-execution.md#large-project-acceptance). A fallback can cost time. A permanent loss of optimization due solely to update history fails the design.
