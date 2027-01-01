# 01 · Identity, type system and executable contracts

## Status and links

**Candidate, not a change to language or ABI.** Baseline `abde5a652`.
[Overview](../architecture-overview.md) · [Current identity ownership](../../../architecture.md#definition-identity-ownership) ·
[Traits](../../../spec/traits.md) · [Compact records](../../../spec/bytecode/records.md) ·
[Patch authority](../../../spec/bytecode/patches.md#authority) · [Live calls](../../../spec/module-activation.md#live-installations-and-call-selection).

**Decision to test (converged P1b in [Topic 5](../compact-bytecode-slimming.md)):**
carry the existing structural `Ty` through Runtime's aggregate index instead of
reconstructing a second key, and clarify the generic-evidence wording in
`docs/spec/traits.md` (P0). Keep membership in one verified graph,
representation in one layout environment and authority at the operation that
needs it. Do not introduce a global interner, a type registry shared by
installations or a general Host-reachability flag.

[05](build-and-incremental.md) owns capture and retry, [02](frontend-and-semantics.md) semantic answers, [03](compiler-and-mir.md)
specialization, [04](bytecode-and-verification.md) admission, [06](linking-and-code-management.md)
publication, [08](object-and-value-model.md) representation and [13](host-and-sdk.md)
adapters. This review specifies which answers can cross those boundaries.

## Goal and non-goals

A decoder keeps a `Wrap<Pair<i32,u32>>` in a callback and exposes a reader
through a trait. A second decoder reverses the pair's arguments. Even if both
wrappers store just one counter, dispatch must distinguish them. Reconstructing
the first type from stripped bytes should find its contract without source.
An independent installation may provide the same names but different fields
or callbacks. It cannot accept the first decoder's live handles.

Keep generic APIs, separate compilation, explicit admission and cheap named
calls. No new package, runtime specialization, script type objects, implicit
migration, new portable IDs or promise to deduplicate equal representations.

## Key decisions and invariants

### 1. Values compare across products; evidence has an owner

```text
Module       = (opaque package ID, ordered path segments)
Definition   = Module + [(kind, name, occurrence:u32)] from root to leaf
Parameter    = (BinderOwner, position)
Nominal      = (Definition, [Ty], sorted map<member Definition, Ty>)
Ty           = Arc<{kind: TyKind, flags: TypeFlags, hash: u64}>
SourceEntry  = (Definition, [Ty], Option<GeneratedEntry>)
CompactKey   = (resolved owner Module, opaque local symbol, [closed Ty]) in kind
TableKey     = (closed receiver Ty, exact closed interface Nominal)
```

These describe existing comparisons, not a new universal record.

- `kagari-base` [DefinitionId](../../../../crates/kagari-base/src/identity/definition.rs)
  compares full chains. Package selections and importer aliases resolve before
  this comparison. Neither a name nor a digest establishes existence. A HIR
  [SourceUnit](../../../../crates/kagari-hir/src/imports.rs) and Sema [BodyKey](../../../../crates/kagari-sema/src/compile_input/body.rs)
  still need the correct source revision, lowering, catalog and local owner.
  Rebind after edits; do not carry arena indices by matching names.
- `kagari-types` [TyKind](../../../../crates/kagari-types/src/ty.rs) distinguishes
  builtin, array, ordered tuple, function (ordered parameters and result),
  struct, value struct, enum, trait, Host and Native object. Each nominal
  variant carries `Nominal`. Compare the tag too. An equal `Arc` suffices;
  otherwise a hash match still needs structural equality. Neither cached hash
  nor address is serialized. Keep common leaves shared. `is_concrete` excludes
  inference, recovery, parameters, Self and projections, **not** wrong arity.
- A projection includes receiver, applied interface, member and ordered family
  arguments. For equal interface heads and arguments, `actual.satisfies(need)`
  requires equality only for outputs in `need`. `Item=Row` satisfies an omitted
  constraint, not conversely. This relation cannot key a map or complete a
  dynamic view. Use exact bindings, including inherited member identity.
- `kagari-exec` [ConcreteFunctionIdentity](../../../../crates/kagari-exec/src/exec_types.rs)
  distinguishes authored applications and generated roles. Placement is not
  authorship; retain enclosing instances, relocated locals and initializer
  roles. For Compact resolve local dictionaries and preserve opaque symbols,
  role and ordered arguments. Do not parse a symbol back into a source chain.
  A signature alone cannot identify the target. `TableKey` identifies a final
  definition, not its alias row, a source impl template or a selected body.

**Alternatives.** [rustc 1.85 `Interned`](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_data_structures/src/intern.rs)
uses pointer equality and hashing under continuing uniqueness, but hashes the
value for stable hashing. Independent decoders and retained revisions do not
share that uniqueness domain. [HotSpot 21 `Dictionary`](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/classfile/dictionary.hpp)
belongs to loader data and distinguishes class lookup from protection-domain
validation. Borrow the owner boundary, not Java class identity or a persistent
permission cache. Keep Kagari term equality independent of installation.

**Capture test, not a new type key.** In the [5k A → B → A control](../../../performance/architecture/delivery.md#where-reuse-must-stop),
moving identical source alone changed all six application digests and six unit
members at B. A reproduced the originals; VM answers stayed equal. [Named roots](../../../../crates/kagari/src/engine/source/standalone.rs)
include normalized origin and name. Stripping text does not erase that choice.
Require forced byte equality **at the same origin**; across origins compare
selected identities, recorded sites and behavior separately. Do not normalize
paths away to increase hits. This says nothing about `Ty` lookup cost.

For a retry, [QueryInputs::start](../../../../crates/kagari/src/engine/source/driver/incremental.rs) scopes supplier candidates by
selection, alias targets and compiler/provider environment; the root domain adds
its own selection and package domains. Neither binds a lexical answer alone.
If `x` now resolves to B instead of A with the same signature, rebind the target,
record B's dependencies and test another edit to B. Equal local ordinals cannot
carry A's visibility, negative reads or diagnostic coordinates. A different
consumer may reuse a supplier but gets its own closed applications and verdict.

### 2. Close once at source; admit the delivered graph independently

1. `kagari-sema` owns inference, coherence, associated outputs, bounds and
   positive **and negative** candidate dependencies. Substitute by binder,
   not spelling; compare corresponding method binders by position after
   substitution. Impl arguments precede method arguments. Dynamic slots have
   fixed signatures. Even a methodless conversion needs construction evidence.
   [Declaration checks](../../../../crates/kagari-exec/src/exec_types/applications/tests.rs)
   distinguish `Read` occurrence 1 from 0 and reject a missing family argument.
2. `kagari-compiler` demands closed functions, impl tables and layouts, including
   export-only and installed roots. [Layouts](../../../../crates/kagari-compiler/src/source/lower/layouts.rs)
   tracks proof owners even for nested views. In the [projection case](../../../../crates/kagari-compiler/src/tests/lower.rs),
   `Node` contains `Projected<Supply<Node>>`. Changing `Supply<T>::Output`
   from `[T]` to `T` turns an empty-array escape into mandatory value containment.
   Invalidate dependent normalization and layout edges even when `Node` is
   unchanged. Recheck transformed [MIR members](../../../../crates/kagari-mir/src/program/applications.rs):
   [FieldProof::Local](../../../../crates/kagari-exec/src/layout/definition.rs) permits variation at
   a closed projection position, not a neighboring field. It does not prove
   which output Sema selected. Do not repeat trait search in a backend.
3. **Resolve a wording conflict before implementation.** [Generic interface instances](../../../spec/traits.md#generic-implementation-interface-instances)
   says artifact metadata retains the template. Scope that to compiler/library
   products that carry generic evidence. Compact T2 excludes open impls and
   proof trees. Verify final rows, not source history. A legal independent
   rewrite can change a target while preserving the required contracts; it
   does not inherit permission to publish over a live predecessor.

These are **proof scopes, not pass order**, including for stripped input.
Preserve [verify_product](../../../../crates/kagari-bytecode/src/catalog.rs)'s order
and first-error diagnostics: [Graph::new](../../../../crates/kagari-bytecode/src/catalog/graph.rs)
indexes layouts and views and checks type dependencies. Next,
[definitions::verify](../../../../crates/kagari-bytecode/src/catalog/definitions.rs)
checks contracts and struct categories, followed by `interfaces::resolve`
and finally `exports::verify`.

| Check | Evidence and last use | Why a weaker key fails |
| --- | --- | --- |
| T1–T3, L1 | Resolve earlier type references; index unique defining `Ty → Row(module, ordinal)` and `Nominal → View`. Check owner, shape, category by struct declaration, fields and payloads. | Tags 13 and 18 share a namespace. Two disjoint applications can still contradict one declaration. Recursive fields are layout edges, not cycles in the type pool. |
| Type dependencies | Traverse arguments, outputs and structural children. Scratch `seen[requesting module]` is valid only for this graph and scope. Include unused definitions and phantom arguments. | A present outer row can hide a missing inner layout. A previous importer can see a supplier this one cannot. Optional-only failure disables that feature, not independent execution. |
| M1–M4 | Check direct edges, visibility, field rights and export routes for actual uses. Resolve path plus lookup inputs to an exact target. | `BoxI32[]` and `Box[i32]` can point to one row; neither exports `Box[u32]`. A [private argument](../../../../crates/kagari-compiler/src/tests/source_programs/type_exports.rs) can be carried opaquely. |
| L4, [D1](../../../spec/bytecode.md#interface-dispatch) | One definition per `TableKey`, visible aliases, ordered immediate parents, acyclic ancestry and a unique diamond destination. Check every target's access and receiver-prefixed parameters and result, including Never. | An equal-width receiver cannot use another row. A public table cannot expose a private view. An upcast selects the declaring view, not a method by spelling. |

Release traversal scratch after checking. Keep graph-local rows with their
verified program for preparation; neither a row number nor `seen` survives
relocation as authority. Recheck changed outputs and independent inputs.

### 3. Replace one projection, not the verifier or the call path

Today [AggregateContracts](../../../../crates/kagari-runtime/src/code/aggregate.rs)
receives `HashMap<Ty, Row>` and reconstructs `LayoutKey { declaration,
arguments }` on insertion and lookup. This is sufficient **inside** admitted
struct/enum applications: non-view bindings are empty, the definition kind
distinguishes enums, and T1 fixes one struct category per declaration. It
is not evidence of a current bad dispatch. It also means the caller must
remember why dropping the tag is legal and clone an argument vector.

**Candidate private Runtime shape** (replace the existing trie key only):

```text
AggregateContracts = HashTrieMapSync<Ty, LayoutContract>
LayoutContract     = Struct(Vec<StructFieldLayout>) | Enum(EnumContract)
EnumContract       = { variants: Vec<EnumVariantLayout>, storage: EnumStorage }
Descriptors        = { image_id, lineage_id, epoch, aggregates, storage_layouts,
                       record_schemas, collections }
struct_fields(&self, ty: &Ty) -> Option<&[StructFieldLayout]>
enumeration(&self, ty: &Ty) -> Result<&EnumContract, NativeLinkFault>
```

- On initial link take only verified Struct, ValueStruct and Enum entries.
  Resolve each row against **its** program, clone the `Ty` handle, retain
  ordered field contracts or variant contracts with the bound storage result.
  No borrowed `Row`, graph, source catalog, `ProgramImage` or code pointer in
  the trie. Keep views, providers and Native/Host service layouts out of it.
- [Reflection](../../../../crates/kagari-runtime/src/code/reflection.rs) already has
  the whole `Ty` at both `exported_layout` and `public_struct_application`.
  Pass it through after the existing route, arity, concreteness and category
  checks. Count hidden fields in offsets before filtering public fields.
  For enums keep malformed kind/bindings distinct from missing applications;
  preserve exact Core declaration, variant, payload and adapter checks. A hit
  supplies metadata, not a constructor, field grant or live value.
- [Patch linking](../../../../crates/kagari-runtime/src/code/patch.rs) forks the
  persistent map privately. Reuse installed entries copied by [scope completion](../../../../crates/kagari-bytecode/src/patch/scope.rs),
  insert only checked additions. Completion follows demanded layouts, fields,
  payloads, views and parents. Reject incoming redeclarations **before** reuse,
  even if byte-identical. No scan of all applications per edit. Publish the
  new descriptors with their directory or discard the candidate as a unit.
- Use existing relocated plans for field loads, tags and calls. No structural
  lookup per instruction. [EnumPlan](../../../../crates/kagari-bytecode/src/verify/layout.rs)
  binds a provisional recipe: Buffer tag 254 with 64-bit roots and linked
  storage can be direct; 255, 32-bit roots, impostor owner or absent storage
  box in the control. Share a pure rule in Exec only if another consumer
  needs it. Do not share a bound result across descriptor environments.

### 4. Invalidation and authority through publication

| Change | Retain | Recompute or reject |
| --- | --- | --- |
| Edit a supplier, bound or import | Equal terms and unaffected checked answers | Invalidate reads of changed candidate sets, projections and exports. Reclose affected installed applications even after the last fresh caller disappears. Reject changed installed contracts. |
| Load identical bytes independently | Portable names, not a prior process's verification | Admit the actual graph and suppliers; establish new lineage, provider/ABI checks and bindings. Sharing an owned seal in process is different. |
| Prepare a compatible change | Installed categories, layouts, slots, introductions, relationships, aliases and grants | Check exact predecessor, writable owners, new references and independent authorizations. Reject conflicting additions; cancellation or failure exposes no suffix. |
| Publish then adopt | Existing named binding and exact computations | Recheck predecessor at commit. An outer turn adopts after reservation; failed adoption keeps the old view. Fixed actors and synchronous reentry do not switch. Invalidate affected optimized assumptions separately. |

**Patch counterexample.** A new `Wrap<Armor>` is not a new `Wrap` declaration.
[Table admission](../../../../crates/kagari-bytecode/src/patch/tables.rs) needs
independent approval for an additional relationship on an existing receiver
family. A fresh script declaration in its owner can implement an installed
view; a trait with no previous closed view still needs evidence for its first
view, including parents independently. [Approved substitutions](../../../../crates/kagari-bytecode/src/patch/tests.rs)
let a view signature reuse the exact argument/output checked at its supplier.
Use a view-local set, never the module's ordinary `seen`. This does not let
the view owner name the argument in an unrelated body or Native import.
First-use edge selection belongs to this transaction, not the resulting type.

**Three lifetimes in `kagari-runtime`:**

1. [NamedEntry](../../../../crates/kagari-runtime/src/code/entry.rs) is `(lineage_id,
   slot, introduced_in)`. Compatible replacement keeps the introduction. Two
   drafts can agree on application, slot and proposed epoch but introduce it
   independently. The losing introduction cannot select the winner's slot.
   Sibling actors can use a valid binding, not each other's heap roots.
2. [Selection](../../../../crates/kagari-runtime/src/code/selection.rs) retains
   `BodyRef { unit, local }` and `Arc<Descriptors>`; lexical children follow
   the unit. An unchanged v1 factory invoked under v2 captures v1 code with
   v2 descriptors. After v3 adoption its ordinary inner operation uses v3.
   Closures, cold Futures, admitted frames and queued calls keep their exact
   selections/providers; saved named values do not pin implementations.
   [Generic reload tests](../../../../crates/kagari/src/engine/tests/generic_reload.rs)
   distinguish the callback's own result from early and late interface calls.
3. Release each unit, descriptor snapshot and shared trie path at its own last
   use. Metadata alone must not enable entry. Existing [128-replacement lifecycle
   controls](../../../performance/architecture/lifecycle.md#5-reclamation-after-reload-r13)
   already show `0` retained code units for descriptor-only holders; reuse those
   controls on nested generics and retained reflection metadata to verify term
   memory and [R13](../../../review.md#r13--type-and-layout-provenance-retains-retired-code).

### 5. A type is not a Host capability

Keep [provider projection](../../../../crates/kagari/src/module/contract.rs) in
`kagari`: currently rendered declarations, evidence and demands. A typed
replacement must preserve routes, origins and diagnostics without moving
adapter policy into Sema. [Equal exported contract bytes](../../../../crates/kagari/src/module/tests.rs)
can produce 79 or 71 with different callbacks. Bind importer, exact schema,
rights, effects and passing modes to installed adapters; provider changes
require a new installation, not a type-cache flush.

**Reject `MAY_CONTAIN_HOST` on `Ty`.** A phantom Host argument needs membership
but adds no stored edge to [Buffer](../../../../crates/kagari-runtime/src/code/native/storage.rs).
Conversely a function type says nothing about captured cells. Distinguish:

- Ordinary storage checks direct and tuple-transparent capabilities **after**
  operand effects. [VM controls](../../../../crates/kagari-runtime/src/vm/tests/host.rs)
  observe 21 after a rejected array construction. Do not hoist the fault.
- [Retention](../../../spec/host-interop.md#external-host-access-and-scope) follows
  reachable cells, captures and boxes with cycle detection. Recheck at required
  boundaries including parking after alias mutation. A durable revoked proxy
  can remain reachable without being usable.
- Transfer and access require live actor, schema, generation, scope, rights
  and compatible loans. Skip a specific storage check only with a closed proof
  covering its actual inputs and that operation. Unknowns keep the check;
  neither storage nor retention discharges live authority.

## Remaining steps and acceptance

1. **Standalone decision control** from the repository root:

   ```text
   rustfmt --edition 2024 --check benchmarks/tools/type_identity.rs
   rustc --edition 2024 --test -D warnings benchmarks/tools/type_identity.rs -o target/type_identity_tests.exe
   target/type_identity_tests.exe
   ```

   Model (`type_identity.rs`): three leaves × nine
   nesting levels give 27 distinct keys but one stride. Compare the projected
   and exact indices, independent reconstruction, category impostor, missing
   phantom child, private access, graph replacement versus patch, sibling
   drafts and v1/v2/v3 retention. Capture v1 code with v2 descriptors: the
   selection must see the v2 addition but not the v3-only application, while
   the ordinary call enters v3. Finite struct subset, `Rc`, copied ordered
   maps, one ordinary operation and serial publication. No wire decoder,
   general solver, concurrency, actual GC, Host, trie or timing evidence.
2. **Cutover gate.** Clarify the evidence wording first. Compare old and new
   lookup results and error kinds in tests, including [unused rows](../../../../crates/kagari-bytecode/src/verify/tests/value_products.rs),
   public aliases, private fields, foreign enums, reordered dictionaries and
   stripped patches. Exchange equal-typed parameters, reorder type arguments,
   switch aliases and change only debug origins. Check fresh sites and selections
   independently of structural lookup. Accept coherent rewrites; reject wrong views,
   diamonds, category conflicts, missing edges and unauthorized additions.
   Require unchanged VM/native results, trap sites, completed effects, roots
   and cleanup after failure, reload and cancellation. Replace `LayoutKey` and
   both lookup paths together; remove the projection and temporary comparison.
   No dual reader, ABI bump or new serialized cache.
3. **Cost gate.** Pair current and candidate builds on tiny tools, many
   independent codecs, repeated nested applications and one expanding generic.
   Bound expansion at its owner, not by total declarations. Preserve checked
   sizes, allocation failure and cancellation. Separate specialization, stripped
   verification/link, lookup, patch preparation, first call and warm execution.
   Count argument-vector allocations, retained term/trie bytes, affected rows
   and high-water memory. At 1/16/128 replacements compare no holder, metadata,
   binding, fixed actor and live selection; check weak unit expiry and admission
   separately. Record machine, toolchain, profile, features, parallelism, cache
   state and paired dispersion. Reject semantic differences or reproducible
   latency/retention regressions. Keep the projection if removing it cannot
   justify its cost; require independent evidence before interning or sharing.
