# 08a · Field order and array storage

## Status and links

Candidate for [08](object-and-value-model.md). Evidence at `5400d80c9`:
[dynamic construction](../../../performance/architecture/native.md#controlled-construction-and-fill),
[installed scalar rows](../../../performance/architecture/consumers.md#verify-the-representation-before-interpreting-cost),
[standalone controls](../../../performance/values.md#independent-scalar-layout-controls),
[GC review](managed-memory.md) and [VL4 gates](../../value-layout.md#vl4-persistent-storage-and-compositional-niches).
No change to installed layouts or current priorities.

## Goal and non-goals

Change how a private reference run is initialized **without changing storage**.
Independently test scalar placement **without changing transport**: ordinary
word tails (A), declared natural-width elements (B), grouped elements (C) and
child flattening (D). No bit packing, allocator redesign, published ABI, raw
Rust layout exposure or change to Host authority.

## Key decisions and invariants

### Dynamic reference runs: construction, not a new array kind

[Storage](../../../../benchmarks/suites/awfy/micro/storage.kgr) has two different
sites. Per tree, 4,096 leaves repeat `Tree::Empty` with a runtime count 1–10;
1,365 internal nodes construct a **literal** of length four and later install
recursive results. [At full size](../../../performance/architecture/native.md#L215-L225)
only 18,992 of 4,096,000 repeats reached the slow effect. No individual blocks.
The [41.7% sampled group](../../../performance/architecture/native.md#independent-stacks-on-the-ordinary-worker)
includes reservation and return, not just writes. In the escaping ring, width
four literal/repeat time was 0.612 at equal charge, but the literal also changed
supply path, code and misses. Neither number predicts a fill-only speedup.

**Current split.** [Cranelift](../../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs#L76-L101)
uses locals, not a literal window. A physical `Ref` can enter the
[Runtime leaf](../../../../crates/kagari-runtime/src/vm/jit.rs#L827-L837):
[`try_repeat_ref`](../../../../crates/kagari-runtime/src/heap/arrays.rs#L103-L141)
checks count and non-vacancy, derives layout, claims existing storage and
returns a **finished** array. [Page fill](../../../../crates/kagari-runtime/src/heap/storage/arrays.rs#L161-L237)
already writes whole slots: first/middle/last for 1–3 and overlapping groups
of four otherwise. Length five can issue eight logical slot writes. Large
arrays use slice fill and a cleared card tail. Count actual emitted stores
separately from required bytes. A literal's fixed reservation is not this leaf.

**Converged decision (cancelled `reserve_repeat_ref` callback).** Replacing
`repeat_ref` with a separate `extern "C" reserve_repeat_ref` that lends an
uninitialized tail across the C ABI was tested in a Cranelift 0.139.1 Release
prototype on Storage's depth-7 tree and yielded only ~0.7% total speedup with
+50% code growth. The prototype retained the C-ABI call, `catch_unwind`,
`renew_leaf`, class lookup and 128 B rounding on lengths 8–10. Isolating the
cost of the ABI crossing requires an equal-charge control. **Cancel the
`reserve_repeat_ref` uninitialized-tail C-ABI contract.** Keep the existing
finished Runtime leaf as fallback, and pursue inline JIT dynamic allocation in
[Topic 2 Stage 2](../gc-heap-and-collections.md#stage-2--core-allocation-competition-json-stringslice-and-streamlined-pacing)
(comparing enhanced W6 inline class dispatch + 80/96 B classes against full
non-moving Immix 32 KiB bump blocks, both using the binary 8/4/2/1 fill below).

The preflight, aliasing, initialization-completeness and binary-fill invariants
below remain the reference contract for any inline dynamic `repeat_ref` lowering:

```text
clean miss before canonical preflight → ordinary repeat, including its poll
clean miss after preflight consumed   → same request's post-poll continuation
short claim → header ready → initialize exactly n slots → install root → end scope
stopped → Runtime cleanup, never a retry
```

1. **Before admission.** [08](object-and-value-model.md#3-storage-transport-and-gc-are-independent)
   owns the snapshot. Bytecode proves the local types; shared codegen binds
   the exact installed physical kind, live inputs and result home after rewrites.
   Require one storable non-vacant `GcSlot`, current Host exclusion, supported
   target and a prevalidated, infallible finish. Tagged immediates count; a
   logical `ArrayRepeatRef` with Product, packed or Wide backing does not.
   Test the short bound on the full `u64` **before** requesting a claim.
   No count speculation before its effects, truncation, stale bank address,
   or cutover from `from_fn`, an explicit literal or a published `fill`.
2. **Reserve.** [09 Runtime](managed-memory.md) alone owns GC eligibility,
   revocation, quota and retirement; generated fast paths consume only the
   active machine credit and checked `ArrayLayout` / extent against the current
   ceiling (not a cached bound). Preserve W6's existing geometry invariants
   when comparing controls (no page attachment, cross-repeat lease or assumed
   nursery on fast hits); in [Topic 2 Stage 2](../gc-heap-and-collections.md#stage-2--core-allocation-competition-json-stringslice-and-streamlined-pacing),
   Arm A extends W6's inline class table with 80/96 B classes while Arm B uses
   non-moving Immix 32 KiB bump blocks — both without a C-ABI Runtime leaf call
   on fast hits. Unavailable proof, revoked permission, class/line miss or an
   individual allocation takes the clean miss path and consumes neither slot
   nor charge. On a hit, charge exact bytes once, write the ordinary header,
   derive the tail from checked [Exec geometry](../../../../crates/kagari-exec/src/heap.rs)
   and allow no second lookup or fallible register-to-root conversion before
   fill completes.
3. **Initialize.** Compare a generated straight-line sequence for `0 ≤ n < 16`
   (four guarded groups, not a validity limit). For widths 8, 4, 2, 1 in order,
   if the bit is set, write that many copies of the saved slot at the cursor
   and advance. The prefix equals the sum of processed bits, never exceeds n,
   and ends at n. Five writes for five, none for zero. Preserve provenance and
   tags; no byte splat, integer reconstruction or overrun into class slack.
   Lengths outside the experiment keep today's leaf or general operation.
4. **Publish.** From successful claim through the destination root store:
   no call out, poll, allocation, unwind, reentry, deopt, trap or fallback.
   On any fallback leaf or refill return, renew writable access **last** after
   conflicting projections (fast inline Stage 2 hits stay entirely inside
   generated code without a C-ABI leaf return). Check emitted control flow and
   clobbers, not just source annotations. No escaped address or partial object in a root map.
   If this cannot be guaranteed, keep initialization inside Runtime. Freshness
   ends at a possible collection; subsequent writes into an old ring or parent
   use ordinary barriers. Do not fuse them with construction.
5. **Clean misses.** Before preflight use the original [repeat effect](../../../../crates/kagari-runtime/src/vm/arrays.rs#L354-L439):
   narrow `u64` before Host rejection, check even zero, preserve the [poll](../../../../crates/kagari-runtime/src/heap/arrays.rs#L227-L246)
   before target layout failure and price large tails including cards. Under
   [09 H2](managed-memory.md#p0--h2-schedule-an-operation-then-exercise-its-real-claim),
   **even an unselected probe that advances the ordinal consumes preflight**.
   A preview without advance does not: complete rooted preflight first. After
   either consumption, a miss goes only to the same invocation/PC/request's
   post-poll path. Still check actual charge, storage and binding; never poll
   or advance twice. Carry this fact on the immediate edge only. If the split
   cannot be lowered, use the unsplit effect before probing. A [stopped leaf](../../../../crates/kagari-runtime/src/vm/jit.rs#L906-L921)
   can return null; [check stopped state](../../../../crates/kagari-runtime/src/vm/jit.rs#L749-L752)
   before recovery. No retry after failure or claim.
6. **Pre-point restoration.** Before a rooted transfer publish pending callers,
   staged windows, live old destination and **last-use seed** at the repeat PC,
   even if absent from the continuation map. Save the count too. After preflight
   [restore from updated homes](execution-data-model.md#token-stop), including
   every alias and the seed, reload bases and recheck dynamic guards before the
   actual claim. No stale register, derived address or reevaluation. Preserve
   the seed through fill or post-poll construction, consume no argument window,
   and retire last uses only after final consumption. On fault restore surviving
   homes for cleanup without overwriting the old result.

[HotSpot's array initializer](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/shared/memAllocator.cpp#L383-L421)
sets length before publishing a parsable class to concurrent GC. Borrow the
visibility invariant, not the release store or zeroing policy. Kagari can
write a header first only because no observer can enter the private interval.

### 1. Physical order is not declaration order

**First storage experiment: scalar Product elements only.** Use the
[existing recipe](../../../../crates/kagari-exec/src/layout/storage/product.rs)
and replace only offset assignment. Keep `fields` in logical order. With
`u8,u64,u8,u32` the current offsets are `0,8,16,20`, stride 24. Candidate
C gives `12,0,13,8`, stride 16. Field 0 is still the first operand, now at
byte 12. [Direct code](../../../../crates/kagari-codegen/src/compact/physical/access.rs)
zips logical IDs with offsets; do not sort that zip by address. Four fields
are a storage control, **not** proof of three-word grouped calls. Include
`u8,u64,u8` (offsets `0,8,16 → 8,0,9`, stride `24 → 16`) on actual grouped
paths. Check [repeat separately](../../../../crates/kagari-bytecode/src/verify/groups/analysis.rs):
`Wrap<Point>` can share flat get/set offsets without admitting grouped repeat.

[Rust's field layout](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_abi/src/layout.rs#L1298-L1383)
separates a placement permutation from field identity. Exec needs offsets
in logical traversal order, not a second map or one entry per source field.

1. Resolve children first. Keep aligned child layouts intact. Omit zero-word
   children but retain logical members; Unit consumes a word, not bytes. Keep
   single-child sharing and the indirect fallback for other nested nonempty
   word spans of stride zero. For widths/alignments 8,4,2,1 use stable buckets
   by decreasing **alignment**, ties by ordinal. For each bucket compute its
   checked starting offset then assign in ordinal order. Pad to the required
   owner alignment, with checked size, array multiplication and metadata.
   Use linear passes over direct children, no global flattening. Check target
   bounds before narrowing offsets (including backend displacement limits).
2. Compare both orders with the **same already-selected children**. On equal
   stride keep declared placement; a smaller child can still move later fields.
   Hold the policy fixed in an installation. A scalar-only flat row already
   sorted by alignment reaches the aligned sum lower bound. Do not promise
   optimal packing for arbitrary layouts. No bit-field sharing. Preserve signed
   extension, valid bool/Unicode domains and exact floating bits. Initialize
   any padding exposed as bytes. Never read across a neighbor for a narrow store.
3. **Defer D** (reusing child padding). For `A=(u64,u8)` embedded in `(A,u32)`,
   C keeps a 16-byte child plus tail, stride 24. D gets 16 at `0,8,12`;
   copying a standalone child into that parent overwrites the counter in its
   padding. Reversing A to `(u8,u64)` yields D offsets `12,0,8`; even a read
   at the child's standalone offsets would be wrong. A flattened row must
   prefer an intact child if flattening itself saves no space. Require explicit
   child projection and reconstruction in both directions,
   bounded by actual demand, before considering this. A single-child wrapper
   sharing a recipe is not this transformation.
4. **Ordinary Fields stay word-based.** [VL4](../../value-layout.md#vl4-compact-scalar-fields-in-ordinary-structs)
   is deferred. If revisited, group only the scalar tail after the existing
   reference prefix. Reprice standard and extended headers. Replace all word
   projections including `scalar_product`, `FieldGroup`, Guard, DTO, reflection,
   direct stores and ARM64 paths coherently; an independent narrow store must not
   clobber a neighbor. Keep layouts for opaque Host state outside this policy.
   The [Go and HotSpot comparison](../../value-layout.md#vl4-compact-scalar-fields-in-ordinary-structs)
   motivates a declared-order control versus grouped placement, not a C ABI.

### 2. Mixed elements are a separate GC decision

**Not eligible today.** [Product arrays](../../../../crates/kagari-runtime/src/heap/storage/arrays.rs)
store stride and Buffer policy, not tracing metadata. The [header scanner](../../../../crates/kagari-runtime/src/heap/storage.rs)
treats non-Ref arrays as rootless. Never add pointer bytes to that recipe.
Compare managed elements (control), interleaved rows with a repeated reference
map, and a **single allocation with separate regions** for fixed-shape snapshots:

```text
mixed backing: header + geometry | N × R slots | N × S bytes | occupancy? | cards?
TextSpan:      slot[i] = document, scalar[i] = (start, end), R=1, S=8
```

- First candidate only: nonrecursive, fixed, unconditional references plus
  scalar leaves. No unions, opaque Host loans or variable maps. `R` counts
  physical homes, not distinct identities. Keep existing fallback when proof
  or target bounds are missing. Tracing needs a distinct internal kind with
  self-contained geometry: checked capacity N, roots per row R, scalar stride
  S and Buffer flag. Derive aligned region starts and allocation extent from
  those counts. Select page versus individual allocation before adding cards;
  charge all metadata and padding. Discovery (`first_visit`/`ref_shape`),
  incremental slices, dirty cards, Host traversal and an independent physical
  edge oracle must cover the same `N × R` slots. Do not reuse generated card
  addresses based on `HEADER + N × 8`. No lookup in current code to free or
  trace old backing. Scalar-only arrays keep their format. No new wire kind.
- Preserve fixed array Host restrictions on direct and tuple-transparent
  values. [Buffer admission](../../../../crates/kagari-runtime/src/vm/native/buffer.rs)
  currently gates graph checks on physical `Ref`. Include mixed owners;
  retain the original transparent checks and [reachable checks](../../../../crates/kagari-runtime/src/vm/host.rs)
  and their fault order. Reject a hidden scoped capability before shifting
  on insertion. Recheck at park after alias mutation, not just on insertion.
- For slot `i*R+j` use a proper `GcSlot`, never integer bytes. Initialize to
  null before exposure. Buffer occupancy is independent of null and `None`.
  For `Array::from_fn` protect initialized rows and the in-flight result through
  callbacks; no consumer reads an unfinished row. Zero vacant or abandoned
  edges. An overlapping copy preserves source-only slots and vacancies;
  removal retires the duplicate tail. [Buffer.to_array](../../../spec/builtins.md#backing-storage-and-guards)
  validates count and the occupied prefix before allocation; allow holes
  beyond it. Preserve chunked validation and copy polls.
- Validate and stage the snapshot before commit. Resolve the destination at
  the specified time, recheck access, bounds and backing; move both regions
  and occupancy with overlap-safe direction. No fault, callback or poll between
  partial writes. Apply [W6 barriers](../../../architecture/gc.md#arrays-and-generated-stores)
  to the actual parent and union of destination **slot** ranges, not logical
  row numbers. Dirty even a queued old parent, including both sides of swaps
  and partial cards. Pure retirement introduces no edge; do not charge a new
  barrier for it. A failed log append forces full recovery, never replay. Fresh
  initialization stops being exempt at a possible collection. On growth the
  Script collection protects its new Buffer before swapping; remember the
  owner too. Preserve existing polls, not new polls inside ordinary moves.

## Remaining steps and acceptance

### Construction controls

1. Compare three builds on identical dynamic inputs and the same Runtime
   admission: current leaf; same leaf with the exact binary fill; same binary
   fill generated after the scoped handoff. The second isolates store policy,
   the third changes placement and return bookkeeping, **not** the number of
   claims. Keep the cheaper safe helper if generated code adds no net benefit.
   Separately run both fill kernels on preexisting private scratch with checked
   canaries and consumed results, no claim, publication or live heap writes.
   This prices stores only. Never subtract that time as an allocator estimate.
2. Replay the [escaping ring](../../../../benchmarks/tools/architecture_cases/fill.kgr)
   with 131,072 replacements and 1,024 retained arrays. Keep literals as shape
   controls. Add opaque varying lengths, 0–16, both sides of class boundaries
   including 7/8, the last page size and first individual case, and 1,025.
   Cross immediate and shared mutable seeds, old retained parents and tight
   quota. Verify each length, edge and alias, not only the sum. Force an empty
   class, last bit, revoked ceiling, collecting miss, full recovery and a failed
   replacement. Check [heap witnesses](../../../../crates/kagari-runtime/src/heap/arrays/tests.rs#L544-L589),
   [staged JIT roots](../../../../crates/kagari-runtime/src/vm/tests/jit_roots.rs)
   and the [08 failure cases](object-and-value-model.md#remaining-steps-and-acceptance).
3. Return to **unchanged** Storage: same RNG sequence, recursion, body expansion,
   literal parents, child writes, 5,461 nodes per tree and full result. Check
   site counts and machine route; a separate diagnostic escape may verify tree
   contents but is not the score. [Java's lower-byte loop](../../../performance/architecture/native.md#storage-falsification-on-the-reference-side)
   lost and recursive inlining moved the two variants in opposite directions.
   Do not attribute a changed call graph to fill. Include a held-out non-tree
   application retaining shared rows. Count attempts by length/class, hits,
   class exhaustion vs ceiling misses, slow effects, emitted stores, charge,
   polls, collections and code bytes separately from paired warm runs. Require
   matching object counts, charge and admission under controlled pressure,
   repeatable gains beyond A/A noise on real jobs and no setup or tail loss.
   Reject scratch-only gains, helper disappearance in samples or shifted GC.
4. Force a pre-probe miss, an unselected consumed miss and a selected rooted
   return with both a hit and a frozen-page miss. Require one ordinal per
   reached H2 preflight, one charge on success, exact sole-seed and staged-alias
   writeback, unchanged destination on refusal and release after the last root.
   Check actual post-return writes. Swap callback identities or omit a fill arm
   in a negative control: reject before execution, never inspect an unfinished tail.

### Placement controls

1. Run `value_layout.rs` per [08](object-and-value-model.md#remaining-steps-and-acceptance).
   It checks bounded fill coverage, stable sorting rather than buckets, one
   opened prefix in D and IDs for mixed slots, not GC or generated code.
2. **Exec** replaces only Product offset selection. **Bytecode** binds the
   unchanged ordinal and group proofs; **Runtime and codegen** consume those
   offsets for literal, repeat, get/set, Buffer, bulk copy and direct access.
   Use the same stripped bytes and source in separate B/C installations. Do
   not toggle under existing owners. Compare predecessor mappings on reload,
   including equal stride with different offsets. Reject stale native products.
   Check `(Empty,Unit,u32)` (three ordinals, two words, four bytes), wrappers,
   signed leaves, NaN payloads, ties, overflow and 32-bit fallback. Use an
   independent per-field byte oracle and guards on adjacent rows: two wrong
   codecs can round-trip. Preserve [failed store effects](../../../../crates/kagari-runtime/src/vm/tests/products.rs#L84-L132).
3. [Source-order controls](../../../performance/architecture/consumers.md#what-changed-in-real-warm-jit-execution)
   changed operands and code too. Predict 8 MiB less payload per 1,048,576
   interleaved rows, unchanged transport and no change on dense/tie rows.
   Measure repeat, sequential read, permutation and alias update separately at
   4,096 and 1,048,576 on VM and confirmed native routes. The large scatter
   win did not extend to small three-field scatter or large updates. Keep B
   without repeatable application gain; never credit VM box removal to C.
4. [Quota control](../../../performance/architecture/consumers.md#does-this-affect-what-a-program-can-admit):
   replace 786,432 live rows by 1,048,576. At 40 MiB, predict B fails (18+24
   MiB payload alone), C fits (12+16) under the measured conditions. At 20 MiB
   both replacements fail but C fits cold; at 52 both fit. Check exact charge
   with overhead, repeat PC, `ResourceLimitExceeded`, every old row via aliases
   on failure and a smaller retry. Do not free the old owner to meet a limit.
5. Before mixed admission, test R=3, row 21 spanning slots 63–65; put the only
   young edge at 64, old parent already queued for card 0. Require survival at
   Minor then reclamation after release and a successful full trace without
   remaining roots. Repeat with promotion in `from_fn` and both overlap directions.
   Separately inject log failure for an **unqueued** old parent and require
   full recovery to reset even its unlogged dirty cards. Close
   [GC H1/H2](../../../review/gc.md#high-priority) before trusting stress coverage.
   Measure sparse occupancy, aliases, scan bytes, card traffic, cache locality
   and growth peaks. Keep managed elements absent end-to-end proof.
