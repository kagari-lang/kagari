# Proposal: GC, Allocation, Object Layout and Collection Storage

## Status and links

- **Status:** Converged candidate design (Topic 2); implementation is deferred.
  [W6](../../architecture/gc.md) and [Runtime contract](../../spec/runtime.md#gc-heap)
  remain authoritative until cutover.
- **Related architecture and plans:** [Architecture overview](architecture-overview.md),
  [08 · Values](architecture/object-and-value-model.md),
  [08a · Storage](architecture/value-storage.md),
  [09 · Managed memory](architecture/managed-memory.md),
  [09a · Collection pacing](architecture/collection-pacing.md),
  [14 · Standard library](architecture/standard-library.md),
  [Native call ABI](native-call-abi.md),
  [JIT and nursery research](jit-and-nursery.md),
  [Native workloads](../native-workloads.md),
  [Value layout](../value-layout.md).

## Goal and non-goals

### Goal

Close the allocation, short-string, young-generation pacing and layout gaps
contributing to Kagari's AWFY misses (`Storage 5.30x`, `Havlak 4.44x`,
`JSON 2.26x`, `DeltaBlue 2.07x`, `CD 2.01x`) and long-running service tails
while preserving Kagari's 8-byte `ObjHeader`, deterministic per-actor
`max_live_bytes` quotas (billed by actual allocator slot/aligned object extent,
matching Go/Lua/HotSpot instead of forcing byte-exact logical-layout fallback),
W6's matched G3/G6 pause and write-barrier gates (per
[`docs/architecture/gc.md`](../../architecture/gc.md), without applying one
pause threshold across all AWFY cases), and hot reload isolation.

### Non-goals

- Concurrent or multi-threaded GC across actors (each actor owns an exclusive
  single-threaded `GcHeap`).
- Replacing W6 without head-to-head parity and net gains over an enhanced W6
  control on matched geometry, sparse multi-actor footprints and finite quotas.
- Landing K=2 promotion or moving GC before their full transactional and
  writable-root proofs pass.
- Blanket scalar packing of ordinary `ObjKind::Fields` structs, or shipping
  the cancelled `reserve_repeat_ref` uninitialized-tail C-ABI callback. The
  standalone prototype measured a ~0.7% speedup with 50% code growth and
  added cross-ABI safety obligations.

## Key decisions and invariants

Separate four independent owners instead of coupling them to one allocator:

```text
Verified Exec Layout -> Runtime Allocation Policy (exact live_bytes, >=64-slot cards, path)
  -> Actor Heap Supply (small-object allocator | exact short-string pool | large blocks)
  -> Unified liveness / weak-table / finalizer commit -> Non-moving K=1 generational GC
```

### 1. Ground-truth constraints from the live codebase

