# GC, allocation and collection storage

## Status and links

**Deferred proposal.** The [collector](../../architecture/gc.md) owns the
non-moving K=1 protocol, including reservations, roots and pacing.
The [Runtime contract](../../spec/runtime.md#gc-heap) owns observable
admission, failure and idle collection. See [allocator comparisons](../../performance/gc-storage.md),
[managed memory](architecture/managed-memory.md),
[pacing](architecture/collection-pacing.md) and
[storage](architecture/value-storage.md) for decisions and residual trials.

## Goal and non-goals

Reduce retained storage or pauses only with a demonstrated application
benefit. Preserve the 8-byte header, exact slot or aligned extent charge,
per-actor isolation, hot reload and deterministic rollback. Exclude concurrent
or cross-actor collection and any uninitialized-tail callback.

## Key decisions and invariants

Keep the current page allocator as control. A replacement must beat the
inline dynamic repeat path at matched geometry while preserving finite-quota
decisions, sparse backing and all reclamation obligations. Test immutable
extents after clearing Future captures, distinct object and line marks,
the entire frozen owner, capped Sweep work in bytes and all physical cards.
Keep allocator failure distinct from quota exhaustion. Match the independent
[physical counterexamples](../../review/gc.md#allocator-counterexamples-i1i12).
Report the [G3 and G6 controls](../../architecture/gc.md#implementation-and-acceptance)
separately.

## Remaining steps and acceptance

### Stage 3 · Deferred (reopen only on residual measured evidence)

- Non-moving **K=2** promotion (gated on spec amendment and all 15
  version-controlled K1–K15 transactional/weak-table/finalizer/rollback
  counterexamples; consider Idle-only K=2 closing to old before Major).
- **Moving GC** (gated on [Block 1](native-call-abi.md) writable roots across
  all participating backends and [RS-C0](jit-and-nursery.md#moving-root-gate)).
- Mixed 4 KiB / 32 KiB virtual-reserve blocks and blanket `ObjKind::Fields`
  packing.
