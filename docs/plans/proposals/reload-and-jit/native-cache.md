# JIT compilation, sharing and deferred reclamation

## Status and links

Proposed Rust design for [hot reload and JIT ownership](../reload-and-jit.md). [JIT execution](../../../spec/jit.md), [backend obligations](../../../spec/codegen-backend.md) and [AOT](../../../spec/aot.md) remain authoritative for shipped behavior. [Native execution](../../native-execution.md) owns performance gates.

## Goal and non-goals

Compile one selected function using its verified context. Cache one optional entry per definition in a snapshot. The interpreter remains sufficient if the cache is empty. A cache miss can cost time but cannot change the chosen computation.

The JIT owns its machine code. A closure keeps the interpreter's [selection](../reload-and-jit.md#1-interpreter-ownership). Collection of that closure does no JIT work. [Hotspot detection](../reload-and-jit.md#jit-hotspot-detection), optimization policy and physical code allocation tuning remain separate.

## Key decisions and invariants

### Ownership and lookup

```text
selected BodyRef ──→ Unit ──→ verified function and lexical children
       │              ↑
       │ id()         └── Weak<Unit> used only during cache maintenance
       ↓
frozen JitSnapshot.entries[BodyId] ──→ CachedEntry ──→ MachineCode
```

The Rust sketches omit imports, diagnostics and unchanged platform details. Each root's [JitImage](../../../../crates/kagari-exec/src/jit/image.rs) owns executable storage and metadata for stack bounds, roots and faults. A local index names an entry only inside that image. Several images may share a physical allocation.

```rust
struct MachineCode {
    image: JitImage,
    local: usize,
}

struct CachedEntry {
    owner: Weak<Unit>,
    code: MachineCode,
    dependencies: Box<[Dependency]>,
}

#[derive(Clone)]
struct JitSnapshot {
    entries: HashTrieMapSync<BodyId, CachedEntry>,
    dependents: HashTrieMapSync<Dependency, HashTrieSetSync<BodyId>>,
}

impl JitSnapshot {
    fn lookup(&self, selected: BodyId) -> Option<&MachineCode> {
        let entry = self.entries.get(&selected)?;
        Some(&entry.code)
    }
}
```

`HashTrieMapSync` already shares unchanged rows. Replace or remove whole rows so `CachedEntry` needs neither `Clone` nor its own Arc. The returned borrow ends with the snapshot borrow. Keep a single actor view alive throughout the drive. A hit needs no reference count change, weak upgrade, cache lock, publication poll or dependency walk.