1. **Dynamic allocation vs size geometry (`Storage 5.30x`):**
   - `Storage` allocates 4,096,000 dynamic `repeat_ref` arrays (lengths 1–10,
     16–88 B) and 0 individual blocks. The [41.7% sample share](../../performance/architecture/native.md#independent-stacks-on-the-ordinary-worker)
     covers `repeat_ref` reservation, fill and return together. It cannot
     isolate the cost of crossing the C ABI.
   - Rounding lengths 8–10 (72/80/88 B) into W6's 128 B class incurs
     **+17.8% excess charge**
     (`346,416` vs `294,032 B`, i.e. a **15.1% reduction** if 80/96 B classes
     are added — at the trade-off of expanding a sparse single-actor footprint
     from 1 page to 2 pages).
   - Measure the ABI crossing independently with an equal-charge control
     comparing `extern "C"` and inline JIT paths with the same checks, size
     classes, fill and publication. Keep this comparison separate from the
     Stage 2 allocator trials.
2. **Allocator-slot `max_live_bytes` quota & static short literals:**
   - **Unified placement and charging (user-authorized):** replace the legacy
     byte-exact logical-layout guard (`max_live_bytes == usize::MAX ||
     SLOT_SIZES[class] == layout.size()`) in `Classes::string_class` and
     `heap/strings.rs` with one quota-independent placement model
     (`Placement::{Page, Individual}`) billed by occupied allocator-slot stride
     or complete aligned individual extent (preserving Kagari's hard admission
     contract and rollback while removing finite-vs-unlimited path splits;
     update `docs/spec/runtime.md`, `docs/spec/security.md` and
     `docs/architecture/runtime.md` when this lands).
   - **Static short literals under finite quotas:** enable immutable sharing of
     the bounded 129-entry empty/ASCII table (`shares_literals()`) regardless
     of quota (compiled literals are already exempt at zero quota; preserve
     bounds, UTF-8, reentry and cancellation checks; never generalize into
     unbounded dynamic interning).
   - **M1 short-string density classes:** keep M1's four string-only classes
     (`12/20/24/28 B`) provisionally pending benchmark comparison against
     general-only and `20/24 B`-only configurations (`20 B` +59.7% and `24 B`
     +33.1% slots/page vs `12 B` +3.2% under the 256-slot page bitmap cap and
     `28 B` +13.7%).
3. **W6's `young_budget` is coupled, and K=1 is a core transactional invariant:**
   - W6 already scales its young interval from 2 MiB to 6 MiB when cumulative
     promotion exceeds `since_major / 3`, but `young_budget` also drives Major
     minimum growth/volume (`8x`), idle page retention and literal adoption.
   - Changing K=1 (`docs/spec/runtime.md`: every young survivor becomes old at
     Minor commit) to non-moving K=2 breaks 10 live invariants: `RootSlab::recent`
     clearing on stable external roots, old-parent remembered/card retention
     across two Minors without new writes, promotion-time remset reservation
     before irreversible commit, `old_individual` / touched-page boundaries,
     `old_finalizers` dangling/missed drops, `WeakTable::young` pruning
     (closures, Futures, overflow `StructureOrigins` across reload),
     `Scope::YoungDuringMark` and `start_mark` fast Finish, shared-closure /
     literal liveness, `MarkCycle::drop` rollback, and `baseline` accounting.
   - Decoupling and tuning **K=1 adaptive young intervals (2 → 4 → 6 → 8 MiB)**
     captures most phase-local survival gains (e.g. `Havlak`) without breaking
     Kagari's generational transaction model (note: the 8 MiB upper step still
     requires integrated Runtime verification).
4. **AWFY vs Std collections:**
   - AWFY `Havlak` and `JSON` use SOM containers (`SomVector`, `SomDictionary`,
     `SomSet`), not `Std::Vec`/`Std::HashMap`. Std improvements (`HashTable`
     singleton `u == 1` reset, deferred lazy/SoA experiments) must be measured
     on real Std workloads rather than credited to AWFY.
