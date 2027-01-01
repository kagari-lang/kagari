# Reading HIR Data and Semantic Analysis

Authoritative reference for HIR storage, IDs, import resolution, Sema queries,
reuse boundaries and compiler handoff. For a step-by-step worked example follow
the [HIR and Sema walkthrough](hir-flow.md); for open design/naming questions
see [HIR review](../review/hir.md).

## Module responsibilities

| Owner | Input and output |
| --- | --- |
| HIR `hir`, `lower` | Span-free headers and compact executable bodies paired with source maps; no type inference. |
| HIR `imports` | Module graph, solved namespace tables, exact source declaration addresses and canonical names. |
| Sema `declarations`, `resolver`, `typed_imports` | Semantic declaration views, lexical bindings and typed projections of import targets. |
| Sema `aggregates`, `semantic`, `typeck` | Signature/aggregate contracts and per-body types, selected operations and positive completion evidence. |
| `kagari-types` | Shared `Ty`/`TyKind`, substitutions and semantic declaration headers. |
| Sema `language`, `builtin`, `db`, `program` | Language-role contracts, `SemanticDb` views, bounded reuse, diagnostics, cancellation and checked closures. |
| `kagari-analyzer` / `kagari-lint` | Demand-built editor/navigation indexes and usage/attribute projections over matching semantic views (Compiler/SDK/HIR/Sema never depend on analyzer). |
| Sema `compile_input` → Compiler `source::*` | Verifies matching declaration environments and checked body facts, matches provider evidence, specializes and emits MIR. |

## Module and definition identity

[Base identity values](../../crates/kagari-base/src/identity.rs) (`PackageId`,
`ModuleIdentity`, `DefinitionId`) travel between source, checked facts and
executable contracts without acting as interned addresses or authorization.
`ModuleIdentity` shares immutable `Arc` storage of concatenated UTF-8 segments
with exclusive `u16` byte ends (so `['ab','c']` ≠ `['a','bc']`). Equality and
order use value contents; never persist its process-local hash.

- **Packing (`new`/`child`/`join`):** total segment UTF-8 bytes ≤ **65,535**
  (excluding package/separators).
- **Source & Serde ([codec.rs](../../crates/kagari-base/src/identity/codec.rs)):**
  `validate_source` and Serde enforce **≤64 segments** and nonempty identifiers;
  `DefinitionId` enforces module path count plus its own child depth bound.
- **Portable wire refs ([wire.rs](../../crates/kagari-base/src/identity/wire.rs)):**
  address only their own dictionary.

## Storage and IDs

See [LoweredModule](../../crates/kagari-hir/src/lower.rs),
[ModuleItems](../../crates/kagari-hir/src/hir/item.rs),
[HirNodes](../../crates/kagari-hir/src/hir/nodes.rs) and
[ids.rs](../../crates/kagari-hir/src/hir/ids.rs):

```text
LoweredModule
├── source: Arc<SourceFile>       (text, identity, revision)
└── module: Module
    ├── headers: ModuleItems      (ordered items, headers, binders, attributes, uses/imports)
    ├── item_sources: ModuleSourceMap
    └── nodes: HirNodes           (one LoweringId + node directory)
        ├── declaration type syntax + spans
        ├── per-owner Body + BodySourceMap (function / const / static)
        └── named-local links     (enclosing BodyOwner + ordinal -> FunctionId)
```

Each frozen [`Body`](../../crates/kagari-hir/src/hir/nodes/storage.rs) stores
span-free nodes in boxed slices, 4-byte typed links, 8-byte `IdRange` lists and
owner-local name/path pools. `HirNodes::body_root(owner)` is the sole lookup
for executable roots. `Module::expr(id)` returns a borrowed `ExprView` after
checking lowering, owner and slot bounds; source spans stay in
[BodySourceMap](../../crates/kagari-hir/src/hir/nodes/sources.rs) and
[ModuleSourceMap](../../crates/kagari-hir/src/hir/item/source_map.rs).

| Handle | Validity and scope |
| --- | --- |
| `FunctionId`, `ConstId`, `StaticId`, plain item IDs | Index same-module collections (no arena tag). |
| `ExprId`, `StmtId`, `BlockId`, `PlaceId`, `PatternId`, `TypeRefId`, `ParamId`, `LocalId` | Carry `LoweringId`, `HirOwner` and category-relative slot; never interchangeable across lowerings or analyses. |
| `FieldId`, `VariantId`, `TraitMethodId`, `GenericParamId`, `UseId`, `AttributeTarget` | Scoped to their owning declaration/module in the matching lowering. |
| `SourceDeclRef` / `SourceUnit` | Exact file key, revision, lowering and owning `NamespaceCatalog` (foreign catalogs reject even matching lowerings). |
| `ModuleIdentity` / `DefinitionId` | Canonical logical names; existence and access come from the request's declarations and namespace catalog. |
| `BindingId` | Analysis ID + body `DefinitionId` + resolved local slot; equal names in another analysis cannot transfer bindings or facts. |

