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


### Collection contracts & data-structure invariants (`C2`/`C3`, `S2`–`S4`)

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
  `Vec4`/`Quat`/`Mat3`/`Mat4` spill on VM and require VM+JIT benchmarks.
  Resolve `IndexSet` collision with `core::ops::IndexSet<K, V>`.
  Defer lazy `HashMap::new()`.

## Remaining steps and acceptance

Develop in order. Keep unselected experiments isolated; independent S3 and
S4 functionality may land while timing is deferred. Verify each checkpoint
separately, update specs before code and regenerate changed Core/Std images
without bumping format or ABI versions.

| Step | Scope | Key deliverables & exit criteria |
| :-: | :--- | :--- |
| **9** | **`C3` compaction & sort trials** | Independently benchmark & land: (a) two-pointer `Buffer.swap` + deferred suffix `release` vs lazy scratch on `retain`/`dedup` (including `[1,2,3,4]` → `[2,1,3,4]` trap witness & allocating-callback quota); (b) direct `Ord::cmp` + atomic `Buffer.shift_right` small-run insertion sort. |
| **10** | **`HashMap` 2×2 trial (`C2` + `value HashRow`)** | Benchmark all 4 arms `{RefRow, value HashRow} × {dense positions/slots, ctrl:[u8]}` on VM+JIT, cancel off/on, collisions, 128-stride, tombstones, singleton erase/reinsert, sparse vs dense scans, rebuild peak quota and forced-GC release; land winning configuration(s). |
| **11** | **Remaining `S2` micro-trials** | Measure `Vec`/`VecDeque` `0 → 4` initial growth, `hash_bucket` mixing and H2 extraction independently. Land only wins with clean negative controls. Do not reserve the input length for duplicate-heavy table constructors: it violates the existing [quota control](../../crates/kagari-stdlib/src/tests/execution/library_collections/array_constructors.rs). |
| **12** | **`S3` new stdlib modules** | (b) `IndexMap<K, V>` + non-colliding ordered set (own dense storage, `swap_remove` + cancel-consistent `shift_remove`); (c) `std::time::Duration`, `std::bytes`/`binary`/`hex`/`base64`/`digest` (CRC32/SHA-256), `random::choose_weighted` (non-negative `u64`); (d) `BTreeMap`/`BTreeSet` (`Buffer`-backed nodes, empirical `B`, split/merge failure/cancel invariants, `O(log n + k)` revisioned range cursor). |
| **13** | **`S4` reloadable `.kgr` packages** | Parallel to Step 12, outside `StdModule` (source + `.kbc` + stripped consumer): `kagari-linalg` (`Vec2`/`Vec3`/`IVec2`/`Rect`/`Aabb2`, benchmarked `Vec4`/`Quat`/`Mat3`/`Mat4`), `kagari-visual` (`u32` RGBA8 `Color`, `Easing`), `kagari-graph` (`UnionFind`, Dijkstra, A*, Kahn), `kagari-spatial` (`SlotMap`, workload-driven spatial index, `Noise`). |

### Deferred timing acceptance

- Step 5: retain the pre-collection revision. In an isolated window run
  [fixed batches](../../benchmarks/README.md#storage-baseline) B/B first,
  then all 120 pairs against [initial controls](../performance/collections.md#storage-foundation-controls)
  rebuilt with the same harness. Resolve the single-call timing exceptions
  before accepting the refreshed baseline.
- Steps 6–13: preserve independent revisions for matched Release comparisons.
  Only timing and measurement-dependent selection may wait. Keep the 1.05
  median paired ratio gate, all samples and negative controls. Do not merge
  experimental winners or retire this plan before the relevant evidence.

### Mandatory acceptance per checkpoint

1. **Nine verification dimensions (as applicable):** failure/reentrancy/reload
   semantics; GC charge/peak/release; Map distributions; Vec/sort controls;
   2/3/4/16/17-field Product VM+JIT; standalone minimal vs opted-in binary size
   (`scripts/check_features.py --std-modules-only`); source vs stripped `.kbc`
   parity; `EXECUTION_CANCELLATION` off & on; paired Release VM+JIT workloads
   with negative controls. For Steps 5–11, allow no increase in negative-control
   replays, Native calls, allocations, charged bytes or collections. Document
   small timing drift instead of blocking only when work and hot instructions
   match and the difference is attributable to code placement.
2. **Local repository gates (every code checkpoint):**
   `uv run --locked scripts/check_structure.py`,
   `uv run --locked scripts/check_docs.py`,
   `cargo fmt --all -- --check`,
   `cargo clippy --workspace --all-targets -- -D warnings`,
   focused affected `cargo test` targets (leave full `--workspace` matrix to CI),
   and `git diff --check`.
