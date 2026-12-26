# Generational & Incremental GC Implementation Red-Team Review

> [!NOTE]
> **Audit Baseline:** Landed GC implementation commits `d104d5099..932662f43`
> (audited on `main` at `44d723d6a` / `5b5226e2a`, 70 changed files across
> `kagari-runtime`, `kagari-codegen`, `kagari-codegen-cranelift`,
> `kagari-codegen-llvm`, `kagari-exec`, and `kagari`).
> **Scope:** 4-way parallel source-level red-team audit covering (1) write
> barriers & native/asm codegen, (2) tri-color soundness, interleaved
> Minor-in-Mark, weak tables, literals, finalizers & rollback, (3) in-place
> page/individual partitioning, lazy sweep, `Class::active`, `GcHeap::drop` &
> `verify.rs`, and (4) pacing, `live_bytes`/`banks.ceiling` accounting,
> tail-latency cliffs & simplification.

---

## 1. Executive Verdict

| Audit Dimension | CRITICAL | HIGH | MEDIUM | LOW | Summary |
| --- | ---: | ---: | ---: | ---: | --- |
| 1. Write Barriers & Cranelift / LLVM / ARM64 Codegen | **0** | **0** | 4 | 0 | Zero missed write barriers, zero card-table off-by-one or overflow-poisoning bugs, sound across all 3 native/asm backends. |
| 2. Tri-Color, Minor-in-Mark, Weak Tables, Finalizers & Rollback | **0** | **0** | **0** | 3 | Zero UAF, lost-object, double-drop, or OOM-rollback defects. Four-state `OLD = BARRIER \| REMEMBERED`, `Scope::YoungDuringMark`, unwind-safe `Retirement::prepare`, and `next_slot`/`consume_slot` string construction verified sound. |
| 3. Page Partitioning, Lazy Sweep, `Class::active`, `GcHeap::drop` & `verify.rs` | **0** | **1** | 2 | 0 | 4-region `Class::pages` and 3-region `individual` partitions, bitmaps, and `GcHeap::drop` verified sound. Caught **1 Stacked/Tree Borrows UB** in `vm::jit::reserve` and `verify.rs` oracle gaps. |
| 4. Pacing, Accounting, Tail-Latency Cliffs & Simplicity | **0** | **5** | 3 | 0 | Caught `gc-stress` bypass in JIT `take_bit`, `literal_collection_due` threshold mismatch, `next_threshold < live_bytes` pacing collapse, `recover_space` quota cliffs, and sweep hole-reopening starvation. |
| **Total** | **0** | **6** | **9** | **3** | Core collector soundness is solid; 6 actionable HIGH items and 9 MEDIUM items queued for follow-up remediation. |

Structure check verified clean (`uv run --locked scripts/check_structure.py`: **0 violations** across 2,074 Rust files).

---

## 2. HIGH Findings (Actionable Remediation Queue)

