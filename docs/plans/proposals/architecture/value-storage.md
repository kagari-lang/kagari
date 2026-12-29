# 08a · Field order and array storage

## Status and links

Candidate for [08](object-and-value-model.md) against `abde5a652`. See the
[layout controls](../../../performance/values.md#independent-scalar-layout-controls),
[GC review](managed-memory.md) and [VL4 gates](../../value-layout.md#vl4-persistent-storage-and-compositional-niches).
No change to installed layouts or current priorities.

## Goal and non-goals

Keep source order a semantic choice, not a memory tuning API. Separate
ordinary word tails (A), declared natural-width elements (B), grouped elements
(C) and child flattening (D). No bit packing, allocator redesign, published
ABI, raw Rust layout exposure or change to Host authority.

## Key decisions and invariants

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

1. Resolve children first. Keep aligned child layouts intact, skip zero-byte
   storage without deleting logical members, preserve current zero-stride and
   indirect fallbacks. For scalar widths/alignments 8,4,2,1 use stable buckets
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

1. Run the standalone model (`value_layout.rs`)
   per [08](object-and-value-model.md#remaining-steps-and-acceptance). It uses
   stable sorting instead of buckets, opens exactly one prefix in D and models
   only IDs and payload sizes for mixed slots. It does not pick D over C in
   production or prove GC. Compare B/C first in independent installations.
2. Check `(Empty,Unit,u32)` (three ordinals, two words, four payload bytes),
   multiple widths and orders, wrapper get/set vs repeat, stride ties, same
   stride with changed offsets, checked overflow and source-free reload. Include
   both VM and real native consumers. Retain B absent net application benefit.
3. Before mixed admission, test R=3, row 21 spanning slots 63–65; put the only
   young edge at 64, old parent already queued for card 0. Require survival at
   Minor then reclamation after release and a successful full trace without
   remaining roots. Repeat with promotion in `from_fn` and both overlap directions.
   Separately inject log failure for an **unqueued** old parent and require
   full recovery to reset even its unlogged dirty cards. Close
   [GC H1/H2](../../../review/gc.md#high-priority) before trusting stress coverage.
   Measure sparse occupancy, aliases, scan bytes, card traffic, cache locality
   and growth peaks. Keep managed elements absent end-to-end proof.
