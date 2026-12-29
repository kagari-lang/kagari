# Proposal: GC, Bump Allocation, Object Layout and Collection Storage

## Status and links

- **Status:** Deferred proposal (Block 2 architecture audit, cross-verified
  against `main @ 16f48867e`).
- **Related architecture and plans:** [Architecture](../../architecture.md),
  [Runtime specification](../../spec/runtime.md),
  [Native call ABI and precise shadow roots](native-call-abi.md),
  [JIT and nursery research](jit-and-nursery.md),
  [Native workloads](../native-workloads.md),
  [Value layout](../value-layout.md).

## Goal and non-goals

### Goal

Eliminate the allocator, promotion, object-layout and collection-storage
overhead responsible for Kagari's five largest AWFY gaps against HotSpot
(`Havlak 6.124x`, `Storage 3.803x`, `JSON 2.786x`, `DeltaBlue 2.689x`,
`CD 2.535x`) while preserving Kagari's compact 8-byte `ObjHeader`, bounded
actor heap quotas, incremental Major GC pause bounds (P99 < 2 ms), and hot
reload semantics.

### Non-goals

- Implementing a concurrent/multi-threaded GC across actors (each actor owns a
  single-threaded `GcHeap`).
- Breaking `Buffer::new(0)` distinct object identity when user code allocates a
  `Buffer` directly, or weakening collection reentrancy `Guard` safety.