1. The VM selects the exact body and descriptors. Derive the ID from the borrowed unit and local ordinal without cloning an Arc. A live selection proves the definition exists. Its non-reused [identity](../reload-and-jit.md#1-interpreter-ownership) identifies the cache row, including after the definition leaves ordinary routing.
2. Use the same selected implementation for reservation and entry. Preserve authority, observation, exclusion, cancellation, depth, stack, GC, argument transport and reentry checks. On an optional miss or failed optimization precondition, use the VM before effects where permitted. Required failures remain explicit. Never replay a prefix.
3. Supply actor-specific state through `JitVmCtx` and the actual arguments. A saved computation has its own captures, providers and descriptors. Its ordinary callees use the frozen program. Code cannot assume that a retained frame can publish an adopted child frame. Guard sensitive operations or leave the ordinary VM operation intact.
4. Preserve the execution generation of **each inlined scope**. A saved v1 closure A can create a v1 lexical child and call ordinary B under v2. Allocations inside B belong to v2 even when B is inlined. If the backend can supply only A's [struct epoch](../../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs), keep that call intact. Never embed actor pointers or a definition's birth epoch.

**Backend boundary.** One cache row per root is independent of how many functions the compiler processes together. Inlining B into A alone does not request a public entry for B. Charge all emitted private code. Protect required routes from optional eviction and preserve AOT mounts.

The [current compiler contract](../../../spec/codegen-backend.md) requires a general entry and [retained JIT execution](../../../spec/jit.md#code-lifetime-and-reload) uses it on failure. First decouple cache ownership while respecting those contracts. To omit a separate optional fallback, update the owning specs and [backend](../../../../crates/kagari-codegen-cranelift/src/jit/compact.rs) together after proving pre-entry VM fallback preserves stack checks, effects, retained calls and performance. Keep required admission errors explicit.

### Compilation requests

```rust
struct CompileRequest {
    target: Weak<Cursor>,
    unit: Weak<Unit>,
    local: BodyIndex,
}

struct CompileInput<'a> {
    root: BodyRef,
    context: &'a ProgramImage,
}

struct CompileResult {
    root: BodyId,
    code: MachineCode,
    dependencies: Box<[Dependency]>,
}
```

```text
queued request   weak unit + local ordinal + destination cursor
at dequeue       selected root + current program → checked projection
compile          projected graph → root code + consumed facts
at installation  same destination and live root → merge into latest snapshot
```

**Request.** Eager preparation chooses eligible roots at link time. Tiered and recovery work use the same compiler on demand. Only at actual submission, try the cursor without waiting. Skip if busy or if the actor's revision has retired. A fixed v1 actor cannot benefit from repeatedly queuing work for v2. The bounded engine queue holds only weak owners. A skipped or rejected submission leaves later demand eligible.

**Resolve.** At dequeue upgrade the weak owners and read the current destination. Skip an expired unit, missing local or suitable cache hit. Resolve the root in that unit, even if the active slot now names another body. Keep the request's weak unit and a weak identity for the destination revision with the job. A request queued before an edit can use the new context. A completed result is tied to the exact context used to compile it.

**Project.** Borrow `CompileInput` while building a bounded, owned graph from verified material. Follow lexical operands through the root's defining family. Resolve ordinary operands from the destination's slot and interface tables. Keep original body identities, layouts, authorities and origin maps through relocation. Save enough verified input for future reprojection. Release temporary strong owners before background optimization once the input is self-contained. Never borrow an actor or its heap.

**Compile.** Choose expansion independently at each call site. B may be an input whether or not it has a cached entry. A private copy of B belongs to A's output. Publishing A requires no standalone B. Preserve checked operations at unsupported or over-budget edges. Recompute transformed effects, roots and safepoints using the current inputs, including within recursive groups. Release scratch after the job.

**Install.** Under the [writer protocol](#publication-order), require the same current revision and upgrade the original unit. Match the returned root ID to that unit and local ordinal. Validate the result, assumptions and budget. Build the cache row with a weak reference to that unit. If the program changed during compilation, discard the result. If only the cache changed, merge into its latest snapshot. A surviving root remains eligible for recompilation after invalidation, stale work or temporary failure. Do not scan the queue or cancel running compilation on reload.

### Dependencies and invalidation

The draft supplies [`ChangedFacts` and the dependency keys](../reload-and-jit.md#optimization-dependencies). Only `JitSnapshot` owns the reverse index for machine code. Build it from each `CompileResult`, independently of any other output for the same body.

| Fact used by the final code | Dependency |
| --- | --- |
| An implementation is inlined, folded, called directly within the artifact or used to prove effects, stack, transport or GC safety | `Binding(slot)` for each mutable binding consumed |
| An unguarded call relies on a unique receiver target | `Receivers(view)` and the selected binding. Include affected ancestor views when a receiver is added. |
| Ordinary slot lookup with conservative effects | No dependency on the callee implementation |
| Lexical child fixed by the root's unit | Its identity is fixed. Propagate any mutable facts used inside its private copy. |

The optimizer reports the facts each final root actually consumed. Translate compilation-local indices through checked origins. Follow [private calls within that artifact](../../../../crates/kagari-exec/src/jit/image.rs) and its exports, visiting each implementation once per root even through cycles. A separate public entry for a callee cannot end this walk. Bound proof collection with the optimization that needs it. Keep the original checked call when a proof cannot be represented or exceeds budget. Never traverse unrelated program edges.

Keep direct private addresses inside the same owned artifact. Calls between independent artifacts use ordinary resolution or checked dispatch through the frozen view. A recycled [closure tag](../../../../crates/kagari-runtime/src/code/closure_tags.rs) or native address alone never proves identity. Check the live definition before using such a shortcut or keep ordinary dispatch. No root may rely on the lifetime or specialized proof of another cache row.

**Example.** A inlines B. D calls B by slot. B folds C when compiled, and A also uses that folded result.

```text
entries                       dependents
A → code for A including B    Binding(B) → {A}
B → code for B                Binding(C) → {A, B}
D → code for D
```

Replacing C removes C's old root if present and the rows for A and B. D stays valid. The same result holds if A directly calls a private B that folds C without inlining B. Evicting public B cannot change A's private copy. A records C even if B has no public entry. If D used B's former no-collection proof, it would also record every mutable binding supporting that proof.

**Update the private successor.**

1. Under the [writer guard](#publication-order), read the latest snapshot. Start with `changes.retired` and add all dependents found for each key in `changes.facts`. Deduplicate before changing the index. This includes a worker's first entry installed after draft preparation. A saved retired root can be compiled again against a new context while it lives.
2. For each removed or replaced row, unlink its ID from every reverse set named by its dependencies. Remove empty sets and any associated export. Leave unrelated entries shared.
3. Insert each validated new entry and its deduplicated reverse edges together. A cache eviction alone changes no program binding. Other artifacts remain valid because their correctness is independent of the evicted code.

This follows the [final-consumer rule](../../../spec/jit.md#optimization-dependencies-across-patches). For example, changing a helper from a pure read to a write followed by collection must invalidate dependent eliminated loads and omitted roots even when no call instruction survived.

### Publication order

```rust
struct JitCache {
    cursor: Arc<Cursor>,
    latest: Mutex<Arc<JitSnapshot>>,
}

struct Cursor {
    current: Mutex<Weak<Revision>>,
    live: Arc<Live>,
}
```

Each JIT revision owns its latest snapshot. All revisions of one installation share a cursor and allocation accounting. The cursor targets the initial revision weakly to avoid a cycle. Only the engine's single worker publishes cache-only changes, including pressure cleanup. This gives the shared engine clock one writer even when several installations compile. Reload publishes through the semantic epoch.

| Writer | Work while holding `Cursor.current` |
| --- | --- |
| Worker | Recheck the captured revision by identity. Merge additions or removals into its latest snapshot, swap the snapshot, then advance the engine clock with Release. Reject overflow before exposure. |
| Reload | Verify the base, read the latest snapshot, invalidate changed facts, and initialize the successor's directory. Keep the guard through the [semantic commit](../reload-and-jit.md#3-publish-and-adopt) and destination switch. |

Compile outside these locks. Use `latest` only to read or swap an Arc. Release it before taking the semantic publication mutex. Never request the cursor while holding either inner lock. Keep graph work and index edits outside both inner locks. Readers release the publication mutex before reading a revision's cache. A rejected draft exposes no partial change.

If the worker wins, the patch filters its new entries too, preserving unrelated neighbors. If the patch wins, the old result cannot overwrite the successor. A worker advance alone cannot reject a semantic draft.

**Reader.** After successful static adoption, load the engine clock with Acquire before cloning the chosen revision's latest snapshot. Cache that earlier observation. A racing advance remains detectable next drive. Reuse the view without locking or cloning while both revision and clock match. A fixed actor observes publications for its pinned revision. After the cursor moves, that revision retains its last snapshot. No notifications, actor registry or per-runtime machine-code copies are needed.

### Deferred reclamation

**Invalidation is mandatory at publication. Reclamation can wait.** New calls must never use invalid assumptions. Unreachable code can occupy budget until maintenance and the last reader release it.

| Event | Action |
| --- | --- |
| Last closure, task or lexical owner disappears | Release the interpreter unit normally. The cache's weak owner cannot keep it alive. No callback into the JIT. |
| Reload | Remove invalid rows unconditionally. Leave unrelated rows shared. No liveness probe or cache sweep is needed. |
| Optional code or index budget under pressure | On the maintenance path inspect cached optional entries for dead units. Unlink stale rows and their reverse edges. Retry admission only if actual available capacity permits it. |
| Old actor still holds a snapshot | Keep every reachable allocation charged. Return its charge only when the last owner drops. |

Only maintenance probes `CachedEntry.owner` with `upgrade()`. A failed upgrade is final because an identity cannot be reused. A live unit may outlast one closure and serve several other selections. Machine code and its metadata must not strongly retain the unit, its owning revision or a previous snapshot. Keep required execution data independently owned or borrow it from the admitted selection.

**Budget pressure.** Let fresh demand reach cleanup before the [zero-capacity or waiting early return](../../../../crates/kagari-runtime/src/compact/jit/tier.rs). A dead definition changes neither charged bytes nor the publication clock. Suppressing repeated compilation must still allow cleanup to progress.

1. The worker walks installed optional rows in bounded chunks outside the writer lock. Advance beyond live prefixes. Avoid a timer, expiry queue or scan of program definitions.
2. Under the writer guard verify that the sampled revision and snapshot are still current. Discard a stale pass. Unlink dead rows and their reverse edges. Publish even if the pending job still cannot fit.
3. Drop the worker's old snapshot before checking available bytes again. Stop when enough room exists. If readers retain the memory, defer compilation and leave the VM available.

Prefer independently releasable root artifacts. Charge shared executable storage once through its last owner, including code kept by older views. If several roots share one allocation, removing one entry cannot release the surviving sibling's bytes. Account for index and dependency storage too. With no reload or pressure, unused cache data can remain within budget indefinitely.

## Remaining steps and acceptance

- **Selection.** Run the [two-runtime example](../reload-and-jit.md#example-with-two-live-runtimes) with and without JIT. Check a saved factory after ordinal reuse and the [epoch overflow case](../../../../crates/kagari-codegen-cranelift/src/jit/compact/tests/allocation.rs). Assert v1 lexical and v2 ordinary allocations in one drive. Verify faults, stack bounds, GC, cancellation and synchronous reentry. Compare actual native transfers and results independently.
- **Dependencies.** Exercise A, B, C and D above with and without a standalone B. Repeat with A → B inlining disabled and confirm an actual private call. Replace C and check that A loses its native entry, A's verified body survives and D stays compiled. Cover a private cycle, a new interface receiver and a collecting replacement. Check the same results with JIT off and with the optional cache cleared.
- **Publication.** Extend the [worker controls](../../../../crates/kagari-runtime/src/compact/jit/tier/tests.rs) and [closure tests](../../../../crates/kagari-runtime/src/vm/tests/async_execution/closure_reload.rs). Race both writer orders, stale results and tag reuse. Verify one shared allocation across actors. Interleave cleanup and compilation across installations, including clock exhaustion. A fixed actor on a retired revision must not generate requests for its successor.
- **Hot path.** Verify repeated hits from a frozen view borrow the entry without a reference-count update or owner check. Include concurrent runtimes sharing one entry. Separate first entry, warm execution and cache maintenance.
- **Reclamation.** Fill the budget, block Y, then drop the last owner of X beyond the first cleanup chunk. With no further edit or successful compilation, new demand for Y must let the worker prune X and its edges. Hold an old view through cleanup, check final refund after release and retry Y. Repeat with a live sibling sharing an allocation. Apply the [recovery and scale gates](../reload-and-jit.md#remaining-steps-and-acceptance).
