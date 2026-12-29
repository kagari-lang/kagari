# 14 · Core, Alloc, Std, collections and intrinsics

## Status and links

**Candidate against `abde5a652`, not an implementation or a change of priority.**
[Architecture review](../architecture-overview.md) · [07 · execution](execution-engine.md) ·
[08 · values](object-and-value-model.md) · [09 · GC](managed-memory.md) ·
[13 · Host and SDK](host-and-sdk.md). The [declaration](../../../spec/standard-declarations.md),
[collection](../../../spec/collection-access.md) and [execution](../../../spec/execution.md)
contracts govern. The [Std queue](../../stdlib.md) and [SC performance work](../../../implementation-roadmap.md#script-collections-and-concrete-native-bindings)
remain open. Below, source and test observations, historical measurements and
standalone model (`collection_storage.rs`) assertions are different evidence.

## Goal and non-goals

Parse JSON, group records and traverse a custom index without a compiler at
run time, ambient directory access or a second collection API for fast paths.

**Keep** policy in Script, managed rows, dense traversal and a separate Guard.
**Move** one piece of bundled identity out of the SDK. **Compare** the existing
bulk fill with the Script reset loop before changing indices. No new crate,
container opcode, layout in Compact, public iteration order, service grant or
collector change. Reject the bundled [Stage 2A](../gc-heap-and-collections.md)
cutover; its allocation, storage, Guard and workload claims need separate tests.

## Key decisions and invariants

### 1. Separate authorship, distribution, selection and execution

| Owner | Keep or change | Boundary |
| --- | --- | --- |
| `kagari-core-source` ([Core](../../../../library/core/core/), [Alloc](../../../../library/core/alloc/)) | Keep two canonical Script packages in one source supply. Core owns protocols, numbers, array operations, Option/Result, cursors and cold tasks. Alloc owns String, text cursors, builder, Buffer and Guard declarations. | Core-only includes Alloc. Not a promise of no allocation. No Std requirement for `[T]`, custom containers, text or async. |
| `kagari-std-source` ([Std](../../../../library/std/std/)) | Keep selected prelude, six interfaces, containers, cursors and algorithms here. Re-exports retain the defining declaration. | Authored documents feed analysis, tooling and image production. No adapter, heap access or execution grant. |
| [`kagari-std-profile`](../../../../library/std-profile/src/lib.rs) | Keep one topological `std_groups!` table; JSON and Random require Collections. Expand locally for each consumer. | Cargo availability is not Engine selection. Analyzer feature unification must not install providers. |
| [`kagari-image-data`](../../../../crates/kagari-image-data/src/lib.rs), [`kagari-core-image`](../../../../crates/kagari-core-image/src/lib.rs) | Keep immutable bytes separate from Core/Alloc pairing, verified artifacts and declaration evidence. `EmbeddedImage` caches successful verification; `official` checks the selected Core artifact's identity. | No actor, sink or installation rights in the cache. Keep source-free consumers independent of the frontend. |
| [`kagari-stdlib`](../../../../crates/kagari-stdlib/src/selection.rs) | Own exact group owners, Std pairs, closed bindings, service choices and bundled namespace facts. [`collections.rs`](../../../../crates/kagari-stdlib/src/collections.rs) binds a length-contract trap, not a Rust table. | Do not move collection algorithms into adapters. A portable codec does not imply mounted I/O, a clock or a network endpoint. |
| `kagari` SDK and clients | Compose the same resolved groups for source and execution where both are requested. Install actual providers and policy per Engine. | Compare resolved sets, not profile names. Keep the defaults-off artifact host and independently gated dependencies. |

Borrow [Rust's allocation boundary](https://doc.rust-lang.org/alloc/), not its
placement of Vec. Keep Vec dependencies optional; no language feature requires
it. Select resources separately per [application policy](../../stdlib.md#where-code-and-authority-live).

- **Source:** Sema checks canonical roles and selects ordinary implementations;
  lowering consumes them. [SDK capture](../../../../crates/kagari/src/engine/source_providers/compact.rs)
  checks shared dependencies, selectors and URI/length/fingerprint anchors on
  normalized text. A re-export-only module may have nothing to anchor.
- **Installation:** `Selection::standard` filters available groups to the original
  six; `all` also includes available Log. [Portable `installation`](../../../../crates/kagari-stdlib/src/portable.rs)
  omits I/O absent output; explicit `install` selecting I/O can default to stdout.
  Log needs both selection and sink. Never repair a mismatch by enabling output.
  Runtime supplies foundation adapters and independently checks [image and map](../../../spec/standard-declarations.md#core-image-and-bindings),
  owners, dependencies, exact Native targets, Host policy, ordered callable
  requirements and storage before publication. Check cancellation even warm.
- **Move only the map descriptor.** Replace SDK [`map_target`](../../../../crates/kagari/src/module.rs)
  with one Collections-gated function in [Std namespaces](../../../../crates/kagari-stdlib/src/namespaces.rs):
  public `std::collections::HashMap` plus struct ID under `kagari-std::collections::hash::map`.
  [Registration](../../../../crates/kagari/src/engine/builder.rs) checks actual selection;
  [contract decoding](../../../../crates/kagari/src/module/contract/decode.rs) checks the encoded demand,
  not a live grant. Delete the SDK constructor, not those independent checks.
  Keep [`CollectionDemand`](../../../../crates/kagari-exec/src/declarations/collection.rs) in Exec;
  no layout registry or optional Std dependency in Runtime.
- **Why:** a default [Rust map](../../../spec/embedding-api.md#value-collections) crosses as
  `[(K,V)]` with Core alone. An annotated field requires both exact public
  `from_entries` and `to_entries` applications even when absent from caller code.
  Root the array across the ordinary Script call or subsequent visit, outside
  loans; charge both levels. Construction uses Script replacement; a duplicate
  under Rust destination rules on decode fails at its second index. Preserve
  the field path, prior effects and shallow snapshot; no partial Rust result.

### 2. Preserve the protocol at the actual commit point

- [Construction](../../../spec/collection-access.md#construction) selects canonical
  [Core protocols](../../../../library/core/core/ops.kgr), not inherent names. `M::[a(): b(), c(): d()]`
  begins with hint two, then `a,b,put,c,d,put`. If `put` exposes the receiver
  and `c` traps, the first edit survives but the enclosing assignment does not.
  Reject array-then-factory lowering. Repeat evaluates value then count once even
  for zero, sharing references; `from_fn` invokes the initializer per index.
- `[T]` is fixed, not `List<T>`. List/Map/Set and mutable children are ordinary
  traits, not default constructors. Read-only views are live and shallow. Save
  evaluated owner and key across the RHS, never a slot or probe. At `IndexSet`
  recheck the current guard, bounds and backing. A wrapped [deque](../../../../library/std/std/collections/sequence/deque.kgr)
  can have a new head; growth copies live runs in logical order. A pop protects
  the result before retiring the edge; later export failure cannot undo the pop.
- [Vec](../../../../library/std/std/collections/sequence/vec.kgr) grows privately, then writes or
  shifts and publishes backing, length and revision without a call between
  partial updates. Count both allocations at peak. Exact `reserve(1)` before
  each push can copy a quadratic prefix; blindly rounding up loses [exact-fit quota success](../../../review.md#core-alloc-and-std-library-boundary).
  Keep that separate from hash growth. A failing sort preserves a permutation
  including earlier merged runs; `retain`/`dedup` keep completed removals.
  [Exclusive edit tests](../../../../crates/kagari-stdlib/src/tests/execution/library_collections/list_failures.rs)
  distinguish entry from the first committed reorder or removal.
- **Progress:** keep owner, logical index and revision, including across [parking](../../../../crates/kagari-stdlib/src/tests/execution/library_collections/async_cursor.rs).
  Check before even reporting exhaustion. Replacement remains visible; successful
  reserve preserves progress. New key, successful erase or clear invalidates;
  missed erase and duplicate Set insertion do not. Reject revision exhaustion
  before mutation in either overflow mode. [Lazy adapters](../../../../crates/kagari-stdlib/src/tests/execution/library_collections/library_mapping.rs)
  share progress; callback failure does not undo a pull. Retained closures
  keep selected bodies and captures; ordinary inner calls select current code.
- **Two failure sites:** [`HashMapIter.next`](../../../../library/std/std/collections/hash/map.kgr)
  constructs `Some((key,value))` before incrementing. In the [quota witness](../../../../crates/kagari-stdlib/src/tests/execution/library_collections/hash_tables.rs)
  the wide pair fits but its managed Option fails: retry yields the same row.
  With `(i32,String)` the frame result completes; a later DTO failure leaves one
  of two entries. Never move advance to Host delivery or equate a VM position
  count with a machine call budget or a stored element stride.

### 3. Keep Guard a rooted synchronous scope, not a field optimization

[Alloc](../../../../library/core/alloc/buffer.kgr) uses one ordinary Guard per protected
owner, independent of backing. Script `check_read`/`check_write` inspect state;
[sealed operations](../../../../crates/kagari-runtime/src/vm/native/guard.rs) change it. Idle is
zero, probes nest below `u64::MAX`, exclusive takes idle to MAX. Reads during
probe are legal, same-table writes conflict; exclusive excludes alias reads too.

1. Validate the linked receiver, logical depth including pending frames and
   reentry floor. Reserve charged scope storage and a root before changing the
   word. Record `(depth, root, previous)` beyond the Native argument lifetime.
   A leaf capacity miss must leave state unchanged for the original call site.
2. Leave restores the innermost acquisition **of that owner in that frame**.
   `probe(A); probe(B); leave(A)` must retain B and its corrected root index.
   A child probing A twice cannot release a parent's A. On publication mark
   pending owners; reject await under an active scope, even for a ready input.
3. On return, fault, cancellation, exhaustion or unwind restore only the exiting
   suffix before roots or frame indices are reused. [Guard tests](../../../../crates/kagari-runtime/src/vm/native/guard/tests.rs)
   include GC with neither bank holding the owner and a caught provider panic.
   Preserve [07 cleanup](execution-engine.md#5-completion-failure-and-cleanup) without
   requiring a physical VM frame for every future private machine call.

**Reject** a Boolean, backing lock or arbitrary offset write. Inlining needs
sealed owner/field evidence, installed layout agreement, rooted restoration and
alias parity. It would not retire public Guard. Price leaf hits, scope growth,
conflicts and nested cleanup first. No backing borrow spans user code.

### 4. Split hash membership, traversal and storage

[Current table A](../../../../library/std/std/collections/hash.kgr) serves Map and [Set](../../../../library/std/std/collections/hash/set.kgr)
(unit payload). For power-of-two bucket count `m` starting at eight, let
`L = 3m/4`, `n = length`, `u = used`. Rows occupy a Buffer of extent `m`;
`slots[0..n]` lists live bucket numbers, **not contiguous rows**. Metadata is
`4m + 4L` payload bytes before headers. With live entries `n ≤ u ≤ L`;
`positions[b]` is 0 empty, 1 deleted or dense index + 2. Capacity is `n + (L - u)`
when nonempty, L when empty. Keep checked `u64` extents, sums, growth, byte
charges and target limits before narrowing to physical counts or `u32` indices.

- Probe with folded hash and triangular offsets. Remember the first tombstone,
  continue to an equal key or empty bucket. Deleting the head of a collision run
  by zeroing it hides later entries; accepting it immediately duplicates them.
  Keep the first equal key and last value. Erase releases the row and repairs
  the moved tail's inverse before marking the victim deleted, even for self-move.
- An empty-bucket insert exceeding L rebuilds at the same size if the new length
  fits half, otherwise doubles. Reserve can also compact. Stage all three stores
  privately, using cached hashes in dense order, including any pending row.
  No user callbacks or revision change for reserve. A failed rebuild publishes
  nothing. [Reload](../../../spec/collection-access.md#stored-key-protocols-across-reload)
  neither reindexes nor pins old key bodies: ordinary calls use the adopted
  Hash/Eq implementations. Users owe stability; engine safety is unconditional.
- `table_eq` saves the left value before probing right. Key equality can clear
  left; a mismatch still returns false, a match reaches a stale next read. Value
  comparison can clear right after its probe ends. Preserve this [reentry distinction](../../../../crates/kagari-stdlib/src/tests/execution/library_collections/hash_tables.rs).
  Hash membership does not promise a collision callback trace. In contrast,
  [interface equality](../../../../library/std/std/collections/comparison.kgr) checks the right
  cursor, then records candidate edges in traversal order under caller protocols.
  No Hash bound or membership substitution. `{0,1},{0}` needs reassignment,
  not greedy choice. Reuse search scratch only after comparisons; never replay
  them. Full traversal still tests n² pairs and can store n² edges.

**Keep dense traversal.** [Java HashMap](https://docs.oracle.com/javase/8/docs/api/java/util/HashMap.html)
prices iteration at capacity plus size and describes best-effort fail-fast.
Neither is the target here. In eight buckets, hashes 8 and 1 occupy 0 and 1.
Read 8, then reserve five more entries: at sixteen buckets they occupy 8 and 1.
Resuming a physical scan at bucket 1 repeats 8; skipping one occupied bucket
misses 1. The preserved dense suffix is exactly `[1]`. Unspecified order is
not permission to break a live cursor. [Swiss tables](https://abseil.io/about/design/swisstables)
separate control bytes from payloads and filter candidates before equality;
borrow the deleted/empty distinction, not a SIMD assumption or a new hash law.

### 5. Target the reset, not the cursor

`clear` releases the whole row extent and sets `n=0`; last erase releases one
row. Both can leave `u>0`. Empty lookup still calls Hash but skips positions.
The next insert under write admission zeros **all m positions before hashing**.
Moving that loop to clear misses last erase. Separate three costs: edge release,
index reset and [GC scanning of physical capacity](../../../architecture/runtime.md#arrays-buffers-and-guards).

**First comparison A′:** author `positions.fill(0u32)` at the same point using
[array fill](../../../../crates/kagari-runtime/src/vm/native/array_access.rs). Same m stores; isolate
Script dispatch. Only a source edit can replace these back-edges with a finite
call. Reject on worse cancellation latency or changed admission failures.

**B and C:** reuse slots as live `[0,n)`, deleted `[n,u)` and unused `[u,L)`.
Store `p = index + 1` in positions. Zero is empty. Among current entries,
`p ≤ n` means live; larger means deleted. No epoch, wrap reset or extra array.

1. Erase moves the live tail to the hole and the victim to the new boundary.
   On fresh insert move the first dead bucket, if any, to old `u` and increment
   `u`; on reuse move it to the reused index instead. Skip self-moves. Bind at
   old `n`, repair both inverses and advance `n`. Stage checks before row mutation;
   only infallible built-in stores follow. No helper, poll or allocation mid-repair.
2. **B · Touched:** before reusing an empty table zero `positions[slots[i]]`
   for `i < u`, then drop `u`. Reads ignore the partial reset; retry from zero
   using the intact list. This costs u scattered writes, not n. A nearly empty
   table after heavy deletion can still have `u=L`.
3. **C · Backlink:** drop `u` without zeroing. As in a [sparse set](https://research.swtch.com/sparse),
   require `0 < p ≤ u` **and** `slots[p-1] == b` before treating bucket b as
   current, including for insert accounting. Use initialized arrays. After
   clearing bucket 2 and inserting bucket 5, both positions can say 1. Omitting
   the reverse check reads a vacancy. Stale positions cannot revive because
   every write adding a bucket to the prefix also repairs its inverse.

Model assertions (`collection_storage.rs`), not throughput or heap data:

| Controlled work | A | B | C |
| --- | ---: | ---: | ---: |
| m=4096, one survivor: dense slots before projection / sparse buckets before filtering | 1 / 4096 | 1 / 4096 | 1 / 4096 |
| m=8, insert 0,1, remove 0: rebuilds during inserts 2–6 with / without `reserve(5)` | 0 / 1 | 0 / 1 | 0 / 1 |
| Last erase then insert, u=8 / 3072: reset stores | 4096 / 4096 | 8 / 3072 | 0 / 0 |
| 64 direct hits after reuse: extra reverse reads | 0 | 0 | 64 |
| Keep one key, insert/erase 64 fresh buckets: displaced dead buckets on insert | 0 | 63 | 63 |

Reserve compacts once at the same size; count actual rebuilds, not just growth.
**Prefer A.** B adds suffix maintenance, C a dependent hit read. Neither cuts
release or scan extent. Try B if A′ loses on frequent sparse reuse; defer C
unless high-u resets dominate whole jobs.

### 6. Apply 08 separately to allocation and fast paths

- **Count physical owners.** Vec constructs Buffer, Guard and wrapper. Map adds
  a private HashTable and two index arrays to that pattern. `HashRow` is an
  ordinary struct, not a Product for scalar K,V. Rebuild reuses rows; overwrite
  constructs a replacement through Buffer admission; duplicate Set need not.
  [Literal totals](../../../performance/collections.md#typed-collection-literals-on-windows-x64)
  of 3 objects for 10,000 Vec elements and 4,102 for 4,096 map pairs fit this
  model, not universal empty costs. [Replacement controls](../../stdlib.md#local-foundation-measurements)
  found 23/71/263 allocations for 16/64/256 updates with or without observing
  the result. A 32-byte slope identifies neither the site nor retained bytes.
- **Defer lazy and split storage.** A private absent backing shifts quota and
  first-use failure; preserve fresh `Buffer::new(0)` identity and real reserve.
  Mutating a row in place must not bypass incoming Host checks or change a saved
  snapshot. Reject split hash/key/value buffers without one proven commit across
  fallible writes, consistent vacancy and tracing, and net gains over managed
  rows including growth peaks at sparse and full occupancy.
- **[08a storage](value-storage.md):** ordinary fields retain word tails. Scalar
  Product offsets do not authorize mixed pointers, grouped calls or repeat.
  `to_array` checks count for all types but prefix vacancy only for logically
  managed elements, including zero-stride products, before allocation. Scalar
  slots start at zero; `None` is not vacant. Allow later holes; poll validation
  and copy. Preserve overlap and vacancy, retire duplicate tails, dirty both
  swap destinations and remember new backing on the owner. Mixed backing needs
  scanner, barrier, Host walk and independent edge oracle agreement.
- **Host:** [Buffer linking](../../../../crates/kagari-runtime/src/code/native/storage.rs) rejects Host
  recursively through tuples, arrays, nested Buffers, stored fields and enum
  payloads, not phantom arguments. Fixed arrays reject direct or tuple-wrapped
  handles at runtime after operand effects, before mutation. Before Buffer write
  or shift-right, [check incoming edges](../../../spec/host-interop.md#external-host-access-and-scope)
  for scoped (`ScopedRetention`) and actively reserved durable capabilities
  (`BorrowConflict`). Recheck live graphs at park after alias edits.
- **Intrinsics:** distinguish [language bridges](../../../../crates/kagari-exec/src/builtin_bridges.rs),
  sealed operations and optional Script substitution. Ordinary [Native declarations](../../../spec/standard-declarations.md#closed-provider-declarations)
  must be closed at definition. Compare [VM transfer/general](../../../../crates/kagari-runtime/src/vm/native/buffer.rs)
  with [installed machine operations](../../../../crates/kagari-runtime/src/code/compiled.rs).
  Require actual nominal application, storage, carriers, effects and poll sites.
  For Script prove the executed dependency chain as in [`ranges::admit`](../../../../crates/kagari-runtime/src/code/fixed/ranges.rs):
  [edited stripped loops](../../../../crates/kagari/tests/compact_composition/fixed_library.rs)
  yield 24, 0 or 65 instead of 50. Missing proof keeps ordinary code; cancellation
  aborts admission. Miss before entry only; preserve fault PC and never replay.

## Remaining steps and acceptance

1. **Independent check:** `rustc --edition 2024 --test -D warnings benchmarks/tools/collection_storage.rs -o target/collection_storage_tests.exe`
   then `target/collection_storage_tests.exe`. Nine tests include three 4,096-step
   BTreeMap/order histories, immediate array and metadata comparisons after every
   failed rebuild/reserve, and A/B retry even between final reset store and `used=0`.
   Synthetic budgets do not test allocation, callbacks, GC or VM polls.
2. **Cut over independently.** Move the descriptor with both callers; test Core,
   Math, Collections, JSON, standard and Log in isolated source and stripped hosts.
   Reject missing exporter, stale maps, self-authorized dependencies, bad sinks
   and incomplete bindings even warm. Replace reset alone or all index users
   together; remove old paths and switches. Invalidate affected images, maps,
   products and specializations. Require a [new installation](../../../spec/module-activation.md#reload-scope),
   not live reinterpretation or a wire ABI bump.
3. **Reject any semantic drift.** Replay direct, generic, dynamic and custom cases
   on VM, confirmed JIT/AOT and forced general paths, source and stripped. Inject
   callback trap, GC, reentry, quota, cancellation and reload at each boundary;
   assert exact effects, next read, root release and guard reuse. Resolve [GC stress gaps](../../../review/gc.md#high-priority)
   before relying on stress. Preserve both overflow profiles and target bounds.
4. **Price one change at a time** with [paired Release controls](../../native-workloads.md#research-protocol-for-the-next-machine).
   Match app inputs; record toolchain, host, features, parallelism, caches and
   artifact hashes. Rotate order; verify routes outside timing. Separate binary
   and stripped size, verification, linking and warm execution.
   [SC06](../../stdlib.md#collection-execution-work) saw 3.593× reserved Vec and 3.759× map hits
   versus Native; [wrapped access](../../../performance/values.md#value-transfer-consolidation-results)
   removed 2,050 helpers with zero allocations either way. Count frames, helpers,
   probes, charges, post-GC retention, scanned slots and tail latency separately.
5. **Require repeatable end-to-end gain** on a reused index over A and the simplest
   eligible control, without regressions beyond paired noise on fresh, reserved,
   dense, collision, steady-hit, churn and [Std JSON](../../../../library/std/std/json.kgr) jobs.
   Isolate DOM, cycles vs sibling sharing, tape, Serde, output bytes and Host peak.
   No new per-item allocation or quota/pause regression. AWFY [JSON](../../../../benchmarks/suites/awfy/macro/json.kgr)
   uses SomVector and an index array; [Havlak](../../../../benchmarks/suites/awfy/macro/havlak.kgr)
   uses SomDictionary and SomVector. Neither isolates Std HashRow costs.
