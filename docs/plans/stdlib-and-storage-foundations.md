# Standard library and runtime storage foundations

## Status and links

**Active implementation plan** (authorized; two-round adversarially audited
against `acfed429e` / `0c007d048`). Combines the prerequisite `B-Full` Host
capability simplification, `B2a`/`B2b` `Buffer` foundations, `C2`/`C3`/`C4`
collection contract cleanups and `S0`–`S4` stdlib/package delivery into one
ordered execution queue.

See [roadmap](../implementation-roadmap.md#application-delivery-and-scale-measurements),
[Std expansion plan](stdlib.md), [value layout](value-layout.md),
[Subsystem 14](proposals/architecture/standard-library.md),
[API inventory](../standard-library-inventory.md),
[essentials](stdlib/essentials.md#follow-ups-outside-the-gate),
[data formats](stdlib/data.md#bytes-codecs-and-matching),
[utilities and packages](stdlib/packages.md),
[host interop](../spec/host-interop.md),
[collection access](../spec/collection-access.md),
[bytecode](../spec/bytecode.md),
[builtins](../spec/builtins.md#backing-storage-and-guards),
[execution](../spec/execution.md#opt-in-execution-cancellation),
[JIT](../spec/jit.md),
[module activation](../spec/module-activation.md#reload-scope),
[traits](../spec/traits.md),
[collections perf](../performance/collections.md),
[host-interop perf](../performance/host-interop.md) and
[record perf](../performance/records.md).

## Goal and non-goals

Remove actor-wide Host retention cliffs (`B-Full`), close missing `Buffer`
primitives (`B2`), simplify over-specified collection contracts (`C2`/`C3`/`C4`)
without weakening memory/GC/borrow/reload safety, and expand Kagari's standard
library (`S1`–`S3`) plus reloadable ordinary domain packages (`S4`).

### Non-goals, rejected traps and deferred work

- **No `B1` static `host_free` expansion and no `B-Hybrid` (`E0406` without
  runtime rejection).** `B-Full` supersedes both cleanly; retire `E0406` along
  with runtime `check_parkable` / `reject_host_storage`.
- **Keep `Guard`; no `revision`-only retirement, field embedding or Script
  `PureKey` bypass.** Structural `revision` misses existing-key overwrites,
  `Vec.set` and `reserve` backing swaps (causing `remove(A)` to delete an
  unrelated key `B`). Keep `Guard` rooted and unwound by Runtime; audit
  `VecDeque`'s unused guard separately.
- **No direct `HashTable` SoA split or additive `ctrl: [u8]` on top of
  `positions`/`slots`.** Keep single-commit `rows: Buffer<HashRow<K, V>>`.
- **No destructive overwrite `retain`/`dedup` or permutation-breaking `sort` /
  `BinaryHeap` hole-sift.** Use atomic `Buffer.swap` + deferred suffix
  release and existing atomic `Buffer.shift_right`.
- **No `LinkedList`, `CollectionsExtra` grab-bag, fixed-`StdModule` domain
  bloat or LLVM `JitInstruction::Primitive` backend.** Do not rebuild shipped
  features (`StringBuilder`, `math::{lerp,to_degrees,to_radians}`, `String`/
  `Option`/`Result`/`Iterator` combinators, `Buffer<Product>` JIT) or retired
  `BX02`–`BX04`.
- **No implicit Host `==`, `===`, `Hash`, or JSON serialization.** `Snapshot`
  (`Shared<T>` / views) continues to exclude VM edges and Host capabilities;
  detached async transfers reject Host proxies; no Rust loan crosses suspension.
- **Deferred (reopen only on measured residual evidence):**
  - **`B3`** (mixed scalar+ref `value struct` inline storage & multi-root
    transport): near-term path uses `value struct HashRow` on existing storage
    (scalar → `Product`, mixed → `Ref` with 0-alloc shared carrier reads).
    Reopen only with working VM+JIT transport, non-`Struct` root validation,
    flattened `elem * ref_count + lane` GC slicing, exact mixed card-table
    addressing (cap 63/64/65/127/128/129), ARM64 interpreter dispatch and
    sparse-table memory parity (break-even ~50.4% load for 24B rows).
  - **`B4`** (widening `GROUP_WORDS = 3`) and **`B5`** (cross-module JIT
    inlining + closure PEA, compiler `Guard` purity elision, `[T; N]`).

## Key decisions and invariants

### 1. Access-time $O(1)$ Host capability model (`B-Full`)

A `HostHandle` proxy is an immutable, actor-local, revocable GC leaf
(`ref_shape() == (0, 0)`) holding `(registry, actor, slot, generation, kind,
readonly)` with no Rust pointer; `ScopeSlot::drop` revokes scoped slots
unconditionally on exit/trap/unwind.

1. **Install $O(1)$ `validate_host_export` (`validate_transfer`) BEFORE
   deleting `check_parkable`:** cover `Execution::finish` (keeping internal
   Script returns free to return scoped proxies inside an active scope),
   synchronous Host reentry, direct selected Native returns, reflected
   struct/array/tuple/interface extraction, Native enum extraction, conversion
   leaves, `root_host` and Watch-reflected extractions. Opaque outer roots
   (`ArrayRoot`/`FutureRoot`/`NativeRoot`/`ValueRoot`) may retain graphs with
   expired proxies without granting payload access; `Outcome::result()` clones
   an already-published lease validated while the actor owned completion.
2. **Interface dispatch:** remove boxing-time `check_interface_retention`
   (`vm/interfaces.rs`); validate expired Host receivers at interface dispatch
   without duplicating loan acquisition on mapped Host methods.
3. **Sealed storage linking (`Buffer<Host>` / `[Host]`):** distinguish sealed
   VM-managed storage adapters (`Buffer`, fixed-array `Index`/`Fill`) moving
   managed `GcSlot`s from external Rust providers in `code/native.rs`
   (including result-carrier alignment instead of `PreparedNativeResult::Host`).
   **Preserve `BufferElements`'s Guard layout validator** (`code/native/storage.rs`).
4. **Clean deletion & `# Safety` rewrites:** delete `check_parkable`,
   `reject_host_storage`, `reject_host_edges`, `no_host_handles`,
   `has_issued_handles`, `Fault::HostStorage`, `Sema E0406`,
   `verify/host_free.rs`, `ParkLiveness.host_free`, `ClosureEntry.host_free`,
   `opaque_storage_reference`, `opaque_inputs`, the 5 `Safe*` VM dispatch
   variants (`SafeEnumRef`, `SafeEnumPortable`, `SafeSetStructFieldRef`,
   `SafeArraySetRef`, `ComponentSafeStorage`) plus AArch64 `cbnz w5, Lkg_stop`,
   `JitVmCtx::no_host_handles`, `requires_host_check`,
   `FrameFits::check_captures` (keep `FrameFits`), `escape.rs` Host guards and
   `access::buffer`'s `admit` callback. Rewrite `# Safety` comments in
   `heap/arrays.rs`, `vm/arrays.rs` and `vm/dispatch/arm64.rs`. Keep all GC
   roots (`vm/parking.rs`), write barriers, dirty cards and `full_required`
   fallback intact. Promote `BufferOperation::Write` on `ArrayKind::Ref` to
   `PreparedBuffer::is_transfer()` and `InstalledOp::Write(ArrayKind::Ref)` to
   `NativeEffect::Store`, with explicit index-conversion vs cancellation vs
   bounds precedence.

### 2. `Buffer::fill` (`B2a`) & cancellation-safe `ReadProduct` (`B2b`)

- **`Buffer::fill(self, start: u64, count: u64, value: T)`:** validate
  `start <= capacity && count <= capacity - start` via `tail_index` and
  `Array::range` (`IndexOutOfBounds`, never `HostCallFailure`; never reuse
  `shift_range`). `count == 0` returns `()` after range check. For `count > 0`,
  select physical codec first, validate/encode once (`Unit`/scalars,
  `PackedEnum` zero=vacancy, 9-byte `Wide`, exact `Product`, non-null `Ref`),
  fill without mid-fill polls, update **only** `[start, start + count)`
  `Product` bitmap bits (including `stride == 0`, never whole-byte `0xFF`),
  issue one `dirty.store(parent, Some((start, count)))` for `Ref`, and keep
  destructive-op exit semantics (no `finish_native` exit poll). **Do not add
  `Fill` to `is_move()` or `UnitLeaf`.** Implement split Fill directly in
  `vm/frame.rs` / `split_buffer` for component-stored `Wide`/`Product` buffers.
  Keep `Fill` outside grouped JIT specialization initially. Regenerate Core/Std
  images & maps via `generate_standard_image` (no ABI bump).
- **`ReadProduct` under `EXECUTION_CANCELLATION`:** update **both** gates
  (`compiled/product.rs` and `graph/check.rs`). Exact order: entry poll →
  bounds (`IndexOutOfBounds`) → occupancy (`ScriptTrap`) → load & decode all
  fields into bounded temporary backend values → inline exit cancel check at
  original PC (preserving original destination including aliased index) →
  publish destinations → retire window. Zero extra code when disabled.

### 3. Collection contracts & data-structure invariants (`C2`/`C3`/`C4`, `S1`–`S4`)

- **Sequence growth (`C4`):** `Vec` and `VecDeque` `reserve(additional)` grows
  geometrically (clamped to representable `u32` Buffer extent) without bumping
  `revision`; `reserve_exact(additional)` allocates exact `len + additional`
  (documenting tight-quota difference). Keep hash `reserve` power-of-two only.
- **Uniform fused cursors (`C2`):** `Vec`, `VecDeque`, `HashMap` and `HashSet`
  cursors permanently fuse **only after successfully producing `None`** (not on
  last `Some`, construction failure, `break` or `take(0)`).
- **`HashTable` `ctrl: [u8]` (`C2`):** replaces `positions`/`slots` (`7m → 1m`:
  `0x00` empty, `0x01` deleted, `0x80 | h7` occupied) with: (a) **mandatory
  `revision` increment on every physical rebuild** (including same-size
  compaction); (b) cancellation-safe reset (`rows.release` → immediate
  `length = 0` + `revision` → lazy `ctrl.fill(0u8)` before next insert probes
  when `used != 0`, plus $O(1)$ clear when `used == 1`); (c) full cached
  `row.hash == hash` check preserved; (d) `table_eq` asymmetric reentrancy and
  reload-selected `Hash`/`Eq` with cached-hash rebuilds preserved.
- **Zero-scratch compaction & atomic small-run sort (`C3`):** `retain`/`dedup`
  use two-pointer `Buffer.swap` + deferred suffix `Buffer.release` (preserving
  full original multiset until truncation; publish `revision` immediately after
  each destructive op); small-run insertion sort uses atomic
  `Buffer.shift_right` (100% permutation-on-failure preserved).
- **Layout honesty & naming:** `GROUP_WORDS = 3` (`Duration(2)`,
  `SlotMap::Key(2)`, `Vec2(2)`, `Vec3(3)`, scalar `HashRow<i64, i64>(3)`);
  `Vec4`/`Quat`/`Mat3`/`Mat4` spill on VM and require VM+JIT benchmarks. Use
  guarded synchronous `get_or_insert_with`/`update` (no escaping `Entry`, off
  dynamic `Map`). Resolve `IndexSet` collision with `core::ops::IndexSet<K, V>`.
  Defer lazy `HashMap::new()`.

## Remaining steps and acceptance

Execute strictly in order; land each numbered step as an independent, verified
checkpoint (update affected specs before code; regenerate Core/Std images when
Core/Std sources change; never bump format/ABI versions).

| Step | Scope | Key deliverables & exit criteria |
| :-: | :--- | :--- |
| **1** | **Initial `S0` baseline** | Capture VM + Cranelift baselines (Host absent / unused / issued-revoked; `Vec`/`HashMap`/2-3-4-16-17-field `value struct`; retention visits & Runtime replays) before `B-Full`. |
| **2** | **`B-Full` Host simplification** | Update 8 normative spec/arch docs (`host-interop`, `bytecode`, `conformance`, `collection-access`, `jit`, `traits`, `debugger`, `runtime`); implement $O(1)$ `validate_host_export` & dispatch checks; fix `Buffer<Host>`/`[Host]` linking & carriers; delete DFS/storage-rejection/`E0406`/`host_free`/`Safe*`/JIT guards; enable `Buffer<Ref>` `is_transfer` & `NativeEffect::Store`; add stale-proxy tests (arrays, statics, closures, parked Futures, reflected returns, revoked outcomes). |
| **3** | **`B2a` `Buffer::fill`** | Implement checked Runtime + `split_buffer` Fill, adopt in `Vec::from_repeat`, regenerate Core/Std images; test empty, exact-fit, overflow (`u32::MAX`/`1<<32`/`u64::MAX`), canonical `Unit`/scalars, `Packed`/`Wide`, partial `Product` bitmap (`0`/`7`/`8`/last, zero-stride), cross-card GC barriers and source-free parity. |
| **4** | **`B2b` `ReadProduct` cancel** | Stage decoded fields before original-PC cancel check; open both `compiled/product.rs` and `graph/check.rs`; add deterministic second-checkpoint cancel test verifying aliased-index preservation and bounds/vacancy precedence. |
| **5** | **Refresh `S0` baseline** | Re-run Step 1 workloads after `B-Full` + `B2` to separate foundation gains from collection edits. |
| **6** | **`C4` `reserve` / `reserve_exact`** | Land geometric `reserve` + exact `reserve_exact` on `Vec`/`VecDeque`; test `reserve(1)` non-quadratic scaling, `u32::MAX` clamp, tight-quota distinction, wrapped deque failure and cursor survival; close quadratic reserve item in [review.md](../review.md). |
| **7** | **`C2` uniform fused cursors** | Update specs + all 4 concrete Std cursors (fuse only after `None`); update `hash-cursor-edits.kgr`, `hash_tables.rs` and `async_cursor.rs`. |
| **8** | **`S1` high-ROI ergonomics** | `Vec` (`to_array`, `extend`, `reverse`, `swap_remove`, `contains`, `binary_search*` → `Result<u64, u64>`, `partition_point`); `HashMap` (`keys`, `values`, `get_key_value`, guarded `get_or_insert_with`/`update`); `VecDeque` (`extend`, `rotate_left`/`rotate_right`); `Iterator`/`String`/`Option`/`Result` (`join`, `try_collect`, `partition`, `unzip`, `to_utf8`, `eq_ignore_ascii_case`, `splitn`, `map_or`/`map_or_else`); `core::num` (`count_ones`, `leading_zeros`, `trailing_zeros`), `assert_approx_eq`, `math` (`inv_lerp`/`remap`/`smoothstep`/`move_towards`/`approx_eq`), `random` (`range_u64`/`next_u32`/`next_f32`/`choose`). |
| **9** | **`C3` compaction & sort trials** | Independently benchmark & land: (a) two-pointer `Buffer.swap` + deferred suffix `release` vs lazy scratch on `retain`/`dedup` (including `[1,2,3,4]` → `[2,1,3,4]` trap witness & allocating-callback quota); (b) direct `Ord::cmp` + atomic `Buffer.shift_right` small-run insertion sort. |
| **10** | **`HashMap` 2×2 trial (`C2` + `value HashRow`)** | Benchmark all 4 arms `{RefRow, value HashRow} × {dense positions/slots, ctrl:[u8]}` on VM+JIT, cancel off/on, collisions, 128-stride, tombstones, singleton erase/reinsert, sparse vs dense scans, rebuild peak quota and forced-GC release; land winning configuration(s). |
| **11** | **Remaining `S2` micro-trials** | Independently test `from_entries`/`HashSet::from` pre-alloc, `Vec`/`VecDeque` `0 → 4` initial growth, `hash_bucket` mixing / H2 extraction, and `Buffer<Product>` JIT hit rates; land only wins with clean negative controls. |
| **12** | **`S3` new stdlib modules** | (a) `BinaryHeap<T>` (2-ary max-heap, Floyd `O(n)` build, explicit post-failure heap contract) + `BitSet` (on `Vec<u64>` + `S1` bit counts); (b) `IndexMap<K, V>` + non-colliding ordered set (own dense storage, `swap_remove` + cancel-consistent `shift_remove`); (c) `std::time::Duration`, `std::bytes`/`binary`/`hex`/`base64`/`digest` (CRC32/SHA-256), `random::choose_weighted` (non-negative `u64`); (d) `BTreeMap`/`BTreeSet` (`Buffer`-backed nodes, empirical `B`, split/merge failure/cancel invariants, `O(log n + k)` revisioned range cursor). |
| **13** | **`S4` reloadable `.kgr` packages** | Parallel to Step 12, outside `StdModule` (source + `.kbc` + stripped consumer): `kagari-linalg` (`Vec2`/`Vec3`/`IVec2`/`Rect`/`Aabb2`, benchmarked `Vec4`/`Quat`/`Mat3`/`Mat4`), `kagari-visual` (`u32` RGBA8 `Color`, `Easing`), `kagari-graph` (`UnionFind`, Dijkstra, A*, Kahn), `kagari-spatial` (`SlotMap`, workload-driven spatial index, `Noise`). |

### Mandatory acceptance per checkpoint

1. **Nine verification dimensions (as applicable):** failure/reentrancy/reload
   semantics; GC charge/peak/release; Map distributions; Vec/sort controls;
   2/3/4/16/17-field Product VM+JIT; standalone minimal vs opted-in binary size
   (`scripts/check_features.py --std-modules-only`); source vs stripped `.kbc`
   parity; `EXECUTION_CANCELLATION` off & on; paired Release VM+JIT workloads
   with negative controls.
2. **Local repository gates (every code checkpoint):**
   `uv run --locked scripts/check_structure.py`,
   `uv run --locked scripts/check_docs.py`,
   `cargo fmt --all -- --check`,
   `cargo clippy --workspace --all-targets -- -D warnings`,
   focused affected `cargo test` targets (leave full `--workspace` matrix to CI),
   and `git diff --check`.