- Enabling object movement before [writable root recovery](shared-codegen.md#shared-calls-and-safepoints) on every participating backend and
  the [moving-root gate](jit-and-nursery.md#moving-root-gate) (RS-C0) pass.

## Key decisions and invariants

### 1. Live-code root causes verified in `main @ 16f48867e`

1. **High-cost bitmap allocation and a 512 B OS-malloc cliff
   (`heap/page.rs`, `lower/allocation.rs`):**
   - `SLOT_SIZES = [16, 32, 48, 64, 128, 256, 512]` on 4 KiB pages (`DATA_OFFSET
     = 128`) wastes up to 2x per slot (e.g., 72 B charged as 128 B) and holds
     only 7 slots per 512 B page.
   - JIT `take_bit` (`lower/allocation.rs:143-186`) runs ~15 instructions, 3
     branches, `ctz`, `imul`, and 2 stores, and misses to `extern "C" reserve`
     on every exhausted 64-bit word (every 6 allocs for 512 B).
   - Dynamic-length allocations (`repeat_ref` in `Storage`, `NewBuffer` in
     `Havlak`) cannot use `take_bit` at all: every call enters `extern "C"`
     (`try_repeat_ref` / `try_new_buffer`) with `catch_unwind` + `renew_leaf` +
     linear `SLOT_SIZES` scan, and anything > 512 B (> 63 refs) falls through to
     `native_effect` -> `std::alloc::alloc` (`individual: Vec<Block>`).
2. **1-survival in-place promotion (`heap/page.rs:163-195`, `heap.rs:46`):**
   - `Page::sweep` immediately promotes every young survivor on its first 2 MiB
     Minor GC (`header.old = keep; ptr.promote()`). Phase-local medium-lived
     graphs (`Havlak`, `DeltaBlue`) are promoted prematurely, inflating old-gen
     volume, triggering incremental Major GC, and flipping `BARRIER` on for all
     subsequent mutations. This directly explains G6's checked-AWFY regression
     on Havlak (+17.13%) and DeltaBlue (+4.36%).
3. **Collection object explosion (`library/std/std/collections/sequence/vec.kgr`,
   `hash.kgr`, `hash/map.kgr`):**
   - `Vec::new()` allocates **3 heap objects** (~80 B + `extern "C" new_buffer`):
     `Buffer::new(0u64)` (16 B), `Guard::new()` (16 B), and `Vec<T>` (48 B).
     Every `push`/`get`/`len` chases `self.guard -> state` through a separate
     heap object.
   - `HashMap::new()` allocates **6 heap objects** (~240 B): `HashMap` wrapper
     (16 B), `HashTable` (64 B), `Guard` (16 B), eager 8-bucket `Buffer<HashRow>`
     (64–128 B via `extern "C"`), `positions: [0u32; 8]` (48 B), and
     `slots: [0u32; 6]` (32 B). Every inserted `(K, V)` allocates another boxed
     `HashRow<K, V>` heap object (32 B) unless scalar-only `Product`, adding a
     write barrier and extra pointer chase per probe in `Havlak` and `JSON`.
4. **8-byte scalar padding in structs (`heap/storage.rs:230, 920-955`):**
   - While Kagari's 8-byte `ObjHeader` is already tighter than HotSpot's
     12–16 B header, every sub-64-bit scalar field (`bool`, `i8..i32`, `f32`,
     `char`) in `ObjKind::Fields` occupies a full 8-byte `u64` word, doubling
     footprint and GC frequency for scalar-rich records.
5. **String slice cliff (`lower/managed/text.rs:195-260`):**
   - `short_slice` only accelerates length `0` and `1` ASCII slices via
     `SHORT_TEXT`. Every 2+ byte substring (every JSON key and number literal)
     exits to `native_effect` + `direct::publish` + `build_string`.

### 2. Concrete causality: `Havlak` / `JSON` collection & allocation path

- **Before (`HashMap::new()` + 4 inserts in JSON):** 6 heap allocs for the
  empty map + 4 `HashRow` heap allocs + 4 `native_effect` string slices +
  premature 1-survival promotion into `OLD` -> 10+ heap objects, multiple C-ABI
  transitions, and `BARRIER` hits on table updates.
- **After:** Lazy empty `HashMap` = **1 heap object** (inlined `HashTable` +
  inline `guard_state`); first insert allocates compact SoA buffers (`hashes`,
  `keys`, `values`) via inline bump allocation; 4 inserts = **0 `HashRow`
  objects**; short string slices (`<= 256 B`) allocate inline via 3-instruction
  bump + `memcpy`; medium-lived graphs die in the nursery before promotion.

### 3. Staged heap & allocator architecture

Follow the single-change isolation protocol in
[native-workloads.md](../native-workloads.md#research-protocol-for-the-next-machine):

1. **Stage 2A — Collection & layout wins (zero GC-algorithm risk, immediate
   impact on Havlak/JSON/CD):**
   - **Inline `Guard` state:** Replace `val guard: Guard` heap indirection on
     `Vec`, `VecDeque`, `HashMap`, and `HashSet` with an inline scalar
     `guard_state` field (keeping the same `GuardScope` unwind safety by keying
     native guard helpers on `(owner_slot, scalar_offset)` instead of a
     dedicated `Guard` object). Eliminates 1 heap object per collection and 1
     pointer chase per read/write.
   - **Lazy empty collections & SoA `HashMap`:** `Vec::new()` stores a private
     shared empty buffer sentinel (never exposed publicly, preserving
     `Buffer::new(0)` identity for direct callers) so empty `Vec` = **1 object**.
     Collapse `HashMap -> HashTable` into one struct, defer bucket allocation
     until first insert, and split `Buffer<HashRow<K, V>>` into parallel SoA
     buffers (`hashes: Buffer<i64>`, `keys: Buffer<K>`, `values: Buffer<V>`) so
     map entries allocate **0 `HashRow` objects**.
   - **Packed struct scalar tails:** Keep the contiguous `GcSlot` reference
     prefix unchanged (`refs[0..ref_count]`) so GC scanning stays a flat slice,
     and pack scalar fields by alignment (`8 -> 4 -> 2 -> 1` bytes) with
     verified byte offsets in `FieldLayout`.
2. **Stage 2B — Non-moving Immix-style 32 KiB bump blocks (eliminating
   `take_bit` and the 512 B cliff):**
   - Replace 4 KiB bitmap size-class pages with 32 KiB blocks divided into
     128 B lines (with per-line mark bits + per-object mark bitmap).
   - JIT fast path becomes a **3-instruction bump allocator** reading
     `(cursor, limit)` directly from `JitVmCtx`:
     `ptr = cursor; next = ptr + aligned_size; if next > limit { call refill }; cursor = next;`
   - Supports arbitrary exact 16 B-aligned object sizes up to **8 KiB** (raising
     the OS-malloc cliff 16x from 512 B to 8 KiB, eliminating 2x size-class
     waste, and unifying `Struct`/`Enum`/`Closure`, `ArrayRepeatRef`,
     `Buffer::new(n)`, and `String::slice(<= 256 B)` onto one inline JIT path
     with zero `extern "C"` / `catch_unwind` on the hot path!).
   - Keep `live_bytes` charging exact allocated bytes (bounded by `limit` so
     the single `next > limit` check enforces both line end AND GC/quota
     threshold!).
3. **Stage 2C — Moving Eden + K=2 Survivor Nursery (gated on Block 1 + RS-C0):**
   - Once each participating backend's writable roots and all five RS-C0 root
     owners (`jit-and-nursery.md#moving-root-gate`) pass verification:
   - Allocate young objects via one contiguous Eden bump region (adaptive
     `2..16 MiB` capped by `max_live_bytes / 4`).
   - Minor GC copies surviving Eden objects into a survivor space (age 1) and
     promotes only age >= 2 survivors to old Immix blocks — eliminating
     premature 1-survival promotion on `Havlak` and `DeltaBlue`, skipping sweep
     of dead young objects completely, and keeping young allocation strictly
     contiguous in L2/L3 cache.
   - **Write barrier refinement:** Filter old->old and old->null/immortal stores
     in the generational fast path when `phase != Phase::Mark`, avoiding
     `remember` calls on old->old pointer mutations (e.g., `DeltaBlue`,
     `Richards`, `CD`). During `Phase::Mark`, preserve the existing marking
     barrier contract.
   - **Preserved K=2 correctness invariants:** Explicitly renew recent external
     handles surviving into age 1, flush remembered/young cohorts on
     `Start -> Finish`, and retain the old-volume trigger for abandoned old
     graphs (resolving all three contracts flagged in `jit-and-nursery.md`).

### 4. Components retired on completion

- `heap/page.rs` 4 KiB `SLOT_SIZES` bitmap allocator and `BitmapSlot` /
  `lower/allocation.rs::take_bit`;
- C-ABI hot paths `vm/jit.rs::{reserve, repeat_ref, new_buffer}` (replaced by
  single cold `refill_tlab` stub behind Block 1's exit stub);
- Separate heap `Guard` field indirection on stdlib collections and boxed
  `HashRow<K, V>` in `library/std/std/collections/hash.kgr`.

## Remaining steps and acceptance

1. **Stage 2A (stdlib collections & packed struct scalars):** Inline `Guard`
   state, make `Vec::new()` / `HashMap::new()` lazy 1-object allocations,
   convert `HashTable` to SoA buffers, and pack sub-64-bit struct scalar fields.
   Measure AWFY `Havlak`, `JSON`, `CD`, and `DeltaBlue` in isolation.
2. **Stage 2B (Immix 32 KiB bump blocks + inline dynamic arrays/strings):**
   Replace 4 KiB bitmap pages with 32 KiB line-marked bump blocks, emit the
   3-instruction `(cursor, limit)` bump path for objects, `repeat_ref`,
   `NewBuffer` (<= 8 KiB), and short `String::slice` (<= 256 B). Verify G6
   pause gates (150 MiB retained Minor P99 < 2 ms, bounded sweep debt on
   repeated large replacements) and measure AWFY `Storage`, `Havlak`, and `JSON`.
3. **Stage 2C (Moving Eden + K=2 nursery, after Block 1):** Complete RS-C0
   writable-root audit across VM/JIT/Host/Futures/Weak tables, implement
   contiguous Eden evacuation with K=2 tenuring and generational write-barrier
   filtering, and verify against stopped-actor reachability oracles, tight
   quota tests, and full 4-round wrapping AWFY + 200 MiB persistent-heap
   controls.