5. **Hard requirements for any non-moving Immix candidate:**
   - **Deterministic per-object `live_bytes`:** Never bill by coarse 128 B line;
     charge each object's deterministic aligned physical extent (consistent
     with allocator-slot quota accounting) and track `attached_bytes`,
     `metadata_bytes`, `stranded_bytes` and `largest_hole` separately. Physical
     allocation exhaustion under available quota returns `AllocationFailure`,
     never a forged `LimitExceeded`.
   - **Immutable physical extent:** Do **not** infer allocation size from
     `ObjHeader` alone — `GcPtr::clear_future_captures` zeroes `aux` on claimed
     Futures, `ObjKind::Native` has arbitrary payload layouts, and `layout_tag`
     can carry struct epochs. Store an immutable extent per allocated object.
   - **Separate object mark vs line occupancy:** `gc_color` uses all 8 bits
     (`heap/storage.rs`); keep object marks distinct from line reuse bits so
     same-line siblings and multi-line objects stay sound.
   - **Uniform 32 KiB block alignment first:** Never mix independent 4 KiB and
     32 KiB blocks under one `ptr & !(BLOCK_BYTES - 1)` mask; evaluate 32 KiB
     uniform blocks on sparse multi-actor controls first.
   - **Decouple card tables from allocator size-class ownership first:**
     [`heap/storage/arrays.rs`](../../../crates/kagari-runtime/src/heap/storage/arrays.rs#L129-L139)
     currently attaches card tails only when `Classes::class_for(self.payload)`
     is `None`. Before any Stage 2 allocator expansion or swap (Arm A or Arm B),
     decouple card-table attachment from W6 size classes so reference arrays
     with >= 64 slots always retain card tables (plus cross-card reference
     verification); removing cards up to 8 KiB magnifies dirty-parent
     rescanning up to 16x and risks regressing `Havlak`/`DeltaBlue`.
   - **Whole-block freeze & Sweep budgeting:** Freeze blocks at `Finish`
     without clobbering post-freeze dirty cards; recalibrate Sweep step budgets
     for 32 KiB blocks rather than inheriting W6's `2,048` 4 KiB owners.

### 2. Mature runtime precedents absorbed (and intentionally declined)

| Runtime | Adopted | Declined for Kagari |
| --- | --- | --- |
| **OCaml 5** | Clean K=1 single-survival minor closure on an exclusive heap | Moving young survivors during Minor |
| **MMTk / Immix** | 32 KiB blocks, 128 B line-hole bump supply, whole-block reclaim | Opportunistic evacuation for defragmentation (must prove non-moving fragmentation bounds independently) |
| **HotSpot (TLAB / G1)** | Local `(cursor, limit)` fast bump merged with actor ceiling; decoupling allocator tier from card-table membership | Multi-threaded TLAB contention and parallel evacuation |
| **Go (`mcache` / `deductSweepCredit`)** | Fast size-class inline allocation as a first-class competitor; crediting actual completed Mark/Sweep work | Background concurrent sweeping assumptions |
| **V8 (Orinoco / Scavenger)** | Complete soundness bar for K=2 (persistent young roots, multi-minor remembered edges, promotion scanning) — motivating deferral of K=2 to Stage 3 | Copying semispace assumptions in a non-moving heap |
| **Rust (`rustc_abi`)** | Separating physical field offsets from logical field order for scalar `Product` arrays | Blanket bit-packing or child-padding reuse |

## Remaining steps and acceptance

### Stage 0 · P0 correctness and verification foundation

1. Fix **H1** *(latent aliasing/projection safety gate; no UB is currently
   proven in Rust-side Miri controls)*: form the writable heap projection
   **last** after `project_callables` and all conflicting borrows on every
   resumable exit, including failure and reentry.
2. Fix **H2** (stress-only preflight with `Point::before(pc)` state restoration
   so every eligible canonical preflight is counted **exactly once**,
   separately recording `hit` / `page-miss` / `over-limit` / `fallback` /
   `uncovered path` rather than silently bypassing or forcing slow-only paths;
   does not require 100% actual fast-path hits).
3. Harden `heap/verify.rs` (**M7**: `REMEMBERED` parity including unreachable old objects),
   verify card-base physical length (**M5**) and `remember` unwind boundaries (**M6**).
4. **Check in minimal counterexamples:** promote the minimal **I1–I12**
   (sparse multi-actor / Immix) and **K1–K15** (K=2 transactional/weak-table/
   finalizer/rollback) counterexamples into version-controlled docs (e.g.
   [`docs/review/gc.md`](../../review/gc.md) or
   [`managed-memory.md`](architecture/managed-memory.md)) — never depend on
   local untracked `target/codex-gc-review.md`.

### Stage 1 · Low-risk, independent wins (preserve K=1 GC model)

1. **Decouple K=1 adaptive young budget:** Separate young interval (`2 → 4 → 6 → 8 MiB`
   with hysteresis, bounded by quota and pause controls; integrated
   verification required for the 8 MiB step) from Major growth/volume
   minimums, idle page retention and literal adoption.
2. **Unified slot-charged quota & static short literals:** Simplify
   `max_live_bytes` to quota-independent `Placement::{Page, Individual}`
   charging (removing finite-only `exact` string class selection and enabling
   the bounded 129-entry empty/ASCII literal table under finite quotas; sync
   `docs/spec/runtime.md`, `docs/spec/security.md`, `docs/architecture/runtime.md`
   and quota tests), preserving pre-fill polls, rollback and Native cleanup.
   Benchmark M1's `12/20/24/28 B` classes against general-only and `20/24 B`.
3. **`RootSlab` summary & idle capacity release:** Add 256-entry live counts
   with linear fallback and progress at budget 1; release empty pages, fully
   idle drained slabs (minting fresh queue identity) and closed retired-actor
   queues separately.
4. **`Product` scalar layout reordering & `Std::HashTable` singleton reset:**
   Sort scalar `Product` physical offsets by descending alignment (keep logical
   order and intact children); clear only `positions[slots[0]] = 0` when
   `length == 0 && used == 1` in `library/std/std/collections/hash.kgr`.

### Stage 2 · Core allocation competition, JSON `String::slice` and streamlined pacing

1. **Prerequisite — decouple card tables & commit I1–I12 oracles:** first
   remove the `Classes::class_for` coupling in
   [`heap/storage/arrays.rs`](../../../crates/kagari-runtime/src/heap/storage/arrays.rs#L129-L139)
   with cross-card reference verification, and ensure minimal I1–I12
   counterexamples live in version-controlled docs (not untracked `target/`).
2. **Head-to-head allocator bake-off (pick one primary small-object allocator):**
   - **Arm A (Enhanced W6):** Dynamic short `repeat_ref` inline class table +
     `take_bit` + 80 B / 96 B size classes (weighing the 15.1% charge reduction
     against the 1→2 page sparse single-actor footprint), zero `extern "C"` on
     fast hits.
   - **Arm B (Full Non-Moving Immix):** 32 KiB blocks, 128 B (and 256 B control)
     lines, 3-instruction `(cursor, limit)` bump, immutable physical extents,
     separate object/line marks, whole-block freeze, decoupled >= 64-slot cards
     and independent `verify.rs` oracle.
   - Require Arm B to beat Arm A under **matched charge geometry, K=1 policy
     and full reclamation obligations** without regressing sparse multi-actor
     footprints (version-controlled I1–I12) or finite quotas before retiring W6.
3. **Dedicated JSON `String::slice` fast path:** Validate installed
   `NativeInvoker::StringSlice`, full `u64` bounds, UTF-8 endpoints, exact fault
   PC and uncommitted cancellation before committing header/charge, routing
   through the short-string pool or bump path to cut JSON's 240,800 general
   Native exits.
4. **Streamlined `H5` and `H4` fixes:** Land early-fit Sweep recovery,
   single-shortcut late-Mark Minor and exact Mark→Sweep crossing step transfer.
   Keep `extending guard`, unconditional 8 KiB lending and full persistent debt
   accounting deferred unless remeasured residual H4 requires them.

### Stage 3 · Deferred (reopen only on residual measured evidence)

- Non-moving **K=2** promotion (gated on spec amendment and all 15
  version-controlled K1–K15 transactional/weak-table/finalizer/rollback
  counterexamples; consider Idle-only K=2 closing to old before Major).
- **Moving GC** (gated on [Block 1](native-call-abi.md) writable roots across
  all participating backends and [RS-C0](jit-and-nursery.md#moving-root-gate)).
- Mixed 4 KiB / 32 KiB virtual-reserve blocks and blanket `ObjKind::Fields`
  packing.

### Acceptance gates

Preserve all existing W6 regression tests (replacing W6-only geometry checks
with equivalent independent physical oracles if Immix wins). Run **G3** and
**G6** separately on their own matched inputs and controls per
[`docs/architecture/gc.md`](../../architecture/gc.md) — **G3**: Minor P99,
frame GC P99, < 3% write-barrier overhead on Richards/List/DeltaBlue and < 5%
churn regression; **G6**: Major P99 < 3 ms, frame GC P99.9 < 2 ms and < 8%
throughput overhead — keeping write-barrier and churn controls intact rather
than applying a single pause threshold across all AWFY cases. Cover Storage,
Havlak, DeltaBlue, JSON, CD, Richards, 150 MiB resident graphs, 8/9 B
finite-quota strings, post-burst replacements, sparse multi-actor churn and
hot-reload closures/Futures.
