# Library-Owned Native Collections & Stdlib Restoration Plan (`NC01`–`NC06`)

**Status:** Rebased onto post-`RE04` Compact runtime (`be1b772cb`) with safety,
accounting, and reload contracts tightened for `NC01`. The
[roadmap](implementation-roadmap.md) owns queue placement. After `NC06`,
Core `String` expansion, `VecDeque`, math/random, JSON, and IO/FS continue in
[stdlib-expansion-plan.md](stdlib-expansion-plan.md) (`SL01`–`SL04`).

---

## Runtime and GC handoff

`RE00`–`RE04` retired the v1 execution pipeline and `crates/kagari-gc` into Git
history. The Compact runtime (`crates/kagari-runtime`) is now the sole execution
engine and already provides low-level building blocks:

- **Inline managed Native payloads & teardown:**
  [heap/storage/native.rs](../crates/kagari-runtime/src/heap/storage/native.rs#L19-L156)
  provides `NativePrefix`, `NativeObject<T>`, `NativeVTable` (`rust_type`,
  `trace`, `drop`), `NativeEdge(GcSlot)`, and panic-contained `RetiredNative`
  finalizer draining. Crucially, `borrow_native_mut`
  ([native.rs:227-237](../crates/kagari-runtime/src/heap/storage/native.rs#L227-L237))
  forbids lending `&mut T` for traced payloads so edges cannot be moved out of
  their GC-traced owner, and `with_traced_mut`
  ([native.rs:313-326](../crates/kagari-runtime/src/heap/storage/native.rs#L313-L326))
  currently rejects separately leased literals.
- **Prepared link-time Native calls:**
  [native/binding.rs](../crates/kagari-runtime/src/native/binding.rs#L272-L305)
  already stores `selected: Box<[PreparedCallback]>` and
  `PreparedRefResult::Option(NativeOptionLayout)` on `PreparedNativeCall`.
- **Authored collection interfaces & comparisons:**
  [library/std/std/collections.kgr](../library/std/std/collections.kgr#L1-L120)
  defines `List`, `MutableList`, `Set`, `MutableSet`, `Map`, and `MutableMap`,
  while [crates/kagari-stdlib](../crates/kagari-stdlib/src/collections.rs#L1-L48)
  binds checked `*_content_equal` and `Debug` contracts.

**Restoration scope owned by `NC01`–`NC06`:**
- Concrete `Vec<T>`, `HashMap<K, V>`, and `HashSet<T>` storage types, cursors,
  and algorithms (`sort`/`sort_by`/`sort_by_key`, `retain`, `dedup`);
- Core-owned built-in `[T]` and `Range` `Iterable` implementations (respecting
  orphan rules), `List` algorithms, and explicit library-owned Rust/Serde DTO
  wrappers;
- Consumer restoration beyond the 49 paused `NC01-NC06` blocks (`kagari-sema`
  44, `kagari-compiler` 3, `kagari-analyzer` 1, `benchmarks/lua-comparison` 1):
  also includes the roadmap's external `BTreeMap<i32, T>` witness, original GC
  workloads, and existing failing collection/SDK/stdlib consumers.
- *(Owned separately by `stdlib-expansion-plan.md`: all new Core `String`
  traversal/split/builder APIs belong to `SL01`; `bind_host_text` graduation
  belongs to `SL04`.)*

**Strict zero-privilege acceptance rule:**
All standard collections (`Vec`, `HashMap`, `HashSet`), their iterators, and
their algorithms must be implemented using **only the same public generic
Native APIs available to external embedders**. Adding a collection requires
zero collection-specific VM opcodes, zero special GC object kinds, and zero
private `kagari-runtime` backdoors.

---

## Outcome and Scope

Restore full script collection ergonomics and observable semantics from
[collection-access.md](spec/collection-access.md):

```text
val values = Vec::from([1, 2, 3]);
values.push(4);
val readable: List<i32> = values;

val scores: HashMap<String, i32> = HashMap::new();
scores.insert("Alice", 100);
val view: Map<String, i32> = scores;
```

Preserve all Kagari semantic boundaries:
- **Ownership, literal survival & GC safety:** Zero movable detached GC edges;
  same-lineage leased literals (such as `"Alice"`) accepted without default
  copying and verified across old `CodeLease` drop + GC; panic-safe `Drop`
  without touching the heap; Runtime-owned buffer capacity accounting
  integrated into `GcHeap::sweep`.
- **Exact type safety & Host containment:** Homogeneous lanes carry their own
  linked type credentials (never caller-asserted or bank-only); reject direct
  or tuple-wrapped Host handles and scoped/borrowed Host handles
  (`reject_host_storage` + `check_parkable`) before storing references.
- **Lineage-persistent tags, reload & callback contracts:** Installation
  lineage owns open-generic `u16` storage tags committed atomically with
  `publish` across `A → B → C` reloads (actor adoption is read-only); ordinary
  `Hash`/`PartialEq` calls select current implementations (no rehash, no
  pinning old methods) while user closures keep their retention semantics;
  exclusive sort/compaction access blocks **all** alias access to receiver
  slots, and callbacks are never silently replayed on alias mutation.

---

## Consolidated Native API surface

The public `NC01` boundary keeps the surface **minimal and sound**—deferring
ergonomic sugar (declarative builder DSLs, dual-borrow cursor helpers, and
specialized `hash_key`/`eq_key`/`cmp_key` public fast paths) until real `NC02`/
`NC03` call sites justify freezing their signatures.

### 1. Safe Runtime-Controlled Buffers, `NativeData` Metadata & Two-Phase Commit

Do **not** expose a `Send + 'static` `ManagedEdge` value, lend `&mut T` over a
traced payload, or allow arbitrary `T: Send + 'static` Rust containers under
the safe public API: moving fields can detach GC edges, and `Send + 'static`
does not exclude hidden `Root`s or unmonitored Rust heap growth.

- **First-version safe public model (`NativeData` + Runtime-owned lanes):**
  Each generic Native object consists strictly of:
  1. Fixed-size, recursively edge-free **`T: NativeData`** metadata (lengths,
     heads/tails, masks, bucket counts—zero `Root`s, zero external Rust heap
     allocations), plus
  2. One or more **Runtime-owned homogeneous buffers (lanes)**:
     - **Scalar lane (`ScalarBuffer`):** contiguous `u64` (or fixed-width
       scalar) storage owned and capacity-managed by Runtime (zero GC scan,
       zero Host-storage check);
     - **Reference lane (`EdgeBuffer`):** contiguous `GcSlot` storage (8 bytes
       per slot) owned and capacity-managed by Runtime, traced in one
       contiguous `&[GcSlot]` slice handoff to the collector.
- **Two-phase prepare / commit boundary (strictly separating GC from payload
  borrows):**
  As enforced by existing traced edits
  ([heap/storage/native.rs:375](../crates/kagari-runtime/src/heap/storage/native.rs#L375)),
  GC must **never** run while a payload or buffer edit view is borrowed. Every
  mutating operation follows a strict two-phase protocol (which public helpers
  may package into one entry point while upholding the internal boundary):
  1. **Prepare phase (no payload borrow held):** Pin the owner and input
     handles, pre-reserve any temporary root slot(s) needed for outgoing
     values (e.g., `pop` or sort cleanup **must** reserve root capacity
     *before* removing or mutating elements), reserve exact buffer growth
     capacity against `max_live_bytes`, and run any required GC.
  2. **Commit phase (payload + lane views borrowed, strictly non-collecting &
     non-reentrant):** Apply mutations to `(&mut T, &mut LaneViews<'_>)`
     (`len`, `capacity`, `push`, `get`, `set`, `swap`, `pop`, `truncate`,
     `clear`) and publish any removed edge into the already-reserved root
     slot. No detached `GcSlot` can leave the owner.
- **Leased literals (no default copy):** `StringLiteralPool` already inherits
  leases across successors in the same lineage, and arrays already verify
  reading original leased literals after old `CodeLease` drop + GC.
  `EdgeBuffer` reuses this same-lineage guarantee without copying `"Alice"` on
  insertion (only copying if a future owner can outlive the lineage); the
  `NC01` witness verifies readability after old `CodeLease` release + GC.
- **Future escape hatch:** Custom third-party traced payloads embedding GC
  edges inside arbitrary Rust structs remain a separate future **`unsafe`
  provider contract**, not a safe trait.

### 2. Lane-Bound Type Credentials & Non-Escaping Temporary Root Scopes

`SlotBank` (`Scalar` vs. `Ref`) only describes storage layout—it cannot
distinguish `i32` from `bool` or `String` from `Node`. Internal
`debug_assert`-only `EntryArguments::Selected`
([vm/native.rs:550](../crates/kagari-runtime/src/vm/native.rs#L550)) must not
be exposed directly to public callers.

- **Lane-bound exact credentials (not caller-asserted):** At link time, each
  homogeneous lane (`ScalarBuffer` or `EdgeBuffer`) on a generic Native object
  is bound to its exact linked type credential (`TypeToken(u32)` derived from
  the concrete instantiated declaration). Reading from a lane stamps the
  returned handle with **the lane's credential**, never the caller's requested
  type—requiring zero per-element tags while statically preventing two
  same-bank lanes (e.g., `HashMap<String, Node>` key vs. value lanes) from
  being swapped. Ingress, callback invocation, and `Option<T>` / `T` return
  verify the credential in `O(1)` integer equality.
- **Non-escaping temporary root scopes (`O(1)` loop bound):** Temporary handles
  read from an `EdgeBuffer` are tied to a lifetime-branded, non-escaping
  sub-scope (`cx.with_temp_scope(|scope| ...)` where handles carry the inner
  `'scope` lifetime so the Rust borrow checker prevents use after scope exit,
  or equivalently a scope-ID + generation-checked handle—preferring `'scope`
  branding for zero runtime check). Handles never touch `RootSlab`'s 3-mutex
  external `Arc<Lease>`, and long loops inside one Native call maintain `O(1)`
  peak temporary roots.

### 3. Lineage-Owned Open-Generic `storage_tag` Published Atomically with Image

In [native/binding/storage.rs:99-170](../crates/kagari-runtime/src/native/binding/storage.rs#L99-L170),
closed applications receive `u16` tags at installation time and images copy
authenticated registrations without renumbering. For open generics (`Vec<i32>`
and `Vec<String>` sharing one Rust payload `TypeId`), per-link tag renumbering
would cause cross-reload type confusion on surviving `ObjHeader.layout_tag`
values.

- **Lineage ownership & atomic `publish`:**
  - Candidate tags are staged from the same committed base snapshot using
    `ReloadPlan`'s declaration correspondence to normalize nominal types, and
    committed **atomically with the candidate image inside
    `SharedProgram::publish`** (actor `adoption` is strictly read-only).
  - Tags are allocated monotonically within the lineage with **no tag reuse in
    v1** (no live-object tag reclamation required).
  - A failed or stale candidate leaves the active lineage mapping completely
    unmodified (verified by a same-base dual-candidate race witness where one
    publishes and the stale candidate leaves zero mappings behind).
  - `u16` tag exhaustion returns an explicit `NativeStorageFault::TagLimit`
    error.
- **Hot-path payoff:** Because tags are lineage-stable, runtime payload checks
  safely reduce to a single `header.layout_tag == prepared_tag` integer check
  plus `vtable.rust_type` verification.

### 4. Exact Pre-Allocation Buffer Accounting Integrated with `GcHeap::sweep`

[GcHeap::sweep](../crates/kagari-runtime/src/heap.rs#L705) currently recomputes
`self.live_bytes = small_bytes + individual_bytes`. Post-hoc accounting after
an unchecked Rust `try_reserve` cannot enforce a hard limit because
`try_reserve` may over-allocate beyond the requested delta.

- **Runtime-owned exact capacity accounting:**
  - All variable-length storage (`ScalarBuffer` and `EdgeBuffer` lanes) is
    allocated by the Runtime itself: during the **Prepare phase** (before any
    payload borrow), the Runtime chooses the exact target capacity, charges
    and checks `max_live_bytes` (including temporary peak when old + new
    buffers coexist during reallocation, or sort/rehash scratch coexists with
    the receiver), and allocates that exact capacity (e.g., `try_reserve_exact`
    or exact-sized backing block)—never letting library code grow past quota.
  - Failure rolls back the reservation with zero buffer growth and leaves all
    prior contents intact and readable.
  - `clear()` resets logical length only and does **not** refund capacity;
    capacity is refunded only when backing storage is actually shrunk or
    reclaimed.
  - `GcHeap::sweep` sums live Native owners' Runtime-owned buffer capacities
    into `self.live_bytes` alongside `small_bytes + individual_bytes`, and
    reclaims dead owners' capacities on retirement/finalization.
  - Steady-state non-growing writes (`len < cap`) skip the Prepare-phase
    allocation/accounting path completely.

### 5. Callback Source, Selection & Access Protection Rules

1. **Authoring & evidence source:**
   - The compiler reads `NativeDeclaration.callable_requirements` during
     compilation to close concrete applications—providers cannot merely declare
     `Hash`/`Eq` on a runtime installer and expect source-free `.kbc` artifacts
     to carry evidence.
   - Define one public authoring contract for trait-callback requirements
     (reusing `NativeDeclaration.callable_requirements`) checked identically at
     compile time, installation time, and link time.
   - For user-supplied closures (e.g., `Vec::sort_by`, `sort_by_key`), add a
     public exact-signature closure invocation entry on `NativeCtx` in `NC02`
     (do not expose test-only `call_script`).
2. **Selection & reload semantics:**
   - Containers store only checked type/relationship metadata, never pinned
     trait implementations. Ordinary `Hash`/`PartialEq`/`Ord` calls resolve to
     **current** implementations after reload (collections do not rehash on
     publish and do not pin stale methods); user-supplied closures keep their
     normal closure retention semantics.
   - Any future built-in primitive fast path (deferred until `NC02`/`NC03`
     measurements) must match the **exact admitted Core implementation**, never
     just a type name—and note that **`f32`/`f64` do not implement `Eq`,
     `Hash`, or `Ord: Eq + PartialOrd`**
     ([core/cmp.kgr:59-115](../library/core/core/cmp.kgr#L59-L115)).
3. **Distinct access-protection modes & revisions:**
   - **Exclusive sort / compaction guard:** During `Vec::sort*`, `retain`, and
     `dedup`, per [collection-access.md](spec/collection-access.md), **all**
     alias access to the receiver's slots is forbidden—including `get` and
     non-length-changing `set`—so callbacks can never observe holes or
     half-reordered state.
   - **Hash-probe / lookup guard:** During `HashMap`/`HashSet` `Hash`/`Eq`
     callbacks, **any** write to the same table through an alias is rejected by
     default (not only length-changing mutations), without silently replaying
     observable callbacks. (If overwriting an existing value during probing is
     ever permitted later, specify when the outer operation observes the new
     value and add reentry tests first.)
   - Both guards live in `NativePrefix` (single-threaded actor word, RAII
     release on normal return, error, cancellation, or unwind) and define exact
     cursor-invalidation timing.
   - **Revision ownership honesty:** `NativePrefix` stores the runtime-owned
     `revision: u64` counter. Where `mark_structural()` is triggered by library
     edits (and automatically on `EdgeBuffer` structural length/capacity
     changes), Runtime owns storage and monotonicity of the counter while
     library tests verify every structural mutation bumps it.

---

## Sorting, Compaction & Hash Table Rules

Preserve [collection-access.md](spec/collection-access.md):

1. **`Vec::sort` / `sort_by` / `sort_by_key`:** Stable worst-case `O(n log n)`
   comparisons/moves (equal-key elements preserve original relative order);
   key selectors run during comparisons without a cached-key prepass;
   reference-bearing merge scratch lives in a GC-visible Runtime `EdgeBuffer`
   owner (accounted against peak limits alongside the receiver); end payload
   borrows before callbacks while holding the exclusive sort guard; if a
   comparator traps or is cancelled after elements have already moved, stop
   further callbacks and preserve the original element multiset with zero
   fallible cleanup allocation (neither restoring original order nor undoing
   already-completed callback side effects).
2. **`retain` / `dedup`:** Linear single-pass compaction under the exclusive
   compaction guard; holes stay null/unobserved across callbacks; preserve
   completed removals on error.
3. **`HashMap` / `HashSet` storage (consistent with `NC01` accounting):**
   Do **not** embed an ordinary Rust `std::collections::HashMap`/`HashSet`
   inside `T`, because its private heap buckets would bypass `NC01`'s
   `NativeData` + Runtime-accounted lanes model. Build a collision-tested
   table whose headers/buckets/indices live in Runtime-controlled scalar lanes
   and keys/values live in Runtime-controlled scalar or `EdgeBuffer` lanes:
   read candidate keys, drop the borrow, then invoke Kagari `eq`; on resize,
   migrate **stored hashes** without re-running user `Hash` callbacks; reject
   same-table writes during probing by default; require zero VM-specific
   collection paths.

---

## Measurable Performance Metrics (No Unverified Numbers)

Track concrete, measurable structural and timing metrics per phase instead of
inaccurate per-element approximations (note: a `HashMap<i64, i64>` has two
8-byte payload lanes = 16 B before control bytes and load-factor overhead):

- **Per-lane storage width** (e.g., 8 B/slot for scalar lane or `EdgeBuffer`
  lane) AND **total bytes per live entry** at a stated load factor (e.g., 0.5 /
  0.75);
- **GC mark work on scalar vs. reference containers** (verifying zero
  per-element edge tracing for scalar-only containers);
- **Peak temporary roots** inside long iteration/lookup loops (`O(1)` bound)
  and **zero `RootSlab` external leases** on steady-state container operations;
- **Actual VM reentry count** and paired wall-clock timing on `Vec` / `HashMap`
  microbenchmarks.

---

## Sequencing and Phases (`NC01`–`NC06`)

| Phase | Scope | Primary Owners | Exit Criteria & Focused Verification |
| :---: | :--- | :--- | :--- |
| **NC01** | **Minimal Sound Public Generic Native API** | `kagari-runtime` (`heap/storage/native.rs`, `heap.rs`, `native/binding/`, `code/native.rs`, `vm/native.rs`, `api/engine/registration.rs`), compiler/exec authoring check | `NativeData`-only metadata + Runtime-owned `ScalarBuffer`/`EdgeBuffer` lanes with two-phase prepare/commit (no GC under payload borrow; pre-reserved root slots for `pop`/cleanup), same-lineage leased literal acceptance without default copying, lane-bound `TypeToken` credentials + non-escaping `'scope` temp roots, monotonic lineage `u16` `storage_tag`s committed atomically in `publish` (read-only adoption), exact pre-allocation sweep-integrated accounting (`clear` keeps capacity; shrink/sweep refunds), `NativePrefix` exclusive vs. probe guards + `revision`, unified authoring/install/link `callable_requirements`. **Endpoint witness:** one external generic container using **only public APIs**, covering scalar + ref instantiations, two same-bank ref lanes proven non-interchangeable, non-escaping inner temp-root scope, a GC-triggering script callback, Host-storage rejection, leased literal `"Alice"` survival after old `CodeLease` drop + GC, OOM no-growth + cross-GC retention + explicit release/sweep quota recovery, `A → B → C` reload with added/removed/reordered generic applications + same-base dual-candidate stale-publish rejection, source vs. `.kbc` parity, and targeted Miri. *(Also run a minimal slice of the external `BTreeMap<i32, T>` witness early while the public API can still adjust.)* |
| **NC02** | **`Vec<T>`, `VecIter<T>`, Sorting & Core `[T]`/`Range` `Iterable`** | `library/core/core/array.kgr`, `library/core/core/ops.kgr`, `library/core/core/iter.kgr`, `crates/kagari-core-image`, `library/std/std/collections.kgr`, `crates/kagari-stdlib` | Restore built-in `[T]` & bounded fixed-width integer `Range` / `RangeInclusive` `Iterable` in **Core** (orphan-rule compliant, with `core.kbc`/`core.map` verification; explicitly exclude startless `RangeTo`/`RangeToInclusive`/`RangeFull` per [ops.kgr:250-270](../library/core/core/ops.kgr#L250-L270), testing empty ranges, reversed ranges, and `RangeInclusive` terminating cleanly at integer `MAX` without `+1` overflow). Implement `Vec<T>` & `VecIter<T>` via `NC01` public APIs (`List`/`MutableList`/`Index`/`Iterable`/`FromIterator`/`PartialEq`/`Debug`), public exact-signature closure call for `sort_by`/`sort_by_key`, GC-visible scratch, `retain`/`dedup`, exclusive sort/compaction guard. **Verify `Vec` source-free end-to-end (`standard.kbc`/`standard.map`)**, sort stability (equal keys preserve order), comparator error/cancel mid-move multiset preservation (without undoing completed callback effects), alias `get`/`set` rejection during sort/retain, Miri, and `Vec` microbenchmark. |
| **NC03** | **`HashMap<K, V>`, `HashSet<T>` & Cursors** | `library/std/std/collections.kgr`, `crates/kagari-stdlib` | Implement collision-tested `HashMap<K, V>`, `HashSet<T>`, and revision-checked cursors strictly on `NC01` `NativeData` + Runtime-controlled lanes (`Map`/`MutableMap`/`Set`/`MutableSet`/`Iterable`/`FromIterator`/`PartialEq`/`Debug`); migrate stored hashes on resize without extra user `Hash` callbacks; reject same-table writes during probing by default; evaluate exact admitted Core primitive key fast paths (`String`/integers/bool/char—never `f32`/`f64`) once call sites exist. **Verify `Map`/`Set` source-free end-to-end**, user-struct `Hash`/`PartialEq` guarded reentry (no silent replay), reload current-implementation selection without rehash, literal key survival, OOM rollback, and `HashMap` microbenchmark (reporting lane width, bytes/live entry at load factor, temp-root peak, reentry count). |
| **NC04** | **Static `List` Extension Algorithms & Scoped Rust/Serde DTO Wrappers** | `library/std/std/collections.kgr`, `crates/kagari-stdlib` | **Do NOT add method-level generics (`sorted_by_key<K>`, `sort_by_key<K>`) onto `List<T>`/`MutableList<T>` traits** (which would violate dynamic-interface eligibility and break `val xs: List<i32> = vec`). Deliver generic algorithms via the static extension pattern (`IteratorExt::map` style) taking `List<T>`/`MutableList<T>` interface values and using ordinary dynamic `get`/`set`/iteration slots internally. Define exact v1 scope for library-owned Rust/Serde DTO adapters without assuming unsupported `serialize_map`/`deserialize_map` ([writer.rs:203](../crates/kagari-runtime/src/vm/dto/serde/writer.rs#L203), [reader.rs:179](../crates/kagari-runtime/src/vm/dto/serde/reader.rs#L179)). Verify DTO round-trip, cancellation, and tamper contracts. |
| **NC05** | **Dependency-Sorted Consumer Restoration & Benchmarks** | `kagari-sema`, `kagari-compiler`, `kagari-analyzer`, `kagari-stdlib`, `kagari`, `benchmarks/lua-comparison` | Triage all 49 paused `NC01-NC06` blocks by actual dependency instead of mechanical bulk unpausing: restore NC-owned cases as-is; hand `SL01`-dependent cases (e.g., legacy `split -> List<String>` fixtures migrating to lazy `Split`) to `SL01` while preserving valid assertions (empty fields, Unicode boundaries). Complete external `BTreeMap<i32, T>` API witness (not a Std tree deliverable), original GC/collection workloads, active failing SDK/stdlib cases, `standard.kbc`/`standard.map` `--check`, and paired collection benchmarks against Lua 5.4.9. *(Single authoritative deliverable inventory for `Vec`/`HashMap`/`HashSet` stays in [collection-access.md](spec/collection-access.md) and this plan.)* |
| **NC06** | **Final Acceptance, Miri & Docs Closure (No New Capabilities)** | `docs/`, `kagari-runtime`, `kagari-stdlib` | Final acceptance only—no new features. Strict-provenance Miri on `heap::storage::native`, `vm::native`, and collection payloads; reload + retained-closure + async-park + Host-containment integration tests; update [architecture/runtime.md](architecture/runtime.md), [spec/collection-access.md](spec/collection-access.md), and [implementation-roadmap.md](implementation-roadmap.md), then retire this plan per `AGENTS.md`. |

---

## Local Verification Gate (Per Phase)

At every checkpoint (`NC01`–`NC06`):
- Focused package tests for changed crates (`kagari-runtime`, `kagari-stdlib`,
  `kagari-core-image` on `NC02`, unpaused consumer crates on `NC05`);
- Targeted Miri for any `unsafe` changes in `heap::storage::native`, `heap`, or
  `vm::native`;
- Repository local acceptance gates:
  ```text
  uv run --locked scripts/check_structure.py
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
  git diff --check
  ```
- Full-workspace `cargo test --workspace --no-fail-fast` and platform/backend
  matrices remain CI scope.