### H1. Stacked/Tree Borrows UB in `vm::jit::reserve` (`project_callables` invalidates `banks.heap` *after* `renew_leaf`)
- **Locations:** [vm/jit.rs:821-839](../crates/kagari-runtime/src/vm/jit.rs#L821-L839), [vm/jit.rs:957-967](../crates/kagari-runtime/src/vm/jit.rs#L957-L967), [heap/page.rs:402-411](../crates/kagari-runtime/src/heap/page.rs#L402-L411), [heap/callables.rs:91-94](../crates/kagari-runtime/src/heap/callables.rs#L91-L94), [allocation.rs:133-178](../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs#L133-L178).
- **Root cause:** `reserve` calls `leaf(state, ...)` — which calls `state.execution.heap.renew_leaf(&mut state.banks)` (`vm/jit.rs:959`) to write `banks.heap = ptr::from_mut(self).cast()` for JIT `take_bit` writes — and **then immediately calls** `state.execution.heap.project_callables(&mut state.banks)` (`vm/jit.rs:833`), creating a shared `&GcHeap` over the entire struct (no `UnsafeCell` around `classes` or `live_bytes`). Under Stacked Borrows / Tree Borrows, that shared reborrow invalidates write provenance on `banks.heap` right before JIT `take_bit` writes `active.free` and `live_bytes` through `banks.heap`. (Compare `refresh_jit_banks` at [vm/jit.rs:699, 726](../crates/kagari-runtime/src/vm/jit.rs#L699), which carefully calls `project_callables` *before* writing `banks.heap`.)
- **Fix:** Call `project_callables` *before* `renew_leaf` (either invoke `renew_leaf` after `project_callables` in `reserve`, or update closure rows inside `leaf` prior to `renew_leaf`).

### H2. `reservation_ceiling()` omits `stress_active()` — JIT `take_bit` & `reserve_existing` bypass `gc-stress`
- **Locations:** [heap.rs:411-422](../crates/kagari-runtime/src/heap.rs#L411-L422), [heap.rs:430-443](../crates/kagari-runtime/src/heap.rs#L430-L443), [vm/jit.rs:725](../crates/kagari-runtime/src/vm/jit.rs#L725), [docs/gc-implementation-design.md:541-546](gc-implementation-design.md#L541-L546).
- **Root cause:** `reservation_ceiling()` checks `fail_object_allocation`, `quarantined`, and `dirty.full_required`, but ignores `self.stress_active()`. Under `Schedule::Every(1)` or `Seeded`, once a class attaches a page, up to `2 MiB` (`Idle`) or `256 KiB` (`Mark`/`Sweep`) of JIT inline allocations succeed via `take_bit` and `reserve_existing` without entering `poll_with` or exercising frame publication before GC.
- **Fix:** Return `0` from `reservation_ceiling()` when `self.stress_active()` is `true` (zero cost when `feature = "gc-stress"` is disabled).

### H3. `literal_collection_due()` compares 0-based `literals.growth` against absolute `young_threshold()` (`baseline + interval`) instead of `young_budget`
- **Locations:** [heap/strings.rs:144-152](../crates/kagari-runtime/src/heap/strings.rs#L144-L152), [heap.rs:823-834](../crates/kagari-runtime/src/heap.rs#L823-L834), [vm.rs:536](../crates/kagari-runtime/src/vm.rs#L536).
- **Root cause:** `LoadedLiterals::growth` resets to `0` on each Major GC, whereas `young_threshold()` returns `self.baseline.saturating_add(interval)` (e.g., `152 MiB` on a `150 MiB` retained heap, `502 MiB` on a `500 MiB` heap). Literal-only hot reloads on large retained heaps therefore leak hundreds of MiB of retired `ImmutableString` tables before `adopt_captured` triggers collection.
- **Fix:** Compare `self.literals.growth >= self.young_budget`.

### H4. `collect_due()` sets `next_threshold < live_bytes` when `debt > credit`, collapsing JIT `take_bit` throughput & causing `Sweep` storms
- **Locations:** [heap/collection.rs:102-107, 152-189](../crates/kagari-runtime/src/heap/collection.rs#L152-L189), [heap.rs:411-422](../crates/kagari-runtime/src/heap.rs#L411-L422).
- **Root cause:** `STEP_BYTES = 256 KiB`, `CATCH_UP = 768 KiB`, `steps = 1 + debt / CATCH_UP`, `credit = STEP_BYTES + (steps - 1) * CATCH_UP`, and in `Sweep`, `credit = credit.min(bytes / 4)`. When `credit < debt`, line 182–186 sets `next_threshold = self.live_bytes.saturating_sub(debt - credit)` (`banks.ceiling < live_bytes`):
  1. **In `Phase::Mark`:** For two-thirds of all `debt` values (`debt % 768 KiB` in `(256 KiB, 768 KiB)`, e.g. a 1 MB array), `credit < debt` causes consecutive 16 B JIT allocations to miss `take_bit` and `reserve` into back-to-back `Stop::Mark` pauses.
  2. **In `Phase::Sweep` with small individual blocks (amplified by M1):** `bytes = owners * 16` → `credit = bytes / 4` (~1.2% of a multi-MiB debt), leaving `ceiling` megabytes below `live_bytes` so **every** subsequent 16 B JIT allocation runs `Stop::Sweep(12,288)` (`12,288` synchronous `dealloc` calls per 16 B allocation!).
  3. **Cross-phase double-charge on `Mark → Sweep` (`collection.rs:163-179`):** When `advance_mark` finishes `Mark` and enters `Phase::Sweep` with `steps > 1`, line 175 charges the same `steps` a second time to `Stop::Sweep` in the same pause, and line 179 (`credit = credit.min(bytes / 4)`) erases the credit just earned by `Mark`+`Remark`+`Finish`.
- **Fix:** Track carryover pacing debt explicitly instead of pulling `next_threshold` below `live_bytes` (keeping `next_threshold >= live_bytes + min_quantum` so JIT `take_bit` stays functional), cap `steps` per pause, and decouple `Finish` from piggybacked `Stop::Sweep` credit clamping.

### H5. `recover_space()` quota cliffs: aborts `Phase::Mark` without trying `Minor`, and synchronously drains 100% of `Phase::Sweep`
- **Locations:** [heap/collection.rs:143-145, 196-225](../crates/kagari-runtime/src/heap/collection.rs#L196-L225), [heap/collection/sweep.rs:133](../crates/kagari-runtime/src/heap/collection/sweep.rs#L133).
- **Root cause:**
  1. Line 212 restricts the `Minor` retry to `matches!(self.phase, Phase::Idle) && ... && !self.major_due()`. Hitting `live_bytes + upcoming > max_live_bytes` during `Phase::Mark` (or in `Idle` right when `major_due()` flips true) never tries a ~15 µs interleaved `Minor` to reclaim dead young objects — it immediately calls `collect(roots)` → `abort(Full)`, discarding up to 99% of incremental `Mark` work for a full STW pause.
  2. Hitting `max_live_bytes` during `Phase::Sweep` calls `Stop::DrainSweep` (`reclaim(usize::MAX)`), synchronously sweeping and `dealloc`-ing every remaining frozen page (e.g. 40,000 pages) even when reclaiming a handful of pages would fit `upcoming`.
- **Fix:** Attempt an interleaved `Minor` first when young bytes exist (`live_bytes > baseline`) before aborting `Phase::Mark`; in `Phase::Sweep`, reclaim incrementally in bounded slices until `upcoming <= max_live_bytes - live_bytes` (or frozen storage empties).

### H6. Tail-latency spikes inside incremental stops (5-stop concatenation, uncapped catch-up `dealloc` bursts, and `Retirement::prepare` over-reservation)
- **Locations:** [heap/collection.rs:160-179, 265-294](../crates/kagari-runtime/src/heap/collection.rs#L160-L179), [heap/weak.rs:116-135](../crates/kagari-runtime/src/heap/weak.rs#L116-L135), [heap/collection/trace.rs:75-103, 287-318](../crates/kagari-runtime/src/heap/collection/trace.rs#L75-L103).
- **Root causes:**
  1. A single `collect_due` can concatenate `Mark + Remark + Drain + Finish + Sweep` in one pause.
  2. `steps` is uncapped: a 64 MiB allocation creates `steps = 86`, triggering `Stop::Sweep(176_128)` (up to 176K synchronous OS `dealloc`s) or `Stop::Mark(4_227_072)` in one stop; even a normal single `Sweep` step allows `STEP_OWNERS = 2,048` synchronous `dealloc`s (4× G5's 512 cap after `PagePool` removal).
  3. `Retirement::prepare(Full)` (`weak.rs:116-135`) pre-allocates `retired.leases` to `callables.untagged.len() + callables.shared.len()` and `retired.futures` to `futures.entries.len()` even when 0 entries are dead — causing multi-MiB temporary `Vec` spikes on every Major GC with large weak tables. (Marks are already final at `Retirement::prepare`, so counting exact dead entries first preserves 100% rollback safety with zero over-allocation.)
  4. `Stop::Drain` (`budget = None`), `Minor` young trace, `dirty.parents` large-array card scans, and `Stop::Finish` old native finalizers remain unsliced (record as known latency bounds for large-heap tuning).

---

## 3. MEDIUM Findings (Hardening, Performance & Coverage)

### M1. `page_string_class` routes >94% of short strings to individual OS `Block`s on bounded actors
- **Location:** [heap/strings.rs:18-23](../crates/kagari-runtime/src/heap/strings.rs#L18-L23).
- **Detail:** `self.max_live_bytes == usize::MAX || SLOT_SIZES[class] == layout.size()` matches only 7 narrow 4-byte length bands out of `0..=504` (`StringWriter::layout` has align 4). Every other short string on a bounded actor bypasses size-class pages, allocates an individual OS `Block`, grows `self.individual`, starves page-hole reopening (M2), and triggers the `Sweep` tiny-credit collapse (H4).

### M2. `reclaim()` and `Classes::sweep_frozen()` starve page-hole reopening across size classes
- **Locations:** [heap/collection/sweep.rs:157-178](../crates/kagari-runtime/src/heap/collection/sweep.rs#L157-L178), [heap/page.rs:582-593](../crates/kagari-runtime/src/heap/page.rs#L582-L593).
- **Detail:** `reclaim()` drains all `individual` blocks before touching any frozen page (`budget - count`), and `Classes::sweep_frozen()` sweeps all frozen pages of class 0 (16 B) before touching classes 1–6 (32 B–512 B). On heaps with `>= 2,048` individual blocks or heavy class-0 occupancy, classes 1–6 stay frozen for many steps and must allocate fresh OS pages.
- **Fix:** Reserve a minimum page-sweep share (or interleave individual + round-robin class sweeping).

### M3. Debugger `Watch` `Value::pack` can trigger spurious `GcError::LimitExceeded` during `Phase::Sweep`
- **Locations:** [vm/debug.rs:155](../crates/kagari-runtime/src/vm/debug.rs#L155), [vm/parking.rs:190](../crates/kagari-runtime/src/vm/parking.rs#L190) (compare [vm/frame/boundary.rs:129-136](../crates/kagari-runtime/src/vm/frame/boundary.rs#L129-L136)).
- **Detail:** Both debugger `Watch` paths call `words.pack(heap, ...)` without polling/draining `Sweep` first, so inspecting a value-home local on a bounded actor with unswept frozen bytes can fail with spurious `LimitExceeded`. *(Regular VM, Native, and Host allocation paths were audited and verified clean.)*

### M4. `BodyLowering::copy_range` emits a barrier-free `memmove` without asserting `element != ArrayKind::Ref | Product`
- **Location:** [managed/bulk.rs:15-56](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/bulk.rs#L15-L56).
- **Detail:** Currently safe because the sole producer ([binding/link.rs:59-60](../crates/kagari-runtime/src/native/binding/link.rs#L59-L60)) excludes `Ref`/`Product`. Adding an explicit error guard at the top of `copy_range` prevents a future producer or crafted `JitBody` from silently emitting a barrier-free reference move.

### M5. JIT card-table base trusts `index.limit` instead of loading `ObjHeader.aux` on the cold carded path
- **Location:** [physical/access.rs:377-395, 496-507](../crates/kagari-codegen/src/compact/physical/access.rs#L377-L395).
- **Detail:** Currently sound because every `ArrayBounds::Exact` and `BindArrayLength` producer equals immutable `aux`. Always calling `length(b, parent)` inside the cold `when(carded, ...)` branch guarantees a future guard-solver bug cannot escalate into an out-of-bounds card write.

### M6. `vm::jit::remember` omits `catch_unwind` and `remember_generated` omits debug precondition checks
- **Locations:** [vm/jit.rs:808-817](../crates/kagari-runtime/src/vm/jit.rs#L808-L817), [heap/barrier.rs:96-99](../crates/kagari-runtime/src/heap/barrier.rs#L96-L99).
- **Detail:** Currently panic-free, but wrapping `remember` in `catch_unwind` (matching `leaf()` / `helper()`) prevents future panics from unwinding across `extern "C"` into JIT frames, and adding `debug_assert!` on `OLD`/`REMEMBERED` flags in `remember_generated` catches codegen regressions immediately in debug builds.

### M7. Dual-Oracle (`verify.rs`) coverage gaps
- **Locations:** [heap/verify.rs:236-252, 306-313, 340-345](../crates/kagari-runtime/src/heap/verify.rs#L306-L313).
- **Detail:**
  1. `Graph::check_sweep` does not assert `inventory.frozen.is_empty() && !heap.phase.sweeping()` on `Stop::DrainSweep`.
  2. `Graph::check` does not assert `frozen.is_empty()` for synchronous `Stop::Trace(Collection::Full)` (`self.exact == true`) outside `heap.quarantined`.
  3. `Graph::snapshot` checks `REMEMBERED` consistency only on `objects` (skipping unreachable old objects during synchronous `Full`, though caught on `Minor`/`sweep_stop`).

### M8. Minor backend & helper cleanups
- [heap/storage.rs:739](../crates/kagari-runtime/src/heap/storage.rs#L739): `GcPtr::remember` forms a `&[u8]` via `self.card_bytes().is_some()` only to discard it; use `self.card_tail().is_some()`.
- [llvm/src/function/memory.rs:134-144](../crates/kagari-codegen-llvm/src/function/memory.rs#L134-L144): `Function::when` ignores its `cold: bool` parameter (missing `!prof` branch weights on cold `remember`).
- [heap/storage.rs:965-979](../crates/kagari-runtime/src/heap/storage.rs#L965-L979): `GcPtr::set_ref` omits `ObjKind::String` from the explicit `InvalidSlot` match (still fails safely with `InvalidIndex`).

### M9. Low-severity / Simplification & LOC Watch Items
- **LOW-1 (`build_string` check order, [strings.rs:39-51](../crates/kagari-runtime/src/heap/strings.rs#L39-L51)):** Check `self.admit_bytes(bytes)?` before `self.classes.next_slot(class)?` and `fill(...)` so quota-rejected direct callers don't attach a wasted 4 KiB page and copy UTF-8 first.
- **LOW-2 (Post-quarantine side-table reserve, [heap.rs:347](../crates/kagari-runtime/src/heap.rs#L347), [futures.rs:89](../crates/kagari-runtime/src/heap/futures.rs#L89), [structure_origins.rs:76](../crates/kagari-runtime/src/heap/structure_origins.rs#L76)):** Benign (no entries inserted, `reserve_object_storage` rejects), though checking `check_quarantine()?` first avoids unnecessary reserve work.
- **Simplification — redundant `update_threshold()` ([sweep.rs:196](../crates/kagari-runtime/src/heap/collection/sweep.rs#L196) vs [collection.rs:181-189](../crates/kagari-runtime/src/heap/collection.rs#L181-L189)):** `reclaim()` calls `update_threshold()` unconditionally even when `collect_due()` immediately overwrites it.
- **Simplification — large-block pacing parity ([heap.rs:508-539](../crates/kagari-runtime/src/heap.rs#L508-L539) vs [arrays.rs:206-214](../crates/kagari-runtime/src/heap/arrays.rs#L206-L214)):** `upcoming_tail_bytes` / `upcoming_future_bytes` / `upcoming_native_bytes` return `0` on unbounded heaps even for `> 512 B` blocks; applying `size > SLOT_SIZES.last()` in `upcoming_object_bytes` unifies large-block pacing.
- **Effective LOC watch (1,200 limit):** `heap/tests.rs` is at **1,121** effective LOC (79 lines below limit); `heap/storage.rs` is **1,023**; `vm/jit.rs` is **1,021**. Core collector files are compact (`collection.rs` 436, `trace.rs` 271, `sweep.rs` 178, `page.rs` 539, `barrier.rs` 72).

---

## 4. Audited-Clean Verification Summary

The following invariants were audited line-by-line across all 70 changed files
and verified sound with zero bugs:

1. **All managed ref mutation paths:** Struct fields (VM, reflection, Cranelift, LLVM, ARM64 `Lkg_set_ref`), tuples (immutable), closures & `WriteCellRef`, futures & `ScriptTask`, all 7 array/buffer ref mutations + `Array::from_fn`, traced `NativeObject` (`HandleScope::edit_traced`), DTO, and static roots.
2. **Barrier flag ordering & overflow safety:** `Remembered::append` reserves before setting `REMEMBERED`; overflow sets `full_required = true`, tightens `banks.ceiling = 0` via `renew_leaf`, blocks `Minor`, and resets cards on `Full`.
3. **Inline large-array card table:** Zeroed in `ArrayLayout::initialize` immediately after `Block::new`; exact `(start >> 6)..(start + count).div_ceil(64)` math; isolated from non-array `GC_LARGE` objects.
4. **Tri-color & interleaved Minor-in-Mark:** `Scope::YoungDuringMark` traces `O (White Old) -> Y (Young) -> W (White Old)` accurately, promoting `Y` with `marked = 1` and pushing `W` to `mark.work.gray`; `dirty.consume(Minor)` clears `O` only after both Minor and Major Mark consume it; `RootSlab::recent` covers reused and appended slots.
5. **Weak tables, `LoadedLiterals`, finalizers & rollback:** `Retirement::prepare` pre-allocates before `cycle.rollback = None`; `Releases::release` drops `CodeLease`s inside `catch_unwind` after `commit_storage`; `finalize_native` retires all dead natives before calling any `Drop` and `finish_quarantine` drains frozen storage; `collect_with_weak` preserves raw-key inspection and panic rollback; failed `Minor` during `Sweep` never wipes frozen Old marks.
6. **In-place page/individual partitions & `GcHeap::drop`:** 4-region `Class::pages` (`[frozen | clean avail + active | touched full | clean full]`) and 3-region `individual` (`[frozen | old | young]`) preserve all invariants across attach/advance/sweep/freeze/sweep_frozen/reclaim; `GcHeap::drop` sees exclusively live, non-retired native finalizers in all phases (zero double-drop UB).
7. **Young-pressure accounting & zero-survival progress:** `reclaim()` decrements `live_bytes`, `baseline`, and `major_retained` together (no Minor starvation during `Sweep`); `since_major` guarantees Major progress even at 0% young survival; `heap/metrics.rs` and `jit_metrics.rs` add zero overhead in default release builds.
