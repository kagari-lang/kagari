# JIT compilation, sharing and deferred reclamation

## Status and links

Implementation design for [hot reload and JIT ownership](../reload-and-jit.md). [JIT execution](../../spec/jit.md), [backend obligations](../../spec/codegen-backend.md) and [AOT](../../spec/aot.md) remain authoritative for shipped behavior. [Native execution](../native-execution.md) owns performance gates.

## Goal and non-goals

Compile one selected function using its verified context. Cache one optional entry per definition in a snapshot. The interpreter remains sufficient if the cache is empty. A cache miss can cost time but cannot change the chosen computation.

The JIT owns its machine code. A closure keeps the interpreter's [selection](../reload-and-jit.md#1-interpreter-ownership). Collection of that closure does no JIT work. [Hotspot detection](../proposals/reload-followups.md#jit-hotspot-detection), optimization policy and physical code allocation tuning remain separate.

## Key decisions and invariants

### Ownership and lookup

See [native publication](../../architecture/runtime/reload.md#native-publication)
and [verified compiler inputs](../../architecture/runtime/reload.md#verified-compiler-inputs).
Keep [general and required entries](../../spec/jit.md#code-lifetime-and-reload)
and [AOT](../../spec/aot.md) admission intact.

### Compilation requests

**Request.** Eager preparation chooses eligible roots at link time. Tiered and recovery work use the same compiler on demand. Only at actual submission, try the cursor without waiting. Skip if busy or if the actor's revision has retired. A fixed v1 actor cannot benefit from repeatedly queuing work for v2. The bounded engine queue holds only weak owners. A skipped or rejected submission leaves later demand eligible.

**Resolve.** At dequeue upgrade the weak owners and read the current destination. Skip an expired unit, missing local or suitable cache hit. Resolve the root in that unit, even if the active slot now names another body. Keep the request's weak unit and a weak identity for the destination revision with the job. A request queued before an edit can use the new context. A completed result is tied to the exact context used to compile it.

**Install.** Under the [writer protocol](#publication-order), require the same current revision and upgrade the original unit. Match the returned root ID to that unit and local ordinal. Validate the result, assumptions and budget. Build the cache row with a weak reference to that unit. If the program changed during compilation, discard the result. If only the cache changed, merge into its latest snapshot. A surviving root remains eligible for recompilation after invalidation, stale work or temporary failure. Do not scan the queue or cancel running compilation on reload.

### Dependencies and invalidation

See [final optimization consumers](../../architecture/runtime/reload.md#final-optimization-consumers)
and [backend obligations](../../spec/codegen-backend.md).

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

Only the worker or a cache writer probes the projection's weak unit. A failed upgrade is final because an identity cannot be reused. A live unit may outlast one closure and serve several other selections. Machine code and its metadata must not strongly retain the unit, its owning revision or a previous snapshot. Keep required execution data independently owned or borrow it from the admitted selection.

**Budget pressure.** Let fresh demand reach cleanup before the [zero-capacity or waiting early return](../../../crates/kagari-runtime/src/compact/jit/tier.rs). A dead definition changes neither charged bytes nor the publication clock. Suppressing repeated compilation must still allow cleanup to progress.

1. The worker walks installed optional rows in bounded chunks outside the writer lock. Advance beyond live prefixes. Avoid a timer, expiry queue or scan of program definitions.
2. Under the writer guard verify that the sampled revision and snapshot are still current. Discard a stale pass. Unlink dead rows and their reverse edges. Publish even if the pending job still cannot fit.
3. Drop the worker's old snapshot before checking available bytes again. Stop when enough room exists. If readers retain the memory, defer compilation and leave the VM available.

Prefer independently releasable root artifacts. Charge shared executable storage once through its last owner, including code kept by older views. If several roots share one allocation, removing one entry cannot release the surviving sibling's bytes. Account for index and dependency storage too. With no reload or pressure, unused cache data can remain within budget indefinitely.

## Remaining steps and acceptance

- **Selection.** Run the [two-runtime example](../reload-and-jit.md#example-with-two-live-runtimes) with and without JIT. Check a saved factory after ordinal reuse and the [epoch overflow case](../../../crates/kagari-codegen-cranelift/src/jit/compact/tests/allocation.rs). Assert v1 lexical and v2 ordinary allocations in one drive. Verify faults, stack bounds, GC, cancellation and synchronous reentry. Compare actual native transfers and results independently.
- **Publication.** Extend the [worker controls](../../../crates/kagari-runtime/src/compact/jit/tier/tests.rs) and [closure tests](../../../crates/kagari-runtime/src/vm/tests/async_execution/closure_reload.rs). Race both writer orders, stale results and tag reuse. Verify one shared allocation across actors. Interleave cleanup and compilation across installations, including clock exhaustion. A fixed actor on a retired revision must not generate requests for its successor.
- **Hot path.** Verify repeated hits from a frozen view borrow the entry without a reference-count update or owner check. Include concurrent runtimes sharing one entry. Separate first entry, warm execution and cache maintenance.
- **Reclamation.** Fill the budget, block Y, then drop the last owner of X beyond the first cleanup chunk. With no further edit or successful compilation, new demand for Y must let the worker prune X and its edges. Hold an old view through cleanup, check final refund after release and retry Y. Repeat with a live sibling sharing an allocation. Apply the [recovery and scale gates](../reload-and-jit.md#remaining-steps-and-acceptance).
