# 08 · Object and value representation

## Status and links

**Candidate design, not shipped layout.** Source baseline `abde5a652`.
[Architecture overview](../architecture-overview.md) · [Managed memory](managed-memory.md) ·
[Value semantics](../../../spec/value-semantics.md) · [Compact witnesses](../../../spec/bytecode/conformance.md#value-products) ·
[Steps 24–26](../../value-layout.md) · [Native call design](../native-call-abi.md)

**Decision to test:** choose storage per installed owner and transport per use.
Prioritize removing temporary wrappers; independently compare field order for
surviving scalar arrays. Do not activate ordinary object packing, change W6 or
widen all calls on [standalone results](../../../performance/values.md#independent-scalar-layout-controls).
[08a](value-storage.md) owns field order and mixed-array geometry.
[07a](execution-data-model.md) owns execution storage, [01](identity-and-types.md)
identity, [14](standard-library.md) collection policy. The existing VL plan
owns sequencing and integrated gates; this proposal adds no release steps.

## Goal and non-goals

A parser should be able to return `Result<Span, Error>`, a spreadsheet to retain
millions of coordinates and an editor to suspend a closure over a document without
requiring users to know which values fit in registers. The parser cares about
transient wrappers, the sheet about stride, the editor about retained edges. A
single word-count rule cannot optimize all three. Include interpreter-only hosts.

Keep ordinary structs and arrays shared, even empty or all-`val` objects. A
`value struct` has no identity even when boxed. Copying `(span, document)` saves
that span and shares that document; replacing the pair cannot change the saved
span, but an edit through another alias remains visible. Neither representation
supplies `Eq`, `Hash`, a deep freeze or more authority. No new surface type,
portable representation, public ABI or collection implementation is proposed.

## Key decisions and invariants

### 1. One semantic value, several representations

```text
exact applied type + case + ordinal path               (immutable facts)
               ├── owning storage: fields, element, capture, parked state
               ├── VM positions: roots, scalar words, staging
               └── machine uses: private computation, calls, exits
                  actual producer → checked handoff → actual destination
```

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
reload comparison, [DTO-only types](../../../../crates/kagari-runtime/src/vm/dto.rs)
without a linked tail plan and [reflection](../../../../crates/kagari-runtime/src/code/reflection.rs)
before filtering hidden fields. Do not grow a second layout graph or attach a
descriptor to every object. Walk shared children in dependency order, bounding
expansion, depth and arithmetic; recursive or unsupported storage stays indirect.

Use the existing dependency-ordered graph, not a parallel type universe.
Conceptual Rust shapes below replace the relevant placement decisions, not
all containers. Names denote private roles, not new portable records.

```rust,ignore
// Existing Applications row: logical fields stay in declaration order.
struct Component { ty: Ty, kind: Kind, first: Demand, demand: Demand }

// Candidate, stored once per applicable physical owner, never per instance.
struct Placement {
    refs: usize,
    scalar_extent: usize,
    alignment: usize,
    fields: Box<[Home]>, // indexed by logical ordinal, including hidden fields
}

enum Home {
    Edge { slot: usize },
    Scalar { byte: usize, kind: ArrayKind },
    Child { byte: usize, recipe: Arc<Product> },
    InlineWords { first: usize, width: InlineField },
}
```

`scalar_extent` counts padded bytes relative to a separate scalar origin;
`Edge` counts slots and `InlineWords` counts machine words in the existing
word tail only. Only root-free children get `Child`. `Scalar` here denotes
actual scalar kinds, never `Ref` or `Product`. Keep existing compact Product
fields for arrays and `StoredField` for word owners. Resolve ordinals through
`Case.fields` and `Component.first`, never index `Product.fields` by ordinal:
a zero-word child can be omitted, while Unit has a word but zero bytes.
The sketch is a union of
roles, **not** a new array of fat enums alongside both. Preserve sparse tables
when default placement suffices. Share pure placement calculation in Exec,
not the verifier's visibility checks. Plain Point needs no `StructStorage` just
for the default proof. Bind hot offsets at preparation, never
look up a field name per operation. Runtime keeps installed recipes while
used, not compiler trees or borrowed graph nodes. Measure table bytes and
load costs before retaining any additional projection.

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
heap and [DTO](../../../../crates/kagari-runtime/src/vm/dto.rs) paths establish a
non-null, non-immediate carrier and retain escaped literal backing across reload.
Keep target-width fallback. A present `PlayerId` can use every `u64` pattern.

### 4. Pay for an actual consumer

[VM `prepare_arguments`](../../../../crates/kagari-runtime/src/vm/frame/boundary.rs)
compares each mapped argument after selection. In contrast, on a declined
[native entry](../../../../crates/kagari-runtime/src/vm/jit/call.rs),
[`matching_inputs`](../../../../crates/kagari-runtime/src/vm/jit/boundary.rs) uses
`all`: one incompatible home makes `adapt_arguments` materialize the entire
grouped suffix. This buys one overlapping `copy_within` on a match. It does
**not** establish how often partial matches occur. Try a retained caller with
two groups, one matching Point and one incompatible home; first demonstrate a
reachable mismatch. Count packs and charges versus all-match and all-miss.
Only split profitable runs if staging survives overlap, stack growth, GC on
the second conversion and cancellation. Otherwise keep the contiguous path.

[`Value::charge` and `pack`](../../../../crates/kagari-runtime/src/vm/frame/value.rs)
walk only the selected case. A nested scalar product is already one tail;
a tuple containing it may need a child object. [Machine `materialize`](../../../../crates/kagari-runtime/src/vm/aggregate/value.rs)
independently prices a `ProductEnum` child plus wrapper. Share the checked
batch sizing and construction for this destination, not the input decoders.
Validate the whole active input, protect its edges, admit the batch, pack
without an intervening poll and publish once. A child-only quota must fail
before allocating it. A later allocator failure must not publish a partial
result; do not promise rollback of completed effects or committed collections.

[Root retirement](../../../../crates/kagari-runtime/src/vm/roots.rs) consumes a
publication once and spares the output. [Parking](../../../../crates/kagari-runtime/src/vm/parking.rs)
keeps indexed `ParkedRef` copies for restore and a rooted aggregate for tracing;
`root_refs` orders program edges before watch-only edges, unlike the saved index
order. Dropping either copy is not a deduplication. Compare indices into one
traced owner against current restore cost, including omitted Host-ineligible
watches, repeated aliases, scalar prefix bytes and failed resume. No machine
address survives suspension. Preserve selected bodies and environments while
ordinary inner calls [select current code](../../../spec/module-activation.md#live-installations-and-call-selection).

### 5. Wide snapshots and escaping uses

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
For a root-free wide `Particle`, try a verified VM scalar range `(base, width)`
in charged frame storage instead of constructing a managed object at each read.
Keep one canonical VM layout per application/environment. Reserve all live
ranges and maximum outgoing extents before entry. Store indices across growth;
copy from the installed element codec into the snapshot, not a borrowed heap
slice. `old = data[i]; mutate(data); use(old)` must read the saved words. No
lazy reread after an unknown call. A later optimization can keep just `x,vx`
for a proven private update only if all other fields come from the correct
snapshot and no alias can observe partial replacement. Replacing in place is
not a field mutation permission. Measure copies and frame pressure against
current managed storage, including `identity` in both directions. Keep managed
fallback for unsupported shapes; a real post-entry limit fault is not a miss.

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
  Never slice fixed `Value` arrays at seven. [Cancellable Buffer reads](../../../../crates/kagari-runtime/src/vm/native/buffer.rs)
  need charged private staging through exit checks or a prepared general path;
  cancellation after decode must not overwrite a destination. Cross grouped
  Point and ungrouped Particle in both directions, including retained/declined
  entries. A VM range cannot be returned into a retired child's storage.
- For `p=data[i]; log=1; publish(p)` test low quotas. Preserve required
  construction at its operation; eliminated temporaries incur no synthetic
  charge. If the first real allocation is now at publication, its failure
  leaves `log=1`. Assert actual fault sites and prior effects separately from
  the change in allocation slope. Do not move a required failure across effects.

**Durable uses.**

- Generic `Wrap<T>` uses the exact substituted type. An interface retains its
  checked application, witness and concrete receiver, not a raw byte slice.
  Avoid a private box only with proved target, receiver and lifetime; crossing
  an actual dynamic boundary still owes the checked representation. Keep string
  value semantics, UTF-8 checks and backing lifetime independent of slots.
- Closure captures preserve snapshots or shared writable cells. An escaping
  value must no longer depend on temporary frame positions. Do not flatten a
  scoped capability into durable storage. Keep checked Host roots and DTO
  contracts. A retained result uses supplier descriptors for construction and
  the actual destination's layout for conversion, including a private machine
  caller with no VM predecessor. Follow [07](execution-engine.md) on failure.

### 6. What the evidence rules out

**Reject** retiring VM spans on JIT scalar replacement parity alone, as in
[A4](../compiler-optimization.md). [Historical Windows work counts](../../../performance/values.md#value-transfer-consolidation-results)
show `nested(1024)` falling from 1,025 objects to zero on both engines, but
`advance(1024)` still at 2,053 VM versus four JIT. Conversely, unpacking an
already stored value across `identity` [raised 30,000 objects to 40,000](../../../performance/values.md#real-calls).
These are controls, not current speed estimates. A managed handoff when both
ends already need it requires explicit retention before VM import clears the
cell. Measure dispatch and frame bytes even at zero boxes.

**Defer** blanket [scalar packing](../gc-heap-and-collections.md). On x64
[SomVector](../../../../benchmarks/suites/awfy/som/vector.kgr) has a reference and
two `i32`s: 32 → 24 raw bytes still costs 32. Compare an intervening size class
and a long-lived many-field case first. [HotSpot's field builder](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/classfile/fieldLayoutBuilder.cpp)
groups fields with reference maps; Kagari already splits traced tails. Borrow
[Swift's size/stride and spare-state distinction](https://github.com/swiftlang/swift/blob/swift-6.0.3-RELEASE/docs/ABI/TypeLayout.rst),
not its ABI: vacancy, exact roots and installed layout continuity still apply.

## Remaining steps and acceptance

1. Run the independent model (`value_layout.rs`) with
   `rustc --edition 2024 --test -D warnings benchmarks/tools/value_layout.rs -o target/value_layout_tests.exe`
   then `target/value_layout_tests.exe`. Check offsets, aligned extents, nested
   copy and mixed slot ownership. This is not an implementation of GC, type
   checks, codegen or hot reload. [Measurements](../../../performance/values.md#independent-scalar-layout-controls)
   separate layout-only evidence from actual engine work.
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
