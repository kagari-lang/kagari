# Library-Owned Native Collections & Stdlib Restoration Plan (`NC01`–`NC06`)

**Status:** `NC01`–`NC05` are implemented and locally verified. `NC06` is next
and unstarted. The [roadmap](implementation-roadmap.md) owns queue placement.
After `NC06`,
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
- Consumer restoration beyond the 46 paused `NC01-NC06` blocks plus 3 `kagari-sema`
  test support blocks (`kagari-sema` 44, `kagari-compiler` 3, `kagari-analyzer` 1,
  `benchmarks/lua-comparison` 1): also includes the roadmap's external
  `BTreeMap<i32, T>` node-splitting witness, original `arrays`/`maps` collection
  and GC workloads (`benchmarks/lua-comparison`), and existing failing
  collection/SDK/stdlib consumers.
- *(Owned separately by `stdlib-expansion-plan.md`: all new Core `String`
  traversal/split/builder APIs belong to `SL01`; `bind_host_text` graduation
  belongs to `SL04`.)*

**Strict zero-privilege acceptance rule:**
All standard collections (`Vec`, `HashMap`, `HashSet`), their iterators, and
their algorithms must be implemented using **only the same public generic
Native APIs available to external embedders**. Adding a collection requires
zero collection-specific VM opcodes, zero special GC object kinds, and zero
private `kagari-runtime` backdoors.
- **Explicit retirement of legacy `Shape::List/Set/Map` backdoors:**
  Existing `*_content_equal` and interface `Debug` bindings currently pass
  `Shape::List/Set/Map` into private `LinkedAdapter::Collection` /
  `LinkedAdapter::CollectionDebug` Runtime branches
  ([kagari-stdlib/src/collections.rs:8-48](../crates/kagari-stdlib/src/collections.rs#L8-L48),
  [code/native.rs:438-449](../crates/kagari-runtime/src/code/native.rs#L438-L449)).
  They do not block `NC01`, but `NC04` owns migrating them onto public
  interface/script implementations and deleting the private `Shape` Runtime
  branches (or recording a narrow, justified reflection-only scope exception if
  trait-object `Debug` requires one). `NC06` removes stale claims in
  [collection-access.md](spec/collection-access.md) regarding Rust standard
  hash backing and method-level generic `sort_by_key` on dynamic interfaces.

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
     - **Scalar lane (`ScalarBuffer`):** contiguous **exact-width packed**
       scalar storage owned and capacity-managed by Runtime (`0 B` for `Unit`,
       `1 B` for `u8`/`i8`/`bool`, `2 B` for `u16`/`i16`, `4 B` for
       `u32`/`i32`/`f32`/`char`, `8 B` for `u64`/`i64`/`f64`), automatically
       converting to/from canonical sign-/zero-extended `u64` VM carriers at
       lane read/write boundaries (zero boxing, zero GC scan, zero Host-storage
       check, matching Rust `Vec<u8>`/`Vec<i32>`/`Vec<i64>` density);
     - **Reference lane (`EdgeBuffer`):** contiguous pointer-sized `GcSlot`
       storage owned and capacity-managed by Runtime, traced in one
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

### 2. Public Open-Generic Call Admission, Lane-Bound Credentials & Temp-Root Handoff

`SlotBank` (`Scalar` vs. `Ref`) only describes storage layout—it cannot
distinguish `i32` from `bool` or `String` from `Node`. Furthermore, existing
public `bind_native::<N>`
([registration.rs:279-289](../crates/kagari-runtime/src/api/engine/registration.rs#L279-L289),
[binding.rs:502-554](../crates/kagari-runtime/src/native/binding.rs#L502-L554))
only supports `Self::Exact` fixed concrete signatures, while open-generic
applications currently route through hardcoded `Self::Array`, `Self::Task` and
`Self::Reduction` internal branches. Internal `debug_assert`-only
`EntryArguments::Selected`
([vm/native.rs:550](../crates/kagari-runtime/src/vm/native.rs#L550)) must not
be exposed directly to public callers.

- **Public open-generic invocation binding (`NC01` core gate):**
  Add a public open-generic binding path on `Installer` / `NativeBindings`
  accepting a declared parametric carrier schema (`TypeParam(i)`, exact
  `Builtin`, and `Managed` with substituted arguments; direct or Core `Option`
  results) without pre-registering concrete instantiations. The storage
  declaration's single installed lane template determines each concrete
  application's layout; constructors and edits consume that same layout.
  The linker checks each verified `NativeImport` against the installed schema,
  prepares exact `TypeToken`s and selected callback signatures, and builds a
  `PreparedGenericCall` identically for source and standalone `.kbc` products. One single
  external constructor and edit thunk must handle both scalar (`C<i32>`) and
  reference (`C<String>`) instantiations.
- **Distinct credential domains (`storage_tag`, `TypeToken`, `LaneId`) & scalar domain validation:**
  Each identity proves exactly one thing and never blurs across domains:
  - **`storage_tag` (lineage-stable `u16`):** identifies *which* concrete
    storage application a heap object belongs to (e.g., `Vec<String>` vs.
    `HashMap<String, String>`).
  - **`TypeToken` (current-image-local credential):** proves the *exact
    semantic type of a value*. Never store an image-local `TypeToken` inside a
    cross-reload heap object for raw comparison across generations—on reload,
    resolve each lane's current `TypeToken` from the active image via the
    object's lineage-stable `storage_tag`.
  - **`LaneId` (owner-local lane accessor identity):** proves *which lane slot
    of an owner* an accessor addresses (e.g., `HashMap<String, String>`'s key
    lane vs. value lane). A valid `String` **value** read from the key lane
    *may* legally be written to the value lane (same `TypeToken`); what is
    rejected is passing a key-lane **accessor credential** where a value-lane
    accessor is required.
  - **Exact scalar representation validation:** `Scalar` / `Ref` only denote
    storage banks. Public ingress and return paths must validate exact scalar
    domains (rejecting invalid `bool` bits such as `2u64`, invalid `char`
    scalar values, or uncanonicalized narrow integers) instead of relying on
    internal `debug_assert`-only `Selected` checks.
- **Universal GC-traced temp-root scopes & zero-`RootSlab` callback return handoff:**
  Existing `HandleScope<'a>` ([heap.rs:825-828](../crates/kagari-runtime/src/heap.rs#L825-L828))
  exclusively borrows `&mut GcHeap` (blocking `&mut Execution` callbacks), and
  `NativeCtx::root_argument` ([vm/native.rs:373-384](../crates/kagari-runtime/src/vm/native.rs#L373-L384))
  or `Execution::finish` allocates external `RootSlab` roots. Meanwhile,
  allocation sites such as `ArrayRepeat` call `poll_heap` directly without
  going through `Execution::poll`, whereas `GcHeap::mark`
  ([heap.rs:770](../crates/kagari-runtime/src/heap.rs#L770)) **universally
  chains `&self.heap.scoped` on every collection cycle**. Therefore:
  - `Execution` manages nested temporary-root scopes as checkpoints over the
    GC-visible `heap.scoped` stack (`base = heap.scoped.len()`, RAII truncate on
    exit/unwind—never holding `&mut GcHeap` across callbacks and never creating
    `RootSlab` leases), guaranteeing **every** GC path (including `ArrayRepeat`,
    strings, aggregates, futures, and Host helpers) traces every live temp root.
  - Temporary handles carry a non-escaping `'scope` lifetime brand (or
    scope-ID + generation check) so handles cannot outlive their sub-scope.
  - **Explicit callback & return handoff:** (1) read/copy the edge into a
    `heap.scoped` temp root slot while lane borrow is held, (2) end all
    lane/payload borrows, (3) pre-reserve an **outer** `heap.scoped` result slot
    before invoking the script callback so that a callback returning a reference
    publishes its `GcSlot` directly into the caller's outer slot *before*
    tearing down the inner frame (never allocating a `RootSlab` `Root`), and
    (4) before removing an element or exiting an inner scope with a `T` or
    `Option<T>` result, transfer the edge into the pre-reserved outer slot
    prior to inner scope teardown.

### 3. Cumulative Lineage-Owned `storage_tag` Committed Atomically in `publish`

In [native/binding/storage.rs:99-170](../crates/kagari-runtime/src/native/binding/storage.rs#L99-L170),
closed applications receive `u16` tags at installation time and images copy
authenticated registrations without renumbering. For open generics (`Vec<i32>`
and `Vec<String>` sharing one Rust payload `TypeId`), per-link tag renumbering
would cause cross-reload type confusion on surviving `ObjHeader.layout_tag`
values. Moreover, existing `Projection`
([reload.rs:86-90, 187-230](../crates/kagari-runtime/src/code/reload.rs#L86-L90))
is strictly pair-specific (`base → candidate`), and `DeclarationCorrespondence`
assigns comparison-scoped `impl` numbers that are **not** cross-generation
identities.

- **Cumulative lineage registry & semantic key re-import:**
  - The committed `SharedProgram` lineage snapshot retains a **cumulative
    canonical storage-application registry** mapping cross-generation keys →
    monotonic `u16` `storage_tag`s across all prior generations (carrying
    forward `A`'s entry even while unused in `B`, analogous to
    `DemandEnvelope`).
  - Keys built exclusively from stable declaration identities (`DefinitionId`)
    compare directly; whenever a key includes an identity that requires
    `DeclarationCorrespondence`, the cumulative record stores sufficient
    semantic evidence to **re-import both historical records and candidate
    declarations into one shared comparison domain** before matching—never
    storing a single pair-specific `Projection` number as a persistent
    cross-generation key. The current supported applications use stable
    authored nominal and trait-owned identities. An application containing an
    impl-owned identity is rejected rather than keying it by an occurrence
    number; add semantic re-import only if a concrete supported carrier requires it.
  - Linking derives a candidate copy from the committed snapshot and commits
    the updated registry **atomically with the candidate image inside
    `SharedProgram::publish`**; actor `adopt()` is strictly read-only and never
    backfills mappings.
  - Tags are allocated monotonically within the lineage with **no tag reuse in
    v1**. A failed or stale candidate leaves the committed lineage registry
    completely untouched. `u16` exhaustion returns `NativeStorageFault::TagLimit`.
  - **Cross-generation witness (`A → B → C`):** create an object of `C<Foo>` in
    `A`; publish `B` with no references to `C<Foo>` while the `A` object stays
    live; publish `C` reintroducing `C<Foo>` and verify `C` accesses the
    surviving `A` object under its original tag, while a distinct concrete
    application `C<Bar>` is rejected at admission.
- **Hot-path payoff:** Because tags are lineage-stable even across absent
  intermediate generations, runtime payload checks safely reduce to
  `header.layout_tag == prepared_tag` plus `vtable.rust_type` verification,
  resolving current-image lane `TypeToken`s through the active image's table.

### 4. Exact Pre-Allocation Multi-Lane Accounting Integrated with `GcHeap::sweep`

[GcHeap::sweep](../crates/kagari-runtime/src/heap.rs#L695-L714) recomputes
`self.live_bytes = small_bytes + individual_bytes`. Rust's
`Vec::try_reserve_exact` does **not** guarantee that actual allocated capacity
equals the requested size, and growing multiple lanes sequentially (e.g.,
`HashMap` `keys` + `values` + `hashes`) risks partial growth if lane 2 fails
after lane 1 swapped, or losing staged-buffer accounting if a GC safepoint runs
while staged buffers exist.

- **Explicit `Layout` backing blocks & atomic multi-lane prepare/commit:**
  - All variable-length lanes (`ScalarBuffer` and `EdgeBuffer`) use **explicit
    `Layout`-sized Runtime backing blocks** (matching existing `Block`
    allocation, never relying on `Vec::try_reserve_exact` as a hard bound).
  - Every growing edit (single-lane or multi-lane) follows a strict four-step
    protocol:
    1. **Estimate peak (before GC):** compute exact combined `old_bytes +
       new_bytes` peak across **all** lanes growing in this edit (plus any
       coexisting sort/rehash scratch).
    2. **Pre-allocation GC (no uncommitted bytes across safepoint):** if
       `live_bytes + peak_delta > max_live_bytes` or `collection_due()`, run
       `poll_heap` **before** allocating any new staging blocks, so uncommitted
       staging capacity never crosses a `sweep()`.
    3. **All-or-nothing fallible allocation & cancel-only staging (after GC):**
       re-check the exact peak against `max_live_bytes`, then fallibly allocate
       **all** new `Layout` staging blocks and copy/rehash entries into the
       staging blocks using **cancellation-only chunk checks (`cancel.check()`,
       never `poll_heap`!)** so staging stays interruptible without triggering
       a mid-staging GC. If any allocation fails (e.g., lane 2 of 3) or is
       cancelled, drop all staging blocks immediately:
       - the receiver's contents, capacities, and cursor state remain
         **completely unchanged**;
       - the failed staging leaves **zero residual accounting** (whole-heap
         `live_bytes` matches the **post-GC, pre-staging** baseline—allowing
         step 2's GC to have legitimately reclaimed unrelated garbage).
    4. **Atomic non-failing commit:** swap all lane pointers and capacities at
       once, release old blocks, and update `live_bytes` to exact surviving
       block sizes.
  - `clear()` resets logical length only and does **not** refund capacity;
    capacity is refunded only when backing blocks are actually shrunk or
    reclaimed.
  - `GcHeap::sweep` sums every live Native owner's exact Runtime-owned lane
    block sizes into `self.live_bytes` alongside `small_bytes +
    individual_bytes`, and reclaims dead owners' blocks on finalization.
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
   - **Revision ownership honesty (logical mutation only, never backing-block relocation):**
     `NativePrefix` stores the runtime-owned `revision: u64` counter and
     enforces monotonicity, but **never** advances `revision` merely because a
     backing block relocated or grew capacity (so pure `Vec::reserve` preserves
     cursors). `revision` advances **only** on committed logical structural
     mutations via explicit `mark_structural()` (e.g., `Vec` length/order
     changes, `HashMap` insert/remove/rehash that changes traversal order).

---

## Sorting, Compaction & Hash Table Rules

Preserve [collection-access.md](spec/collection-access.md):

1. **`Vec::sort` / `sort_by` / `sort_by_key`:** Stable worst-case `O(n log n)`
   comparisons/moves (equal-key elements preserve original relative order);
   key selectors run during comparisons without a cached-key prepass;
   merges stage only a permutation in Runtime-accounted scalar index scratch.
   Every element stays in the receiver's traced lane, so no detached reference
   scratch or fallible cleanup is needed. End payload borrows before callbacks
   while holding the exclusive guard. Only swap after planning each merge;
   a later trap or cancellation preserves the original element multiset and
   already-completed callback effects, not necessarily the original order.
2. **`retain` / `dedup`:** Linear single-pass compaction under the exclusive
   guard. Scratch tracks original encounter positions while each completed
   removal commits before the next callback. No holes are visible to GC or
   aliases. On failure, the accepted prefix stays ordered and every unvisited
   value survives, but that suffix may have been permuted.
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
4. **Chunked cooperative cancellation & observable cursor invalidation (`NC02`/`NC03`):**
   - **Cancellation polling:** `sort`, `compaction` (`retain`/`dedup`), and
     `rehash` must **not** hide an entire `O(n)` / `O(n log n)` loop inside an
     uninterruptible non-polling commit. Perform chunked **cancellation-only**
     checks (`cancel.check()`, never `poll_heap` while holding staged backing
     blocks!) during staging/rebuilding/comparison work, leaving only the final
     pointer-swap handoff non-failing and non-polling.
   - **Observable cursor invalidation (tested via next cursor read & container
     contents, never raw `revision` numbers):**
     - Ordinary non-structural element overwrite (`Vec::set(i, v)`): does
       **not** invalidate existing `VecIter` cursors.
     - Pure capacity growth without moving elements (`Vec::reserve`): does
       **not** invalidate existing `VecIter` cursors (if length/order are
       unchanged); structural length/order mutations (`push`, `pop`, `retain`,
       `dedup`, `sort*`, `clear`) **do** invalidate `VecIter` cursors.
     - `HashMap`/`HashSet`: any structural entry insertion, removal, `clear`,
       or `rehash` **invalidates** existing cursors (overwriting an existing
       key's value without rehash does not invalidate).
     - **Mid-sort failure/cancellation:** if `sort*` fails or is cancelled
       *after* moving one or more elements, existing cursors **are**
       invalidated because element order has already changed.
5. **External `BTreeMap<i32, T>` witness scope:**
   The roadmap's external `BTreeMap<i32, T>` witness proves that a third-party
   library can build an ordered container strictly **on top of `NC01`'s public
   `NativeData` + Runtime-controlled lanes** (not by wrapping Rust's
   `std::collections::BTreeMap`). Do not relax `NativeData` or bypass Runtime
   accounting for this witness.

---

## Measurable Performance Metrics (No Unverified Numbers)

Track concrete, measurable structural and timing metrics per phase instead of
inaccurate per-element approximations (note: a `HashMap<i64, i64>` has two
8-byte payload lanes = 16 B before control bytes and load-factor overhead):

- **Per-lane storage width** (`0/1/2/4/8 B` per element for exact-width packed
  `ScalarBuffer`; pointer width for `EdgeBuffer`) AND **total bytes per live
  entry** at a stated load factor (e.g., 0.5 / 0.75);
- **GC mark work on scalar vs. reference containers** (verifying zero
  per-element edge tracing for scalar-only containers);
- **Peak temporary roots** inside long iteration/lookup loops (`O(1)` bound)
  and **zero `RootSlab` external leases** on steady-state container operations;
- **Actual VM reentry count** and paired wall-clock timing on `Vec` / `HashMap`
  microbenchmarks;
- **Zero script-forwarding wrappers & reduced boxing on concrete collections:**
  - Replace pure script forwarding wrappers on `Vec`/`HashMap`/`HashSet`
    inherent and trait `impl`s with direct `pub native fn` / `native fn`
    declarations via `Binding::method` (hitting `InterfaceTarget::Native`
    directly with zero intermediate script frame), while keeping actual
    adapters (e.g., `Ordering → bool` for `vec_sort`) and abstract interface
    algorithms (`list_content_equal`, `set_content_equal`, `map_content_equal`,
    `sorted*`, and six one-line `"<interface>"` `Debug` impls) in script.
  - Eliminate intermediate per-element `Option` / tuple boxing in concrete
    `Vec` / `HashMap` / `HashSet` `PartialEq` via direct lane reads while
    preserving exact comparison order, early exit, and next-read revision
    checks (no whole-loop exclusive lock, no worst-case linear claim for hash
    tables, and concrete collection `Eq`/`Hash` remain separate/deferred).
  - Add bounded minimal `Generic` API extensions (`NC04b`) separately for
    `$O(N)` linear `Debug`, bulk `from([T])`, and single-step `map_entry_at`
    (eliminating intermediate `Option<K>` and double revision checks without
    claiming zero-alloc public `Option<(K, V)>`).
  - Evaluate exact admitted Core primitive fast paths in `NC05` (authorized by
    the exact admitted comparison/hash target; never bitwise-comparing IEEE
    `f32`/`f64`, where `+0.0 == -0.0` and `NaN != NaN`), and measure
    `HashMap`'s 6-lane layout overhead before considering open addressing.

---

## Sequencing and Phases (`NC01`–`NC06`)

| Phase | Scope | Primary Owners | Exit Criteria & Focused Verification |
| :---: | :--- | :--- | :--- |
| **NC01** | **Minimal Sound Public Generic Native API (Two-Slice Entry)** | `kagari-runtime` (`heap/storage/native.rs`, `heap.rs`, `native/binding/`, `code/native.rs`, `code/reload.rs`, `vm/native.rs`, `api/engine/registration.rs`), compiler/exec authoring check | **Slice 1 (vertical API probe — do not freeze public API before passing):** public open-generic invocation binding (parametric carrier schema with exact scalar domain validation), `NativeData`-only metadata + exact-width packed (`0/1/2/4/8 B`) `ScalarBuffer` & `EdgeBuffer` explicit-`Layout` lanes, `Execution`-managed `heap.scoped` temp-root scopes (universally traced by all 13 `poll_heap` paths) with outer-slot callback return handoff and zero `RootSlab` leases, distinct `storage_tag` / current-image `TypeToken` / `LaneId` credentials. **Slice 1 witness:** one external generic container (one constructor + one edit thunk, no pre-registered concrete parameter types) running scalar (`C<i32>`, `C<u8>`) + ref (`C<String>`) instances via standalone `.kbc` and source, rejecting wrong instantiations/invalid scalar domains/wrong `LaneId` accessor, removing an object from a lane so it survives **only** via temp root across a callback that performs a GC-triggering allocation (e.g., `ArrayRepeat`) and returns a fresh reference—asserting **zero new `RootSlab` leases**. **Slice 2 (full `NC01` closure before `NC02`):** same-lineage leased literal `"Alice"` survival after old `CodeLease` drop + GC; multi-lane grow with pre-GC peak estimate, cancel-only (`cancel.check()`) staging, and **injected 2nd-lane allocation failure** asserting receiver contents/capacities/cursors unchanged and `live_bytes` equal to post-GC/pre-staging baseline + cross-GC retention + shrink/sweep quota recovery; cumulative lineage `u16` `storage_tag` registry (storing re-importable semantic evidence, never pair-specific `Projection` numbers) committed atomically in `publish` with read-only `adopt`, verified by **absent-middle-generation `A → B → C` reload** + dual-candidate stale-publish rejection; `NativePrefix` exclusive vs. probe guards + logical-only `revision`; unified `callable_requirements`; minimal lane-backed external `BTreeMap<i32, T>` slice; and targeted Miri. |
| **NC02** | **`Vec<T>`, `VecIter<T>`, Sorting & Core `[T]`/`Range` `Iterable`** | `library/core/core/array.kgr`, `library/core/core/ops.kgr`, `library/core/core/iter.kgr`, `crates/kagari-core-image`, `library/std/std/collections.kgr`, `crates/kagari-stdlib` | Restore built-in `[T]` & bounded fixed-width integer `Range` / `RangeInclusive` `Iterable` in **Core** (orphan-rule compliant, with `core.kbc`/`core.map` verification; explicitly exclude startless `RangeTo`/`RangeToInclusive`/`RangeFull` per [ops.kgr:250-270](../library/core/core/ops.kgr#L250-L270), testing empty ranges, reversed ranges, and `RangeInclusive` terminating cleanly at integer `MAX` without `+1` overflow). Implement `Vec<T>` & `VecIter<T>` via `NC01` public APIs (`List`/`MutableList`/`Index`/`Iterable`/`FromIterator`/`PartialEq`/`Debug`), public exact-signature closure call for `sort_by`/`sort_by_key`, GC-visible scratch, `retain`/`dedup`, exclusive sort/compaction guard, and chunked cancellation polling during `sort`/`compaction` staging. **Verify `Vec` source-free end-to-end (`standard.kbc`/`standard.map`)**, sort stability (equal keys preserve order), comparator error/cancel mid-move multiset preservation (invalidating existing cursors without undoing completed callback effects), observable cursor-invalidation rules (`set`/`reserve` keep cursors; structural edits/mid-sort failure invalidate on next read), alias `get`/`set` rejection during sort/retain, Miri, and `Vec` microbenchmark. |
| **NC03** | **`HashMap<K, V>`, `HashSet<T>` & Cursors** | `library/std/std/collections.kgr`, `crates/kagari-stdlib` | Implement collision-tested `HashMap<K, V>`, `HashSet<T>`, and cursor invalidation strictly on `NC01` `NativeData` + explicit-`Layout` Runtime lanes (`Map`/`MutableMap`/`Set`/`MutableSet`/`Iterable`/`FromIterator`/`PartialEq`/`Debug`); migrate stored hashes on resize without extra user `Hash` callbacks; chunked cancellation polling during `rehash` staging; reject same-table writes during probing by default; evaluate exact admitted Core primitive key fast paths (`String`/integers/bool/char—never `f32`/`f64`) once call sites exist. **Verify `Map`/`Set` source-free end-to-end**, user-struct `Hash`/`PartialEq` guarded reentry (no silent replay), reload current-implementation selection without rehash, literal key survival, multi-lane OOM rollback, observable cursor invalidation on insert/remove/rehash vs. value overwrite, and `HashMap` microbenchmark (reporting lane width, bytes/live entry at load factor, temp-root peak, reentry count). |
| **NC04a** | **Direct Native `impl`s, List/MutableList Sorting, Legacy `Shape` Retirement, Fixed DTO v1 & Direct-Lane `PartialEq`** | `library/std/std/collections.kgr`, `crates/kagari-stdlib`, `crates/kagari-runtime` | **No new `GenericParam`/`GenericResult` extensions required; execute in strict order:** **(1) Vertical direct-binding probe first:** prove `Binding::method` + `InterfaceTarget::Native` on official Std image and standalone `.kbc` across three concrete routes—inherent `Vec<T>::get`, interface `List<T>::get`, and the two distinct-return `push` signatures (`Vec::push -> Self` vs. `MutableList::push -> ()`, sharing internal Rust logic without merging signatures)—before bulk-converting remaining pure wrappers. **(2) Bulk wrapper removal + sorting interface:** replace remaining pure script forwarding methods on `Vec`/`HashMap`/`HashSet` inherent and trait `impl`s with direct `pub native fn` / `native fn`; keep the `Ordering → bool` adapter and existing `fn(T, T) -> bool` sort kernel (rename private `vec_sort_less` → `vec_sort` only—do not expand enum ABI just to drop that adapter); add non-generic in-place `fn sort_by(self, compare: fn(T, T) -> Ordering)` onto `MutableList<T>` (`Vec<T>` forwards zero-copy to native sorting; custom `MutableList` impls own their `sort_by` without faking `swap` via two `set`s) and static extensions `sorted` / `sorted_by` / `sorted_by_key<K: Ord>` on `List<T>` plus `sort` / `sort_by_key<K: Ord>` on `MutableList<T>`. **(3) Retire legacy `Shape` + fixed single DTO v1 example:** move all six interface `Debug` impls to plain script returning `"<interface>"` (delete `LinkedAdapter::CollectionDebug`); migrate `*_content_equal` off `LinkedAdapter::Collection` preserving `List` early-exit + iteration-length checks, `Set`/`Map` non-greedy 1-to-1 candidate matching (preserving order, no `contains`/`get` substitution, no callback replay), and length-contract diagnostics; deliver **one fixed DTO v1 witness**—round-tripping a single `Map` entry through an existing checked `record` via ordinary `Map`/`MutableMap` calls, rejecting malformed shapes before writes and honoring cancellation (no batch variant, no Serde `seq`/`map` expansion). **(4) Direct-lane concrete `PartialEq` (de-boxing only):** lower `Vec`/`HashMap`/`HashSet` `PartialEq` to read lanes directly without intermediate `Option`/tuple allocations while preserving exact comparison order, early exit, next-read revision checks (no whole-loop exclusive lock), and no worst-case linear claim for hash tables. *(Do not gate `NC04a` on primitive slice fast paths or undelivered concrete collection `Eq`/`Hash`.)* |
| **NC04b** | **Bounded `Generic` API Extensions (Linear `Debug`, Bulk `from([T])`, Single-Step `map_entry_at`)** | `kagari-runtime` (`native/generic.rs`, `vm/native/generic.rs`), `library/std/std/collections.kgr`, `crates/kagari-stdlib` | Three independently gated small API extensions (each with its own acceptance): **(1) Linear `$O(N)` `Debug`:** add rooted read-only `String` view + quota/cancel-bounded linear `StringBuilder` helper on `GenericCtx`, then replace the `$O(N^2)` script `Debug` loops on `Vec`/`HashMap`/`HashSet` (testing large collections, reentrant `T: Debug` + revision traps, cancellation, and byte limits). **(2) Bulk `from([T])`:** add `GenericParam::Array(usize)` + generic scalar/ref array read access on `GenericCtx`, then lower `Vec::from([T])` and `HashSet::from([T])` (testing scalar + ref arrays, OOM/cancel boundaries, source + `.kbc`). **(3) Single-step `map_entry_at`:** add tuple result assembly (`Option<(K, V)>`) to `GenericResult` to collapse `HashMapIter::next`'s two Native calls (`map_key_at` + `map_value_at`), double revision check, and intermediate `Option<K>` into one `map_entry_at(values, index, revision) -> Option<(K, V)>`, keeping `self.index += 1u64` in script *after* `Some` so OOM/cancellation during result assembly never swallows an item (without claiming zero-alloc public `Option<(K, V)>`). |
| **NC05** | **Consumer Restoration, Frozen Collection Baselines, Node-Splitting B-Tree Witness & Gated Primitive Fast-Path Experiments** | `kagari-sema`, `kagari-compiler`, `kagari-analyzer`, `kagari-stdlib`, `kagari`, `benchmarks/lua-comparison` | **Execute in order:** **(1) Consumer restoration & frozen unaccelerated baseline:** remove the `original_available` pause gate on `arrays` and `maps` in `benchmarks/lua-comparison` without rewriting their workloads, restore 0/1 input regressions, run Rust checksum + Lua 5.4.9 paired timing, and freeze that unaccelerated result as the `NC05` baseline (do not change `HashMap`'s 6-lane layout before attributing callback reentry, `Option` materialization, and lane traffic). Triage all **46 paused `NC01-NC06` blocks + 3 `kagari-sema` test support blocks** by actual dependency: restore every case covered by current interfaces; record explicit ownership for cases depending on `SL01` (e.g., lazy `split`), undelivered concrete collection `Eq`/`Hash`, or legacy generic list algorithms without deleting assertions to force green; restore original collection/GC workloads (`arrays`, `maps`, and existing GC/SDK/stdlib regression suites) with exact checksum/contract verification and run `standard.kbc`/`standard.map` `--check`. **(2) Complete lane-backed external `BTreeMap<i32, T>` witness (proving real node splits, not a Std deliverable):** extend beyond a 2-lane sorted array to cover **non-root split, root split, overwrite, lookup, ordered iteration, reference-value GC via standalone `.kbc`, and prepare-failure rollback (no half-split tree)** while retaining existing take and reload coverage (no generic comparator, no full delete rebalancing, never wrapping Rust `std::collections::BTreeMap`). **(3) Optional gated primitive fast-path experiments (not mandatory `NC05` completion gates):** never bypass a `NativeCallableOrigin::ProtocolAdapter` script body merely from `(ProtocolAdapter, type)`—activate only when the linker proves the **exact target executable body** matches the Core primitive operation, falling back to ordinary callbacks otherwise. Run `i32` first as a vertical experiment (reusing the exact hash algorithm, verifying existing stored hashes, reload, custom-key callbacks, and cancellation checkpoints), then test `String` and `Vec::eq` independently (never bitwise-comparing IEEE `f32`/`f64`: `+0.0 == -0.0`, `NaN != NaN`). Retain each experiment only with both an equivalence proof and stable paired benchmark gain; keeping the ordinary callback path does not block `NC05`. *(Single authoritative deliverable inventory for `Vec`/`HashMap`/`HashSet` stays in [collection-access.md](spec/collection-access.md) and this plan.)* |
| **NC06** | **Final Acceptance, Miri & Docs Closure (No New Capabilities)** | `docs/`, `kagari-runtime`, `kagari-stdlib` | Final acceptance only—no new features. Strict-provenance Miri on `heap::storage::native`, `vm::native`, and collection payloads; reload + retained-closure + async-park + Host-containment integration tests; update [architecture/runtime.md](architecture/runtime.md), [spec/collection-access.md](spec/collection-access.md) (removing stale Rust-std-hash and dynamic-interface `sort_by_key` wording), and [implementation-roadmap.md](implementation-roadmap.md), then retire this plan per `AGENTS.md`. |

---

## NC01 checkpoint and handoff

Both slices are implemented in the Compact Runtime. The public
[`GenericNativeFn` / `GenericCtx` boundary](architecture/runtime.md#open-generic-native-storage)
uses the existing authored callback evidence. The selected ordinary callback
route is available to external providers; arbitrary user-closure invocation,
GC-owned merge scratch, and rehash-specific staging remain with the algorithms
that first need them (`NC02` / `NC03`). No production collection or artifact
format change is part of `NC01`.

- [`generic_native.rs`](../crates/kagari-runtime/tests/compact_facade/generic_native.rs)
  drives one provider through source and stripped `.kbc` for signed, narrow,
  and reference values. It checks wrong schemas, owner/lane/type rejection,
  `Option` transfer, and a GC-triggering selected callback. A source-free VM
  witness additionally asserts zero external root leases, temporary-root
  cleanup, rejected noncanonical scalar carriers, and Host containment.
- [`lanes.rs`](../crates/kagari-runtime/src/heap/storage/native/lanes.rs)
  verifies exact width, quota and second-lane allocation rollback, shrink and
  sweep recovery, guarded aliases, and atomic row append. A failed second
  field changes neither the first lane nor its revision. Capacity replacement
  does not advance the logical revision.
- The [public ordered provider](../crates/kagari-runtime/tests/compact_facade/generic_publication.rs)
  proves a fixed-`i32` ordered container can use only the public lanes. It is
  a bounded ordered-storage witness, not the complete external B-tree fixture
  (`NC05`). It rejects stale publication and preserves a literal across GC.
  Previously executed imports must still satisfy retained demand, so this
  witness cannot drop the actual import in its middle image. A separate
  [verified storage witness](../crates/kagari-runtime/src/code/native/storage.rs)
  uses an unused import to reach the real absent-middle state: `B` omits the
  application, a weak lease observes `A`'s code drop, and `C` reconnects the
  original tag and literal slot after collection. Retained-demand checks are
  not relaxed.

Local evidence: 72 focused Runtime unit tests, 10 Compact facade tests, the
scoped-handle compile-fail doctest, and compiler Native callback wire parity
passed. The 12 Native SDK artifact cases passed after regenerating the stale
ignored fixture with `scripts/check_features.py --emit-mixed`. Strict-provenance
Miri passed 13 in-memory lane, generic VM, and storage
publication tests on Windows (`MIRIFLAGS=-Zmiri-strict-provenance cargo +nightly
miri test --locked -p kagari-runtime --lib -- lanes::tests vm::native::generic::tests
code::native::storage::tests`). The broader source-compiling reentry tests run
natively; Windows Miri isolation rejects their source database's current-directory
lookup. All four local quality gates and `kg fmt --check` on the added fixtures
passed. No timing claim is made before real `Vec` / `HashMap` call sites. Full
workspace tests and exhaustive platform/backend coverage remain CI-only.

## NC02 checkpoint and handoff

Core arrays and bounded fixed-width integer ranges use the existing `Iterable`
contract and authored script cursors. Std's `Vec<T>` is a public, lane-backed
Native provider; `VecIter<T>` retains the source and its logical revision, not
an address into the backing allocation. The image generator and cold installer
both authorize the registered storage against the checked provider cohort.
The Core and Std image/map pairs changed; the wire and runtime ABI identifiers
and the inherited Native declaration checks did not.

The [Vec algorithms](../crates/kagari-stdlib/src/collections/vec/sort.rs) use
exact-signature callbacks and per-iteration temporary roots. Index scratch is
charged for its entire scope across collecting callbacks, without adding GC
edges. Insertion and removal validate and reserve before shifting one lane;
interrupted chunked shifts restore the original lane. Repeated sort at an 8 KiB
limit exposed a separate closure-allocation defect: the old zero-byte poll
missed reclaimable pressure. The closure allocator now polls with the upcoming
allocation, not a relaxed limit. Inferred bracket keys also receive the unique
checked `Index` implementation's key context before numeric defaulting. Exact
Core Native `String` comparisons permit sorting while unused comparisons do
not impose adapter imports on other products.

Local evidence: 20 Std collection/portable tests, 77 Native-filtered Runtime
unit tests with additional focused closure/scratch regressions, 16 Core/facade
tests, 10 Sema tests, and four bundled image tests passed. `check_features.py`
`--core-only` and `--standard-only` passed in standalone frontend-free
consumers; the Std fixture exercises Vec, its live interface view and cursor,
and key sorting in stripped `.kbc`. Both image pairs match the generator's
`--check`. Ten focused strict-provenance Miri tests passed on Windows (filters
`heap::index_scratch`, `structural_edits`, `vm::native::generic::tests`, and
`make_closure_collects`). All four local quality gates passed. Full-workspace
and exhaustive feature/backend/platform tests remain CI scope.

The [Vec microbenchmark](../crates/kagari/examples/vec_microbenchmark/main.rs)
is a current-only Compact baseline, not a Lua comparison. Windows x64,
i9-12900K (16 cores / 24 threads), 64 GiB, Rust 1.100.0 MSVC, workspace Release
with `stdlib` and no default features; warm executable, sequential runs, warm
Cargo cache, default build parallelism. Each of two process runs uses 1,024
items, three warmup calls and 21 timed calls per case. Timings include growth,
traversal, execution GC and reference object creation where applicable; they
exclude compilation, linking and runtime creation. The element lane uses 8 B
for `u64` or one reference slot on this target, excluding capacity slack,
headers and referenced objects.

| Operation | Median, run 1 / run 2 | Checksum |
| --- | ---: | ---: |
| Scalar push + traverse | 0.543 / 0.554 ms | 206080599 |
| Scalar push + key sort + traverse | 5.075 / 5.149 ms | 272526578 |
| Reference push + traverse | 0.606 / 0.628 ms | 206080599 |
| Reference push + key sort + traverse | 5.871 / 5.859 ms | 272526578 |

Reproduce with `cargo run --locked --release -p kagari --no-default-features
--features stdlib --example vec_microbenchmark -- 1024 21`. The no-sort rows
are workload controls, not measurements of sort alone. No change to the
historical Lua comparison workloads or results is part of `NC02`.

`NC03` owns hash-table storage, probe callbacks and rehash staging. `NC04` owns
interface extension algorithms and retirement of legacy comparison/Debug
adapters; `NC05` owns the remaining consumer restoration and historical
collection benchmarks.

## NC03 checkpoint and handoff

Std implements `HashMap<K, V>` and `HashSet<T>` with dense typed entry lanes and
insertion-ordered circular bucket chains. Dense rows may move on removal;
repairing the links preserves the order in which equal-hash keys are compared.
A mutable operation checks write access before its first callback, probes under
the shared guard, and commits after the guard releases. One candidate scope
roots the query and stored key for each comparison. Equal-key overwrite preserves
the original key and cursor revision; lookup uses the current selected methods.

`GenericCtx::resize_rebuild_u32_and_push_row` checks row ingress and revision
before staging, admits the combined allocation peak, and lends a non-collecting
scalar rebuild view. Std rebuilds links from stored hashes and includes the
incoming row; Runtime publishes the rebuilt lanes and the row together. Hashing
and equality never run during a rebuild. `clear` retains lane capacity and drops
the initialized prefixes; the first following insertion rebuilds the empty index
at the retained capacity and still requires peak space for replacement index
blocks. No persistent scratch or collection-specific Runtime opcode was added.

Actual interface boxes exposed two gaps in Compiler demand closure: a bounded
parent needed its own construction witness, and evidence selected in a consumer
was not necessarily visible from the table owner. The scheduler now routes actual
boxing demands to the owner. It materializes the exact bounded-parent proofs and
owner-local callback helpers there; a static-only selection does not request a
box. The verifier still rejects a missing parent witness. The Std image/map pair
was regenerated; the Core pair and ABI identifiers are unchanged.

The checked `Hash`/`PartialEq` route also handles primitive keys; there is no
unchecked primitive fast path. The measurements below are end-to-end, so they do
not attribute the remaining primitive cost to reentry or justify a second route.
Concrete container content `Eq`/`Hash` (distinct from key bounds) remains
out of scope; keep dependent fixtures classified in `NC05`. `NC04` owns legacy
interface comparison/Debug bridge retirement and DTO adapter scope. `NC05` owns
historical loads and equivalent Lua comparisons.

Local evidence includes collision order after swap-removal and rehash, current
callback selection after reload and literal key survival under collection, a
live cursor after a rejected 49th insert, and the same cursor invalidated after
successful growth. Runtime tests separately inject a second allocation failure
and cancellation after staged writes, asserting original capacities, entries
and post-GC byte accounting. The independent `--standard-only` consumer loads
stripped bytecode and checks both mutable/read-only interface families. Targeted
strict-provenance Miri covers the staged backing moves and scoped access.
Locally: 32 Std tests, 25 compiler tests, 32 Runtime unit tests, two external
provider facade tests, three frontend-free Std checks, and ten Miri tests
passed, along with the image, fixture format, and four quality gates. The
focused compiler fixtures now include `core::iter`, required by `core::ops`
since `NC02`; without it they failed during import checking before the intended
assertions. The full workspace test matrix remains CI scope.

### Hash microbenchmark

[`hash_microbenchmark`](../crates/kagari/examples/hash_microbenchmark/main.rs):
Windows x64, i9-12900K (16 cores / 24 threads), 64 GiB, Rust 1.100.0 MSVC,
workspace Release, `stdlib` without default features, warm Cargo cache, default
parallelism. Two sizes in fresh sequential processes, three warmups and 21 timed
calls per case on reused actors. Each sample builds a new table and gets every
key in reverse order, including allocation, GC, checksums, and custom callback
counters. Compilation, linking and actor creation are outside timing. Affinity
and clocks were not controlled. The final Release build took 23.91 s; no build
or test overlapped the timed calls.

| Entries / bucket load | Key → value | Median ms (min–max) | Exact lane backing / B per live entry |
| --- | --- | ---: | ---: |
| 1,536 / 75% | `u32 → u16` | 2.702 (2.574–3.795) | 41,984 B / 27⅓ |
| 1,536 / 75% | `u32 → Entry` | 2.837 (2.756–3.266) | 51,200 B / 33⅓ |
| 1,536 / 75% | custom `Key → u16` | 4.451 (4.345–4.744) | 48,128 B / 31⅓ |
| 8,192 / 50% | `u32 → u16` | 14.210 (13.920–15.757) | 335,872 B / 41 |
| 8,192 / 50% | `u32 → Entry` | 15.275 (14.771–16.602) | 409,600 B / 50 |
| 8,192 / 50% | custom `Key → u16` | 24.484 (23.622–26.763) | 385,024 B / 47 |

Backing uses a 4 B bucket head plus 4 B each for next/previous row, 8 B for
stored hash, and 4/8 B key and 2/8 B value lanes. Capacities are 2,048 buckets /
1,536 rows and 16,384 buckets / 12,288 rows. The totals follow exact layouts
and exclude directories, object headers, referents and resize staging. All
checksums passed (`605426460` and `421631146`). The custom cases counted actual
script bodies per sample: 3,072 Hash / 6,144 PartialEq and 16,384 / 32,768.
A separate dev build instrumented the high-water mark after `GcHeap::scoped_reserve`:
at both 64 and 8,192 entries the scalar/reference cases peaked at three scoped
slots and the custom case at six, including empty transfer slots. This is not a
VM stack peak or timing sample. The instrumentation was removed. Existing
Runtime tests cover scoped transfer without external `RootSlab` leases.

Reproduce ordinary timing with `cargo run --locked --release -p kagari
--no-default-features --features stdlib --example hash_microbenchmark -- 1536 21`
and `8192 21`. These are current-only controls, not Lua ratios.

## NC04 checkpoint and handoff

`NC04a` replaced pure Script forwarding methods with checked, authored Native
methods. The official Std image and independent source-free witness distinguish
inherent Native `Vec.get`/`push` from direct Native vtable targets for
`List.get`/`MutableList.push`, including the distinct `Self` and unit results.
`MutableList.sort_by` is a non-generic receiver operation. Vec uses its same
exclusive sort and `Ordering` adapter; a custom array-backed receiver supplies
its own reorder. Static copying extensions return `List<T>` over independent
storage; the in-place extensions dispatch to the receiver's `sort_by`.

The `Shape` adapters were removed. Interface `Debug` is an ordinary Script
constant. The interface equality helpers use ordinary cursor calls; unordered
matching records candidates in the existing comparison order and augments that
graph without replay. The existing exact trace and length fault still pass.
The direct-lane concrete `PartialEq` paths use linked callbacks with no
intermediate Option/tuple or whole-loop exclusive guard. In particular, Map
roots both left fields before hashing against the right table. The altered
image-selector test still reaches and fails exact receiver admission. One
[Serde record witness](../crates/kagari/tests/compact_composition/map_entry_dto.rs)
round-trips a Map entry and rejects malformed/cancelled conversion before any
write; no Serde sequence or map codec was added.

`NC04b` added three checked Runtime operations, not collection-specific
opcodes. Native `Debug` accumulates rooted UTF-8 in exact-layout scratch. Like
Rust's [`RawVec::grow_amortized`](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/library/alloc/src/raw_vec/mod.rs#L524-L552),
capacity grows geometrically or to the minimum needed; unlike a Rust `Vec`, the
actor must account for old/new blocks and the final String overlapping scratch,
including across GC. Copying is linear in total rendered bytes plus item
traversal, excluding user callbacks. Native array constructors use exact typed
scalar/reference reads. Vec reserves the array length; HashSet grows by distinct
keys and reads future entries live after callback reentry. `map_entry_at`
checks one revision and makes one checked `Option<(K, V)>`. The cursor advances
only after `Some` succeeds; a quota regression makes the pair fit but denies the
Option, then retries the same entry. The Std pair changed; Core and ABI identifiers
did not.

Local gates passed: 40 Std tests, 29 focused Runtime tests, 2 external provider
controls, 25 compiler interface/protocol/scheduling tests, 4 bundled-image tests,
the single DTO test, the frontend-free `--standard-only` consumer, 15
strict-provenance Miri tests, image `--check`, fixture format, and all four
quality gates. Full workspace tests and the feature/platform matrix remain CI
scope. A paused [legacy custom-list fixture](../crates/kagari/tests/fixtures/language/list_algorithms/ordinary/custom_container_reuses_native_defaults_with_linear_read_traversal.kgr)
still fails `kg build` on its old interface `dedup`, `reverse`, and `retain`
calls. Those methods are not part of the new static sorting surface; `NC05`
classifies dependents rather than weakening their assertions to re-enable them.

### NC04 paired performance controls

Baseline `4a1b4c092` versus the completed `NC04` tree. Windows 11 Pro x64 build
26300, i9-12900K (16 cores / 24 threads), about 64 GiB RAM, Rust/Cargo 1.100.0
MSVC (LLVM 23.1.5). Workspace Release `--no-default-features --features stdlib`,
embedded Std, Compact only. Seven alternating fresh-process pairs, three
warmups and 21 timed calls per case, default Cargo parallelism. No concurrent
builds during timing; affinity and clocks uncontrolled. The archived baseline
and current builds took 92 s and 23.02 s respectively with different cache
states; compilation is outside timing and those are not build speed comparisons.

| Existing workload | NC03 ms | NC04 ms | Median paired time change (pair range) |
| --- | ---: | ---: | ---: |
| Vec scalar push/traverse | 0.5274 | 0.4883 | −7.49% (−8.91% to −5.24%) |
| Vec reference push/traverse | 0.5993 | 0.5534 | −6.76% (−7.94% to −2.09%) |
| Vec scalar push/sort/traverse | 4.9435 | 5.0289 | +2.30% (−0.74% to +8.33%) |
| Vec reference push/sort/traverse | 5.7913 | 5.8151 | +0.52% (−4.02% to +1.35%) |
| HashMap `u32 → u16` insert/get | 2.7163 | 2.5572 | −4.71% (−8.36% to −2.21%) |
| HashMap `u32 → Entry` insert/get | 2.8423 | 2.6991 | −5.18% (−8.25% to −2.82%) |
| HashMap custom `Key → u16` insert/get | 4.4588 | 4.3905 | −1.59% (−4.75% to +2.29%) |

Times are medians of process medians; paired change is the median of per-pair
ratios minus one. Build each revision with `cargo build --locked --release -p
kagari --no-default-features --features stdlib --example vec_microbenchmark
--example hash_microbenchmark`, then alternate the prebuilt binaries with
`1024 21` for Vec and `1536 21` for Map. All checksums passed; the custom Map
still runs 3,072 Hash and 6,144 PartialEq script bodies per sample. These controls
do not attribute speed changes to a single mechanism or compare against Lua.

A temporary focused `Debug` probe timed only the checked call returning a
`StringRoot`, excluding preparation and Rust validation. It prepared a vector of
aliases of one empty struct whose `Debug` increments a counter and returns the
24-byte literal `abcdefghijklmnopqrstuvwx`. The script resets its counter and
renders the Vec with `"{items:?}"`; outside timing Rust compares the full text
and asserts the counter equals the input length. Same paired protocol as above:
256, 1,024 and 2,048 entries (6,656, 26,624 and 53,248 output bytes) took
0.1711 → 0.0586 ms, 0.9724 → 0.2302 ms, and 3.2679 → 0.4612 ms respectively.
Doubling from 1,024 to 2,048 took 2.00× as long after the change versus 3.36×
before. This isolates rendering from collection construction, not the scratch
builder from callback dispatch, GC, or result allocation.

`NC05` owns paused consumer triage, admitted primitive experiments, the external
B-tree witness, and historical/Lua benchmarks. Concrete container `Eq`/`Hash`
and transparent container DTO encoding were not added here.

## NC05 checkpoint and handoff

All 46 paused blocks and three Sema support blocks were reconnected to current
contracts: 41 Sema test blocks (including the Std UI runner), three Compiler
checks, one Analyzer check, and the original Lua harness's 0/1-input check. The
updated tests use authored Std identities and canonical typed facts. The Compiler
checks direct checked `Vec` imports, the fluent `push` result, the MIR effects
summary, and a deliberately wrong Native call reaching the arity verifier. The
Analyzer checks that the packaged `Vec`, Core `Option` and `Iterator` docs retain
their source locations independently of a same-named application declaration.

The Std [map alias regression](../crates/kagari-stdlib/tests/fixtures/collections/map-aliases.kgr)
again uses real `Vec` storage for the source, captured state and mapped results;
the separate custom-source and failure/cutoff tests still run. The SDK artifact
suite reconnects inferred nested collection/callback types, typed collections
returned from generic default methods, and iterator construction with custom
hash/equality call counts and last-value-wins. The [historical enum program](../crates/kagari/tests/fixtures/measurements/enum-layout-baseline.kgr)
runs all 16 original cases on a stripped artifact at 1,024 items per case:
11 triangular sums (523,776) and five typed rooted vectors (length 1,024). The
[SDK consumer](../crates/kagari/tests/compact_composition/enum_storage.rs)
forces reclamation of discarded ballast under a 256 KiB actor quota while each
vector remains rooted, then reads its length and, for `Vec<Option<u64>>`, checks
the retained payload sum. This is integrated GC evidence, not a comparison to
v1's explicit collection times, root registries or allocator/occupancy counters.
The legacy `library_measurements` sort-timing harness stays in Git history
(`328797b10^`): in particular its primitive versus callback split does not exist
in current Std sorting. The [Vec benchmark](../crates/kagari/examples/vec_microbenchmark/main.rs)
reports current routes with its own workload, not a substituted historical sample.

The [external ordered provider](../crates/kagari-runtime/tests/compact_facade/generic_publication.rs)
now runs a [real B-tree](../crates/kagari-runtime/tests/compact_facade/generic_publication/tree.rs)
with a scalar topology lane and a separate traced value lane. An independent
shape/count and ordered-content oracle identifies the root-leaf split, non-root
split, and subsequent internal-root split. An injected rejection *after* staging
in the public rebuild transaction leaves contents, length, order and shape
intact; retry publishes the new level. Overwrite, lookup, interpolated `String`
survival under quota-forced GC, old-literal survival, stale publication rejection,
and the original single-leaf `take_largest` path all pass via standalone `.kbc`.
Rebuilding topology on insertion and rank-based traversal are bounded test choices,
not proposed Std container performance or deletion policies.

Remaining scope stays with its owner:

| Dependency | Disposition |
| --- | --- |
| Lazy `String.split` | [SL01](stdlib-expansion-plan.md) migrates the [eager split fixture](../crates/kagari/tests/fixtures/language/string_methods/ordinary/split_is_eager_preserves_empty_fields_and_constructs_a_rooted_list.kgr) without dropping empty-field, Unicode or order assertions. |
| Concrete container content `Eq`/`Hash` | Std collection follow-up, not NC06. The [legacy content fixture](../crates/kagari/tests/fixtures/language/collection_interfaces/ordinary/concrete_content_protocols_and_interface_helpers.kgr) retains those expectations. Sema checks `PartialEq` recovery on an unknown element separately from known missing `Eq` and `Hash` implementations. |
| Legacy generic or additional concrete list algorithms | Std collection follow-up, not NC06. [Custom defaults](../crates/kagari/tests/fixtures/language/list_algorithms/ordinary/custom_container_reuses_native_defaults_with_linear_read_traversal.kgr) still need interface `dedup`, `reverse`, `retain`; the [concrete fixture](../crates/kagari/tests/fixtures/language/list_algorithms/ordinary/vec_algorithms_preserve_copies_aliases_and_order.kgr) still needs `reverse`/`distinct`. These are not the restored static sorting extensions. |
| Concrete cursor across a parked owned drive | NC06's async-park integration owns that combination. The old [Script iterator fixture](../crates/kagari-stdlib/tests/fixtures/execution/owned-iterator-invalidation.kgr) is not substituted for evidence about a parked `Vec` cursor. |

### Frozen original collection baseline (Windows, 2026-12-10)

Restored benchmark harness on `5e6589fb3` plus this test/driver checkpoint;
no production Runtime/Std performance patch. Windows 11 build 26300, Intel
Core i9-12900K (24 logical CPUs, 64 GiB), Rust/Cargo 1.100.0 MSVC, LLVM 23.1.5.
Workspace Release (`opt-level=3`), default Cargo parallelism and warmed build
cache, Kagari source/native/Std features with JIT off, vendored PUC Lua 5.4.9
(`lua-src` 551.0.2). Seven sequential fresh processes, three warmups and eleven
samples per engine in each process, alternating route/workload order. No build
or profiling during the timing samples. Build wall time 20.002 s was excluded.
The separate `--check` run and all timing samples passed independent Rust
checksums. Original workload files, sizes and Rust references are unchanged.
Times are medians of per-process medians in µs per whole invocation; ratios are
medians and ranges of within-process pairs, not ratios of independent medians.

| Original workload | Kagari µs | Lua µs | Kagari/Lua [range] |
| --- | ---: | ---: | ---: |
| `maps` (1,000; checksum 47,995) | 2,754.400 | 75.500 | 36.53× [34.16, 38.02] |
| `arrays` (2,000; checksum 286,670) | 1,134.500 | 75.600 | 15.24× [14.14, 15.53] |
| `fibonacci` | 743.300 | 297.900 | 2.50× [2.46, 2.52] |
| `entry` | 0.086 | 0.037 | 2.30× [2.23, 2.40] |
| `calls` | 325.200 | 214.100 | 1.52× [1.43, 1.53] |
| `branches` | 928.400 | 667.500 | 1.39× [1.38, 1.41] |
| `arithmetic` | 379.600 | 366.400 | 1.04× [1.02, 1.04] |

```text
uv run --locked scripts/benchmark_lua.py --check --interpreter-only
uv run --locked scripts/benchmark_lua.py --interpreter-only --runs 7 --freeze-baseline target/nc05-unaccelerated/kagari-lua-benchmark.exe
```

Frozen executable SHA-256 `d02ff1d5b0182ca0246e7bbc5fcf0e6783f695b5e254522c3f1de6adc9be173f`;
workload SHA-256 `5157bff8e9f6278a38f6879dae0df9a828bc6b504cf2ecfe00cbc8006d3a5907`.
The runner validates a later comparison against the frozen executable and report.

The `maps` input performs 2,000 inserts/overwrites and 2,000 successful reads.
[Probe](../crates/kagari-stdlib/src/collections/hash/table.rs#L101-L152) makes one
checked Hash call per operation and at least one equality call for each hit
(at least 3,000 across overwrite and read). A read also
[materializes `Some`](../crates/kagari-stdlib/src/collections/hash.rs#L212-L225)
2,000 times. At the final 2,048 buckets and 1,536 row capacity, the six lanes
have 45,056 B of data backing (about 45 B/live entry): 4 B/bucket head plus
24 B/capacity row for next, previous, hash, `i32` key and `i32` value. This
excludes headers, staged peak and boxed results. In a separate allocation build
(`--features diagnostics`, not timed), one cold and one warmed `maps` call
made 87/68 Rust allocator requests for 134,216/99,712 requested B; `arrays` made
34/25 for 21,204/16,644 B. Those counters are neither GC object counts nor RSS.
The checked operations and backing sizes identify separate costs, not their
individual shares of wall time. `arrays` is a growing Vec workload, not the
builtin fixed `[T]` array microbenchmark.

No primitive fast path was attempted or retained. A linked
[`ProtocolAdapter`](../crates/kagari-runtime/src/code/native.rs#L541-L560) target
resolves an exact Script callback, but its tag and signature do not prove the
operation it executes. An optional later experiment needs an executable recipe
proof and cancellation/reload controls, then stable paired gains. No layout
change or additional public API was needed for NC05.

Local gates passed: selected Sema, Compiler, Analyzer, Std documentation and
execution, SDK/DTO, external provider and staged rebuild tests; benchmark
checksums/edge inputs and Python evidence tests; independently linked
frontend-free Std `.kbc`; Core/Std image and map `--check`; fixture formatting;
and all four workspace quality gates. A package-only Compiler build initially
reused outdated embedded Std declarations (missing `inconsistent_collection_length`)
against the current image. `cargo clean -p kagari-std-source --profile dev` and
an isolated rerun passed all three checks without changing admission. No unsafe
code changed in `NC05`; final Miri and integrated acceptance remain NC06 work.
Full workspace tests and feature/backend/platform matrices remain CI-only.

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
