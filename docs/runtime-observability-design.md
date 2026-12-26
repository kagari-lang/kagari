# Runtime & GC Diagnostics and Observability Plan (v2 — Red-Team Hardened)

> [!NOTE]
> **Status:** Red-team-hardened standalone design plan (deferred, independent
> of the active generational GC implementation). This revision incorporates all
> soundness, lock-freedom, WASM, `ObjHeader`, `IncrementalSweep`, and
> API-simplification fixes from the red-team audit against `main` and the
> current [GC design](gc-implementation-design.md).

---

## 1. Motivation & Gap Audit

Today Kagari tracks several internal runtime counters, but **no actor heap or
GC telemetry is exposed as a supported production API**:

| Existing Surface | Code Location | Gap |
| --- | --- | --- |
| `jit_metrics` (`KAGARI_JIT_METRICS`) | [jit_metrics.rs](../crates/kagari-runtime/src/jit_metrics.rs) | Gated behind `#[cfg(feature = "jit-dump")]`; thread-local stderr dump; records per-allocation hot-path counts unsuitable for release builds. |
| `Program::tiered_stats()` | [api/program.rs:159](../crates/kagari-runtime/src/api/program.rs#L159) | Reports tiered JIT queue/compilation counts only; no heap or GC diagnostics. |
| `Runtime::jit_entries()` / `aot_entries()` / `start_backend_observation()` | [api/runtime.rs:93-118](../crates/kagari-runtime/src/api/runtime.rs#L93-L118) | Counts Runtime→JIT/AOT transfers, with no visibility into hot-reload adoptions or runtime closure-call slow paths. |
| `Runtime::gc_stress_statistics()` | [api/runtime.rs:84](../crates/kagari-runtime/src/api/runtime.rs#L84) | Test-only (`#[cfg(feature = "gc-stress")]`). |
| **Actor heap & GC telemetry** | *Missing* | A Host embedder or CLI user cannot inspect `live_bytes`, `reserved_bytes`, GC counts, pause timings, quarantine state, or retained roots/leases/literals. |

### Hard Design Constraints

1. **Zero allocation hot-path overhead:** Never touch diagnostic counters inside
   JIT inline `take_bit` ([allocation.rs](../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs#L129-L178))
   or fast page-slot allocation. All GC counters update **only** at collection
   boundaries (or individual large-block alloc/sweep) or are read on demand.
2. **Actor-local, lock-free, allocation-free recording:** Every `GcStats`
   counter lives on per-actor state (cold fields placed *after* hot JIT-projected
   `classes` / `live_bytes` fields in `GcHeap` so `BitmapSlot` `u16` offsets and
   first-cache-line locality stay untouched). Never acquire cross-actor locks
   such as `PagePool(Arc<Mutex<...>>)` inside `gc_stats()`.
3. **Host boundary & panic safety ([AGENTS.md](../AGENTS.md#kagari-semantic-boundaries)):**
   `Runtime` is `Send` ([sdk.rs:68](../crates/kagari/tests/sdk.rs#L68)), so
   observers must be `Send + 'static`. Observers fire **only** after
   `MarkCycle` commits (`drop(cycle)`) and stats update, wrapped in
   `catch_unwind` so an observer panic can never corrupt the heap or swallow
   `Err(GcError::NativeFinalizerPanicked)`. Never fire observers in
   `GcHeap::drop`.
4. **Cross-platform clock safety:** Introduce a dedicated monotonic clock helper
   gated with `#[cfg(not(target_family = "wasm"))]` (returning `0` on `wasm`
   targets where `std::time::Instant::now()` compiles cleanly but **panics at
   runtime**).

---

## 2. Primary Sources & Differing Assumptions

| Reference | Adopted Pattern | Differing Assumption in Kagari |
| --- | --- | --- |
| Go `runtime.ReadMemStats` & `GODEBUG=gctrace=1` | Always-on O(1) structured `GcStats` snapshot + single-line human-readable GC trace log | Kagari heaps are **per-actor** (`Runtime`), not process-global. Pause percentiles/histograms are computed via `GcObserver` (and CLI `--gc-summary`) rather than embedding 128-byte fixed histograms inside every lightweight actor. |
| V8 `Isolate::GetHeapStatistics` | Separate live vs. reserved bytes, explicit Host memory limits, and leak counters | Under [gc-implementation-design.md](gc-implementation-design.md), each `Class` uses **one** in-place partitioned `pages: Vec<Page>` (no separate `nursery`/`mature` vectors), and `PagePool` is shared across actors behind a `Mutex` (excluded from per-actor `GcStats`). |
| OpenJDK `-Xlog:gc` & `jmap -histo` | Event-level GC trace (`cause`, `before -> after`, `mark/sweep/pause`) + on-demand heap histogram | Kagari's 8 B `ObjHeader` ([storage.rs:97-103](../crates/kagari-runtime/src/heap/storage.rs#L97-L103)) stores `struct_epoch` (not nominal type ID) in `layout_tag` for structs, `u16` index for `Native`, and `u32` counts in `WithTailHeader`; `HeapProfile` therefore reports only what `ObjHeader` + side tables truthfully prove, with **zero** header growth. |

---

## 3. Diagnostic Surface Architecture (4 Layers)

### Layer 1: Always-On O(1) Snapshot (`Runtime::gc_stats() -> GcStats`)

Exposed on `kagari::Runtime` ([api/runtime.rs](../crates/kagari-runtime/src/api/runtime.rs),
re-exported in [crates/kagari/src/lib.rs](../crates/kagari/src/lib.rs) with
required `reexport-whitelist` entries in
[structure-exceptions.toml](../scripts/structure-exceptions.toml)).

**Start with real, authoritative STW facts only** (avoiding speculative zeroed
placeholders that drift from the collector). Add generational/incremental fields
strictly as G2/G4/G5 land (safe via `#[non_exhaustive]`):

```rust
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct GcStats {
    // --- Current actor heap footprint (all O(1)) ---
    pub live_bytes: usize,
    /// `attached_pages * PAGE_BYTES + large_bytes` (requires O(1) `individual_bytes` counter on GcHeap).
    pub reserved_bytes: usize,
    pub heap_limit_bytes: Option<usize>,
    pub next_threshold_bytes: usize,
    pub attached_pages: usize,
    pub large_blocks: usize,
    pub large_bytes: usize,
    pub quarantined: bool,

    // --- Collection counts & timings (updated once per collection) ---
    pub collections: u64,
    pub explicit_collections: u64,
    pub total_pause_ns: u64,
    pub total_mark_ns: u64,
    pub total_sweep_ns: u64,
    pub max_pause_ns: u64,
    pub last_pause_ns: u64,
    pub total_reclaimed_bytes: u64,
    pub last_live_before_bytes: usize,
    pub last_live_after_bytes: usize,

    // --- Host boundary & hot-reload leak indicators (O(1)) ---
    /// Exact live Host/runtime roots: `RootSlab::leases - release_queue.pending_count`
    /// (requires an `AtomicUsize` pending count on `ReleaseQueue` so `Root::drop` reflects
    /// immediately on `&self` reads without locking `ReleaseQueue`'s `Mutex`!).
    pub active_roots: usize,
    pub active_static_roots: usize,
    pub active_futures: usize,
    pub active_native_finalizers: usize,
    pub retained_shared_callables: usize,
    pub retained_untagged_callables: usize,
    pub overflow_structure_origins: usize,
    /// Actual retained `Arc<ImmutableString>` allocations (`LoadedLiterals::leaves.len()`).
    pub retained_literal_leaves: usize,
    /// Total tracked `Weak<[Literal]>` module tables (`LoadedLiterals::tables.len()`,
    /// pruned on Major `literals.sweep()`).
    pub tracked_literal_tables: usize,
}
```

**Fields added ONLY when G2/G4/G5 implement them** (matching
[gc-implementation-design.md](gc-implementation-design.md) in-place page
partitioning — *never* `nursery_pages`, `mature_pages`, or `pooled_pages`):
- **At G2 (Minor GC):** `minor_collections`, `major_collections`,
  `dirty_remembered_len`, `full_required_escalations`, `total_promoted_bytes`,
  `last_minor_survival_bps`.
- **At G4/G5 (Incremental Mark & Lazy Sweep):** `incremental_steps`,
  `unswept_pages`, `unswept_large_blocks`, `emergency_stw_collections`.

*(Note: `PauseHistogram` is intentionally omitted from `GcHeap`/`GcStats`,
saving 128 B per lightweight actor. Hosts compute custom percentiles from
`GcObserver`, and CLI `--gc-summary` computes exact summary buckets inside its
own `GcObserver` with zero permanent per-actor RAM cost.)*

---

### Layer 2: Optional GC Event Observer & CLI `--gc-trace` / `--gc-summary`

#### Host SDK Hook

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum GcEventKind {
    Major,
    // Added as G2/G4/G5 land: Minor, IncrementalInitMark, IncrementalStep,
    // IncrementalRemark, IncrementalSweepDone, EmergencyStw
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum GcTrigger {
    Threshold,
    HeapLimit,
    LiteralGrowth,
    Explicit,
    // Added as G2/G4/G5 land: YoungThreshold, OldGrowth, FullRequired
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct GcEvent {
    pub sequence: u64,
    pub kind: GcEventKind,
    pub trigger: GcTrigger,
    pub live_before_bytes: usize,
    pub live_after_bytes: usize,
    pub reserved_bytes: usize,
    pub roots_scanned: usize,
    pub pause_ns: u64,
    pub mark_ns: u64,
    pub sweep_ns: u64,
    pub quarantined: bool,
}
```

API on `Runtime`:
- `pub fn set_gc_observer(&mut self, observer: Option<Box<dyn FnMut(&GcEvent) + Send + 'static>>)`
- **Exact firing & panic contract:**
  1. Fires **strictly after** `MarkCycle` finishes (`drop(cycle)`), sweep
     completes, and `GcStats` is updated — never mid-mark or mid-sweep.
  2. Wrapped in `std::panic::catch_unwind(AssertUnwindSafe(...))`: if the
     observer panics, the panic is contained and **the observer is detached
     (`None`)** so it never repeats, never corrupts heap state, and never
     swallows `Err(GcError::NativeFinalizerPanicked)`.
  3. **Never fires during `GcHeap::drop`** (avoids double-panic abort risks).
  4. When incremental steps land (G4/G5), record at most **2** timestamps per
     step (`start`/`end`, deriving `mark_ns` vs `sweep_ns` from step kind) to
     avoid unnecessary clock overhead.

#### CLI Support (`kg run --gc-trace` & `kg run --gc-summary`)

Wired across **all 4** `kg run` dispatch variants in
[args.rs](../crates/kagari-cli/src/args.rs) and
[compact/entry.rs](../crates/kagari-cli/src/compact/entry.rs) (`RunSource`,
`RunArtifact`, `RunAot`, and `Project { action: ProjectAction::Run, .. }`):
- `--gc-trace` (`num_args = 0..=1, require_equals = true, default_missing_value = "compact"`
  so `kg run --gc-trace foo.kgr` never misparses `foo.kgr` as the verbosity
  argument; also respects `KAGARI_GC_TRACE=1`): attaches a stderr `GcObserver`
  printing one compact line per collection:
  ```text
  [gc #14 major threshold] 4.21 MiB -> 1.88 MiB (res 6.00 MiB) | pause 0.38 ms (mark 0.29, sweep 0.09)
  ```
- `--gc-summary`: attaches a CLI-local `GcObserver` collecting an exact
  log-scale pause histogram, and prints the final `GcStats` + pause summary to
  stderr **unconditionally** (via a post-`match` / guard even when `run_entry`
  exits with `LimitExceeded`, `AllocationFailure`, or a script trap — when
  diagnostics are needed most!).

---

### Layer 3: On-Demand Heap Profile (`Runtime::heap_profile(&mut self) -> HeapProfile`)

**Zero cost unless explicitly called.** Takes **`&mut self`** so it can safely
call `self.classes.commit_allocations()` first — guaranteeing every JIT
`take_bit` / `Class::take_slot` allocation in `ActiveWord` is visible in
`PageHeader::occupied` before walking!

```rust
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct HeapProfile {
    pub total_objects: usize,
    pub total_live_bytes: usize,
    /// Bytes of dead objects still sitting in unswept partitions during G5 `Sweep`
    /// (`total_live_bytes + unswept_garbage_bytes == gc_stats().live_bytes`).
    pub unswept_garbage_bytes: usize,
    pub total_reserved_bytes: usize,
    pub size_classes: Vec<SizeClassUsage>, // slot_size, pages, live_slots, capacity_slots
    pub by_kind: Vec<KindBucket>,          // grouped by HeapObjectCategory
    pub top_closures: Vec<CallableBucket>, // covers BOTH SHARED_CLOSURE and CallableTable::untagged!
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HeapArrayKind {
    Unit, Bool, Char, I8, I16, I32, I64, U8, U16, U32, U64, F32, F64, Ref, Wide, Product,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HeapObjectCategory {
    /// Ordinary struct (`STRUCT` flag) grouped by `(ref_fields, scalar_fields)` (`u32` for WithTailHeader).
    StructShape { refs: u32, scalars: u32 },
    TupleShape { refs: u32, scalars: u32 },
    /// Generated closure (`SHARED_CLOSURE` or present in `CallableTable::untagged`).
    Closure,
    /// Task scope or script task identified via `FutureTable` (stored in `ObjKind::Fields`).
    TaskOrScope,
    /// Remaining untagged `ObjKind::Fields` / `WithTailHeader` (boxed enum variants,
    /// capture cells, ranges, parked ref banks, named callables — indistinguishable by header alone).
    OrdinaryFields { refs: u32, scalars: u32 },
    Array(HeapArrayKind),
    String,
    Future,
    Interface,
    HostHandle,
    /// Native payload identified by its installation-local `u16` `layout_tag`
    /// (with optional type-name resolution at the `Runtime` layer via `ProgramImage`).
    Native { tag: u16 },
    /// Retired native slot awaiting sweep (reported only if observed on an unswept page).
    RetiredNative,
}
```

**Mandatory soundness guards inside `GcHeap::heap_profile(&mut self)`:**
1. **Commit active words first:** Call `self.classes.commit_allocations()` so
   up to 441 uncommitted `ActiveWord` objects are never silently omitted.
2. **Explicitly skip `self.reserved_string`:** Its `ObjHeader` is uninitialized
   during `build_page_string::fill` ([strings.rs:31-58](../crates/kagari-runtime/src/heap/strings.rs#L31-L58));
   skipping it (matching `check_occupancy` and `sweep`) prevents instant UB and
   excludes its uncharged slot bytes from `total_live_bytes`.
3. **Incremental `Sweep` safety (G5):** On unswept page partitions
   (`pages[..unswept_end]`) and unswept individual blocks, inspect **only**
   slots with `marked == 1` and accumulate unmarked slots into
   `unswept_garbage_bytes` — never dereferencing dead `SHARED_CLOSURE` headers
   whose `CallableTable::index[tag]` was already cleared or reused at commit!
4. **Honest header classification:** Check `FutureTable` for `TaskScope`/
   `ScriptTask` and `CallableTable::untagged` for untagged reload-coexisting
   closures; never blindly call `read_named` on `layout_tag == u16::MAX` (which
   collides with variant ordinal 65535); use `u32` field counts so
   `ObjKind::WithTailHeader` never truncates; use a public runtime-owned
   `HeapArrayKind` enum (deriving `Hash`) instead of leaking internal
   `kagari-exec::heap::ArrayKind`.

---

### Layer 4: Non-Overlapping Actor Boundary Counters (No Redundant APIs)

To obey `AGENTS.md` (*"Give each fact one authoritative representation"*) and
preserve interpreter call batching in
[vm/dispatch.rs:519-545](../crates/kagari-runtime/src/vm/dispatch.rs#L519-L545):

- **Keep** existing `Runtime::start_backend_observation() / take_backend_observation() -> Option<BackendCounts>`
  for opt-in per-frame interpreter/JIT/AOT entry observation (never adding an
  always-on `interpreted_entries` counter that would disable interpreter
  batching!).
- **Do NOT duplicate** `jit_entries()` / `aot_entries()` into a parallel struct.
  Instead, add a small, strictly non-overlapping `ActorDiagnostics` snapshot on
  `Runtime` (all incremented ONLY at cold boundary transitions — zero JIT loop
  or interpreter hot-loop cost):

```rust
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ActorDiagnostics {
    pub adopted_image_id: u64,
    pub reload_adoptions: u64,
    /// Total transitions into `Invocation::helper` (ordinary Native calls, statics,
    /// interfaces, collections, and slow-path replays — NOT strictly "JIT fallbacks").
    pub jit_runtime_transfers: u64,
    /// Transitions into Runtime `CallClosure` from JIT (`vm/jit/call.rs:226-231` —
    /// catches `DISPATCH_LIMIT` cliffs, untagged reload closures, and interpreter-only callees).
    pub jit_closure_runtime_calls: u64,
}
```

- CLI `--runtime-summary` combines `gc_stats()` + `actor_diagnostics()` +
  `jit_entries()` / `aot_entries()` on exit.

---

## 4. Relationship to Existing `jit_metrics` (`feature = "jit-dump"`)

- Keep `jit_metrics` behind `#[cfg(feature = "jit-dump")]` for deep compiler
  micro-profiling (`copied_bytes`, per-site `BTreeMap` attribution,
  `inline_hits[7]`, `JIT_REJECT`).
- Once `OB1`–`OB2` land, `jit_metrics` consumes `GcEvent` timings instead of
  duplicating `Instant::now()` calls in [heap.rs:814, 841, 852](../crates/kagari-runtime/src/heap.rs#L814).

---

## 5. Phased Implementation Plan (`OB1`–`OB4`)

| Phase | Scope | Primary Owners | Acceptance Gate |
| --- | --- | --- | --- |
| **OB1 (O(1) `GcStats` + Clock Helper + Atomic `ReleaseQueue` Count)** | Add `#[cfg(not(target_family = "wasm"))]` clock helper, O(1) `individual_bytes` counter on `GcHeap`, `AtomicUsize` pending count on `ReleaseQueue`, cold `GcStats` tracking placed after hot JIT-projected fields, `Runtime::gc_stats()`, and `kagari` re-exports (`structure-exceptions.toml`). | `crates/kagari-runtime/src/heap.rs`, `heap/stats.rs`, `heap/roots.rs`, `api/runtime.rs`, `crates/kagari/src/lib.rs`, `scripts/structure-exceptions.toml` | • Tests verify `live_bytes <= reserved_bytes`, exact `active_roots` increment & immediate decrement on `Root::drop` (without forcing `collect()`), `quarantined` flag, and `wasm32` clock helper returning `0` (verified under cfg/unit tests);<br>• Zero throughput regression on AWFY (`Richards`, `Storage`, `Havlak`). |
| **OB2 (`GcObserver` + CLI `--gc-trace` / `--gc-summary`)** | Add `GcEvent`, `GcEventKind`, `GcTrigger`, `Runtime::set_gc_observer(...)` (post-`drop(cycle)` + `catch_unwind` + auto-detach on panic + silent in `GcHeap::drop`); wire `--gc-trace` (`require_equals = true`) & unconditional `--gc-summary` across all 4 `kg run` paths; deduplicate `heap.rs` `jit_metrics` timers. | `crates/kagari-runtime/src/heap.rs`, `api/runtime.rs`, `crates/kagari-cli/src/args.rs`, `compact/entry.rs` | • Tests verify observer panic does NOT corrupt heap or swallow `NativeFinalizerPanicked`, observer detaches after panic, and does not fire in `GcHeap::drop`;<br>• CLI tests verify `--gc-trace foo.kgr` parses cleanly and `--gc-summary` prints even on `LimitExceeded` / script trap without polluting stdout. |
| **OB3 (On-Demand `Runtime::heap_profile(&mut self)`)** | Implement `GcHeap::heap_profile(&mut self)` (`commit_allocations()`, skip `reserved_string`, `marked == 1` filter on unswept G5 partitions, `u32` counts, `Native { tag: u16 }`, `HeapArrayKind`, `FutureTable` + shared & untagged `CallableTable` resolution). | `crates/kagari-runtime/src/heap/profile.rs`, `api/runtime.rs`, `crates/kagari/src/lib.rs` | • Tests verify `total_live_bytes + unswept_garbage_bytes == gc_stats().live_bytes`, uncommitted `ActiveWord` allocations are counted, `reserved_string` during `fill` is skipped without UB, `WithTailHeader` > 65,535 fields do not truncate, and untagged reload closures appear in `top_closures`. |
| **OB4 (`Runtime::actor_diagnostics()` & CLI `--runtime-summary`)** | Add non-overlapping `ActorDiagnostics` (`adopted_image_id`, `reload_adoptions`, `jit_runtime_transfers`, `jit_closure_runtime_calls`) at cold boundary sites; expose CLI `--runtime-summary`. | `crates/kagari-runtime/src/vm.rs`, `vm/jit.rs`, `vm/jit/call.rs`, `api/runtime.rs`, `crates/kagari-cli/src/compact/entry.rs` | • Tests verify `reload_adoptions` increments on `SharedProgram` adoption, `jit_closure_runtime_calls` detects forced `CallClosure` runtime transfers, and zero hot-path instructions are added to Cranelift or interpreter dispatch. |
