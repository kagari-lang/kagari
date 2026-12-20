# Collector ownership

The [Runtime paged heap](spec/runtime.md#gc-heap) owns executable storage and
tracing. The [Runtime architecture](architecture/runtime.md) maps heap, VM,
Native/Host and task boundaries. The standalone collector's implementation and
benchmark recipes are preserved in Git at `2faa82413`. They describe a different
allocation and tracing API, with separate denominators in the performance history.

## Runtime integration map

The actor traces exact verified reference banks, statics, owned values, parked
continuations and protected Native payload edges. Hosts use scoped external
capabilities. `PagePool` owns bounded reuse of nonmoving size-class pages. Heap
space and borrow failures remain local to an actor. See [values and roots](architecture/runtime.md#values-and-roots).

## Mutation and scanner coordination

A traced update must protect the displaced reference during the exclusive payload
loan and release the loan before collecting. Required initializer roots and call
scratch are published at safe points. Native finalization detaches traceable
state before invoking Rust destruction. See [managed graph and access](spec/runtime.md#managed-graph-and-access).

## Future evolution: nonmoving generational GC and fragmentation control

> [!NOTE]
> Design notes for a deferred, evidence-gated runtime evolution. The shipped
> collector remains a per-actor nonmoving stop-the-world mark-sweep heap.

### Why generational collection will eventually matter

The current per-actor nonmoving mark-sweep heap (`GcHeap`, 4 KiB size-class
`PagePool`, and individual large `Block`s) is well suited to small heaps and
allocation-light loops. Under mixed-lifetime workloads — large persistent state
(in-memory tables/indexes or long-lived game-server state) combined with high-rate
short-lived allocations (tokens, AST nodes, intermediate query rows, temporary
strings) — every collection re-traces the full persistent old set, making pause
time proportional to live old bytes rather than newly allocated survivors.

### Preferred model: nonmoving generational mark-sweep

Rather than adopting a general moving/copying collector — which requires
relocating StackMaps, derived-pointer tracking, and writable register/frame
rewriting across Cranelift and LLVM backends — the preferred direction for
Kagari's per-actor heaps is **nonmoving generational (sticky) mark-sweep**:

- **Stable object addresses:** Promotion flips age metadata rather than moving
  objects, preserving existing JIT, AOT, and Host pointer invariants.
- **Ref-bank-only write barriers:** Because Kagari already separates managed
  reference slots (`GcSlot`) from scalar banks, write barriers (card table or
  remembered set) apply only to reference writes. Scalar-heavy loops (`f64`,
  `i64`) pay zero barrier cost.
- **Scoped minor pauses:** Minor GC traces only roots plus the remembered set
  into young objects; major pause tails can later be bounded with incremental
  tri-color marking if large actors require it.

### Fragmentation control without general moving GC

1. **Finer size classes:** Refine `SLOT_SIZES` (currently
   `[16, 32, 48, 64, 128, 256, 512]`, where 2x steps above 64 B allow up to
   ~50% internal waste) toward ~12.5%–25% steps to bound internal fragmentation
   around ~15%.
2. **Most-full-first page selection:** After sweep, prioritize allocating from
   the fullest available pages so sparse pages are not refilled with fresh
   allocations and can drain naturally back to `PagePool` / OS memory.
3. **Lifetime page segregation:** Separating freshly allocated young pages from
   promoted/old pages prevents a single long-lived object from pinning an
   otherwise dead 4 KiB page.

### Fallback compaction at actor quiescent boundaries

Relocating objects at inner script call boundaries still breaks live caller JIT
frames and callee-saved registers. However, at **top-level Host ↔ Actor
quiescent boundaries** (between top-level invocations, when the script call
stack is empty), no JIT frame or CPU register holds a raw `GcPtr`: every live
root sits in explicit runtime-owned tables (`static_roots`, `RootSlab`,
`FutureTable`, `CallableTable`, `scoped`), and Hosts interact through handles
rather than raw addresses.

This allows an optional **partial sparse-page evacuation** with no compiler
StackMap support and negligible hot-path cost:

- **Zero extra scanning to detect fragmentation:** During the existing Major GC
  `sweep()`, pages are already walked and live/reserved bytes are known. At
  sweep end, evaluate one integer check (e.g., `total_pages >= 64`,
  `live_bytes * 5 < reserved_bytes * 2` [<40% utilization], and
  `sparse_pages >= 8` [<25% filled]) and latch a 1-bit `compact_pending` flag.
- **Zero-cost runtime trigger:** Fold `compact_pending` into the existing
  top-level epilogue status bitmask (or expose an explicit Host idle-window hook
  such as `compact_if_needed()` so hot invocation paths have no extra branch).
- **Bounded work and hysteresis:** Evacuate only the sparsest pages into
  partially filled pages, rewrite heap `GcSlot` edges and explicit root tables,
  and release emptied pages. Apply a hysteresis stop threshold (e.g., >=65%
  utilization) plus a major-GC epoch cooldown to prevent thrashing.

### Activation gate

Reduce avoidable allocation first (escape analysis / scalar replacement,
container and lowering efficiency). Implement write barriers, generational
marking, or quiescent sparse-page evacuation only when realistic long-running
workloads demonstrate measured GC pause ratio, P99 tail latency, or sustained
heap fragmentation that justifies the added runtime complexity.