- **Structural fingerprints ([fingerprint.rs](../../crates/kagari-hir/src/hir/item/fingerprint.rs)):**
  on-demand BLAKE3 digests of headers (`items_fingerprint`, excluding bodies)
  and body structure (`body_content_hash`, excluding spans/slots/bindings).
  Conservative cache inputs only—never proof of a hit or transferable IDs.
- **Hash policy ([collections.rs](../../crates/kagari-hir/src/collections.rs)):**
  HIR/Sema use `rustc-hash` Fx maps assuming trusted compiler inputs (not
  HashDoS-resistant); semantic order, diagnostics and fingerprints always use
  explicit deterministic ordering.

## Static declaration and initializer ownership

[`StaticItem`](../../crates/kagari-hir/src/hir/item/storage.rs) lives in
`Module.headers.statics` (module-only, distinct from `ConstItem`). Type
annotations live in declaration type syntax; initializers live in their own
`BodyOwner::Static(s)` body and are checked by ordinary expression inference
([statics.rs](../../crates/kagari-sema/src/typeck/check/statics.rs)), never
const-evaluated or executed during analysis. Closures referencing a static
resolve the declaration rather than capturing a snapshot. Compiler lowering
emits the storage contract plus a hidden zero-arg initializer function
([spec](../spec/module-activation.md#lazy-static-activation)).

## Named local function ownership

Named local functions (`fn outer() { fn inner() {} }`) reserve slots in
`Module.headers.functions` in source order (even though `inner` finishes first)
with `FunctionKind::Local { block }` and their own `BodyOwner::Function(inner)`,
separate from `Module.headers.items` and `outer`'s control-flow/capture walk.
Crossing a named function excludes enclosing value bindings and uses only the
local's generic context. Named Script function values (`identity::<i32>`) lower
to `MakeSourceFunction` / zero-capture `MakeClosure` so saved values still
select current implementations on reload.

### Range expression facts

For [range expressions](../spec/syntax.md#range-expressions), preserve operand
IDs, spans and the intended inclusive/exclusive operator (`a..`, `a..=`, `..=`)
without turning malformed syntax into `RangeFull`.
[Declaration binding](../spec/standard-declarations.md#range-declaration-bindings)
records implicit Core references and checked field dependencies for cross-package
invalidation; lowering consumes checked fields and operands in source order
([architecture](../architecture.md#range-construction-and-iteration)).

### Struct update facts

`Player { health: value, ..base }` retains explicit fields in source order plus
`base: Some(base_expr)`. `ResolvedStructInit.fields` aligns with written labels
(including recovery holes), while `base_fields` stores omitted checked member
IDs in declaration order so navigation never pairs omitted members with explicit
spans. Lowering reads omitted fields from `base` and emits ordinary `MakeStruct`.

## Structured import paths and source sites

`Import` and `ImportDirective` share one immutable `ImportPath` per flattened
written leaf (shared group prefixes allocate their parent node once; aliases and
`*` are excluded from segments). Keep three representations distinct:

1. **Written:** exact HIR segments (`super`, `self`, `crate`, aliases) preserved
   unchanged across resolution.
2. **Normalized lookup input ([catalog.rs](../../crates/kagari-hir/src/imports/catalog.rs)):**
   candidate package + components relative to the importing module.
3. **Resolved:** `ResolvedTarget`, `NamespaceId` and `SourceDeclRef`, with
   binding origins tracked separately from canonical `DefinitionId` targets.

Analyzer's [SourceSites](../../crates/kagari-analyzer/src/sites.rs) derives
per-segment token spans from retained `UseTree` syntax on demand; HIR stores no
navigation hit vectors. A [unit-like struct](../spec/syntax.md#unit-like-script-structs)
occupies both Type (`Source(Struct)`) and Value (`UnitConstructor`) namespaces
with one `SourceDeclRef`; lookup, completion and rename must track both
namespaces so introducing or uncovering a constructor never silently changes
binding vs pattern semantics.

## Reusing import decisions after an edit

Reload still rediscovers all files and validates the current `PackageEnvironment`.
`SourceReuse` holds a weak reference to the last clean `NamespaceCatalog` and
[projects](../../crates/kagari-hir/src/imports/project.rs) only when package
bindings and unique logical modules match (changed membership or explicit limits
trigger a full solve):

- **Address translation:** unchanged units are adopted before seeding; changed
  units compare declarations by spelling, category, slot, visibility and trait
  identity, translating affected handles in retained tables while rejecting
  stale or foreign tables.
- **Dependency invalidation:** the catalog records consulted members (including
  negative lookups, ancestor visibility, globs, associated tables and preludes).
  Only affected modules and their transitive readers re-enter the solver;
  qualified calls inside bodies terminate propagation. Import reuse never
  authorizes typed bodies or publication.

## An alias through a public glob

Given `pkg::math::sum`, `pkg::api` (`pub use pkg::math::*;`) and `pkg::app`
(`use pkg::api::sum as add;`), item lowering flattens each `use` leaf, the
catalog resolves `add` to `pkg::math::sum`'s canonical `DefinitionId` while
preserving the `pkg::api` facade origin separately for visibility, diagnostics
and navigation (runnable setup in [program.rs](../../crates/kagari-sema/src/program.rs)).

## Editor query views and indexes

Call `kagari_analyzer::AnalyzerQueries::queries()` on a `ProjectView` to open
`SnapshotQueries` without checking extra source:

- **Declaration/syntax depth:** `analysis_at`, `declared_member_at`, docs.
- **Signature depth:** `signature_definition_at`, `signature_type_at`.
- **Body/file depth:** `body_type_at` (on a supplied `BodyView`), `module(file, cancel)`
  (`FileQueries`), `definition_at(file, offset, cancel)`.

Analyzer derives `ScopeIndex`, `DeclarationSiteIndex`, `SourceSites` and
`NavigationIndex` on demand over the exact retained syntax + HIR + Sema
`ResolvedNames` binding directory (never reused across views or lowerings;
cancellation never publishes a partial index). Sema owns receiver/member
eligibility ([members.rs](../../crates/kagari-sema/src/typeck/members.rs));
Analyzer owns completion/call/doc presentation. For each receiver, including
those checked for import side effects away from the cursor, retain its HIR
`BodyOwner`. Sema's [body assumptions](../../crates/kagari-sema/src/typeck/check/body_bounds.rs)
expand that owner's declared bounds, including implicit `Self` and inherited
traits in default methods. A shortest enclosing span is not a scope identity.

## Query work, reuse and publication

[`SemanticDb`](../../crates/kagari-sema/src/db.rs) accepts a complete
`SourceSnapshot` and exposes `ProjectView`, `ModuleView`, `BodyView` and
`DiagnosticView`:

| API | Work and scope |
| --- | --- |
| `SemanticDb::snapshot` | Parses, lowers, solves imports and collects declarations; no signature/const/body checks. |
| `ModuleView::signatures` | Prepares shared signatures and frozen `AggregateCatalog` (per-SCC rows share a 1 MiB cache budget). |
| `ModuleView::body(&def)` | Checks one function/const/static and its prerequisites (not unrelated bodies). |
| `ModuleView::analyze` / `ProjectView::diagnostics` | Retains recoverable module facts or projects physical diagnostics (`recover_diagnostics` handles unrepresentable inline paths). |
| `ProjectView::check_program(root)` | Strict error-free reachable source closure for compilation. |

### Trait search budget and replay

[Candidate lookup](../../crates/kagari-sema/src/aggregates/candidates.rs) scans
the receiver head + wildcard buckets (narrowing on a known first trait input
when provably disjoint) and charges **every surviving candidate before matching**
([implementations.rs](../../crates/kagari-sema/src/aggregates/implementations.rs)).
`ImplementationSearchLimits` distinguishes `PROOF` (4,096 checks, depth 64),
`DISCOVERY` (100,000, 64), `HEADER` (no proof work) and `INFERENCE` (4,096,
64). Check expansion before growing substitutions. Neither cancellation nor
exhaustion means no solution.

For [declared-bound inference](../../crates/kagari-sema/src/typeck/body/solving.rs),
try available bounds first. `CatalogView::inference_candidates` uses the same
indexes but discards only provably disjoint rigid heads. A projection in the
receiver or application disables both filters: normalization can introduce
errors and dependencies. Retain blanket candidates and record a whole-trait
read on a broad receiver lookup. Nested obligations share the traversal
budget. Only a unique complete shape after the scan can constrain holes;
this is a hint, never a substitute for independent proof.

A body checker owns a per-catalog-view [trait memo](../../crates/kagari-sema/src/typeck/trait_solver.rs)
keyed by query kind (proof / concrete selection / projection) and shared caller
`BoundScope` (never published with checked facts). Unresolved keys, cycles,
recovery, ambiguity, deferred projections and transient errors are never cached;
stable negative outcomes may be cached. On hit, recheck cancellation, remaining
checks and minimum required depth before debiting checks and returning.

### Inference and retry

[Body checking](../../crates/kagari-sema/src/typeck/body.rs) descends flat
left-binary, field, index, call, method and `else if` chains with explicit
continuations. Each completed operand carries its type and normal-completion
fact. Resuming a parent need not walk the entire prefix again. Preserve
left-to-right checks, then-to-else context, exact overflow spans and
cancellation in both direct and solving paths. The depth limit of 32 still
bounds genuine recursive inference, not the length of a flat chain.

Body-local [inference](../../crates/kagari-sema/src/typeck/inference.rs) keeps
stable expression-role and `TypeRefId` hole IDs across rounds, applying numeric
(`i32`/`f64`), propagation residual and `never` defaults at fixed points before
the final diagnostic-owning pass. A [direct trial](../../crates/kagari-sema/src/typeck/body/direct.rs)
can check bodies with immediate type context in one pass, discarding all scratch
state and retrying through the full solver whenever an untyped local, generic
struct update or callable/associated bound needs later context (cancellation
takes precedence over retry).

### Cross-view reuse

Old views keep their exact HIR and source maps; new views always build their own
graphs and declaration sites. Bounded cross-view caches:

- **Tier 1 ([source_cache.rs](../../crates/kagari-sema/src/db/source_cache.rs)):**
  requires identical retained `Arc<SourceFile>`, parser limits, logical `FileId`
  and `ModuleLocation` (equal bytes alone never qualify).
- **Tier 2 ([semantic_cache.rs](../../crates/kagari-sema/src/db/semantic_cache.rs)):**
  conservative workspace key over module identities, item fingerprints,
  participation, scopes and settings; restores signature/const surfaces while
  re-running catalog/aggregate validation (narrower non-function-header
  comparison applies for source updates when attributes are absent).
- **Tier 3 ([body_memo.rs](../../crates/kagari-sema/src/typeck/check/body_memo.rs)):**
  keys by definition, body structure, workspace and required constant owners;
  rebinds facts to current slots and requires exact owner bytes/anchor geometry
  for diagnostic-bearing entries (does not cache static initializers).

Inline modules share physical text, line indexing and one physical parse
(`SourceExtent::Inline`) while keeping distinct synthetic `FileId`s and lowering
identities (`ModuleView::syntax` returns the matching `ModuleSyntax` view).
Cancellation propagates as an error even on cache hits and never publishes
partial lowered/checked facts.

## Native declaration inputs and origins

Native and Script declarations share HIR tables, resolution and checking; all
source-analysis modules come from authored text (never Runtime registries).

- `FunctionImplementation` distinguishes `Required`, `Script` and `Native`;
  Sema enforces [closed ordinary Native declarations](../spec/standard-declarations.md#closed-provider-declarations),
  while executable admission separately matches provider contracts, receiver
  access and concrete results.
- `NativeTypeDeclaration` covers both `native struct` (`DefinitionKind::NativeType`)
  and `host struct` (`DefinitionKind::HostType`, rejecting generics, Script
  constructors, `===` and `PartialEq`). Admission reports `MissingHostSchema`
  for reachable Host types lacking schema evidence.
- Editor declaration exports ([declaration_export.rs](../../crates/kagari/src/declaration_export.rs),
  [declaration_tree.rs](../../crates/kagari-source/src/declaration_tree.rs))
  publish raw authored text resolved under each `PackageSelection`'s
  `PackageEnvironment`; `PackageScope.prelude` binds weak private names, async
  lowering adds a direct `core::future` participation edge, and the
  [orphan rule](../../crates/kagari-types/src/ownership.rs) checks the impl
  package.

## Checked handoff and registered inputs

[`CheckedProgram`](../../crates/kagari-sema/src/program.rs) captures a root's
error-free reachable closure in deterministic order; the compiler's
[`CheckedCompilation`](../../crates/kagari-compiler/src/source/admission.rs)
borrows it, matches independent provider evidence and validates initializer
provenance. Inherited trait defaults remain on the trait owner (no synthetic
HIR function on implementing types) and materialize with impl + method +
associated arguments. Interface tables retain `method_origins` validated by
[contract/materialization verification](../../crates/kagari-exec/src/exec_types/verify.rs).

[`AggregateCatalog`](../../crates/kagari-sema/src/aggregates/relationships.rs)
owns interface relationships, if/match candidate intersection, blanket-impl
method inference and receiver-head-indexed trait discovery under cancellable
`ImplementationSearchContext`. [`TypeTable`](../../crates/kagari-sema/src/typeck/table.rs)
records interface conversions and exact `Index`/`IndexSet` selections so
lowering never re-resolves source members.

## Optional source-tool facts

`ModuleView::body_eligibility`, `BodyView::eligibility` and
`static_initializer_eligibility` report positive checker validity for optional
tool queries without weakening `ProjectView::check_program`. Lint consumes
canonical bindings ([usage.rs](../../crates/kagari-lint/src/usage.rs)) and
declaration-bound HIR attributes ([attribute.rs](../../crates/kagari-hir/src/hir/attribute.rs),
[attributes.rs](../../crates/kagari-lint/src/attributes.rs))—including direct
`ModuleId` links on `mod child;`—without rewalking AST or coupling HIR to lint
rules.
