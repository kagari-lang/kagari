# 08 · Object and value representation

## Status and links

**Candidate design, not shipped layout.** Integrated evidence at `5400d80c9`.
[Architecture overview](../architecture-overview.md) · [Managed memory](managed-memory.md) ·
[Value semantics](../../../spec/value-semantics.md) · [Compact witnesses](../../../spec/bytecode/conformance.md#value-products) ·
[Steps 24–26](../../value-layout.md) · [Native call design](../native-call-abi.md)

**Three independent decisions.** Change how an existing array is constructed,
where its elements live, or how a consumer carries a snapshot. [08a](value-storage.md)
owns the reference-run experiment and scalar placement; [09](managed-memory.md)
owns reservation, GC eligibility and retirement. Here test the VM cost of
transient four-field values. None requires a different heap or wider native ABI.
[07a](execution-data-model.md) owns execution storage, [01](identity-and-types.md)
identity, [14](standard-library.md) collection policy. The existing VL plan
owns sequencing and integrated gates; this proposal adds no release steps.

## Goal and non-goals

A parser returning `Result<Span, Error>` pays for transient wrappers, a sheet
of coordinates for stride and a suspended editor for retained edges. A single
word-count rule cannot optimize all three. Include interpreter-only hosts.

Keep ordinary structs and arrays shared, even empty or all-`val` objects. A
`value struct` has no identity even when boxed. Copying `(span, document)` saves
that span and shares that document; replacing the pair cannot change the saved
span, but an edit through another alias remains visible. Neither representation
supplies `Eq`, `Hash`, a deep freeze or more authority. No new surface type,
portable representation, public ABI or collection implementation is proposed.

## Key decisions and invariants

### 1. One semantic value, several representations

Bind each representation to the exact applied type, case and ordinal path.
For `old = rows[i]` followed by `rows[i] = replace(old)`, capture a logical
snapshot, not a pointer into mutable backing. A later call can change or grow
`rows`. Keep only a projection if every later use, including failure, observation
and suspension, is covered. A plain object still denotes the same object;
elide its allocation only if identity, aliasing, mutation, lifetime and all
observable operations are preserved. Two empty `Token` constructions are
still distinct. No extra first-class address or by-reference parameter.

- Follow [receiver versus projected assignment](../../../spec/value-semantics.md#value-struct-snapshots).
  If `p=(10,3)` and `f` replaces it by `(40,7)` then returns 2,
  `p=p.shifted(f())` yields `(12,3)` but `p=Point{x:f(),..p}` yields `(2,7)`.
  Evaluate in language order even if the physical store order differs. Keep
  derived comparison, hash, Debug and reflection in their specified logical
  order. Never compare padding, derive equality from bytes or reorder effects.
- A `val` or read-only view restricts access, not mutation through other
  aliases. Preserve the [mixed Pair](../../../../crates/kagari-runtime/tests/fixtures/value-roots.kgr)
  snapshots with distinct keys and the same Cell and Array. The first
  replacement must not drop the last edges; after the second, neither stale
  slot should retain them. Empty values still require bounds and occupancy.

### 2. Data ownership and lifetime

| Owner today | Proposed responsibility |
| --- | --- |
| `kagari-types` and Sema distinguish nominal applications, access and legal operations; Compact verifies independently. | **Keep** these boundaries. No source-only escape or non-null assertion in an executable. Recheck transformed operations, not compilation history. |
| `kagari-exec` derives [logical `Applications`](../../../../crates/kagari-exec/src/layout/logical.rs), storage, [VM widths](../../../../crates/kagari-exec/src/layout/frame.rs) and [transport](../../../../crates/kagari-exec/src/layout/transport.rs). Bytecode also computes [field placement](../../../../crates/kagari-bytecode/src/verify/layout.rs). | **Move** the pure `stored_field`/`StructStorage::scalar_product` rules next to Exec storage. Take checked field types and an installed layout; return bank positions and inline spans. Keep record admission, ordinals, visibility and installation evidence in Bytecode. |
| `kagari-bytecode` binds [Frame homes, stages and Access](../../../../crates/kagari-bytecode/src/verify/frame.rs) and [group actions](../../../../crates/kagari-bytecode/src/verify/groups.rs). | **Keep** residual VM placement here. Give `kagari-codegen` final native placement after rewriting; Cranelift/LLVM lower that result. Do not serialize homes or make Runtime solve SSA. |
| `kagari-runtime` selects the live supplier and consumer, converts, roots and publishes. | **Simplify** by sharing the physical construction rules for equivalent managed destinations, not by merging VM and machine banks. Keep epoch, provider, dynamic checks and failure ordering at the transfer. |

A concrete reason to move placement: [VM field access](../../../../crates/kagari-runtime/src/vm/aggregate.rs)
and [native windows](../../../../crates/kagari-bytecode/src/verify/groups/windows.rs)
both interpret `StoredField`. An inline child depends on remaining scalar-tail
space, not just its type. Use one pure rule for construction, projection,
reload comparison, [record-only types](../../../../crates/kagari-runtime/src/vm/conversion.rs)
without a linked tail plan and [reflection](../../../../crates/kagari-runtime/src/code/reflection.rs)
before filtering hidden fields. Do not grow a second layout graph or attach a
descriptor to every object. Walk shared children in dependency order, bounding
expansion, depth and arithmetic; recursive or unsupported storage stays indirect.

Keep `StoredField` for edges (slot index) and inline tails (word spans);
Product fields use byte offsets relative to the scalar origin, a scalar kind
or a shared root-free child recipe. Resolve ordinals via `Case.fields` and
`Component.first`, never by indexing `Product.fields`: a zero-word child may
be omitted, while Unit has one word but zero bytes. Bind offsets at preparation,
including hidden fields. Preserve sparse defaults; plain Point needs no extra
`StructStorage`. Runtime retains installed recipes, not compiler trees. Price
metadata and loading before retaining another projection.

**Binding and reload.** Generate deterministically from checked applications,
owner kind, exact installation evidence, target layout and fixed policy.
[Extend predecessor storage](../../../../crates/kagari-bytecode/src/patch/resolve.rs)
before projection: preserve existing indices and shared child recipes. Two
independently numbered tables can alias distinct recipes at one index. Compare
old and proposed physical encodings, per-ordinal offsets and kinds, child
recipes, stride, tags, occupancy and root geometry as well as the existing
[logical contract](../../../spec/module-activation.md#incremental-publication-contract).
Compare shared graph pairs once, not expanded trees. A reordered `u32,u32`
can preserve stride yet swap meanings. Keep existing owners fixed or reject
an incompatible patch before publication; do not migrate old objects. A new
policy needs a new installation and invalidation of dependent prepared/JIT/AOT
products, not a second ABI. A missing or mismatched required native artifact
fails admission. An old closure uses its own descriptors and capture layout;
ordinary calls use adopted slots. Linker selection, not bytes, chooses types.

### 3. Storage, transport and GC are independent

**Repeat is a constructor, not a representation.** `dst = [seed(); count()]`
evaluates seed then count exactly once. Root the snapshot across `count()`:
it can allocate, reenter, replace the source or mutate its referent. A seed
trap suppresses count; a count trap retains seed effects but no result.
Even zero needs a fresh fixed array and retention checks. Two constructions
have distinct identities. Copy the saved value into every slot: mutating a
shared Cell is visible through all copies; replacing slot zero changes only
that slot. A tuple or enum snapshot shares its contained edges too. Neither
cloning, interning empty arrays nor calling `from_fn` implements [repeat](../../../spec/value-semantics.md#repeat-arrays-and-bulk-replacement).

[08a's short run](value-storage.md#dynamic-reference-runs-construction-not-a-new-array-kind)
changes only initialization of physical Ref tails. A successful constructor
publishes a complete root, **not** an enclosing store. In `parent[i] = [x; n]`
the saved receiver survives allocation; a failing final index check preserves
prior effects and leaves the slot untouched. On success barrier the actual
parent, even if it aged during construction. A fresh child grants no exemption
for an existing parent. No generated reservation policy or partially visible
array. Scalar Product arrays and VM homes are independent of this experiment.

- **Storage.** For `Point { x: i32, y: i32 }` the [Product recipe](../../../../crates/kagari-exec/src/layout/storage/product.rs)
  gives an 8-byte element stride. A standalone compact [Fields object](../../../../crates/kagari-runtime/src/heap/storage.rs)
  on x64 needs an 8-byte header and two `u64` words: 24 bytes before the
  32-byte class charge. An inline field uses two scalar positions, not an edge.
  `Wrap<Point>` can even share Point's recipe. It still takes a different field
  path. `Product::scalar_fields` exposes flat offsets only; a nested recipe can
  be storable without qualifying for [direct access](../../../../crates/kagari-runtime/src/code/compiled/product.rs).
- **Transport.** `Layouts::select` unions alternative scalar and root widths
  separately. A tuple of two references fits the VM's three positions but
  `direct_carrier` declines two roots. Two aliases still need two initialized
  positions. Product homes currently require a `GroupLayout::Product` proof;
  actual native eligibility also needs binding and frame space. **Separate**
  that shared scalar-tail proof from the native grouping policy so changing a
  target's call budget cannot silently change VM eligibility. Keep three as a
  measured starting point, not a language limit or an element size.
- **Root word.** [`GcSlot::ptr`](../../../../crates/kagari-runtime/src/heap/storage.rs)
  skips vacancy and immediate enums. A reference-bank position is not necessarily
  a traced pointer. `None`, `Some(0)` and a vacant element are distinct. A
  [wide element](../../../../crates/kagari-runtime/src/heap/storage/arrays.rs) has eight
  payload bytes and a nonzero occupied tag; zero-stride products still need
  bounds and, in Buffer, occupancy. Never infer an active case from payload bits.

[EnumStorage::candidate](../../../../crates/kagari-bytecode/src/verify/layout.rs)
can reuse a sole object payload; Buffer additionally needs installed storage.
[Opaque field safety](../../../../crates/kagari-exec/src/abi/representation.rs) also
admits enums, which can be immediate. It is not that proof. **Defer** the
[proposed direct String](../compiler-optimization.md) until literal, short,
heap and [record](../../../../crates/kagari-runtime/src/vm/conversion.rs) paths establish a
non-null, non-immediate carrier and retain escaped literal backing across reload.
Keep target-width fallback. A present `PlayerId` can use every `u64` pattern.

### 4. Pay for an actual consumer

[VM](../../../../crates/kagari-runtime/src/vm/frame/boundary.rs) compares each
mapped argument. At a declined native entry, [one mismatch](../../../../crates/kagari-runtime/src/vm/jit/boundary.rs)
can materialize the entire grouped suffix instead of one overlapping copy.
First demonstrate a reachable partial match from a retained caller. Count packs
versus all-match and all-miss. Split only profitable runs that survive overlap,
stack growth, GC on the second conversion and cancellation.

[`Value::charge` and `pack`](../../../../crates/kagari-runtime/src/vm/frame/value.rs)
walk only the selected case. A nested scalar product is already one tail;
a tuple containing it may need a child object. [Machine `materialize`](../../../../crates/kagari-runtime/src/vm/aggregate/value.rs)
independently prices a `ProductEnum` child plus wrapper. Share the checked
batch sizing and construction for this destination, not the input decoders.
Validate the whole active input, protect its edges, admit the batch, pack
without an intervening poll and publish once. A child-only quota must fail
before allocating it. A later allocator failure must not publish a partial
result; do not promise rollback of completed effects or committed collections.

[Retirement](../../../../crates/kagari-runtime/src/vm/roots.rs) spares the output.
[Parking](../../../../crates/kagari-runtime/src/vm/parking.rs) restores by index
but traces program edges before watch-only edges. Do not drop either mapping.
Test aliases, omitted Host-ineligible watches and failed resume. No machine
address survives suspension. Preserve selected bodies and environments while
ordinary inner calls [select current code](../../../spec/module-activation.md#live-installations-and-call-selection).

### 5. Wide snapshots and escaping uses

[Installed row evidence](../../../performance/architecture/consumers.md#verify-the-representation-before-interpreting-cost):
for 1,048,576 four-field value structs the VM charged 48 MiB on a read pass
and 192 MiB on update (two reads and two replacements per row), at **both**
24- and 16-byte strides. Three-field controls and JIT traversals at either
width allocated nothing warm. These are invocation totals, not retained bytes
or proof of each site. Tuples used Ref arrays: one shared seed can suffice on
repeat while two replacements per row still allocate in both engines. Exclude
them from the Product experiment. Missing `ArrayGroup` does not imply a box.

**First execution experiment:** separate a complete scalar projection from
`GroupLayout::Product`. Derive once per eligible application from already
checked child widths and complete physical tail evidence; reuse the current
small bounded form first. Keep the [VM's own WORDS](../../../../crates/kagari-exec/src/layout/frame.rs)
and [native GROUP_WORDS](../../../../crates/kagari-exec/src/layout/transport.rs)
independent. Check unchanged small cases before testing a wider VM-only route.
Do not enlarge every [temporary Value](../../../../crates/kagari-runtime/src/vm/frame/value.rs)
or teach native calls to pass arbitrarily many arguments. Before removing
any transport proof, validate physical leaf kinds and offsets independently in
`Tail::read`. With no machine group, `Flag<bool>` followed by `i32` must still
reject `[2,8]` before commit. Constructor slots do not identify flattened leaves.

**Deferred per [roadmap](../../../implementation-roadmap.md#value-layout-and-allocation).**
Start with flat root-free four-scalar Products, not arbitrary wide values.
Hold declaration, installed stride and native eligibility fixed.

1. **Exec** derives a complete ordered scalar projection for the exact application
   and environment. **Bytecode** assigns checked `(base, 4)` scalar ranges to
   locals and stages, no root bits or new group. Reserve live ranges, overlap
   scratch and maximum outgoing spans in charged execution storage before entry.
   Use indices across growth. Keep unsupported applications managed throughout.
2. **Runtime** currently [checks occupancy then prices and boxes a read](../../../../crates/kagari-runtime/src/vm/arrays.rs#L477-L493).
   Instead check receiver, index, bounds and occupancy at that PC, decode all
   four words through the installed codec into a private range, then commit
   to the home. `old = data[i]; mutate(data); use(old)` returns saved words;
   never keep a heap slice or reload unchanged fields from the edited row.
3. Construct replacements in logical order, staging through overlap and all RHS
   effects. Check the actual destination at the store PC, then encode one full
   row without interruption. No right to mutate a field in place. A failed store
   leaves the old row, not half the new row; a later trap retains a completed edit.
4. Copy matching ranges directly; at a real managed consumer validate and pack
   once at its boundary. Never defer a required construction across an effect.
   Check transfers through `identity` in both directions. A post-entry execution
   limit is a fault, not permission to restart using managed storage.

Eligibility requires all of the following **before** any wide home is selected:

- Evaluate unsaturated demand before narrowing. Check 255/256 words, depth,
  `u32` offsets, 32-bit arithmetic, repeated children and mixed staging writers.
  Do not test saturated `Width` or consult only `NoCarrier` after machine
  `WordBudget` rejection. Decline unsupported VM projections for the entire
  application/environment, not one body: [same-image transfer](../../../../crates/kagari-runtime/src/code/selection.rs)
  can otherwise pass an empty Compact slot as a real argument. Compare VM
  domains, coordinates and cases, not optional native transport equality.
- Require range-aware construction, import, export, charging, packing, statics,
  Host results, running and [parked Watch](../../../../crates/kagari-runtime/src/vm/parking.rs).
  Never index fixed `Value` arrays past three. [Cancellable Buffer reads](../../../../crates/kagari-runtime/src/vm/native/buffer.rs)
  need charged private staging through exit checks or a prepared general path;
  cancellation after decode must not overwrite a destination. Cross grouped
  Point and ungrouped four-word rows both ways, including retained/declined
  entries. A VM range cannot be returned into a retired child's storage.
- For `p=data[i]; log=1; publish(p)` [charge actual storage](../../../spec/runtime.md#L109-L118).
  If the first real allocation is now at publication, its failure leaves `log=1`.
  Assert the fault PC and prior effects; do not move any required allocation.

**Falsifier.** First attribute allocations by PC outside timing. Compare the
same stripped traversal with managed and range homes at each fixed stride,
then cross placement independently. Predict zero per-row managed allocations
for private read **and** update, no change to retained array charge, and no
new boxes on the three-field or JIT controls. Report frame peak, dispatch,
copies, materializations and actual fault sites with a forced escape and tight
stack. Keep managed homes if the slope persists or the extra execution storage
and conversions erase the application win. A smaller repeat is not evidence.

**Durable uses.**

- Generic `Wrap<T>` uses the exact substituted type. An interface retains its
  checked application, witness and concrete receiver, not a raw byte slice.
  Avoid a private box only with proved target, receiver and lifetime; crossing
  an actual dynamic boundary still owes the checked representation. Keep string
  value semantics, UTF-8 checks and backing lifetime independent of slots.
- Closure captures preserve snapshots or shared writable cells. An escaping
  value must no longer depend on temporary frame positions. Do not flatten a
  scoped capability into durable storage. Keep checked Host roots and record
  contracts. A retained result uses supplier descriptors for construction and
  the actual destination's layout for conversion, including a private machine
  caller with no VM predecessor. Follow [07](execution-engine.md) on failure.

### 6. What the evidence rules out

**Reject** retiring VM spans on JIT parity alone [as in A4](../compiler-optimization.md).
[Earlier `advance(1024)`](../../../performance/values.md#value-transfer-consolidation-results)
still allocated 2,053 VM objects versus four JIT. Conversely, unpacking across
[`identity` raised 30,000 to 40,000](../../../performance/values.md#real-calls).
If both sides need a managed value, retain it before VM import clears its cell.

**Defer** blanket [scalar packing](../gc-heap-and-collections.md). On x64
[SomVector](../../../../benchmarks/suites/awfy/som/vector.kgr) has a reference and
two `i32`s: 32 → 24 raw bytes still costs 32. Compare a class transition first.
Like [Swift](https://github.com/swiftlang/swift/blob/swift-6.0.3-RELEASE/docs/ABI/TypeLayout.rst),
distinguish size, stride and spare states; retain Kagari's vacancy and root rules.

## Remaining steps and acceptance

1. `uv run python benchmarks/tools/architecture_models.py 08` checks slot
   coverage, layout, nested copy and mixed IDs, not execution or GC. Extend
   [repeat tests](../../../../crates/kagari-runtime/src/vm/tests/mutations.rs#L142-L275)
   from scalar failure to physical Ref: expect log `12` even at zero, on a
   collecting miss, `ArrayTooLong` at 2³², quota refusal and injected allocation
   failure. Check the exact PC, old destination, staged roots and retry. Cross
   [Host rejection](../../../../crates/kagari-runtime/src/vm/tests/host.rs#L637-L674)
   with zero and overflow; prove first-fault order, no duplicate effects and
   no new root on failure. Test fresh empties and shared mutable identity.
2. Preserve [snapshot and commit order](../../../spec/value-semantics.md#value-struct-snapshots):
   a receiver is saved before arguments; a projected destination is resolved at
   commit. Check [shared edges and failed stores](../../../../crates/kagari-runtime/src/vm/tests/products.rs)
   and the [cold static](../../../../crates/kagari-runtime/src/vm/tests/statics.rs) that visits the store twice but constructs once.
3. Require [independent Compact rewriting](../../../../crates/kagari-bytecode/src/verify/tests/value_products.rs),
   32-bit consumption, malformed [group replies](../../../../crates/kagari-runtime/src/vm/tests/jit/groups.rs),
   running and [parked Watch](../../../../crates/kagari-runtime/src/vm/tests/async_execution/debugger.rs),
   reentry, traps and release after the last root. Check exact values, epochs,
   original destinations and cleanup on VM, actual JIT and supported LLVM paths.
4. Apply [paired gates](../../value-layout.md#measurement-gates) on identical stripped
   inputs, with and without expansion. Separate load, warm execution, helper
   traffic, object slope, retained bytes, roots and spills. Require no new
   per-item allocation on direct controls and a repeatable application gain.
   Eliminate private temporaries first; reprice survivors before changing GC.
