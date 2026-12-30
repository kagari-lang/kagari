# 14 · Core, Alloc, Std, collections and intrinsics

## Status and links

**Candidate, not a change of priority.** [Installed Std evidence at `5400d80c9`](../../../performance/architecture/consumers.md#std-controls--proposal-14).
[Architecture review](../architecture-overview.md) · [07 · execution](execution-engine.md) ·
[08 · values](object-and-value-model.md) · [09 · GC](managed-memory.md) ·
[13 · Host and SDK](host-and-sdk.md). The [declaration](../../../spec/standard-declarations.md),
[collection](../../../spec/collection-access.md) and [execution](../../../spec/execution.md)
contracts govern. The [Std queue](../../stdlib.md) and [SC performance work](../../../implementation-roadmap.md#script-collections-and-concrete-native-bindings)
remain open. The standalone model counts index work, not execution time.

## Goal and non-goals

Keep Script policy, managed rows, dense traversal and a separate Guard. Move
bundled map naming out of the SDK. Compare clearing one proven position with
clearing the index. No new opcode, public order, service grant or heap change.
Test [Stage 2A](../gc-heap-and-collections.md) claims independently.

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

Keep Vec optional; select resources per [application policy](../../stdlib.md#where-code-and-authority-live).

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
- A [Rust map](../../../spec/embedding-api.md#value-collections) defaults to
  `[(K,V)]` with Core alone. An annotated field needs both exact `from_entries`
  and `to_entries` applications. Root outside loans and charge both levels.
  Script construction replaces; Rust decode fails at the second duplicate,
  retaining path and prior effects but no partial Rust result.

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
- [`HashMapIter.next`](../../../../library/std/std/collections/hash/map.kgr)
  advances after `Some((key,value))` succeeds, not after Host delivery. The
  [quota witness](../../../../crates/kagari-stdlib/src/tests/execution/library_collections/hash_tables.rs)
  retries the same row after a failed Option but not after a later DTO failure.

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

No backing borrow spans user code. Inlining needs sealed owner/field evidence,
installed layout agreement, rooted restoration and alias parity, not a Boolean.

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

**A · baseline.** [Last erase](../../../../library/std/std/collections/hash.kgr#L279-L296)
releases one row and leaves a tombstone; `clear` releases **m** row slots, even
when empty. Both can leave `n=0,u>0`. The next [insert](../../../../library/std/std/collections/hash.kgr#L177-L205)
zeros **m positions** after `check_write`, before `guard.probe` and Hash. Empty
lookup still probes the Guard and calls Hash but ignores positions. Moving the
loop to clear misses erase-last. Neither reset nor dense traversal shrinks the
[GC scan extent](../../../architecture/runtime.md#arrays-buffers-and-guards).

At m=32,768 the [installed map](../../../../benchmarks/tools/architecture_cases/table.kgr)
paid 2,097,152 reset writes per 64 steady erase-last cycles. The paired median
was 139.09× keeping a live anchor, despite 64 allocations and 2,048 charged
bytes on **each** path. At m=8 it was 1.03×. The anchor changes probes too.
Replacement stays cheap; repeated empty clear pays release without an insert.
This identifies work, not its frequency in applications or a new row layout.

**S · first candidate.** Change only the shared Script Map/Set `insert` reset.
No new fields, Native calls or changes to erase, clear or nonempty operations.

```text
after check_write, only if n == 0 and u != 0:
    if u == 1: positions[slots[0]] = 0
    else:      zero positions[0..m] with the current Script loop
    u = 0
then probe, hash, find, leave and perform the ordinary edit
```

- **Why `slots[0]` is valid here.** Fresh and rebuilt empty tables have `u=0`.
  With one used bucket and one live key, the sole dense slot names it. Last
  erase copies the tail onto itself; clear leaves indices alone. Further empty
  clears, missed removals, no-op reserves and interrupted resets never change
  that slot. A successful rebuilding reserve starts clean. Thus at `n=0,u=1`
  only that position can still be nonzero, whether deleted or formerly live.
  Treat this as a private invariant of **all** index writers, not an iterator
  right to read beyond length. If erase starts scrubbing slots, S is invalid.
- **Not `n == 1` before erase.** At m=8 insert keys in buckets 0 and 1, erase
  both. Clearing only 1 and dropping `u` leaves an uncounted tombstone at 0.
  Reinserting there reports capacity **7 instead of 6**. After clear, stale
  live positions can even direct a probe to a released row. Require the full
  reset for `u>1`, including a single survivor after heavy deletion.

**A′ · independent control.** Replace only A's loop with `positions.fill(0u32)`
using [existing array fill](../../../../crates/kagari-runtime/src/vm/native/array_access.rs#L180-L192).
Still m writes. [Separate arrays](../../../performance/architecture/consumers.md#could-the-same-stores-be-cheaper)
gave fill/loop 12.199 at m=8 and 0.191 at 32,768. Not a modified table or a
cutoff. Test A, A′ and S separately before considering fill for S's residual
high-u branch. No reset on lookup, failed write admission or ordinary reserve.

**Interruption and invalidation.** Only a Script source change may remove
Script back-edges. Preserve [checks](../../../spec/execution.md#opt-in-execution-cancellation)
on calls and taken back-edges when enabled. S's single built-in store has no
loop; A′ adds a call whose finite Native fill can finish without a mid-fill
poll. Neither grants a compiler license to erase checks from A. Distinguish
request time from observed cancellation; test both feature settings.

| Stop or observation | Required state and retry |
| --- | --- |
| Before reset, any loop prefix, or all zeros before `u=0` | No new membership or revision. While `u>0` retry reset from zero; no Hash for that interrupted insert. Empty reads and capacity L remain valid. |
| After `u=0`, before append commits | All positions zero. Probe/Hash trap, row allocation failure or rejected write leaves the empty cursor valid; unwind Guard, retain callback effects. Retry skips reset but hashes anew. |
| After first row write | Finish in-range inverse, dense slot, counts and revision without interruption. Later cancellation or export failure cannot undo the new key. |

Erase-last invalidates immediately, not on reuse. Create an empty cursor, read
`None`, clear the empty table, then require the next read to trap: both
[Map](../../../../library/std/std/collections/hash/map.kgr#L268-L275) and
[Set](../../../../library/std/std/collections/hash/set.kgr#L186-L193) check revision
before exhaustion. Repeat with a new insertion instead of clear. Reject revision
exhaustion before the edit. [OpenJDK `HashMap.clear`](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/java.base/share/classes/java/util/HashMap.java#L856-L864)
separates incrementing `modCount` from clearing nonempty buckets; do not import
best-effort detection or skip Kagari's Guard, release or revision.

**Defer index changes.** B and C split slots into live `[0,n)`, deleted `[n,u)`
and unused `[u,L)`; store index+1, zero empty. Erase swaps the victim to the
boundary. Insert moves the first dead bucket to the reused index or old u,
repairs inverses and appends at n. No fallible work mid-repair. B clears all
u listed positions before reuse; retry with the intact list. C drops u but
requires `0 < p ≤ u && slots[p-1] == b` even for insertion accounting, as in a
[sparse set](https://research.swtch.com/sparse). Stale positions may say 1 for
both the old and new bucket. At m=4,096 and u=3,072, A/S, B and C need 4,096,
3,072 and zero reset writes. C adds 64 reverse reads on 64 hits; both move 63
dead buckets in the model's anchored churn. Reopen only for measured residual
cost after S and A′. Neither reduces release or scan extent.

### 6. Apply 08 separately to allocation and fast paths

- **Count owners.** Vec constructs Buffer, Guard and wrapper. Map adds a table
  and two index arrays. `HashRow` is an ordinary struct even for scalar K,V.
  Rebuild reuses rows; overwrite constructs a replacement through Buffer
  admission; duplicate Set need not. [Allocation slopes](../../stdlib.md#local-foundation-measurements)
  alone identify neither the site nor retained bytes.
- **Defer lazy and split storage.** A private absent backing shifts quota and
  first-use failure; preserve fresh `Buffer::new(0)` identity and real reserve.
  Mutating a row in place must not bypass incoming Host checks or change a saved
  snapshot. Reject split hash/key/value buffers without one proven commit across
  fallible writes, consistent vacancy and tracing, and net gains over managed
  rows including growth peaks at sparse and full occupancy.
- **[08a storage](value-storage.md#2-mixed-elements-are-a-separate-gc-decision):**
  `to_array` checks count for all types but prefix vacancy only for logically
  managed elements, including zero-stride products, before allocation. Scalar
  slots start at zero; `None` is not vacant. Preserve overlap, later holes,
  polls, edge retirement and barriers. Product offsets do not admit mixed rows.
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

1. `uv run python benchmarks/tools/architecture_models.py 14` runs S through
   insert for every bucket at m=8, u=1…6, after clear and last erase. Require
   one reset store for u=1, m otherwise, including on injected Hash failure:
   no probe or revision change, then zero reset stores on retry. Compare with
   direct success, interrupted full resets and the two-tombstone counterexample.
   Synthetic stops do not exercise VM polls or real callbacks.
   Extend [Std tests](../../../../crates/kagari-stdlib/src/tests/execution/library_collections/hash_tables.rs)
   for Map and Set: exhausted empty cursor, erase-last vs clear, failing first
   Hash, nested reads, write conflict, expensive collision Eq, revision overflow,
   exact growth fault and retry. Check released key/value edges after dropping
   saved results. Inject stops only at real checks; compare request-to-stop
   tails, effects and admission faults including the extra A′ call.
2. Move the descriptor with both callers independently of reset. Check isolated
   group selections, missing exporters, stale maps, bad sinks and incomplete
   bindings even warm. Invalidate affected images, maps and specializations;
   require a [new installation](../../../spec/module-activation.md#reload-scope), not a wire bump.
3. **Reject any semantic drift.** Replay direct, generic, dynamic and custom cases
   on VM, confirmed JIT/AOT and forced general paths, source and stripped. Inject
   callback trap, GC, reentry, quota, cancellation and reload at each boundary;
   assert exact effects, next read, root release and guard reuse. Resolve [GC stress gaps](../../../review/gc.md#high-priority)
   before relying on stress. Preserve both overflow profiles and target bounds.
4. [Pair Release builds](../../native-workloads.md#research-protocol-for-the-next-machine)
   at m=8, 256, 4,096 and 32,768. Count resets, position writes, probes, row
   release extent, calls, charge, retained edges and pauses outside timing.
   S predicts 64 reset writes, not 64m, on steady singleton reuse; no reduction
   at `u=L`, no avoided release on sparse/empty clear. Verify the 2,016 sum,
   capacity, callbacks, dense traversal and actual backend. Time setup separately.
5. **Require repeatable end-to-end gain** on a reused index over A and the simplest
   eligible control, without regressions beyond paired noise on fresh, reserved,
   dense, collision, steady-hit, churn and [Std JSON](../../../../library/std/std/json.kgr) jobs.
   Isolate DOM, cycles vs sibling sharing, tape, Serde, output bytes and Host peak.
   No new per-item allocation or quota/pause regression. AWFY [JSON](../../../../benchmarks/suites/awfy/macro/json.kgr)
   uses SomVector and an index array; [Havlak](../../../../benchmarks/suites/awfy/macro/havlak.kgr)
   uses SomDictionary and SomVector. Neither isolates Std HashRow costs.
