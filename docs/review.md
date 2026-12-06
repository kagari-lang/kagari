# Repository review

Keep ongoing repository review findings in this document rather than creating
dated review files. Entries record observed behavior and possible follow-ups;
they do not activate implementation work.

This is the single review queue for unresolved findings and scoped follow-ups.
SA identifiers retain the repository review numbering; R identifiers retain the
architecture review numbering. Neither series is renumbered when resolved entries
are removed. Current contracts live in the specifications and architecture; CI
status and activation belong to the [roadmap](implementation-roadmap.md).

Update direction changed after the historical reviews below: the
[implemented publication contract](spec/module-activation.md#live-installations-and-call-selection)
uses host-top-level serialized publication, retained computation bodies and current
implementation selection on subsequent ordinary calls. Ordinary Program/Module
handles query the latest published contents within the same installation; existing
function handles call the latest implementation without reacquisition or rebinding.
Internal computation retention and explicit version-specific source/debug inspection
are distinct. Historical pinned-dependency observations describe the old runtime,
not the current dispatch policy. Reconcile affected optimization/native findings
with implemented current-call selection before acting; type, root and executable
lifetime safety remain required.

- [Engineering a Compiler review](#engineering-a-compiler-chapter-review): chapter-led
  assessment at `5b57c9a8`, reconciled with current storage/optimization boundaries.
- [HIR architecture and module organization](#hir-architecture-and-module-organization):
  staged validation, search context and remaining responsibility/API boundaries.
- [HIR crate boundaries and data model review](#hir-crate-boundaries-and-data-model-review):
  historical audit at `50e284f22`, reconciled with the FA05 type and fact-storage changes.
- [Shared crates boundary and consolidation review](#shared-crates-boundary-and-consolidation-review):
  audit of `kagari-common`, `kagari-types`, `kagari-abi` and `kagari-contract` at `50e284f22`,
  selecting the 3-crate Option A boundary (`kagari-base` / `kagari-types` / `kagari-exec`).
  See [current ownership](architecture.md#crate-responsibility-target) for the FA03 result.
- [Context-free DefinitionId and DefinitionContext retirement review](#context-free-definitionid-and-definitioncontext-retirement-review):
  historical rationale for the shared declaration ID (implemented in FA01).
  The [post-implementation review](#fa01-post-implementation-review) records remaining
  correctness and duplicated-work findings. FA02 implemented [typed executable keys](architecture.md#executable-identity).
- [Target frontend data model, analysis flow and API consolidation](#target-frontend-data-model-analysis-flow-and-api-consolidation):
  remaining stage ownership, API and reuse findings after FA05; FA06 owns the proposed
  `SemanticDb`/`ProjectView` and cross-request caches.
- [Syntax and HIR follow-ups](#syntax-and-hir-follow-ups): historical-snapshot
  retention and remaining ambiguous-prefix lookahead costs to evaluate.
- [Source line-index costs](#source-line-index-costs): measure construction and
  UTF-16 conversion before changing byte scanning or source-update ownership.
- [Copied-source mapping cleanup](#copied-source-mapping-cleanup): verify whether
  the currently test-populated mapping still has a concrete consumer before removal.
- [RefCell ownership and borrow boundaries](#refcell-ownership-and-borrow-boundaries):
  retain justified interior mutability; review concrete risks and measured costs,
  not the number of RefCell occurrences.
- [Runtime architecture review](#runtime-architecture-review): system map and
  historical evidence at `88acbdb5`, reconciled with implemented lifecycle contracts.
- [Shared declaration identity and Runtime-local instance identity](#shared-declaration-identity-and-runtime-local-instance-identity):
  evaluate shared declaration keys without repeating per-Runtime identity interning.
- Repository findings: [SA11](#sa11-hir-declarations-and-adt-members-carry-container-derived-identities),
  [SA21](#sa21-unify-rust-registration-through-nativemodule-with-scoped-host-access)
  and [SA23](#sa23-builtin-type-specifications-duplicate-scalar-properties).
- [Architecture findings](#architecture-findings): retained R findings checked
  against the current implementation; validation limits are recorded below.
- [Interpreter instruction model](#interpreter-instruction-and-operand-model-follow-up):
  general operand/control-flow simplification before specialized loop instructions.
- [R13 type/code ownership](#r13--type-and-layout-provenance-retains-retired-code):
  the remaining lifecycle finding. Scalar storage, transition-owned parking and
  payload-independent version identity are implemented; bounded retention decisions
  and evidence are recorded below.
- [Temporary scripts](#temporary-scripts-referencing-existing-installations):
  compile newly supplied code against versioned public contracts and explicitly
  link existing installations without duplicating game objects or statics.
- [Map callback representation](#map-callback-representation): open decision on the iterator API before comparing callback types.
- [Native expansion gates](#native-expansion-gates): requirements for future native
  coverage, not defects caused by the intentionally limited backend.
- [Package ownership and documentation consistency](#package-ownership-and-documentation-consistency):
  provider identity and alias ownership, reserved library packages, and relocation.
- Historical timings, allocation data and reproduction details are retained under
  [performance measurements](performance-baseline.md#architecture-review-measurements-2026-10-03).

The consolidation audit inspected code and existing tests at `b71e0cdd`; it did
not rerun behavior tests or performance probes. The remaining SA entries still
have their described representation or missing feature. Test preparation progress
and pending measurements belong to the [existing task](test-preparation-plan.md),
not a separate review finding. Reconfirm affected behavior when activating a task.

## Map callback representation

In [core](../library/core/core/iter.kgr), `Iterator.map<U>` returns `MapIterator<Self::Item, U>`.
For `Iterator<Item = T>`, the result is `MapIterator<T, U>` regardless of the cursor's
concrete type. The adapter stores `source: Iterator<Item = T>` and calls `source.next()`
through that interface. The separate `fn(T) -> U` transform runs only on `Some`.

**Why the direct return fails:** changing the trait method's result to `MapIterator<Self, U>`
breaks HIR checking of core's `impl<T> Iterable for Iterator<Item = T>`. Binding `Item = T`
resolves `Self::Item`, not the concrete `Self` nested in the proposed result. Under the
[interface compatibility rules](spec/traits.md#interface-compatibility-rules), `map` is
then not interface-compatible. That rejects the *whole* `Iterator<Item = T>` interface,
not just calls to `map`: the identity `Iterable` impl needs that interface as both its
receiver and its `Iter` output. The method's generic `U` is not the problem.

**Decision:** erase the source at the field boundary. Keep `map` on `Iterator`,
its named result and existing override dispatch. The other [core iterator adapters](spec/builtins.md#iteration-protocols)
use the same interface fields without exposing concrete source types in their results.

The source representation and the callback representation are separate decisions.
[Rust 1.85.0's `Map<I, F>`](https://github.com/rust-lang/rust/blob/1.85.0/library/core/src/iter/adapters/map.rs)
owns both `iter: I` and `f: F`. Its `next(&mut self)` calls `self.iter.next().map(&mut self.f)`
with `F: FnMut(I::Item) -> B`. This explains how to retain the cursor without a pull
closure; it does not establish a benefit from specializing the mapper in Kagari.
Kagari aliases share cursor progress, and its [callable protocol](spec/traits.md#unified-callable-protocol)
permits stateful callbacks without Rust's exclusive receiver borrow.

**Deferred comparison:** hold the `Iterator<Item = T>` source field, input and
mapper work fixed in each pair; vary only the stored `fn(T) -> U` versus a field
of type `F` with `F: Fn(T) -> U`. Compare a named function, a capturing
closure and a callable object (adapted to `fn` versus called through its bound).
A function value used as `F` can still dispatch indirectly. Measure construction
separately from repeated `next()` calls on one mapped cursor and a full
`map(f).fold(...)` traversal. Sample concrete and interface routes separately where
the selected API admits them; check equal results and callback counts. Report compilation
cost and specialized code size apart from execution, and distinguish actual JIT
execution from interpreter fallback. No benchmark has been run for this comparison;
removing the upstream pull closure is not evidence for either callback choice.

## HIR architecture and module organization

Reviewed `refactor/hir-architecture` at `75a8b7ee` against the ownership constraints
in the [completed HA0-HA5 design](https://github.com/kagari-lang/kagari/blob/491f705750e96f86eb2a1dd226ed5051638fb0e9/docs/hir-architecture-design.md)
and the current [HIR guide](architecture/hir.md). The design's directory tree is
illustrative; findings below concern actual responsibilities and consumers.
The two earlier selected-body-context and terminating-guard defects are repaired
and are not repeated here. This review activates no implementation migration.

### P2: Protocol adaptation escapes the caller's search context

[Implementation counting](../crates/kagari-sema/src/aggregates/implementations.rs)
creates one `SearchBudget`, charges direct candidates, then calls
`language::semantics::intrinsic_applies` when there is no direct match. That
[protocol helper](../crates/kagari-sema/src/language/semantics.rs) can perform more
catalog searches through `iteration_outputs` or conversion/ordering requirements.
Those paths create fresh limits of 4096 or 100000 checks and depth 64, use a new
`CancellationToken::default()`, and collapse search errors into `false` or `None`.
[Native implementation selection](../crates/kagari-sema/src/aggregates/native.rs)
has the same context loss. These are live paths used by checking and instance
planning, not unused convenience functions.

A public-API characterization at the reviewed baseline used the installed
standard catalog and this source:

```text
struct Cursor {}
impl Iterator for Cursor {
    type Item = i32;
    fn next(self) -> Option<i32> { None }
}
fn main() {}
```

After analysis, obtain `Cursor`'s receiver from its source implementation, request
`Protocol::Iterable.nominal(definitions)`, and call
`AggregateCatalog::implementation_count_bounded` with empty assumptions and
`max_depth: 64`. Let `N = catalog.implementations().count()`. The baseline catalog
had `N = 224`: `max_checks: N - 1` returns `Err(LimitExceeded)`, while
`max_checks: N` returns `Ok(1)`. The direct scan consumes all N candidate checks;
the Iterator-to-Iterable adaptation then succeeds through newly budgeted searches.
The N-relative construction, rather than the incidental catalog size, defines the
reproduction. The existing direct-search limit works; nested work escapes it.

This violates the documented candidate budget including recursive requirements.
Separately, the call chain folds inner exhaustion into absence of an implementation;
the probe did not exhaust those inner fixed budgets. The disconnected cancellation
token is confirmed by the call chain; no cancellation latency was measured. The outer final cancellation check remains and can reject publication,
so this is not evidence of successful publication after cancellation.

Repair boundary: keep pure intrinsic shape rules in `language`; discharge
catalog-dependent adaptation requirements through the existing caller-owned search
budget/context and return distinct search errors. Preserve engine provenance,
assumptions, candidate charging and ambiguity rules. Do not add another solver or
cache. Extend the existing bounded-search owner in
[implementation search tests](../crates/kagari-sema/src/aggregates/implementations/tests/search.rs)
with the source Iterator scenario already covered by
[native selection tests](../crates/kagari-sema/src/aggregates/native/tests.rs).


### P3: Shared semantic utilities are owned by fact storage and checking files

The public model and catalog depend back on checking modules for pure operations:

| Operation | Current owner | Actual consumers |
| --- | --- | --- |
| Exact implementation matching | `typeck/table.rs::match_implementation` | Catalog candidate search, associated outputs and native selection; the helper does not read a `TypeTable`. |
| Possible implementation overlap by shape | `typeck/check.rs::possibly_overlapping_impls` | Catalog policy still calls this helper. The request-local coherence index uses the shared header matcher for cross-module comparisons. |
| Projection/type normalization with a supplied lookup | `typeck/associated.rs::normalize` | `TyExt::with_associated_types` and catalog normalization; the walk does not use mutable checker state. |

See the [fact table](../crates/kagari-sema/src/typeck/table.rs),
[check orchestration](../crates/kagari-sema/src/typeck/check.rs),
[associated checking](../crates/kagari-sema/src/typeck/associated.rs),
[sema type operations](../crates/kagari-sema/src/types.rs) and
[catalog consumers](../crates/kagari-sema/src/aggregates/implementations.rs).
FA05 shares the type representation and reuses cross-module overlap comparisons,
but applicability, evidence and failure rules still need the semantic review in
[HIR model review](hir-model-review.md#generic-substitution-and-trait-resolution).
Changing a shared implementation-matching rule currently requires maintaining it
inside a storage/checking owner which itself depends on the catalog. The actual
semantic dependency is obscured even though there is only one implementation.
No incorrect matching result or duplicate solver was established.

Repair boundary: give exact matching/overlap one explicit implementation-matching
owner and keep pure type normalization with its type owner. Checking and catalogs
consume these same functions. Preserve limits and recovery distinctions; do not
merge inference matching, which has different partial-information semantics, or
move unrelated helpers into `common`.

### P3: Two public bridges lack production consumers

`TypeTable::implementation_method` is still public, with no current production
callers; production planning calls the catalog method. This is an API ownership
finding, not evidence of a second production solver.
`CheckedAnalysis::to_unverified` likewise has admission-negative-test consumers,
not current production compiler callers. These surfaces expose read-only or
unverified records; no checked-input forgery was demonstrated.

Review the test-only bridges against concrete consumers:
move equivalent selection assertions to the production catalog API before removing
an unused bridge, and retain private support needed for admission-negative tests.
Preserve independent identity, cancellation, budget and old-snapshot coverage.
Do not introduce forwarding aliases or widen another module to compensate.

### Remaining file and test ownership work

The original design's concern about facade responsibilities remains partly open.
`kagari-sema/src/lib.rs` still owns internal `PreparedSignatures`/`DeclaredAnalysis`, cross-module
signature validation, signature reuse decisions, declaration preparation and full-body
orchestration. Signature queries call back into these root implementations. Moving
attribute-name validation to declaration diagnostics does not settle this broader
ownership question; file size alone is not another bug.

HR04–HR08 moved position queries, calls, methods, namespaces and documentation to the
analyzer library, and usage/attribute projections to lint. Sema's `analysis.rs` owns database
inputs and snapshot publication, not cursor projections. Remaining stage orchestration
needs a finite responsibility-led review: stage policy to its producer, request/reuse/publication
to analysis, and the facade to entrypoints. Current ownership is in the
[HIR guide](architecture/hir.md#module-responsibilities).

Private tests largely use ordinary owner-local modules. Two concrete exceptions
are [function completion](../crates/kagari-sema/src/analysis/tests/completion.rs) and
[generic completion](../crates/kagari-sema/src/analysis/tests/generic_type/completion.rs):
they exercise language acceptance through `analyze_source`, not cache/revision
internals, and belong with existing crate-level typechecking contracts. Do not move
all generic-type tests: neighboring cases genuinely test queries and reuse. No
sufficient evidence was found to delete these cases as duplicate coverage.

### Verified boundaries and review limits

The inventory covered all 261 Rust files under `kagari-hir/src`: 174 files containing
production code and 87 reachable only from test modules. Inline tests remain part
of their production files; the build script and six example files are excluded
from these source-tree counts. The inventory reused the structural checker's Rust
parser, test-scope classification and lexical LOC rules. These are navigation
counts, not complexity or performance measures. Manual review followed module
entrypoints, representative stage paths and the cited helpers' actual consumers;
it did not prove every expression-checking branch correct.

The following design boundaries were found intact:

- `hir`/lowering retain structural ownership and provenance; lowering
  does not perform name resolution or inference.
- Resolver/import modules separate scopes, graph solving and staged projections;
  their borrowed preparation records do not reenter a mutable database.
- `TypeCheckState` drops temporary inference state before publishing read-only
  facts. Written signatures and environment-normalized signatures are distinct
  stages; `ResolvedCall`/`ScalarValue` are facts even where their paths say `typeck`.
- Checked module evidence, checked dependency closure and compilation admission
  have distinct consumers. Compiler elaboration/instance planning use admitted
  inputs; no compiler callback into IDE name resolution was found. Temporary body
  expansion and MIR emission remain separate.
- Native adoption retains installed provenance and ordinary checking. Definition
  visitors/mappers validate scoped IDs without adding another semantic checker.
- HIR references in runtime/VM/backend/stdlib manifests are test dependencies;
  source-free execution and backend production boundaries remain separate.

The architectural comparison rechecked the official
[rust-analyzer layering guide](https://rust-analyzer.github.io/book/contributing/architecture.html),
[rustc HIR storage guide](https://rustc-dev-guide.rust-lang.org/hir.html) and
[THIR lifecycle guide](https://rustc-dev-guide.rust-lang.org/thir.html) on
2026-11-06 and 2026-11-07 (online guides, not pinned source versions). The relevant mechanisms are distinct
model/query boundaries, owner-based lookup and temporary typed-body expansion.
Kagari retains its explicit cancellation errors, installed native authority,
GC and reload semantics; no Salsa/unwinding or Rust ownership model is proposed.
The finite repairs above reuse existing mechanisms and make no speed claim.

The original review used temporary public-API probes for attribute queries and
bounded search at `75a8b7ee`. Those observations describe the review baseline,
not validation of later changes. Physical body arenas, R8,
general solver changes, the existing cache-retention follow-up and SA11 remain
separate. Duplicate initializer token preparation was observed across update
provenance and anonymous-instance identity, but its separate lifetime/use cases
and unmeasured cost do not justify a new cache or a performance finding here.

## HIR crate boundaries and data model review

Source-level architectural review of `kagari-hir` at `50e284f22` (~47k non-test
raw lines across 21 top-level modules), compared against pinned Rust (`5f4effd5795`,
both `rustc` and `rust-analyzer`). This records observed structural findings and
prioritized follow-ups; it activates no implementation migration and makes no
measured performance claim. Already-tracked ownership/wrapper overlap,
`lib.rs` orchestration and the writable `DefinitionContext` handoff remain owned
by [hir-model-review.md](hir-model-review.md#crate-wide-ownership-and-sharing-review).

### Intact foundations

- Stage layering (`AST -> LoweredModule -> ModuleGraph/Declarations -> Signatures/Aggregates -> Body -> CheckedProgram`)
  keeps structural lowering separate from name resolution and type checking.
- Side-table facts (`ResolvedNames`, `TypeTable`) remain decoupled from HIR syntax
  nodes, supporting error recovery and depth-bounded queries (`declarations`,
  `signatures`, `body`, `snapshot`).
- Context-scoped `DefinitionId`/`DefinitionTable` isolation, cooperative
  cancellation and analyzer/lint production separation remain intact.

### Crate boundary and dependency findings

1. **Executable provider admission leaked into `kagari-hir` (ownership fixed in FA02).**
   The compiler's [admission](../crates/kagari-compiler/src/source/admission.rs)
   now owns `ExecutableModule` matching, reserved runtime binding checks, and
   Host path/schema and Native callable evidence. HIR retains checked source
   views and semantic proofs, not provider records. FA02 removed `kagari-contract`
   and `kagari-abi` from its normal dependency tree; HIR does not depend on their
   successor, `kagari-exec`.
2. **Reload and packaging consumers lived inside `kagari-hir` (ownership fixed in FA02).**
   The compiler now owns [initializer evidence](../crates/kagari-compiler/src/source/provenance/update.rs)
   and [the exact authored-source index](../crates/kagari-compiler/src/source/provenance.rs).
   Both borrow checked source facts rather than producing HIR. Elimination of
   duplicate initializer token preparation remains a separate measurement question.
3. **Manifest dependency drift.**
   FA02 removed unused `bincode` and moved bench-only `serde` to
   `[dev-dependencies]` in [kagari-hir/Cargo.toml](../crates/kagari-hir/Cargo.toml).
   `blake3` still serves one limit-fingerprint helper.
4. **Writable identity allocator handoff (already tracked).**
   `CheckedAnalysis::definition_context` and
   `CheckedCompilation::definition_context` still expose the shared
   `DefinitionContext` writer to `kagari-compiler`. See
   [immutable HIR-to-compiler handoff](hir-model-review.md#immutable-hir-to-compiler-handoff).

### Data model and redundancy findings

5. **Mirrored recursive type trees (superseded by FA05).**
   [Shared `Ty`](../crates/kagari-types/src/ty.rs) replaces the separate frontend
   `TypeId` tree with an `Arc`-backed representation, cached hash and flags.
   Sema retains authored binder names separately in
   [`NamedGenericParam`](../crates/kagari-sema/src/types.rs). Sharing the type
   representation does not unify trait solving or remove executable validation.
6. **24-byte qualified node IDs and module-wide `HirNodes` mismatch per-body queries.**
   In the baseline [hir/ids.rs](https://github.com/kagari-lang/kagari/blob/50e284f22c3377e954a9a0a52ffc6cecbaea4d64/crates/kagari-hir/src/hir/ids.rs), every body/syntax handle
   (`ExprId`, `StmtId`, `BlockId`, `PlaceId`, `PatternId`, `TypeRefId`,
   `LocalId`, `ParamId`) stores `{ arena: LoweringId(8B), owner: HirOwner(8B), index: u32(4B) }`
   (24 bytes with padding), while the baseline
   [hir/nodes.rs](https://github.com/kagari-lang/kagari/blob/50e284f22c3377e954a9a0a52ffc6cecbaea4d64/crates/kagari-hir/src/hir/nodes.rs)
   repeats `HirOwner` on every flat vector row and plain declaration IDs
   (`FunctionId`, `StructId`, etc.) remain unchecked 4-byte `u32` indices. This
   expands child references 6x, forces 26 `HashMap`s in `TypeTable` to hash
   24-byte keys, and shifts unrelated functions' indices on any module edit.
   - *Rust reference (`5f4effd5795`):*
     [`rustc_hir_id::HirId`](https://github.com/rust-lang/rust/blob/5f4effd5795/compiler/rustc_hir_id/src/lib.rs#L97-L102)
     is 8 bytes (`OwnerId(u32)` + owner-relative `ItemLocalId(u32)`), and
     [`TypeckResults`](https://github.com/rust-lang/rust/blob/5f4effd5795/compiler/rustc_middle/src/ty/typeck_results.rs#L31-L57)
     is per-owner using 4-byte `ItemLocalId` keys.
     [`rust-analyzer`'s `Body` / `BodySourceMap`](https://github.com/rust-lang/rust/blob/5f4effd5795/src/tools/rust-analyzer/crates/hir-def/src/expr_store/body.rs#L39-L76)
     stores each body in its own `ExpressionStore` with 4-byte `Idx<T>` handles,
     separates syntax positions so trivia edits keep `Body` equal, and stores
     [`InferenceResult`](https://github.com/rust-lang/rust/blob/5f4effd5795/src/tools/rust-analyzer/crates/hir-ty/src/infer.rs)
     in dense `ArenaMap` vectors rather than hash maps. Kagari does not adopt
     Salsa, but per-body ownership and compact relative IDs directly match its
     existing `AnalysisDatabase::body(owner)` query boundary.
7. **Monolithic signature/body storage (superseded by FA05).**
   [Sema's `TypeTable`](../crates/kagari-sema/src/typeck/table.rs) is a query
   projection over shared `SignatureFacts` and per-owner `BodyCheckResult`.
   Body types use dense local slots; operation facts still have independent
   storage where they can coexist at a site. Signature facts still retain an
   implementation index, and the
   [aggregate catalog](../crates/kagari-sema/src/aggregates.rs) builds its own
   lookup records from checked signatures. Neither the table split nor sharing
   aggregate storage eliminates that projection.
8. **Legacy single-variant origin enums and stage-wrapper duplication.**
   At the review baseline, `NodeOrigin::Source(Span)` and
   `DeclarationOrigin::Source(FileSpan)` were single-variant wrappers whose
   accessors always returned `Some(...)` after non-source frontend registration
   was retired. See [HIR storage and IDs](architecture/hir.md#storage-and-ids)
   for the current source-map model.
   Wrapper overlap across `FileAnalysis`, `FileSignatures`, `Declarations` and
   `ResolvedNames` (duplicate `Arc<SourceFile>`, `Arc<LoweredModule>`,
   `Arc<NameTable>` and `Arc<NamespaceCatalog>` retention paths) is already
   scoped under [crate-wide ownership and sharing review](hir-model-review.md#crate-wide-ownership-and-sharing-review)
   and [analysis flow and naming review](hir-model-review.md#analysis-flow-and-naming-review).
9. **String-concatenated paths and uninterned node identifiers.**
   The baseline [hir/expr.rs](https://github.com/kagari-lang/kagari/blob/50e284f22c3377e954a9a0a52ffc6cecbaea4d64/crates/kagari-hir/src/hir/expr.rs) represented `m::run` as
   `ExprKind::Name { name: "m::run", explicit_type: None }` and split
   `Pair<i32>::make` across `name: "Pair::make"` plus `explicit_type: Some(t_pair)`,
   requiring downstream `"::"` splitting and preventing uniform multi-segment
   generic path representation. Node identifiers (`Name`, `Field`, `Local`) also
   store standalone `String`s instead of interned symbols.

### Candidate pre-MIR crate architecture (unactivated)

This is the original proposal, not a current crate map. FA05 implements the
HIR/sema crate seam and moves typed import projections into
[`typed_imports`](../crates/kagari-sema/src/typed_imports.rs). Sema retains lexical
body resolution and checked source views; executable provider admission remains
in the compiler. See the [active plan](frontend-and-identity-architecture-plan.md)
for the implemented boundary and remaining work.

Workspace consumer inspection at `50e284f22` showed two clean dependency seams:

- Neither `kagari-analyzer` nor `kagari-lint` calls `compile_input`,
  `update_source` or `source_inspection`; all consumers live in
  `kagari-compiler` and compiler-dependent SDK/test code.
- Inside `kagari-hir/src/imports/`, pure namespace graph solving
  (`builder`, `catalog`, `solver`, `resolve`, `bindings`, `participation`) has
  zero dependency on `typeck`/`aggregates`/`types`, whereas
  `imports/{types,functions,statics,constants}.rs` are signature-stage semantic
  projections that depend on those checking modules. Likewise, `Declarations`
  mixes declaration-identity collection with signature-stage `ImportedTypes`.

Rather than mirroring `rustc`'s 6–7 separate frontend crates (which reflect
macro-expansion/name-resolution interleaving absent in Kagari), a two-crate
frontend split matching `rust-analyzer`'s `hir-def` / `hir-ty` boundary plus
returning executable admission to `kagari-compiler` is the recommended target
before MIR lowering:

```text
Stage 0 (unchanged)   kagari-common / kagari-syntax / kagari-source / kagari-package / kagari-types
                            │
                            ▼
Stage 1               kagari-hir (~10k LOC, low churn, zero type/contract deps)
                      model (Module + per-body Body/BodySourceMap + compact IDs + Path + Symbol)
                      + lower + nameres (ModuleGraph/NamespaceCatalog/import solver)
                      + resolver (lexical bindings/captures) + pure def_map
                            │
                            ▼
Stage 2               kagari-sema (~25–30k LOC, zero kagari-contract/ABI deps)
                      ty (interned/shared TypeId + TypeFlags)
                      + signatures & semantic projections (former imports/{types,functions,statics,constants})
                      + traits (AggregateCatalog / impl matching / normalization / language protocols)
                      + body checking (per-body TypeTable / const_eval)
                      + AnalysisDatabase & read-only CheckedProgram
                       ├──► kagari-analyzer / kagari-lint (no admission/contract/MIR deps)
                       └──► Stage 3: kagari-compiler (feature = "source")
                            admission (CheckedProgram + ExecutableModule/Provider verification,
                                       former compile_input; compiler-owned InstanceKind/generated IDs)
                            + provenance (former update_source / source_inspection)
                            + elaborate (THIR-like expansion)
                            + instances / abi / layouts
                            + mir_lower -> kagari-mir
```

Explicit non-splits:

- **Do not split `hir` from `nameres` yet:** no current consumer uses lowered
  HIR without name resolution (formatting consumes `kagari-syntax`), and an
  extra crate boundary would widen `HirNodes`/`Module` internals to `pub`.
- **Do not split `typeck` from `aggregates`/`traits`:** signature checking,
  trait selection, projection normalization and body inference collaborate
  tightly; splitting them across crates would introduce artificial callback
  bridges.

Incremental extraction order if activated:

1. **Relocate compiler-only modules without adding a crate:** move
   `compile_input`, `update_source` and `source_inspection` into
   `kagari-compiler`, dropping `kagari-hir`'s `kagari-contract` and dead
   manifest dependencies and closing the writable `DefinitionContext` handoff.
2. **Establish a strict internal DAG inside `kagari-hir`:** move
   `imports/{types,functions,statics,constants}.rs` and `ImportedTypes` out of
   the name/declaration layer into the signature/semantic layer, and split
   `TypeTable` into signature vs. body tables.
3. **Extract `kagari-sema` along the established DAG seam:** once no upward
   imports remain from `{hir, lower, nameres, resolver, def_map}` to semantic
   checking, moving the upper modules into `kagari-sema` becomes mechanical.

### Original prioritized follow-up sequence

This sequence records the baseline proposal. Do not treat it as a second queue:
use the active plan for completed changes and FA06 scope.

- **P0 — Boundary and manifest cleanup:** remove dead `bincode` and move `serde`
  to `[dev-dependencies]`; relocate provider admission (`compile_input` /
  `source_registration` and its `kagari-contract` import), `update_source` and
  `source_inspection` into `kagari-compiler`; complete the immutable
  `DefinitionTable` compiler handoff; remove single-variant
  `NodeOrigin`/`DeclarationOrigin` shells and consolidate stage
  wrapper/orchestration ownership tracked in `hir-model-review.md`.
- **P1 — Core semantic data models and DAG cut:** move semantic import
  projections out of `imports/` and `ImportedTypes` out of `Declarations`;
  split `TypeTable` into signature/contract and per-body tables; replace
  recursive `TypeId` with a compact interned or `Arc`+`TypeFlags`
  representation and reduce duplication with `kagari_types::Ty`; replace
  `ExprKind::Name` `"::"` strings + split `explicit_type` with structured
  `Path` segments; then extract `kagari-sema` along the resulting DAG boundary.
- **P2 — Per-body storage and symbol density:** move toward per-body storage with
  compact 4-byte/8-byte relative node IDs and dense body fact tables, plus
  module/lowering-scoped identifier symbol interning.

## Shared crates boundary and consolidation review

Inventory and dependency audit of `kagari-common`, `kagari-types`, `kagari-abi`
and `kagari-contract` at `50e284f22`. This records observed boundaries and the
then-selected Option A consolidation direction. For the implemented FA03 boundary,
see [current architecture](architecture.md#crate-responsibility-target). Deferred
changes in the proposal below are not part of that consolidation.

### Inventory and findings at the reviewed baseline

| Crate | Non-test lines | Observed contents | Actual consumers |
| --- | --- | --- | --- |
| [`kagari-common`](https://github.com/kagari-lang/kagari/blob/50e284f22/crates/kagari-common/src/lib.rs) | ~2.8k | `identity` (~85%), `span`, `cancellation`, `identifier`, `decode_limits` | Entire workspace, including `syntax`, `format`, `source`, `package`, `library/*`, `fuzz` |
| [`kagari-types`](https://github.com/kagari-lang/kagari/blob/50e284f22/crates/kagari-types/src/lib.rs) | ~12.6k | Pure static semantics (`ty`, `scalar`/`numeric`/`range`, `visibility`, `language`) **plus** ~6k lines of backend/host/executable declaration records, verification and `bincode` wire codecs (`declaration/*`), plus a second `decode_limits` | Frontend (`hir`, `analyzer`, `cli`, `web`) and all backend/runtime crates |
| [`kagari-abi`](https://github.com/kagari-lang/kagari/blob/50e284f22/crates/kagari-abi/src/lib.rs) | 255 | Internal JIT/AOT ↔ runtime physical `#[repr(C)]` call ABI (`native_call`), `ValueType`, backend artifact descriptors (`native`), runtime ABI version constants (`version`) | **Zero independent consumers:** every workspace crate depending on `kagari-abi` also depends on `kagari-contract` |
| [`kagari-contract`](https://github.com/kagari-lang/kagari/blob/50e284f22/crates/kagari-contract/src/lib.rs) | ~19k | Physical `representation`/`layout`/`slots`/`callable`/`host`/`native_import`, plus a trait proof catalog (`types/proofs/*`, ~2k), export verifier (`exports/*`, ~1.4k), reload update-demand verifier (`updates/*`, ~3.4k), source manifest (`source/*`, ~0.8k) and a third `decode_limits` | Backend/runtime crates (`mir`, `bytecode`, `compiler`, `codegen*`, `runtime`, `stdlib`, `kagari`), plus one leaking `FoundationNative` import in `kagari-hir` |

Concrete issues:

1. **`kagari-abi` added crate fragmentation without isolation.**
   Originally split from `kagari-contract` (`bb7c4afa9`) to keep physical JIT/AOT
   calling conventions separate from semantic contracts (not as a public host C
   FFI crate; any future host C embedding API would live in a separate
   host-facing crate such as `kagari-capi`). At this baseline it had only 255 lines, zero
   consumers that do not already depend on `kagari-contract`, and splits
   [`ValueType`](https://github.com/kagari-lang/kagari/blob/50e284f22/crates/kagari-abi/src/representation.rs) from
   [`semantic_representation`](https://github.com/kagari-lang/kagari/blob/50e284f22/crates/kagari-contract/src/representation.rs)
   across two crates.
2. **Duplicate module names and three copies of `decode_limits.rs`.**
   `decode_limits.rs` is duplicated across `kagari-common`, `kagari-types` and
   `kagari-contract`. Top-level modules `callable`, `language`, `numeric` and
   `types` collide between `kagari-types` and `kagari-contract`, obscuring
   ownership.
3. **`kagari-types` leaks backend/host declaration and wire payloads into the frontend.**
   Frontend tools (`kagari-analyzer`, `kagari-web`, `kagari-hir`) need `Ty`,
   `Visibility`, `Scalar`/`Numeric` and `Protocol`/`LangRole`, but currently pull
   in `ExecutableModule`, `HostPathDeclaration`, `NativeDeclaration`,
   `declaration::verify` and `declaration::wire`.
4. **`kagari-contract` acts as an ~19k-line backend catch-all.**
   Besides shared executable contracts, it hosts large reload-update (`updates/*`)
   and source-manifest (`source/*`) subsystems that belong closer to
   artifact/reload owners.

### Selected direction: Option A — `kagari-base` / `kagari-types` / `kagari-exec`

The original proposal follows. Its line counts are estimates; its possible
`updates` and `source` relocations are not implemented by FA03.

Adopt a strict 3-layer shared-crate boundary with boundary-enforcing names
(deferring Option B's 2-crate merge so `kagari-syntax`, `kagari-format`,
`kagari-package` and `fuzz` stay free of semantic type dependencies, and
avoiding `kagari-core` / `kagari-foundation` which collide with `library/core`
and `FoundationNative`):

1. **`kagari-base` (renamed from `kagari-common`, language-agnostic base, ~2.8k):**
   Retains `identity`, `span`, `cancellation`, `identifier` and the single
   consolidated `decode_limits` module (eliminating copies in `kagari-types` and
   `kagari-contract`). No language types, ABI or executable validation.
2. **`kagari-types` (retained name, slimmed frontend+backend static language model, ~6k):**
   Retains only pure static semantics (`ty`, `scalar`/`numeric`/`range`,
   `visibility`, `language`/`Protocol`/`LangRole`). Relocates backend/host/
   executable declarations (`ExecutableModule`, `HostPathDeclaration`,
   `NativeDeclaration`, `declaration/wire/*`, `declaration/verify`) out to
   `kagari-exec`.
3. **`kagari-exec` (renamed from `kagari-contract` + absorbing `kagari-abi`; backend/runtime executable boundary; zero frontend deps):**
   - Frontend crates (`syntax`, `hir`, future `sema`, `analyzer`, `lint`) must
     not depend on `kagari-exec`.
   - Absorbs 255-line `kagari-abi` as `kagari-exec::abi` (putting `ValueType`
     and `semantic_representation` together), unless a concrete AOT/backend
     consumer later removes its `kagari-exec` dependency and genuinely requires
     a standalone physical ABI crate.
   - Absorbs the backend/host/executable declaration and wire modules relocated
     from `kagari-types`, renames colliding modules (`callable`, `language`,
     `numeric`, `types`) to reflect executable roles, and evaluates relocating
     artifact/reload-specific `updates/*` and `source/*` to `kagari-bytecode` or
     a dedicated reload layer.

### HIR-facing shared-crate slice and Source-to-Compiler handoff

Exhaustive production-import audit of `crates/kagari-hir/src` at `d4f43d292`
identifies exactly which shared-crate items belong to the Source → HIR →
`CheckedProgram` pipeline and exposes two retired-frontend ghost fields still
polluting lowered HIR:

- **From `kagari-common` (target `kagari-base`):** `span::Span`,
  `cancellation::{CancellationToken, Cancelled}`, `identity`
  (`PackageId`, `ModuleIdentity`, `ModuleIdentityError`, path limits,
  `DefinitionKind`, `DefinitionPath`), `identity::table`
  (`DefinitionId`, `DefinitionTable`, `ModuleHandle`), `identity::metadata` /
  `mapping` / `scoped`, and construction-internal `DefinitionContext` (not
  re-exported through checked handoffs). `decode_limits` and `table::wire` are
  unused by HIR.
- **From `kagari-types` (retained pure static slice):**
  - `scalar::{BuiltinType, IntegerType}`, `numeric`, `conversion`,
    `range::RangeKind`, `surface`.
  - `visibility::Visibility`, plus `NameNamespace` and `VariantShape` (promote
    out of `declaration/` when slimming `kagari-types`).
  - `language::{Protocol, role::LangRole, binding, comparison, requirements, adapter}`
    together with the small portable header DTOs (`FnDecl`, `TraitDef`,
    `TypeDef`, `VariantDef`, `Param`, `AssociatedTypeDef`) used by
    [language/items/projection.rs](https://github.com/kagari-lang/kagari/blob/d4f43d2927894869f6139a82ba9f6fbfe4431c05/crates/kagari-hir/src/language/items/projection.rs)
    for core protocol-shape validation.
  - `ty::{Ty, NominalTy, GenericParam, GenericBound, matching::impl_headers_overlap, substitution::{MAX_TYPE_DEPTH, MAX_TYPE_NODES}}`
    and `declaration::ownership::trait_impl_orphan_error`.
- **HIR ghost fields (removed in FA02):** `FunctionImplementation::Native` is
  a unit variant, and the conversion role is derived only in the trait signature.
  Compact `LoweredModule` ownership and representation remain FA04 work.
- **Relocate out of HIR with `compile_input`:** all remaining
  `kagari-types::declaration::{executable, host, native, path, verify, requirement}`
  imports, `typeck/native_contracts.rs`, and the crate's single
  `kagari-contract` import (`FoundationNative` in
  [source_registration.rs](../crates/kagari-compiler/src/source/admission/source_registration.rs))
  belong to `kagari-compiler`'s admission stage (`kagari-exec`), leaving the
  entire Source → `CheckedProgram` pipeline strictly free of `kagari-exec`.

Target Source → `CheckedProgram` → Compiler handoff spine:

```text
SourceSnapshot + Parse
  -> [1] LoweredModule    (base::Span + types::{BuiltinType, Visibility, VariantShape}; zero DefinitionId/Ty)
  -> [2] NameResolution   (ModuleGraph/NamespaceCatalog + DefMap + ResolvedNames; adds ModuleHandle/DefinitionId/NameNamespace)
  -> [3] SemanticFacts    (SignatureTable + AggregateCatalog + per-body BodyTypeTable; adds types::{Ty, Protocol, Numeric, orphan/overlap})
  -> [4] CheckedProgram   (read-only DefinitionTable + error-free module closure + ProgramExports; sole HIR/Sema -> compiler handoff)
  === boundary: kagari-compiler enters kagari-exec ===
  -> [5] AdmittedProgram  (reconciles CheckedProgram with ExecutableModule providers / FoundationNative + provenance + compiler-owned InstanceKind)
  -> elaborate -> instances / layouts -> mir_lower -> kagari-mir
```

## Context-free DefinitionId and DefinitionContext retirement review

Architectural audit of `DefinitionContext`, `DefinitionTable` and `DefinitionId`
at `d4f43d292`, extending the existing
[immutable HIR-to-compiler handoff](hir-model-review.md#immutable-hir-to-compiler-handoff).
This is the historical audit. FA01 implemented the shared name and retired
context/table remapping; the [identity architecture](architecture.md#definition-identity-ownership)
now owns the implemented contract. The [frontend plan](frontend-and-identity-architecture-plan.md)
keeps executable identity (`ExecutableItem`) separate and supersedes the order below.

### Empirical evidence and root cause

Workspace-wide inspection at `d4f43d292` establishes three facts:

1. **Zero external array indexing by `DefinitionId`:** outside
   [the former table owner](https://github.com/kagari-lang/kagari/blob/d4f43d292/crates/kagari-common/src/identity/table.rs), `DefinitionId::index()`
   has **0** production callers. Every HIR, contract, MIR, bytecode, compiler and
   runtime structure stores `DefinitionId` in `HashMap`/`BTreeMap`, while runtime
   execution hot loops already resolve declarations to dense runtime-local `u32`
   slot indices during loading/publication.
2. **Massive cross-boundary remapping boilerplate:** because `DefinitionId` binds
   a mutable table ID (`table: DefinitionTableId, index: DefinitionIndex`), every
   boundary between `AnalysisDatabase`, `NativeModule`, `BytecodeArtifact`,
   `Runtime` and disassembly forces deep cloning and ID rewriting — accounting
   for **41 `mapping.rs` files** and **64 files implementing `RemapDefinitions`**,
   plus pervasive `DefinitionMetadata<T>` wrappers and `Arc<Mutex<DefinitionTableBuilder>>`
   (`DefinitionContext`) leakage across immutable snapshots.
3. **Pervasive table threading for basic metadata inspection:** production code
   contains **1,257** calls to `.resolve()` / `.parent()` / `.module_of()` /
   `.contains()` / `.lookup_*()`, forcing `&DefinitionTable` or `&DefinitionContext`
   parameters across layers just to read a declaration's module, parent or name.

In short, Kagari currently pays the full complexity cost of table-scoped integer
IDs without capturing `rustc`'s `IndexVec<LocalDefId, T>` dense-indexing payoff.

### Reference comparison (`rustc` `5f4effd5795`)

- [`rustc_span::def_id::DefPathHash`](https://github.com/rust-lang/rust/blob/5f4effd5795/compiler/rustc_span/src/def_id.rs#L61-L104)
  provides a context-free 128-bit deterministic identifier across crate/session
  boundaries, while [`rustc_middle::ty::InstanceKind`](https://github.com/rust-lang/rust/blob/5f4effd5795/compiler/rustc_middle/src/ty/instance.rs#L60)
  separates compiler-generated shims/closures from source `DefId`s.
- For Kagari, a pure 128-bit hash `DefId(u128)` would eliminate `RemapDefinitions`
  and `Mutex` sharing, **but** would still require threading an auxiliary
  `&DefNames` table through the 1,257 module/parent/name inspection calls and
  verifying hash-to-path integrity when loading untrusted `.kbc` artifacts.
- By contrast, an **8-byte immutable parent-linked `Arc<DefinitionNode>`**
  (isomorphic to the compacted [ModuleIdentity](https://github.com/kagari-lang/kagari/blob/d4f43d292/crates/kagari-common/src/identity.rs))
  eliminates *both* remapping and table threading, keeps zero collision/forgery
  surface, and unifies `DefinitionId`/`DefinitionPath` and
  `ModuleHandle`/`ModuleIdentity`.

### Original target design

1. **Context-free 8-byte persistent `DefinitionId`:**
   ```rust
   #[derive(Clone)]
   pub struct DefinitionId(Arc<DefinitionNode>);

   enum DefinitionNode {
       Root {
           hash: u64,              // process-local RandomState; never serialized
           module: ModuleIdentity, // 8-byte Arc
       },
       Child {
           hash: u64,              // incrementally hashed from (parent.hash, kind, occurrence, name)
           parent: DefinitionId,   // O(1) shared parent chain
           module: ModuleIdentity, // cached O(1) module accessor
           kind: DefinitionKind,
           occurrence: u32,
           depth: u8,              // O(1) depth and MAX_IDENTITY_PATH_SEGMENTS checks
           name: Box<str>,
       },
   }
   ```
   - **Properties:** 8-byte stack size (`Option<DefinitionId>` = 8 bytes); lock-free
     `Send + Sync`; O(1) `Clone`, `Hash`, `module()`, `parent()`, `name()`, `kind()`,
     `depth()`, and `Arc::ptr_eq` / `hash` fast-path `Eq`; deterministic canonical
     path-lexicographical `Ord` (comparing `module()` in O(1) across modules and
     typically 1–2 parent levels within the same module).
   - **Wire format:** `.kbc` artifacts retain deduplicated tree encoding
     (`PortableDefinitionTable` with `MAX_PORTABLE_IDENTITY_RECORDS` and
     `MAX_IDENTITY_PATH_SEGMENTS` preflight limits). Decoding constructs shared
     `Arc<DefinitionNode>` values in topological order once and discards the
     temporary decode table immediately afterward.
   - **Retirements:** `DefinitionContext`, `DefinitionTable`, `DefinitionTableBuilder`,
     `DefinitionMetadata<T>`, `DefinitionPath`, `ModuleHandle`, and all 41
     `mapping.rs` / 64 `RemapDefinitions` implementations become unnecessary.
2. **Compiler-owned `ExecutableItem` (separate from source `DefinitionId`):**
   Represent compiler-synthesized bodies and adapters explicitly (e.g.,
   `Source(DefinitionId)`, `StaticInitializer(DefinitionId)`,
   `Closure { owner: DefinitionId, index: u32 }`,
   `AsyncResume { owner: DefinitionId, index: u32 }`, `IntrinsicBridge { ... }`)
   instead of synthesizing fake source declarations under `DefinitionKind::Function`.
3. **Explicit trade-offs accepted:**
   - `DefinitionId` changes from `Copy` to `Clone` (8-byte atomic refcount, same
     as `ModuleIdentity`). Runtime VM/JIT execution hot loops do not hold or clone
     `DefinitionId` per instruction; they operate on load-time dense slot indices.
   - `Ord` within the same module traverses a bounded parent chain (usually depth
     1–2, max 64) rather than comparing raw allocation indices, trading a tiny
     ordering cost for allocation-order-independent determinism.

### Superseded 2-step sequence

1. **Step 1 — Separate compiler-generated identities (`ExecutableItem`):**
   Introduce `ExecutableItem` in `kagari-compiler` / `kagari-exec` and revoke
   `CheckedAnalysis::definition_context()` and
   `CheckedCompilation::definition_context()` so compiler lowering is strictly
   read-only over HIR identities.
2. **Step 2 — Replace table-scoped `DefinitionId` with 8-byte `Arc<DefinitionNode>`:**
   Migrate `DefinitionId` (unifying `DefinitionPath` and `ModuleHandle` ->
   `ModuleIdentity`), keep deduplicated tree codecs strictly at wire boundaries,
   and remove `DefinitionContext`, `DefinitionTable`, `DefinitionMetadata` and
   the 41 `mapping.rs` / 64 `RemapDefinitions` modules.

### FA01 post-implementation review

Reviewed `b671212cf..dd2ab011c`, including the partial cutover at `aaa097b3f`.
Shared declaration names remain the right model. The issues below concern who
owns a checked fact, whether a check supplies an independent guarantee, and what
is recomputed after the old table is gone. Findings are from code-path inspection;
no new reproductions or performance measurements were run. They do not replace
FA01's recorded local acceptance or authorize FA02–FA06.

#### Correctness and resource boundaries

1. **P1 — Portable decoding no longer shares symbol text (FA01 regression).**
   [The wire decoder](https://github.com/kagari-lang/kagari/blob/dd2ab011c/crates/kagari-common/src/identity/wire.rs#L193) resolves a
   dictionary symbol for each child, but [`DefinitionId::child`](https://github.com/kagari-lang/kagari/blob/dd2ab011c/crates/kagari-common/src/identity/definition.rs#L77)
   hashes and copies the whole name into that node. The old table shared symbol text.
   A name used by many distinct nodes is now expanded repeatedly before semantic
   admission, even if some nodes are unused. The file-byte limit and node count
   do not bound that expansion in proportion to the file size. Share immutable
   text and its precomputed hash within each decode; keep exact value equality,
   dictionary validation, the 64/65 depth boundary, and existing wire bytes. Check
   shared storage on a representative repeated symbol rather than asserting timing.
2. **P1 — Invocation cancellation can poison a linked signature (FA01 regression).**
   [`TypeArgument::parameter`](../crates/kagari-runtime/src/frame/types/arguments.rs#L113)
   memoizes `Result`. Its derivation now reads the active execution's cancellation
   token, while [`NativeCall::result_type_parameter`](../crates/kagari-runtime/src/native/context.rs#L408)
   borrows the linked function's reusable signature. If first derivation observes
   cancellation, the same error can be returned to later uncancelled invocations.
   Preserve cancellation polling and cache only successful derivation, not
   invocation-local errors. Exercise cancellation followed by successful retry on
   the exact same prepared signature.
3. **P1 — Preserved calls can use proofs outside the consuming closure (preexisting gap).**
   [KBC](../crates/kagari-bytecode/src/program.rs#L388) and
   [MIR](../crates/kagari-mir/src/program.rs#L789) check update semantics with a
   publication-wide catalog, then check the explicit IDs against lexical scopes.
   [`SharedCall::check`](https://github.com/kagari-lang/kagari/blob/dd2ab011c/crates/kagari-contract/src/callable/shared.rs#L113) may
   satisfy a bound by finding an implementation not named by the edge. If a
   consumer can see the trait but only a sibling supplies its implementation, the
   ID walk cannot detect that proof lookup escaped the consumer's closure. This
   concerns retained evidence, not a demonstrated bypass of ordinary emitted-call
   verification. Check semantic proofs with the body placement's catalog. Put the
   duplicated [MIR](../crates/kagari-mir/src/verify/ownership.rs#L173) and
   [KBC](../crates/kagari-bytecode/src/program/identity.rs#L126) field-to-scope policy
   in Contract, leaving each backend responsible for its actual inventory and
   diagnostics. Keep authored recipe references lexical and source-to-materialized
   body associations separately checked; a trait default may be placed in a module
   its source does not import.

#### Redundant work and ownership

4. **P2 — Physical module lookup rebuilds every candidate prefix (FA01 regression).**
   [`NamespaceCatalog::absolute`](../crates/kagari-hir/src/imports/catalog.rs#L558)
   constructs and hashes a `ModuleIdentity` for each successive prefix. A rootless
   package with a long absent path keeps doing work after physical matching is
   impossible, without polling cancellation in that loop. The previous lookup
   traversed existing module edges and short-circuited each probe on the first
   missing component. [Analyzer navigation](../crates/kagari-analyzer/src/navigation.rs#L179)
   repeats absolute lookup for each written prefix. Walk the catalog's physical
   prefix index with cancellation and stop at a missing edge. Do not apply the
   physical module depth limit to subsequent namespace or alias traversal.
5. **P2 — The compiler discards and recomputes the same MIR verification.**
   [`prepare_modules`](../crates/kagari-compiler/src/source/program/candidate.rs#L98)
   verifies a module and strips the verified result. Evidence capture only borrows
   those modules; [`optimize`](../crates/kagari-compiler/src/source/program/update_records.rs#L31)
   verifies them again unchanged on the optimizing path. Carry the verified local
   result through evidence capture. Keep final linked verification, which sees the
   resulting product and enforces cross-module contracts.
6. **P2 — Runtime rebuilds declaration and dependency facts already established by the seal.**
   [Linked bytecode verification](../crates/kagari-bytecode/src/program.rs#L106)
   inventories declarations by owner and computes each module's closure.
   [Runtime adoption](../crates/kagari-runtime/src/module.rs#L279) rebuilds those
   declaration sets. Each fresh [`LexicalDefinitions`](../crates/kagari-runtime/src/module/inventory.rs#L109)
   that needs an external name walks the dependency graph and searches the sets,
   even though the name identifies its logical owner. Retain reusable facts in the
   exact verified product; keep recipient-specific Host slot matching separate.
   [Interface member lookup](../crates/kagari-runtime/src/native/interfaces/binding.rs#L146)
   likewise reconstructs a program-wide trait index and name nodes for each query.
   Reuse declaration facts from the supplying version, not the current publication
   or a process-wide cache.
7. **P2 — Native drafts repeatedly build and discard complete inventories.**
   [`define_type` and `define_trait`](../crates/kagari-runtime/src/native/assembly/draft.rs#L214)
   rebuild the module's declaration set after every insertion and discard it.
   [Catalog construction](../crates/kagari-runtime/src/native/catalog/ownership.rs#L138)
   repeats the collection. Before FA01 the walk populated the identity table; it
   now rescans growing prefixes of a batch without retaining anything. Check
   early record-local errors or limits before inserting, and leave full membership
   validation at sealing, where the inventory is actually consumed. In the
   preexisting [KBC](../crates/kagari-bytecode/src/verifier/statics.rs#L32) and
   [MIR](../crates/kagari-mir/src/verify/statics.rs#L46) static checks, a local slot
   also searches its own list for the very record being iterated. Remove only that
   local self-lookup; imported slots must still match the exact supplier record.

#### Narrow remaining admission checks

- [HIR callable admission](https://github.com/kagari-lang/kagari/blob/dd2ab011c/crates/kagari-hir/src/compile_input/program.rs#L208)
  checks parameter and result types but omits bounds that
  [ABI lowering consumes](../crates/kagari-compiler/src/source/lower/abi.rs#L371).
  Inconsistent internal facts can carry an undeclared bound into lowering; this
  is not a demonstrated source-language bypass. Cover compiler-consumed signature
  references at the existing admission boundary, not by restoring a full analysis
  re-walk.
- [Preserved `Direct` edges](https://github.com/kagari-lang/kagari/blob/dd2ab011c/crates/kagari-contract/src/updates/admission/semantic.rs#L119)
  require an exact declared callable but do not check type-argument arity. Use
  the callable's checked binder facts; an optimized-away application need not
  have a materialized target.

Fix transient-error caching and decode expansion first, then proof scope, then
remove redundant preparation. Preserve `SourceUnit` and `BodyKey` ownership,
installation and generation isolation, exact Host bindings, and the distinction
between wire structure and declaration membership. They establish different facts.

## Target frontend data model, analysis flow and API consolidation

Follow-up audit at `d4f43d292` inspecting analysis orchestration, HIR memory
layout, downstream handoff structures and public API ergonomics across
`kagari-hir`, `kagari-analyzer`, `kagari-lint` and `kagari-compiler`. This
records the original observations and distinguishes FA05 changes from open
work. The [active plan](frontend-and-identity-architecture-plan.md) owns sequencing
and acceptance; FA06 has not been implemented.

### Additional flow, layout and ergonomics findings

1. **Inline `SmallVec<[24B_ID; 4]>` bloats simple HIR nodes to ~160–200 bytes.**
   At the baseline, `TypeBuffer` in `hir/ty.rs` and `ExprBuffer` in `hir/expr.rs`
   inlined four 24-byte qualified IDs (`4 × 24B + 8B = 104B`).
   Combined with `String`/`Vec` fields on `TypeKind::Generic` or `ExprKind::Call`,
   even trivial nodes such as `i32` (`TypeKind::Named`) or literal `1`
   (`ExprKind::Literal`) pay ~160–200 bytes per row in `HirNodes` (plus 8 bytes
   of repeated `HirOwner`). `TypeMember::Named(String)` adds a third
   single-variant shell alongside `NodeOrigin` and `DeclarationOrigin`.
2. **Repeated preparation and lookup.**
   - FA05 [shares aggregate indexes](../crates/kagari-sema/src/aggregates.rs)
     across reachability-filtered views, reuses constant resolution and checked
     facts within the request, and limits selected-body constant preparation to
     eligible owners. Full snapshots still prepare each module's body environment;
     the [body entrypoints](../crates/kagari-sema/src/lib.rs) still complete lexical
     resolution and produce binding declarations for the final result.
   - [Signature completion](../crates/kagari-sema/src/analysis/signatures.rs)
     still attaches diagnostics to per-module results. It shares signature facts
     rather than copying a monolithic table and reuses
     [cross-module overlap comparisons](../crates/kagari-sema/src/aggregates/implementations/overlap.rs)
     within the request. The old `DefinitionMetadata` identity walks are not
     current code; checked admission still validates membership.
   - [`AnalysisDatabase`](../crates/kagari-sema/src/analysis.rs) stores no
     cross-request source-analysis cache. A fresh `body(fn_a)` query still
     prepares structure and signatures across the supplied snapshot, even though
     it no longer prepares every unrelated module's constants.
   - `AnalysisSnapshot::declaration` still scans files, and
     [`CheckedProgram::source_function`](../crates/kagari-sema/src/program.rs)
     checks the exact source unit before searching its function records.
3. **Downstream wrapper proliferation and deep call chains.**
   - [kagari-analyzer/src/lib.rs](../crates/kagari-analyzer/src/lib.rs) must
     implement `AnalyzerQueries` six separate times (`FileAnalysis`,
     `AnalysisSnapshot`, `FileDeclarations`, `DeclarationSnapshot`,
     `FileSignatures`, `FunctionAnalysis`) because each stage publishes an
     incompatible wrapper type.
   - [kagari-lint/src/lib.rs](../crates/kagari-lint/src/lib.rs) requires
     6-step chains such as
     `snapshot.module_graph().catalog.definitions().module_identity(*identity)`
     just to inspect a module's package; callers face 6+ synonymous signature
     types and 8+ declaration types, plus inconsistent error/panic conventions
     (`HirNodes::expr` panics, `BodySignatures::parameter` returns `Option`,
     `DefinitionTable::resolve` returns `Result`, plain IDs skip arena checks).

### Storage direction and current status

1. **Compact per-body HIR (original FA04 design):**
   - 4-byte `Copy` body/module-local IDs (`ExprId(u32)`, `StmtId(u32)`,
     `PatId(u32)`, `TypeRefId(u32)`, `LocalId(u32)`, `Symbol(u32)`).
   - 8-byte `IdRange<T> { start: u32, len: u32 }` indexing flat pools on `Body`
     (replacing `SmallVec<[24B_ID; 4]>`), with compile-time `size_of` assertions
     keeping `Expr` and `TypeRef` at `<= 40` bytes.
   - Structured `PathSegment { name: Symbol, args: IdRange<TypeRefId>, bindings: IdRange<AssocBinding> }`
     replacing `"::"`-joined strings and split `explicit_type`.
   - Split `LoweredModule` into `items: ModuleItems` (headers + `sig_types`,
     zero `DefinitionId`/`Ty`), `bodies: Vec<Arc<Body>>` and parallel
     `body_sources: Vec<Arc<BodySourceMap>>` (so whitespace/comment edits keep
     semantic `Body` equal, and body-only edits keep `ModuleItems` unchanged).
2. **Unified semantic type (FA05):** [`Ty`](../crates/kagari-types/src/ty.rs)
   is an `Arc` handle with a cached structural hash and `TypeFlags`, not an
   interned session ID. Semantic facts and executable inputs use the same type
   representation, with separate validity checks at their boundaries.
3. **Separated semantic storage (FA05):** `ModuleSignatures` uses shared
   `SignatureFacts`; `BodyCheckResult` stores relative-slot facts per body.
   The catalog shares its underlying indexes across module visibility views.
   The retained `TypeTable` API, multiple coexisting operations at a site, and
   lowering-local navigation records are not erased by the storage split.

### Target analysis flow and unified API (unactivated)

This is the original design sketch, not an implemented schedule. In particular,
FA05 does not add cross-request caches or a workspace-wide topological constant
pass. See the active plan for the FA06 contract.

```text
Stage 0  Parse & Lower        cached per (FileId, Revision, ParseLimits) -> Arc<LoweredModule>
                              (if ModuleItems fingerprint is unchanged, Stage 1 & 2 stay cached)
Stage 1  Name Resolution      workspace ModuleItems + PackageEnvironment -> ModuleGraph + DefMap (8B DefinitionId)
Stage 2  Signatures/Globals   ModuleSignatures + single shared Arc<AggregateCatalog>
                              + single-pass global checks (protocols, orphan rules, overlapping impls)
                              + topological const_eval -> CheckedConstants
Stage 3  Per-Body Checking    independent & cached per BodyId -> Arc<BodyCheckResult> (lock-free, parallelizable)
Stage 4  CheckedProgram       sole read-only HIR/Sema -> compiler handoff (error-free closure, zero kagari-exec)
Stage 5  kagari-compiler      admission (CheckedProgram + ExecutableModule/FoundationNative + ExecutableItem)
                              + optional provenance -> elaborate -> instances/layouts -> mir_lower
```

Consolidate the 15+ public stage wrappers into one layered read-only query API:
`SemanticDb` (owning lightweight 3-tier caches for `LoweredModule`,
`WorkspaceSignatures` and `BodyCheckResult`) → `ProjectView` (`module`,
`package_modules`, `diagnostics`, `check_program`) → `ModuleView<'_>`
(`identity`, `items`, `signatures`, `body`) → `BodyView<'_>` (`expr`,
`expr_span`, `expr_type`, `selection`, `resolution`). `kagari-analyzer`
implements one query layer over `ProjectView`, `kagari-lint` iterates
`package_modules` directly, and `kagari-compiler` consumes `CheckedProgram`
with per-body `(&Body, &BodyCheckResult)` pairs.

### Original 5-wave execution sequence

The waves below are historical design context. Active phases and acceptance
belong to the frontend plan.

| Wave | Scope | Independent payoff |
| --- | --- | --- |
| **Wave 1 — Cleanup & boundary stop-bleed** | Remove ghost HIR fields (`NativeContract`, `TraitDef.conversion_adapter`) and `lower/identity.rs`; move `compile_input`, `typeck/native_contracts`, `update_source` and `source_inspection` into `kagari-compiler`; drop dead `bincode`/bench-only `serde` and `kagari-contract` from `kagari-hir`; introduce `ExecutableItem` and revoke `definition_context()`; fix per-module `overlapping_implementations` and double `DefinitionMetadata::checked`. | Clean compiler/HIR boundary (`kagari-hir` free of `kagari-contract`), no redundant global overlap or metadata checks. |
| **Wave 2 — Shared crates & context-free `DefinitionId`** | Consolidate shared crates under Option A (`kagari-base` / `kagari-types` / `kagari-exec`, absorbing `kagari-abi` and unifying `decode_limits`); migrate `DefinitionId` to 8-byte persistent `Arc<DefinitionNode>` and retire `DefinitionContext`, `DefinitionTable`, `DefinitionMetadata`, `DefinitionPath`, `ModuleHandle` and all 41 `mapping.rs` / 64 `RemapDefinitions` modules. | Eliminates thousands of lines of remapping boilerplate and `&DefinitionTable` threading. |
| **Wave 3 — Compact per-body HIR** | Split `LoweredModule` into `ModuleItems` + per-body `Body`/`BodySourceMap`; move to 4-byte IDs, 8-byte `IdRange`, `Symbol(u32)` and structured `PathSegment` with compile-time node-size assertions. | ~4–5x smaller HIR nodes and body-level edit isolation. |
| **Wave 4 — Unified `Ty`, split tables & `kagari-sema` extraction** | Superseded by FA05's shared `Ty`, split signature/per-body fact storage, shared aggregate indexes and semantic crate extraction. | Removes the mirror type and monolithic fact storage, not the staged query wrappers. |
| **Wave 5 — Unified `SemanticDb`/`ProjectView` API & 3-tier cache** | Replace stage wrapper proliferation with `SemanticDb`/`ProjectView`/`ModuleView`/`BodyView` and lightweight 3-tier caching; collapse `kagari-analyzer`'s 6 query adapters into 1. | Fast single-body incremental LSP/editor queries and flat downstream APIs. |

## Syntax and HIR follow-ups

These follow-ups remain outside the completed local contract repairs from the
2026-11-06 reviews. Current grammar and optional-fact contracts live in the
[syntax](architecture/syntax.md) and [HIR](architecture/hir.md) architecture.
The original review baseline was `76ef0798767920649152dbbe235a0ea70bf8e21c`.


### Cache retention policy follow-up

The historical whole-`FunctionAnalysis` body-cache retention finding was superseded
by a design that weakly referenced graph/query contexts. That is not the current
query policy: see [request-local work and retained results](architecture/hir.md#query-work-reuse-and-publication).

Any future bounded strong-retention proposal should specify a concrete warm-query
workload, retained unit, eviction/invalidation and database-clone behavior; measure
reuse value and retained bytes. Preserve fact/context separation and scoped-ID
checks. The HR04–HR08 review did not establish a memory or latency improvement.

### Ambiguous comma-separated comparison lookahead

The parser's type-shape probe now stops at impossible type tokens or unmatched
closing delimiters. Independent `val z = x < y;` statements no longer scan later
statements; [work counts and timings](performance-baseline.md#independent-comparison-lookahead-2026-11-06)
cover that repaired workload.

A wide tuple such as `(x < y, x < y, ...)` still contains tokens that could belong
to nested generic arguments until the enclosing `)`. Repeated probing of those
ambiguous prefixes can therefore still revisit suffixes. This is a source-level
complexity concern, not a measured IDE workload or a claim of incorrect parsing.
Measure its practical cost before choosing a parse-local reuse policy; preserve
Kagari's generic constructors, qualified paths and ordinary comparison meanings.
No global linear-time parser guarantee or additional cache is introduced here.

## RefCell ownership and borrow boundaries

User direction recorded 2026-10-28: do not pursue repository-wide RefCell removal.
If replacement makes ownership plumbing, lifetimes, execution contexts or unsafe
invariants substantially more complicated without a concrete benefit, retain the
existing interior-mutability design. This is a review criterion, not a diagnosed
performance defect or authorization for an API/runtime migration.

### Observed uses and distinctions

The [engine](../crates/kagari/src/engine.rs) wraps its source and analysis
Databases in RefCell so [source operations](../crates/kagari/src/engine/source.rs)
can update inputs, settings and query caches through `&self`. Explicit `&mut self`
is a possible simplification here, but only after reviewing callers and session
ownership; these preparation-side borrows are not established execution hotspots.
Other inspected owners include runtime GC storage/root tables, host borrowing
and execution state. Native compilation now has a separate exclusive compiler owner;
Runtime current lookup/publication is local and installation handles are identity-only.
Their purposes and constraints differ; this inspection is not an exhaustive audit.

As documented by [Rust's cell module](https://doc.rust-lang.org/std/cell/index.html)
(reviewed 2026-10-28), RefCell enforces borrowing dynamically and is not a mutex or
an atomic synchronization primitive. Conflicting `borrow`/`borrow_mut` calls panic;
fallible borrowing can report conflicts explicitly. RefCell is not Sync, but its
presence alone does not prove a type is not Send. Thread transfer and concurrent
sharing are separate questions. One Runtime driver prevents concurrent execution,
not same-thread aliasing or synchronous script-to-host-to-script reentry.

### Review criteria

- Retain short, localized borrows with a clear state owner and intentional conflict
  behavior. Query caches and low-frequency preparation do not warrant redesign
  merely because their APIs use interior mutability.
- Prefer ordinary exclusive access where it genuinely simplifies the complete
  call chain. When an exclusive `&mut RefCell<T>` already exists, `get_mut()` can
  provide access without a dynamic borrow check; replacing the type everywhere
  is not a prerequisite. Do not introduce elaborate context/lifetime plumbing just
  to reduce the occurrence count.
- Investigate borrows crossing host callbacks, reentry, collection or teardown.
  Release or narrow storage borrows before transitions that legitimately need the
  same state; preserve transactional mutation, roots and trap/cancellation cleanup.
  Dynamic host-loan validation is a semantic boundary, not redundant merely because
  a Rust RefCell is removed. Fallible borrowing is not permission to reject a
  previously supported reentrant operation rather than fixing its ownership.
- Measure repeated checks in instruction/operand hot paths before optimizing.
  Where safe, borrow once over a bounded region rather than once per tiny operation,
  without extending that borrow across allocation/callback/safepoint boundaries
  that require release. Do not assume either that all checks are expensive or that
  the compiler always eliminates them.
- Revisit ownership if cells conceal mixed responsibilities or circular access.
  Do not substitute Mutex/RwLock, unchecked UnsafeCell or raw pointers solely to
  remove RefCell. Cross-thread frozen-product/cache design remains owned by the
  [Runtime product/publication owner](architecture/runtime.md#core-data-structures), not this review entry.

Any proposed change must identify its actual owner, affected call/borrow boundaries
and a concrete simplification, reproduced correctness issue or measured cost.
Validate selected source-session/query contracts for engine changes, and relevant
host-reentry, GC/root, cancellation/trap and cleanup contracts for runtime changes.
Performance claims require matched measurements and the repository's usual recorded
environment/workload limits. Apply normal focused/local-check/CI policy if activated;
no blanket rewrite, new benchmark or behavioral test is performed by this note.

## Source line-index costs

Recorded 2026-10-28; inspection only, implementation deferred. This is an
unmeasured optimization candidate, not an established large-project bottleneck.
No benchmark, speedup or end-to-end latency attribution is claimed.

### Current ownership and cost

[`LineIndex::new`](../crates/kagari-source/src/line_index.rs) scans UTF-8 bytes
for LF and stores line starts and ends, excluding CR from CRLF line content.
Construction is O(text bytes), storage is O(lines); `as_bytes()` does not copy
text. Initial complete indexing must inspect the input, so a faster search reduces
constant costs rather than eliminating the scan. Ordinary UTF-8 offset-to-position
queries binary-search the stored starts instead of rescanning the whole file.

[`SourceFile`](../crates/kagari-source/src/source.rs) owns text and index together
in immutable `Arc<SourceContent>`. Clones and inline modules share both while
retaining original byte coordinates. Keep this ownership: neither a global index
cache nor one index per inline module is justified.
[`SourceDatabase`](../crates/kagari-source/src/source_database.rs) reuses unchanged
captured files and skips refresh when effective text/module identity is unchanged.
Changing one file does not itself rebuild every project's line index; input
acquisition, text comparisons and snapshot-map costs must be measured separately.

The [analyzer document adapter](../crates/kagari-analyzer/src/documents.rs) accepts
full-text replacements, not ranged edits. Changing one character in a very large
file therefore still rebuilds that file's index. Separately, UTF-16 conversions
in `position()` and `offset()` scan the line prefix; repeated conversions near the
end of a long line can accumulate work independently of initial construction.

### Bounded candidates and reference mechanisms

1. Measure current construction, allocation and coordinate-query costs separately
   from parsing/type checking and full source-update latency. Distinguish many
   small files from one large file and initial load from repeated edits/queries.
2. If newline scanning matters, compare `memchr::memchr_iter(b'\n', bytes)` with
   the current loop, preserving starts/ends and CRLF handling. This is a local
   algorithm change, not a new source model. The owner currently has no direct
   `memchr` dependency; adopting it requires an explicit dependency decision.
   [memchr 2.7.6](https://docs.rs/memchr/2.7.6/memchr/fn.memchr_iter.html) supplies
   optimized byte-search iteration without handwritten platform-specific unsafe
   code in Kagari. Small inputs and allocation-heavy line tables may limit gains.
3. If repeated UTF-16 conversion matters instead, evaluate per-line non-ASCII
   metadata tied to the same immutable content lifetime. The
   [rust-analyzer line-index source](https://github.com/rust-lang/rust-analyzer/blob/master/lib/line-index/src/lib.rs)
   (master inspected 2026-10-28, not a pinned release) combines SSE2/NEON scanning
   with per-line non-ASCII character records. Its bounded `TextSize` offsets and
   coordinate validation contract differ from Kagari's `usize`/CRLF checks; borrow
   the mechanism only after reconciling those assumptions, not the API wholesale.
4. Only if large-document editing is an observed problem, review incremental
   synchronization, text storage and line-index updates together. Rope/chunked
   storage is not justified merely by a large file count. It would change source
   snapshot and contiguous-text access boundaries and needs separate activation.

### Acceptance and limits

Reuse existing source position contracts, particularly
`unicode_positions_reject_partial_codepoints_and_crlf`, plus exact-copy/inline
source coordinate coverage. Preserve empty input, trailing-newline empty lines,
LF/CRLF, UTF-8 character boundaries, UTF-16 surrogate boundaries, invalid offsets,
old-snapshot isolation and shared inline origins. Add only genuinely uncovered
boundaries; do not weaken range rejection to match a reference implementation.

Compare representative small/large files, long lines, newline densities, ASCII
and mixed Unicode. Record toolchain, machine, profile, features, default parallelism,
cache state and workloads; separate indexing, query and end-to-end results. Use
focused local tests and the repository's implementation checks if work is activated;
complete workspace/backend/platform execution remains CI-owned. No source change,
new dependency, cache, incremental-sync migration or performance acceptance is
activated by this entry.

## Copied-source mapping cleanup

Recorded 2026-10-28; cleanup candidate only, removal deferred. The crate-source
search found `SourceFile::add_copy()` calls only in its own unit test, not in
production code. This is repository-local evidence, not proof that a public API
has no external users. History and original intent have not been investigated;
do not label the mechanism obsolete or promise a performance gain yet.

### Observed mechanism and consumers

[`SourceFile`](../crates/kagari-source/src/source.rs) stores `copies: Vec<CopiedSource>`.
Each entry relates a local byte range to an exact original range and retains an
`Arc<SourceFile>` for that origin. `add_copy()` requires byte-identical, disjoint
local fragments from directly authored sources. `span()` maps contained ranges
back to their original file/revision; `local_range()` maps original locations
into the current analysis view. This supports text copied into generated source,
not arbitrary rewritten source maps or edit history.

The read side is wired into
[declaration source lookup](../crates/kagari-sema/src/analysis/declarations.rs),
[documentation queries](../crates/kagari-analyzer/src/documentation.rs)
and [source collection](../crates/kagari-compiler/src/source/provenance.rs).
However, the inspected production paths do not populate the mapping. Ordinary
sources start with an empty vector; inline modules clone it while independently
preserving their physical `origin`, original byte coordinates and shared content.
A reader of the current API must not infer that native registration actually
constructs copied-fragment mappings merely because the consumer branches exist.

### Follow-up decision and removal boundary

1. Recheck all producers and consumers, including examples, macros, tests and
   documented external use; inspect Git history to identify the original need and
   whether another source-publication model superseded it. A test of the mechanism
   alone is not a production requirement. Retain it only for a concrete supported
   use, not hypothetical future generation or compatibility.
2. If no supported use remains, remove `CopiedSource`, the `copies` field,
   `add_copy()` and copy-specific enumeration/remapping paths coherently, including
   HIR consumers and copy-only tests/docs. Do not retain forwarding APIs, empty
   mapping containers or always-empty compatibility branches. Follow the existing
   unpublished-API policy rather than inventing a versioning migration.
3. Do not delete all of `span()` or `local_range()` just because their copy branch
   disappears. They also implement ordinary file/revision and coordinate checks
   used by navigation/documentation. Preserve inline module `id`/`origin`/range,
   shared text/index ownership and snapshot validity. Keep real generated-source
   navigation and source retention working through their actual ownership model.
4. The current `exact_copies_preserve_authored_navigation_and_analysis_offsets`
   test also checks shared content, inline positions and stale-revision rejection.
   Preserve independently meaningful coverage at its source owner; remove only
   assertions for a deliberately removed copy feature, not the entire mixed test
   without reviewing its remaining contracts.

Acceptance requires focused source/inline/Unicode position and file/revision
checks plus selected existing HIR documentation/source lookup and SDK registration
navigation cases. Verify generated declaration locations still resolve to the
correct retained source and written name. Review remaining callers and run the
normal implementation structure/format/workspace-Clippy checks; exhaustive tests
remain CI-owned. This entry changes no Rust API or behavior and carries no build,
functional or performance validation result for a future removal.

## Engineering a Compiler chapter review

### Source, scope and conclusion

Reviewed on 2026-10-20 against `5b57c9a8`, after the R9/R10 repair. Reference:
Keith D. Cooper and Linda Torczon, *Engineering a Compiler*, **second edition**,
Morgan Kaufmann / Elsevier, 2012, ISBN **978-0-12-088478-0**, using the supplied
825-page PDF. References below use the book's **printed pages**; in this copy,
PDF page = printed page + 25 for the main text and appendices. The chapter map
records selected substantive reading, not an exhaustive reading of every page or
an audit of every algorithm. No book text or private filesystem dependency is
required by this repository.

**Conclusion: Kagari can continue performance work on its existing architecture.**
The source/HIR, verified MIR, bytecode preparation and runtime boundaries are
useful foundations, not evidence for starting again. Neither a universal new IR,
an SSA rewrite, a replacement parser, a new GC family nor a Kagari-owned machine
scheduler/register allocator is justified by this review. More ambitious work is
conditional on explicit analysis and semantic contracts, not merely on adding
more optimization passes.

The chapter assessment combines the book with source and test inspection at the
reviewed baseline. R15 is resolved in the current tree: scalar constant reuse is
block-local, with no cross-block hoisting. The focused
[debugger test](../crates/kagari-runtime/src/interpreter_tests/execution/debugger.rs),
`optimized_breakpoints_preserve_branch_paths_and_binding_state`, passed for taken
and untaken branches, binding state and overflow origins, both directly and after
retained-debug artifact round-trip. It compares optimized and unoptimized lowering;
the lasting contract is specified in [safe debug points](spec/debugger.md#safe-debug-points).
The former R19 storage finding is resolved: physical scalar classification now
owns scalar-only coloring, while managed locations remain distinct. The
[RL01 measurements](performance-baseline.md#rl01-scalar-storage-class-allocation-2026-10-23)
report backing capacity and preparation work, not execution speed. The original
chapter examples were source-derived, not executed reproductions; the recorded BO
results below remain historical measurements of their identified images. This
handoff reconciles reported focused tests without rerunning them. No current
whole-workspace/backend acceptance or whole-runtime audit is claimed. Review does
not activate implementation or change the outstanding BO04/IP12 performance gates.

### Chapter map and architectural implications

| Chapter / selected printed pages | Current Kagari assessment and bounded recommendation |
| --- | --- |
| **1. Overview of Compilation**, §§1.1-1.3, pp. 5-8, 14-15; §1.4, p. 21 | Keep distinct semantic, transformation and target owners. Evaluate compilation/preparation plus repeated execution, retained memory and lifecycle costs; fewer bytecode instructions alone are not an economic result. |
| **2. Scanners**, §§2.5.3-2.5.4, pp. 69-73 | Token spans and retained source suit tooling. Inline modules now share their physical parse; that ownership change required no new scanner generator. Identifier/escape classification also has local temporary allocations, discussed below; no scanner rewrite is required. |
| **3. Parsers**, §3.2.4, pp. 92-95; §§3.3.1-3.3.2, pp. 108-110 | Recursive descent, precedence handling and a lossless tree are appropriate. Inline-module subtrees now lower under their own contexts, preserving recovery and physical source offsets. The book does not make LR tables a prerequisite for a fast frontend. |
| **4. Context-Sensitive Analysis**, pp. 161-167, 186-187, 194-201 | Preserve separate declaration/signature/body queries and stored checked answers. R8 should distinguish semantic dependencies from navigation freshness; never weaken revision/arena validation globally. Generic interface construction consumes checked bound evidence; performance work must preserve its proof boundary. |
| **5. Intermediate Representations**, §§5.1-5.4, selected pp. 221-251; §5.5, selected pp. 253-263 | Typed block MIR plus side metadata is a viable hybrid IR. `TempId` is not an SSA definition. Context-owned module handles separate local identity from portable paths; SA11 is an interface/storage tradeoff, not a required migration. Any SSA proposal must justify its consumers and own merge edges, destruction and origins. |
| **6. The Procedure Abstraction**, §§6.1-6.2, pp. 269-273; §6.4, pp. 297-298, 300-301; §6.5, pp. 308-311; §§6.6.2-6.7, pp. 317-322 | Keep call admission, parameter/result transfer, roots and retirement under runtime ownership. Optimize stable prepared facts and data movement, not away the call contract (SA21). R13's remaining type/code retention is distinct from the implemented transition-owned parking proof; neither it nor the accounting/discovery contracts justifies changing GC families. Managed native calls need the existing ABI/root gates. |
| **7. Code Shape**, §§7.1-7.3.1, pp. 331-345; §7.4, pp. 350-356 | BO02/BO03 already implement direct destinations, control-only predicates and bounded constant operands. Keep checked commit and source observations. Arithmetic reassociation and expression reordering from examples do not override Kagari trap/evaluation order. |
| **8. Introduction to Optimization**, §§8.1-8.2, selected pp. 405-416; §8.4.1, pp. 420-428; §8.7.1, pp. 458-462 | Legality precedes profitability. Block-local scalar constants preserve executable observations; broader motion still needs an explicit observation/provenance contract. Inlining must additionally preserve pinned dependencies, logical call-depth/cancellation and error origins; ordinary call effects remain conservative. |
| **9. Data-Flow Analysis**, §§9.1-9.2, selected pp. 475-490; §§9.3.1,9.3.5, pp. 495-497, 510-512; §9.4.1, pp. 519-522; §9.5.2, pp. 530-532 | MIR and bytecode have bounded directional initialization/liveness worklists and immutable analysis ownership. Preserve independent bytecode validation. Add dominance/reaching definitions for concrete consumers; name uniqueness cannot substitute for them. |
| **10. Scalar Optimizations**, pp. 539-542, 544-560, 565-566, 575-578, 580-582, 591-592 | Stable aligned compaction now applies dead-operation decisions without repeated suffix shifts. Local forwarding/folding can cooperate under a bounded owner; blindly repeating every pass and verifier is not a first choice. LICM/PRE/strength reduction need explicit trap, alias, zero-trip and cancellation legality. |
| **11. Instruction Selection**, §§11.1-11.4.1, pp. 597-612; §11.5.1, pp. 622-629 | Bytecode selection belongs to the compiler's checked placement stage; machine selection belongs to Cranelift. Existing placement checks uses, snapshots and debug availability. Do not hide unresolved general costs behind growing superinstructions or infer speed from serialized opcode count. |
| **12. Instruction Scheduling**, §§12.1-12.3.5, selected pp. 639-658 | Machine latency/resource scheduling is backend-owned. The VM's Rust implementation is compiled by Rust's backend. Preserve call, memory, trap and safepoint dependencies; a custom scheduler cannot remove a required helper call. Native polling attribution belongs to the existing expansion gates. |
| **13. Register Allocation**, §§13.1-13.2.3, pp. 679-684; §13.3.3, pp. 689-692; §§13.4-13.4.3, pp. 693-701 | VM backing slots are not CPU registers. Scalar-only coloring now uses physical storage classes while preserving shared logical liveness and distinct managed roots. Cranelift owns native machine allocation; hardware spill heuristics need not be copied into VM storage preparation. |
| **Appendix B. Data Structures**, §§B.1-B.3, pp. 737-750; §§B.4.4-B.4.5, pp. 756-758 | Select indexes and set representations for actual operations/density. Debug availability now uses a function-local interval index without stripping debug information. Dense bitsets can remain sensible; replacing every set with a sparse set is not supported. |

The book supplies mechanisms and tradeoffs, not Kagari's embedding contract. Its
batch-compilation assumptions do not permit skipping source-free verification;
register examples do not permit dropping roots; reference/readonly examples do
not imply exclusive access to shared objects. Kagari adds generation-pinned reload,
scoped host borrows, checked arithmetic, observable failures and cooperative
execution. Those differences constrain every proposed transformation.

### Foundations to retain and existing findings to reuse

- **Analysis has an owner.** [MIR verification](../crates/kagari-mir/src/verify.rs)
  seals immutable code and analyses; [optimization](../crates/kagari-mir/src/passes.rs)
  discards the seal before editing and verifies the result. Revalidation after a
  real edit is not the same problem as avoidable scans inside that validation.
  [Bytecode flow](../crates/kagari-bytecode/src/verifier/flow.rs) independently checks
  changed slot/PC contracts, including artifacts without MIR/source. Preserve it.
- **Naming and value flow are distinct.**
  [Conditional lowering](../crates/kagari-compiler/src/source/lower/expr.rs) writes
  an expression's result temporary from alternative predecessor blocks. This is
  valid non-SSA code. A global value-numbering pass must use reaching definitions
  and dominance, or explicitly construct SSA, rather than assume one definition
  from the name `TempId`. A new permanent IR is not required for that decision.
- **Frontend reuse needs sharper dependencies, not weaker identity.** R8
  remains the owner of finer dependency invalidation. In particular, an imported function-body edit
  can change source revision/arena without changing its callable contract; semantic
  reuse must refresh navigation while preserving old snapshot validity. SA11's
  redundant self IDs are not established as a performance bottleneck. Modules with
  named local functions conservatively reject changed-revision signature/body
  reuse so edits inside enclosing bodies cannot preserve stale local signatures.
  Exact-revision caching remains available; finer local-declaration invalidation
  belongs to R8 and must retain source/navigation ownership.
- **Calls and GC already have necessary boundaries.**
  [Frame admission](../crates/kagari-runtime/src/frame/admission.rs) validates inputs,
  prepares storage with rollback and publishes the frame only on success. Caller
  result storage must outlive callee retirement. Native conversion/reentry can
  collect or mutate; immutable linked facts are reusable, but dynamic value/borrow
  checks are not redundant solely because the signature was checked. SA21 must reuse
  the runtime root owner rather than build a second call/root subsystem.
- **Runtime pressure is a different axis from compiler code shape.** R11/R12 are
  implemented: runtime-owned committed `HeapCharge` records retain capacity pressure;
  final root-lease release uses MPSC, and dead-object discovery visits occupied
  stores plus a narrow interface-wrapper index. See the current
  [runtime model](architecture.md#runtime-model) and
  [deterministic work counts](performance-baseline.md#root-release-and-occupied-discovery-work-counts-2026-10-20).
  The implemented [parking transition](architecture.md#owned-interpreter-activation)
  and R13's remaining type/code ownership issue are separate from machine-code work.

Two bounded local opportunities do not require additional architecture projects:

1. [Identifier scanning](../crates/kagari-syntax/src/lexer.rs) builds a temporary
   `String` for keyword classification; string classification calls the allocating
   [literal decoder](../crates/kagari-source/src/literal.rs) and discards the result.
   Use borrowed spelling and a shared validation/output decoder core if allocation
   measurement warrants it. Preserve one escape grammar, interpolation recovery,
   Unicode/CRLF offsets and the lossless tree. Do not add a cross-stage literal cache
   or duplicate the implemented physical parse sharing.
2. `passes::optimize` folds constants before forwarding local snapshots. Forwarding
   can expose constant operands after folding has finished. This is a conservative
   missed opportunity, not incorrect execution. A bounded local simplification
   owner may combine these facts; prove benefit on the same inputs before adding
   fixed-point whole-pipeline reruns. Existing call/effect barriers remain valid.


### Performance feasibility and bounded next decisions

The [retained BO04 measurements](performance-baseline.md#bytecode-slot-and-operand-evaluation-windows-2026-10-19)
show real historical headroom: arithmetic 0.691811x and branches 0.719951x of the
identified BO01 baseline. They also retain **four failed lifecycle timing gates**.
Those results neither measure the current block-local-constant implementation nor
establish Lua parity or complete acceptance. Historical hoisted images are not
current validation; no performance claim follows from the R15 repair or R12 work
counts. Do not attribute those failures to analysis/representation changes or
parking without measurement.

A finite decision order, not a new implementation plan:

1. **Preserve legality before expanding motion:** keep the block-local constant
   boundary and require an observation/provenance contract for broader motion.
   Checked arithmetic, effects and trap order remain optimization constraints.
2. **Retain measured storage and analysis boundaries:** scalar-only coloring and
   [bounded analysis/compaction](architecture.md#bounded-flow-debug-availability-and-mir-deletion)
   preserve independent verification. Their measurements do not resolve the
   outstanding lifecycle gates or justify broader reuse eligibility.
3. **Scope the remaining runtime ownership issue:** R13's measured type/layout
   retention warrants a separate type/code separation design, not implementation
   in this handoff. Preserve the completed version-token, parking and accounting/
   root contracts; do not reopen identity-domain policy or unrelated frontend work.
4. **Grow optimization only with its evidence:** local value simplification first;
   dominance/reaching definitions plus conservative alias/effect facts before
   global redundancy elimination or code motion. An unknown call is a barrier,
   not evidence of no allocation/write. Checked `x * 2` is not generally replaceable
   by a truncating shift, and reassociation may change which intermediate traps.
   An empty or zero-trip loop does not authorize changing cancellation/termination.
5. **Native expansion follows its existing plan:** runtime/ABI owns calls, roots,
   failure and safepoints; Cranelift owns machine selection/allocation. Attribute
   helper-call, spill and code-size costs before discussing a different polling
   protocol. LLVM, OSR/deoptimization, speculative cross-generation inlining and
   another universal IR remain unjustified by this review alone.

For each chosen task, separate source/analysis, MIR passes, bytecode verification,
runtime preparation, warm execution and retirement/collection. Use the same
workload/output, toolchain, profile/features and cache conditions; track allocations,
retained bytes and actual visits/moves as well as time. Include semantic equivalence,
source-free negative validation, GC/reentry, debugger origins and pinned reload
where affected. The sum of setup and repeated execution matters for short-lived
embeddings; no benchmark-only unchecked route or automatic tiering is proposed.

## Runtime architecture review

### Baseline and assessment

Reviewed on 2026-10-18 at `88acbdb54e369bde2ca72602cc0f453604dc528d`
(`review/architecture`), including DF01-DF03. The worktree was initially clean.

Publication note: this document was rebased onto `350fa1d6` before opening its PR.
That newer main completes Default/struct updates and the object-overhead task,
including native mutation revisions and direct interface snapshot locations.
Its removal of SA26 and the completed plans is preserved. The historical review
and native-test timeout describe `88acbdb5`, not current acceptance. Resolved
R11/R12, R19 and R14 task entries are removed. R13's version marker is resolved;
its measured identity-domain decision retains the installation-scoped writer, and
only type/layout holders retaining retired code remain queued. Lasting contracts
and bounded evidence live in [architecture](architecture.md) and
[performance measurements](performance-baseline.md).

This is review, not implementation authorization. Remaining findings distinguish
**source-confirmed costs/ownership** from **unmeasured risks**. P1-P3 indicate remediation priority, not permission to weaken
correctness. Cost classifications are A: architecture, B: local implementation,
C: required semantics, and D: unmeasured performance hypothesis.

**Overall:** the checked compilation/runtime boundary, generation-pinned ownership
and explicit roots fit a statically typed embedded language. The remaining runtime
finding is type/layout provenance retaining retired executable payloads, not a
reason to replace the GC family or introduce a universal IR.
The repaired pressure and discovery paths do not eliminate root snapshot,
metadata, marking or retained-capacity costs.
Future native expansion needs stronger runtime ABI/root/call contracts, but the
current scalar backend deliberately refuses the unsupported cases.

**Remaining lifecycle priority:** separately scope R13's type/layout versus code
ownership split using the bounded retention evidence below. The token alone owns
no code, and each parking transition already shares one guarded graph traversal.
Mutable graphs still require a fresh proof at each transition.

Preserve the following foundations:

- Recoverable source/HIR is distinct from checked executable contracts. Runtime
  loading does not need syntax, HIR or a live compiler database.
- Verified MIR and bounded MIR/bytecode correspondence; code generation,
  installation and entry are distinct trust/ownership steps. Native code trust
  remains explicit: fingerprints do not prove machine-code semantics.
- Precise owner/slot/generation handles, explicit roots, scoped host borrowing,
  immutable verified code and exact generation-pinned dependencies.
- Transactional frame admission, runtime-owned value windows, closed return
  transfer, and checked mutation commits. Retiring a callee cannot leave a
  collecting gap before its result is rooted in the caller.
- The current closed-region interpreter: reuse authority only while no allocation,
  callback or reentry can invalidate it, poll at logical boundaries, and leave
  storage borrows before cold transitions. Do not replace this with either
  repeated public-API admission per scalar operation or unchecked raw pointers.
- Pre-entry native fallback and common observable semantics. Unsupported native
  features are not permission for mid-execution fallback after effects occur.

### System map and ownership

```mermaid
flowchart TD
    S[Source and recoverable CST/HIR] --> C[Checked program and definition identities]
    C --> M[Bounded specialization and verified MIR]
    M --> B[Verified bytecode and executable contracts]
    M --> N[Cranelift JIT or AOT product]
    B --> P[Prepared immutable program]
    N --> L[Runtime linking and native installation]
    P --> L
    L --> E[Generation-pinned session and frame admission]
    E --> I[Interpreter closed regions]
    E --> X[Accepted native entry]
    I --> R[Common runtime services and host boundary]
    X --> R
    R --> G[Precise roots and object/program tracing]
    R --> A[Owned suspension and completion transport]
    G --> T[Retirement and resource disposal]
    A --> T
```

This is a responsibility map, not a requirement that every deployment serializes
an artifact or uses both backends. Artifact preparation additionally checks any
supplied native-input MIR against the bytecode before installing a product.

| Phase | Work actually owned there | Lifetime and remaining obligations |
| --- | --- | --- |
| Source/checking | Parsing, recoverable HIR, name/type/trait checks, source identities and dependency analysis | Analysis sessions retain their caches; no corresponding CST/HIR owner was found through a loaded runtime descriptor. R7 now retains lowering state and processes demand deltas; inline modules share physical parse storage. |
| Lowering/verification | Instantiate bounded generic demands, lower checked facts, verify MIR and bytecode, retain executable declarations/layout contracts | Source-free type/witness information is not automatically redundant. Canonical Runtime Program owns executable backing/history; SDK Compilation separately retains optional MIR and source inputs. Installed code shares only the canonical executable owner without a cycle. |
| Preparation | `VerifiedProgram::from_bytecode` builds reusable execution layouts, scalar/managed locations and call placements | Immutable verified bytecode and prepared execution records coexist. These are an intentional execution representation, not source reanalysis. Exact version identity is now payload-independent; R13 concerns type-only holders of current descriptors. |
| Runtime link/install | Adopt product/local identity correspondence without copying the executable image; validate local native contracts and prepare final layouts/call targets | Runtime-specific authority and installed host identity cannot be established only by compile-time verification. Cold dependent layouts may be prepared later. |
| Call admission | Check current runtime/generation, type/environment, depth and arguments; reserve/populate frame windows transactionally | Only successful admission publishes a frame. Host callbacks and reentry retain the same pinned session and termination state. |
| Execution | Checked scalar operations, dynamic object identity/access/bounds, field/index kernels, calls and safepoints | Prepared scalar locations avoid repeated type resolution. Identity/bounds checks are semantic costs, not automatically removable work. |
| Suspension/retirement | Retain live frame windows and code leases; detach transient borrows; consume/cancel completion and release windows | Async safety concerns the actual graph, including mutable aliases. One guarded traversal serves each transition; post-poll and later transitions require fresh proofs. |

Identity and release boundaries:

- **Definitions and types:** portable identities are imported into scoped
  `DefinitionContext` tables; numeric IDs require their supplying table. Checked
  type arguments can retain their supplying loaded module (R13). Installation
  writers and immutable snapshots have deliberate, separately measured lifetimes.
- **Objects:** scoped Gc access, private StoredValue/Edge fields and genuine Host
  roots have separate lifetimes. kagari-gc storage is nonmoving; complete
  execution/root directory identities and physical source admission prevent
  foreign/stale input access. Public views expose no unrestricted Rust reference.
- **Functions/modules/code:** local slots are interpreted within a loaded program;
  `ExecutableModule` owns an `Arc<ProgramDescriptor>`. Executable admission also requires
  live runtime/version authority. Keeping old type facts does not resurrect retired
  executable admission. Native products keep owned code and exact program leases.
- **Roots:** authoritative execution banks include active/parked frames, locals,
  queues and pending Native/wait results. Published installations and escaping
  Host values have genuine roots. Revision/static/environment/application edges
  use the same managed graph; neither a view nor Arc metadata alone is a root.
- **Host/native resources:** Rust Host state remains outside the heap behind
  installed interfaces/scoped borrows. Reviewed GcObject providers own complete
  tracing and constant-time owned charge; collector commits record that ledger.
  NativePayload selects registration. Completion transports owned Rust data.
- **Reload:** created computations/admitted frames/queues retain selected bodies,
  providers and environments; ordinary inner calls select current implementations.
  Registry retirement, bytecode backing and identity release are distinct events.
  R13's type-only code retention remains separately scoped.

### Representative execution traces

1. **Scalar loop and call.** A checked `i32` loop becomes verified MIR/bytecode;
   preparation assigns scalar locations and reusable callee layout. The VM driver
   admits a cursor, runs closed scalar operations and logical cancellation polls,
   and exits on a prepared call. Runtime admission reserves the callee's source/control suffix;
   return transfers the value without a collecting gap. Overflow remains a trap,
   not wraparound. Evidence: [driver](../crates/kagari-runtime/src/executor/driver.rs),
   [kernel](../crates/kagari-runtime/src/frame/cursor/kernel.rs),
   [callee layouts](../crates/kagari-runtime/src/module/execution/frames.rs),
   [admission](../crates/kagari-runtime/src/frame/admission.rs) and
   [returns](../crates/kagari-runtime/src/frame/returns.rs). The current interpreter
   is not a naive public-register-API loop; historical descriptions of that cost
   must not be reused as current evidence.
2. **Objects and collections.** Construction validates/reserves, initializes,
   publishes and charges; allocation itself does not collect. Concrete field
   operations use prepared sites/layouts and checked heap kernels. Scoped/generic
   preparation leaves the cursor first. Array reads/writes share checked storage
   kernels with native adapters; tuple replacement instead copies the value's
   elements into a new tuple and publishes its root before the next safepoint.
   These are different semantics, not automatically duplicate implementations.
   See [fields](../crates/kagari-runtime/src/frame/cursor/objects.rs),
   [indices](../crates/kagari-runtime/src/frame/cursor/indices.rs) and
   [cold transitions](../crates/kagari-runtime/src/frame/cursor/transitions.rs).
   String/sequence retained capacity is charged separately from logical occupancy.
3. **Generics and interface calls.** Source checking supplies selected declarations
   and witnesses; program lowering discovers further specialization demands (R7).
   Runtime type environments and bound interface methods retain their supplying
   program/receiver, then enter the common frame admission path. Erased receivers
   still need concrete identity/type/access checks. Do not replace this with backend
   name resolution or consider all retained generic contracts dead artifact data.
   Owners: [program lowering](../crates/kagari-compiler/src/source/program.rs),
   [type arguments](../crates/kagari-runtime/src/frame/types/arguments.rs) and
   [executor interface entry](../crates/kagari-runtime/src/executor.rs).
4. **Script → host → script.** A linked native binding validates/narrows arguments,
   protects conversion inputs/results and invokes a callback without a live cursor
   storage borrow. Reentry adds a suffix to the same session stack, sharing depth,
   cancellation and pinned environment. Normal nested trap cleanup removes only
   that suffix. Resource exhaustion instead remains sticky for the whole root;
   [execution failure semantics](spec/failure-semantics.md) own termination and origin
   precedence. Borrow validation and completed host effects must survive any
   optimization of this boundary.
5. **Captured closure and async wait.** A callable retains captures and versioned
   dependencies. A cold Future retains inputs without running its provider; claim
   protects captures before submission. A pending operation owns its reservation,
   while the suspended session retains live frame roots. Completion carries owned
   host data until conversion on the driver. Park validation rejects scoped values
   reachable through aliases, not just immediate arguments. Finished task results
   have another explicit owner. Parking shares one guarded proof across frame roots;
   polling or later alias mutation requires a fresh transition proof. The
   [completion contract](spec/host-interop.md#completion-transport-foundation)
   owns transport cleanup and fault containment.
6. **GC, cancellation and old calls.** Admitted safepoints service the one
   nonmoving managed graph after physical loans end. Incremental root/provider
   scanning and detached disposal retain complete sources and exactly-once cleanup.
   Trap/cancellation cleanup releases frame/source marks without undoing effects.
   A retained old closure executes its old body while ordinary inner calls use
   current selections. Managed cycles die after genuine roots disappear; R13 can
   still retain immutable code through type provenance. See
   [collection](../crates/kagari-runtime/src/lib.rs),
   [Future claims](../crates/kagari-runtime/src/native/future/claims.rs) and
   [owned retirement](../crates/kagari-runtime/src/session/owned.rs).

### Memory model and collector suitability

On the historical 64-bit review probe build, `size_of::<Value>()` was **16 bytes**. The retained
RS layout records describe a 12-byte heap identity and 24-byte directory slot;
these latter figures are structural/historical evidence, not new allocator
measurements. A small struct with 8 payload bytes has an approximate occupied
representation of 8 payload + 24 typed-record/back-reference + 24 directory =
**56 bytes**, before store capacity, free lists, shared layout metadata and allocator
rounding. This is not a per-object malloc size or an RSS estimate. Boxed native
payloads, strings and arrays have their own buffers; not every object is a boxed
16-byte-Value vector. Scalar frame banks also differ from managed Value banks.

The collector is precise, per-isolate, stop-the-driver tracing with handle-stable
identity and relocatable internal storage. Full tracing correctly handles managed
cycles; native resources are disposed after detachment, with panic containment on
that GC path. No ordinary premature-reclamation defect was established. This is
not proof of all safepoint/reentry interleavings. Native trace callbacks still have
an embedding contract; opaque external references cannot become GC roots by
accident. No complete inventory of provider-owned external memory was measured.

Current memory risks span different owners:

| Memory category | Observation and limitation |
| --- | --- |
| Payload/header/alignment | RS already reduced directory and object representation; do not revive the obsolete 168-byte directory finding. Small objects still pay directory/back-reference costs. |
| Native buffers/collection capacity | Committed `HeapCharge` separates logical occupancy from attributed retained capacity. Its partial byte ledger is not allocator usable size, external host memory or RSS. |
| Frame/closure/async state | Typed banks and captures are real retained state; parked stacks keep live windows and code. No fresh maximum-frame or suspension-liveness benchmark was run. |
| Temporary peak | Conversion protection, grow-before-commit and prepare-before-remove deliberately retain old and new values together. Removing this peak without an alternative commit protocol would weaken failure semantics. |
| Runtime metadata/code | Exact version tokens no longer retain original code/snapshots. Installation-scoped identity retention is measured and retained; R13 remains type-only provenance retaining retired code. Installed code retains the canonical executable Program; optional MIR/source-analysis inputs are separate SDK Compilation data. R13 can still keep a whole executable product alive. |
| Historical capacity | Root registration drains releases and object discovery visits occupied stores. Free indices and generation tombstones can still outlive most objects; root snapshots and metadata scans retain separate costs. |

Do not introduce generations, incremental tracing, concurrent collection or raw
moving references on this evidence. A nursery could reduce scans if measured
survival patterns justify it, but requires old-to-young publication coverage across
all fields, collections, native traceable payloads, captures and host reentry.
Incremental/concurrent marking adds barriers, mutation invariants and native-hook
constraints to a deliberately single-driver runtime. Existing stable handles make
internal compaction possible without exposing moving addresses; they do not make
untracked native machine registers safe. First measure allocation bytes, survival,
root/directory scan work and pause distribution separately. Keep logical units,
requested bytes, allocator usable bytes and process working set distinct.

### R13 — Type and layout provenance retains retired code

**P2 overall, P1 memory candidate; bounded retention measured; A.** Only type/layout
holders retaining retired executable payloads remain queued. This finding is not
closed as a whole, and the separate type/code split is not implemented or activated.

**Resolved version marker.** A private `Arc<VersionToken>` replaces payload-backed
identity; `same_version` retains root equality plus token allocation identity.
Clones/normalization preserve it; independently prepared equal programs remain
distinct. No original-only graph or `version_definitions` snapshot remains. Current
scope remapping, immutable accepted prefixes and actual executable leases are
unchanged. [RL03 evidence](performance-baseline.md#rl03-exact-version-identity-and-bounded-retention-2026-10-23)
records source -> A -> B payload release, token-only non-admission, pinned native
calls and real AOT image execution with the process-local linker override. The
[architecture](architecture.md#definition-identity-ownership) owns the lasting model.

**Measured domain decision: RETAIN the installation-scoped writer for the measured
lifetime.** The [1/16/128-cycle matrix](performance-baseline.md#identity-domain-observations-and-decision)
finds repeated-name retention flat after runtime/snapshot release; distinct names
grow with the deliberately retained installation. Session clones share that writer,
not a new domain. Independent installations supply independent lifetimes, and all
measured allocations balance after final owner release. The
[common-owner probe](performance-baseline.md#common-owner-snapshot-backing-and-capacity-follow-up)
confirms source/intermediate backing release, immutable prefixes and repeated-name
backing sharing; retaining every distinct prefix keeps additional COW containers.
This is not an endorsement of infinite cheap name/snapshot retention, a measured
append-time peak/RSS result or a source-session compiler-cache study. No new writer
model or process-global leak is established; domain redesign is not queued by R13.

**Current sharing boundary.** Installed exact code retains the canonical Runtime
Program owner, without SDK Compilation inputs/MIR. This deliberate whole-version association
does not form a predecessor chain, but inherited static/type provenance can retain
an initial whole product even after Futures finish. Shared product ownership does
not complete the separate type/code split. See the
[Runtime ownership map](architecture/runtime.md#program-product-installation-and-publication).

The Runtime/Host/GC refactor now traces actual revision/static/environment/
application/callback nodes through kagari-gc and reclaims rootless managed cycles.
That graph cutover does not implement this type/code split: immutable supplying
descriptors can still retain whole executable backing. R13 remains the owner;
NC restores deferred public-provider combinations and inherited integrated gates.
The [current memory contract](spec/runtime.md#managed-graph-and-access) describes
actual reachability separately from type-only code retention.

**Provider-test coverage boundary.** TC00 retires six private source-level
combinations from the pre-correction `fdb536c1` interface suite: retained generic
closure Fn constraints, Option in captured tuples/closures (two), List/Vec and
mixed mutable-list captures (two), and repeat arrays under the standard PartialEq
constraint. These depend on standard declarations and no longer belong in Runtime.
Coverage for those combinations is reduced; reconstruct public-provider witnesses
in stdlib when that library scope resumes. Runtime retains independent application
record/aggregate/closure provenance, current-inner-call and candidate-interface
oracles. This test-owner correction does not resolve the R13 type/code lifetime
mismatch or establish zero-loss coverage.

**Remaining ownership mismatch.** `StructLayoutRef` in
[module.rs](../crates/kagari-runtime/src/module.rs) retains an `ExecutableModule`;
[TypeArgument](../crates/kagari-runtime/src/frame/types/arguments.rs) and
[associated bindings](../crates/kagari-runtime/src/frame/types/bindings.rs) retain
supplying provenance. For example, a host keeps only each old Record layout while
reloading: registry collection revokes executable admission, but the descriptor
still owns the old program's instructions and executable metadata. The
[type-only probe](performance-baseline.md#type-only-provenance-observations-and-decision)
observes zero retired registry entries but 1/16/128 old payloads alive with layout
or nominal-type holders, versus none without holders. Actual native holders
intentionally keep executable leases and remain callable. Payloads expire after
final holder release. Requested-byte deltas include required type facts and other
metadata, not just code; the fixture does not establish production prevalence or
larger-program savings.

**Next decision and constraints:** separately scope type/layout provenance versus
executable-payload ownership. Preserve scoped IDs, immutable layout/associated-type
facts, accepted-prefix checks and old-object allocation compatibility. Keeping type
facts must not revive executable admission; actual callables/native products must
retain their exact dependency leases. Keep root-plus-token exact identity distinct
from hash/ABI equality. This is not a cache flush, collector migration or identity-
domain split; never fork mutable identity builders under the same table ID.

Validation for that future split must distinguish registry retirement, payload Weak
expiry and required type readability, with actual old-call/native execution controls.
Reuse the measured owner-local contracts rather than adding a parallel migration.
The pinned Rust/JLS [reference mechanisms](#primary-implementation-references)
explain context/loader lifetime ownership, not borrowed arenas across Kagari reloads,
immediate unloading or a prescribed domain size.

### Existing compiler and native findings, reconciled

**R7 is locally resolved:** [program-owned scheduling](architecture.md#program-owned-instance-scheduling)
retains module products, processes demand deltas and extracts scheduling facts once
per new body. Required construction closure and retained-demand candidate verification
remain; no whole-module rebuild fallback or product cache hides source regeneration.
[Bounded chain/fan-out measurements](performance-baseline.md#program-owned-instance-scheduling-2026-10-26)
record work counts, noisy test-profile timings and whole-harness RSS, not universal
complexity or runtime-speed claims. Full CI remains pending. Rust's mono collector
informs root/use ownership, not removal of diagnostics or source-free witnesses.
R8 remains conservative invalidation, not evidence of incorrect reuse.

**Artifact reachability:** [add_implicit](../crates/kagari-hir/src/imports/resolve.rs)
adds registered native APIs to nonnative dependency sets;
[checked closure](../crates/kagari-sema/src/program.rs) and lowering can carry their
contracts into an artifact, and [native linking](../crates/kagari-runtime/src/native/registry.rs)
validates carried declarations. Availability versus actual executable dependency is
therefore a concrete boundary to investigate. No fresh end-to-end missing-unused-
provider probe or artifact-size measurement was run. Separate full source/coherence
checking from emission only after defining roots for exports, function values,
witness/default implementations, reflection, layouts and reload. Do not suppress
unused-source errors or relax loading validation to make artifacts smaller.

**Native/LLVM classification:**

| Class | Current assessment / required work |
| --- | --- |
| Already affects execution | R13's remaining type/code retention affects runtime ownership independent of LLVM; transition-owned parking is implemented. No miscompile of the currently accepted Cranelift scalar subset was established. Its exact-trap test timed out in the historical review, so this is not a fresh all-green native validation. |
| Before general managed native/LLVM execution | Runtime-owned call admission, argument/result/root ownership, bounded machine-stack behavior or a driver continuation protocol; registered native root frames before collecting helpers; program-scoped call proofs and pinned target dependencies. An LLVM implementation of only the existing scalar subset does not first need all managed-value machinery. |
| Before aggressive optimization | Conservative transitive call/memory/GC facts or explicit barriers, exact overflow/trap lowering, shared-alias semantics, origin/PC mapping and dependency/code leases. False individual effect bits are not absence proofs. |
| Preserve an extension point | Physical PC/location maps if justified instead of registered root frames; code-unit dependency ownership for future direct calls/inlining; logical debug origins and observer fallback. |
| Not justified now | OSR/deoptimization, tiering controller, universal new SSA IR, speculative cross-generation inlining or concurrent/generational collector solely to enable LLVM. |

[Native logical maps](../crates/kagari-exec/src/native.rs) name Register/Local
slots; [jit_poll_execution](../crates/kagari-runtime/src/jit_abi.rs) records a logical
point and performs ordinary registered-root collection. Neither publishes a live
machine-register reference. [Cranelift check_subset](../crates/kagari-codegen-cranelift/src/emit.rs)
rejects heap-bearing slots and emits empty maps for its accepted scalar functions,
so this is an expansion gate rather than a demonstrated current missed root.
Start with the existing plan's registered-root-frame approach, protecting freshly
allocated/returned references across helpers and reentry; physical stack scanning
can wait. A zero-argument scalar entry is also not a general call-stack ownership
protocol: adding arguments alone does not solve native recursion or suspended
caller roots.

For LLVM, `add nsw` produces poison on overflow, not Kagari's checked trap; use
checked intrinsics plus explicit error control flow or equivalent proven lowering.
Readonly views permit mutation through other aliases and do not justify `noalias`
or whole-call no-write claims. Exact program leases must also cover direct-call
and inline dependencies; replacing names with latest-generation lookup changes
semantics. Keep JIT/AOT on common contracts and preserve the current distinction
between logical debug origins, physical machine locations and code allocation
lifetime. See the retained [native gates](#native-expansion-gates), not a new plan.

### Primary implementation references

Consulted on **2026-10-18**, pinned to the tags/spec versions below (not claimed to
be resolved commit SHAs). These are mechanisms and applicability boundaries, not
performance evidence for Kagari:

- **Tokio 1.48.0:** [task harness](https://github.com/tokio-rs/tokio/blob/tokio-1.48.0/tokio/src/runtime/task/harness.rs),
  `cancel_task`, task completion and `drop_future_or_output`: contain user future/
  output destruction and establish task state before notification. Relevant to the
  [completion contract](spec/host-interop.md#completion-transport-foundation)
  and implemented [parking ownership](architecture.md#owned-interpreter-activation).
  Its threaded scheduler/JoinError policy does not
  replace Kagari's isolate, roots, host leases or EngineFault contract.
- **OpenJDK 25 GA:** [OopStorage](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/gc/shared/oopStorage.hpp),
  [iteration](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/gc/shared/oopStorage.inline.hpp),
  [allocation/release](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/gc/shared/oopStorage.cpp).
  Occupied bitmaps, allocation lists and deferred block-list maintenance avoid
  rediscovering all free slots per allocation. Background for the implemented release/discovery contract, not a ready-made
  cross-thread Arc-lease queue or stable-generation handle scheme.
- **Lua 5.4.8:** [lmem.c](https://github.com/lua/lua/blob/v5.4.8/lmem.c) and
  [lgc.h](https://github.com/lua/lua/blob/v5.4.8/lgc.h). Successful malloc/realloc/free
  adjust byte debt, and conditional GC consumes scheduling debt. Background for the implemented accounting boundary;
  debt is not live bytes or RSS. Its emergency allocation-time GC and barriers assume
  Lua's own publication/root model, not Kagari's scoped Rust borrows.
- **Rust 1.90.0:** [mono collector](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_monomorphize/src/collector.rs)
  uses roots, visited instances and MIR uses including vtable requirements;
  used versus mentioned items preserve diagnostic obligations. Relevant to R7 and
  artifact roots; Rust drop glue/linkage rules are not Kagari's roots policy.
  [Type context](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_middle/src/ty/context.rs)
  ties interners to a compiler-context arena. Relevant to R13 lifetime ownership,
  not permission to borrow across Kagari compilation/reload boundaries.
- **Java SE 25:** [JLS 12.7](https://docs.oracle.com/javase/specs/jls/se25/html/jls-12.html#jls-12.7)
  permits unloading only when the defining loader can be reclaimed. Relevant to
  explicit identity-domain lifetime in R13, not a guarantee of immediate unloading
  or a requirement to use Java loader granularity.
- **LLVM 22.1.0:** [LangRef](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.0/llvm/docs/LangRef.rst)
  defines poison, overflow intrinsics and alias/memory attributes;
  [Statepoints](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.0/llvm/docs/Statepoints.rst)
  distinguishes liveness from relocation and physical stack-map locations. Even
  nonmoving GC needs visible live references; registered shadow roots remain an
  alternative. [OpenJDK 25 OopMap](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/compiler/oopMap.hpp)
  associates machine PCs and VMReg/frame locations, unlike Kagari's logical slots.
  These mechanisms inform native gates, not a demand for immediate physical scanning.

### Finite remediation order and removals

These are recommendations for the existing roadmap/review owners, not newly
activated phases or an implementation ledger.

| Order | Scope / owner | Delete or consolidate when replacing | Acceptance boundary |
| --- | --- | --- | --- |
| Separately scope from measured evidence | R13 type/layout versus executable payload | Descriptor ownership that keeps code solely for type/layout provenance; retain required type facts and actual executable leases | Type readability and old-object compatibility without old payload retention or executable resurrection |
| Measure before expanding | Artifact pruning; further lowering/proof optimization | R7 whole-module rebuild rounds are removed; do not reinstate them or add a cache around repeated preparation | Explicit executable roots and unchanged diagnostics; further performance claims need separate measured scope |
| Existing future gates | Native expansion plan, then appropriate LLVM coverage | Replace scalar-only ABI/consumers coherently as general calls land; no compatibility forwarding ABI or backend-owned duplicate semantics | Assert actual native entry, source-free execution, roots across helpers/reentry, numeric/trap order and old-version calls |
| Defer | GC family replacement, OSR/deopt, extra universal IR, speculative interface/layout grouping | No new speculative mechanisms | Activate only on measured survival/pause data or concrete backend/optimization requirements |

Do not revive the rejected IP11 map/Vec candidates, attribute IP12 timing to parking
without measurement, or bypass owner/generation/bounds checks under the label of
optimization. Prepared field/call facts and closed regions are sound foundations;
keep their lifetime/admission contracts while removing identified repeated work.
Structural `common`/contract responsibility cleanup and SA authoring issues remain
owned by their existing entries; moving code between crates alone is not a runtime
fix. No blanket public-API compatibility layer is recommended for this unpublished
project.

### Documentation differences and verification limits

Implementation, not old prose, determines this baseline:

- At the historical review baseline, project goals still described async as queued.
  Current [goals](project_goal.md#scope-boundaries) now reflect implemented host-driven
  async, cold Future/Task ownership and explicit suspension. General async trait
  methods and native async suspension remain limited; those limits do not make all
  async unimplemented.
- At the reviewed baseline, ordinary Default and contextual calls were implemented
  through DF03 while struct updates/integration remained pending. Main subsequently
  completed that work and removed SA26 and its execution plan; publication preserves
  those removals rather than reopening the completed task.
- Older native-gate text is now rechecked, not evidence that logical stack maps
  already support managed machine registers. RS measurements are historical; the
  older object directory layout and resolved duplication must not be resurrected.

**Unresolved historical native validation:** at `88acbdb5`,
`cargo test --locked -p kagari-codegen-cranelift --lib tests::checked_i32_traps_keep_the_exact_mir_point -- --exact`
completed compilation and started the test, but hit a **180-second timeout** without
a final result. This is **not passed and not a confirmed assertion failure**. The
test directly installs/calls native code rather than accepting fallback. The
historical environment was Windows 11 Pro `10.0.26300`, x86_64-pc-windows-msvc,
Intel Core i9-12900K, rustc `1.99.0 (b940084d7 2026-09-28)` and Cargo 1.99.0,
workspace dev/test profiles, default target/parallelism and mixed/warm build cache.
Builds contended for the target lock; elapsed time is not a benchmark. No longer
rerun was attempted, and this documentation update does not resolve that result.

This documentation handoff inspects current source and reconciles reported focused
evidence; it runs no behavior tests, builds or performance probes. R11 probe tables
and reproduction instructions are retired with the resolved finding. R12 retains
only durable [algorithm work counts](performance-baseline.md#root-release-and-occupied-discovery-work-counts-2026-10-20).
The [RL01](performance-baseline.md#rl01-scalar-storage-class-allocation-2026-10-23),
[RL02](performance-baseline.md#rl02-transition-owned-parking-2026-10-23) and
[RL03](performance-baseline.md#rl03-exact-version-identity-and-bounded-retention-2026-10-23)
sections own measured methods, limits and passing scoped tests, including actual
AOT execution after a process-local linker override. R13 domain/backing and type-only
retention are now measured within those finite fixtures, not inferred from registry
counts alone. No global speed claim follows.

Full-workspace tests and the complete feature/backend/platform matrix remain CI
scope. General throughput/pause distributions, physical RSS, production-load survival,
native heap-root execution, exhaustive race/panic injection and LLVM validation are
not established by this handoff. Historical BO04/IP12 failed gates remain unresolved.

## SA11 HIR declarations and ADT members carry container-derived identities

[Struct](../crates/kagari-hir/src/hir/item/adt.rs) stores its own `StructId`,
although that ID also identifies its position in `Module.structs`. Consumers such
as [signature checking](../crates/kagari-sema/src/typeck/check.rs) iterate over
`&Struct` and use `structure.id` to query semantic declarations and constraints.
[Item lowering](../crates/kagari-hir/src/lower/item.rs) also uses the stored ID to
publish `Item::Struct` before appending the declaration row. These are concrete
convenience uses, not evidence that the identity must live inside the payload.

All five ADT records store a self ID, but their reconstruction contexts differ:

| Record | Stored identity | Container-derived context |
| --- | --- | --- |
| `OpaqueType` | `OpaqueTypeId` | Index in `Module.opaque_types`. |
| `Struct` | `StructId` | Index in `Module.structs`. |
| `Enum` | `EnumId` | Index in `Module.enums`. |
| `Field` | `FieldId` | Arena, enclosing `StructId` and field slot. |
| `Variant` | `VariantId` | Arena, enclosing `EnumId` and variant slot. |

The first three duplicate their declaration-vector index. Fields and variants
are nested records: a slot alone cannot identify a member across owners. Their
IDs could also be reconstructed by a container, but only with the full arena,
owner and slot context. Review these two categories separately, including their
origin and semantic-table consumers; this observation does not establish
that any of the five fields should be removed.

[Function](../crates/kagari-hir/src/hir/item/function.rs) has the same
container-derived self identity as the top-level ADT declarations above:
`module.functions[index].id.index() == index`.
[Lowering](../crates/kagari-hir/src/lower/context.rs) allocates `FunctionId` by reserving
a private function slot before descending into children. It fills that slot, including the
record's origin, before publication. This
applies to module functions, named locals and trait/impl methods in the same
collection; only module functions also enter Module.items.

The field has active consumers: lowering publishes `Item::Function` and links
trait/impl method records; signature checking uses `function.id` to index typed
functions and source locations. It is a redundant identity with convenience
uses; removing it requires updating those consumers.
Review retaining the field versus supplying `(FunctionId, &Function)` from the
container and passing the identity explicitly to consumers. `FunctionId` itself
must remain available for method links, name resolution, origin lookup and
`BodyOwner::Function`; only its duplication inside `Function` is under review.
Any change must preserve allocation/storage order and snapshot identity mapping.
Named local functions preserve that relationship when parent and child records
finish at different times. Review this implemented reservation/finalization boundary
without reintroducing a second function store or exposing incomplete records.

At the time of this review, `HirNodes::expressions` yielded `(ExprId, &ExprData)`,
reconstructing each ID from the container's arena, the row's owner and its index.
`ExprData` held no self ID. Both declarations and expressions had identities; the
difference was where that identity was supplied to consumers. See the current
[storage model](architecture/hir.md#storage-and-ids) for compact rows and qualified views.

For structs, the duplicated invariant is
`module.structs[index].id.index() == index`. Each row owns its origin.
Reordering rows or changing the stored ID independently can break those links.
No current invariant violation or measured performance bottleneck was established
by this review. `StructId` is lowering-local and carries only an index; retaining
the field does not make it stable across modules, revisions or snapshots.

Follow-up owner: HIR declaration storage and its consumers. Compare retaining
self IDs with container-owned iteration returning `(ID, &record)` for the five
ADT records and `Function` above; review other declarations only where the same
issue applies.
The identity interface and any field removals remain undecided.
Preserve item order, record origins, member ownership, semantic declaration
mapping and snapshot/reuse remapping. Do not conflate inline binding/member IDs
with redundant self IDs, or widen visibility/add forwarding APIs to hide the
ownership question. Reuse existing declaration, navigation and snapshot contracts
if implementation is activated; measure any claimed memory or speed benefit.
This entry records a design review only and does not activate a migration.

## SA21 Unify Rust registration through NativeModule with scoped host access

Registration, runtime-owned Opaque and checked Host root/path access are implemented.
Common NativeModule declarations, one bind entrypoint and atomic installation
replace the former host aggregate, standalone format and parallel registration.
Existing live-host consumers retain their checked root/path behavior. The completed
HR/RF/RI plans are retired; Git history retains their phase ledgers.

The [host interop specification](spec/host-interop.md) owns the storage/passing
matrix, Opaque loans, checked Host roots and paths, and explicit method/trait
registration. The [embedding guide](spec/embedding-api.md#typed-native-registration)
owns DTO/Serde conversion and runnable consumers. Rust traits and Kagari traits
remain independent. 9G removes the former script wrapper path without adding
borrowed returns or extending Host/Opaque access. The
[roadmap](implementation-roadmap.md#host-registration-and-interop-delivery)
records scope and pending exhaustive CI.

### Call-boundary cost follow-up

The prior repeated Vec<Value>/root-pack/mapping preparation is replaced by the
Runtime/Host/GC refactor. One prepared binding and monomorphized typed adapter
consume original protected argument locations through NativeCall. Managed results
stage in its authoritative source; scalar results stay inline with real reserved
source capacity. Payload/frame/GC loans end before reentry and callbacks. Current
[call ownership](architecture/runtime/calls.md) and [conversion contracts](spec/host-interop.md#binder-traits)
own these mechanisms; completed migration details stay in Git history.

[RR05 ordinary calls](performance-baseline.md#rr05-ordinary-call-regression-check)
pass all ten frozen paired gates, and [separate diagnostics](performance-baseline.md#rr05-final-call-allocation-and-preparation-diagnostics)
distinguish complete Host-entry allocation, zero warm empty/scalar Native call-local
allocation/root/mapping growth, borrowed payload costs and actual owned String
conversion. These are measured routes, not general allocation-free invocation or
Lua parity. Selected GC/reentry/borrow/trap/cancellation/reload and actual Native
proofs pass; exhaustive feature/platform/backend CI remains explicit at the roadmap.

Remaining dynamic conversion costs must preserve actual value/type/authority checks,
custom converter effects, scoped loans and rooted result handoff. Any later
optimization needs a concrete workload and diagnosis at those owners; it does not
require another registration facade or reopening the completed call-model migration.
Collection-dependent routes remain with NC, and general compiled expansion retains
its existing review/roadmap scope.

## SA23 Builtin type specifications duplicate scalar properties

[BuiltinTypeSpec](../crates/kagari-types/src/surface.rs) stores `family`,
`const_safe` and `heap_backed` beside `ty` in a fixed builtin table. The requested
follow-up is to remove these stored properties and query the scalar semantic
owner instead. This is a deferred cleanup, not activated implementation.

`family` duplicates facts already available through
[BuiltinType::number_type and integer_layout](../crates/kagari-types/src/scalar.rs).
Its current consumers in [semantic scalar checks](../crates/kagari-sema/src/builtin/surface.rs)
only classify numeric types and signed-integer/float negation. Reuse scalar-owned
facts for primitive checks and remove `BuiltinTypeFamily` when it has no remaining
consumers. Generic operation requirements already use
[ordinary trait bounds](spec/traits.md#operation-specific-bounds); do not move
their source-level semantics into scalar classification methods.

For the current builtin types, only `String` is heap-backed. Constant eligibility
is a separate language policy: `Never` and `String` are not const-safe, while the
other builtin types are. In particular, `Never` is neither heap-backed nor
const-safe, so constant eligibility cannot be derived as `!is_heap_backed()`.
Move both queries to explicit `BuiltinType` methods; define constant eligibility
with an exhaustive match so new builtin variants require a deliberate decision.
Update the HIR constant checks and representation classification to use those
methods, preserving existing behavior and the remaining name lookup/display table.

Follow-up owner: `kagari-types` scalar semantics and their HIR consumers. Keep
numeric admission, constant eligibility and representation facts distinct; do not
expand this cleanup into runtime reflection, declaration registration or a type
model migration. The table is fixed data, not per-object metadata. No memory or
speed improvement has been measured, and removing fields does not establish a
byte saving without checking padding and the resulting layout.

When activated, reuse the existing [standard type checks](../crates/kagari-sema/src/tests/typeck/standard.rs)
and constant-check contracts, with focused numeric/negation and builtin
name/display coverage. Verify all consumers migrate without changing accepted
programs or diagnostics; add coverage only for distinct missing rules.

## Architecture findings

R7-R8 originated in the 2026-10-03 review of
`9581f5ad2a754911d1edb92eb35e957a18d7b5df`. R7 is implemented and locally accepted;
its [architecture](architecture.md#program-owned-instance-scheduling) and
and [measurements](performance-baseline.md#program-owned-instance-scheduling-2026-10-26)
own the result. R8 was confirmed at `88acbdb5` against the former cross-request
reuse path. Its invalidation criterion remains relevant to FA06; the current
request-local pipeline does not use that equality to reuse old body results.
Resolved findings and superseded implementation details are not retained as tasks.
R13/R14 remain in the runtime review; R19 remains in the
[chapter review](#engineering-a-compiler-chapter-review). R11/R12/R15-R18 are resolved
and are not current queue entries.
Each entry records its own evidence level and validation limits.

| ID | Current finding | Focused follow-up and acceptance |
| --- | --- | --- |

| R8 / P2 | The former body cache compared imported functions and inherent methods including their source/navigation sites. Signature-preserving edits could therefore prevent reuse. FA05's shared catalogs are request-local; records carrying navigation sites are not reusable by identity alone. | For FA06, separate semantic contracts from navigation identities. Validate signature-preserving versus contract-changing dependency edits without dropping source revision/arena validation. The original observation was conservative invalidation, not a stale result. |

Evidence owners:


- R8 baseline: [body reuse](https://github.com/kagari-lang/kagari/blob/88acbdb54e369bde2ca72602cc0f453604dc528d/crates/kagari-hir/src/analysis/body_queries.rs),
  [imported functions](https://github.com/kagari-lang/kagari/blob/88acbdb54e369bde2ca72602cc0f453604dc528d/crates/kagari-hir/src/imports/functions.rs),
  [source identities](https://github.com/kagari-lang/kagari/blob/88acbdb54e369bde2ca72602cc0f453604dc528d/crates/kagari-hir/src/imports/mod.rs) and
  [aggregate equality](https://github.com/kagari-lang/kagari/blob/88acbdb54e369bde2ca72602cc0f453604dc528d/crates/kagari-hir/src/aggregates/mod.rs).
  Current [function projections](../crates/kagari-sema/src/typed_imports/functions.rs)
  and [aggregate records](../crates/kagari-sema/src/aggregates.rs) still carry source context.

These findings remain review items, not automatically activated tasks or new
prerequisites for unrelated work.

## Shared-body admission follow-ups

Two inputs encountered during R7 validation pass source checking but fail executable
admission. Identical focused probes reproduced both at baseline `71e72b02` (before
the scheduling migration) and candidate `8244d7f7`; these are not R7 regressions.
Root causes are not established. Preserve the validation failures rather than
bypassing proof checks. Future work belongs to compiler shared-call/aggregate
lowering and executable ABI/access-flow validation, not scheduler regeneration.

### Foreign shared helper returning an aggregate

Bind these modules as `pkg::provider` and `pkg::root` with the normal stdlib catalog.

```text
// provider
pub struct Box<T> { pub val value: T }
pub fn wrap<T>(value: T) -> Box<T> { Box { value: value } }
pub fn late<T>(value: T) -> Box<T> { Box { value: value } }

// root
use pkg::provider;
trait Wrap {
    fn wrap<T>(self, value: T) -> provider::Box<T> {
        provider::wrap(value)
    }
}
struct Source {}
impl Wrap for Source {}
fn main() -> i32 {
    val source: Wrap = Source {};
    source.wrap(true);
    0
}
```

`lower_program_to_mir` succeeds, but `lower_program_to_bytecode` rejects with
`ProgramValidation(Bytecode(InvalidOperation { reason: "invalid collection access flow", ... }))`.
The same rejection occurs when the original main ends with `provider::late(7).value`
and a replacement ending with `0` is lowered with original publication demands.
Baseline/current numeric function indexes differ; the error category does not.
The working scheduling test instead has the provider-owned shared default construct
`Box<T>` directly; it does not establish support for this foreign-helper path.

### Direct symbolic tuple interface coercion

```text
// provider
use std::hash::Hash;
pub trait Wrap {
    fn bridge<T: Hash>(self, value: T) -> Hash { (value, true) }
}
struct Source {}
impl Wrap for Source {}
pub fn source() -> Wrap { Source {} }

// root
use pkg::provider;
fn main() {
    val view = provider::source().bridge(7);
}
```

Source checking succeeds, then provider MIR lowering rejects with
`MirVerificationErrorKind::InvalidPublicAbi`. A caller-private `Key<i32>` implementing
Hash fails identically but is unnecessary to reproduce it. This differs from passing
a tuple through a checked shared construction requirement, which is covered by the
[closed-table layout/budget contract](../crates/kagari-compiler/src/source/program/scheduler/tests.rs).

Reproduction method for both: use `AnalysisDatabase` with the stdlib catalog and
bound module paths, check the root program, then call the compiler MIR/bytecode
entrypoints above with default options. For retained demands reuse the
[existing update-history helper](../crates/kagari-compiler/src/tests/source_programs/update_demands.rs).
The comparison used detached baseline source and identical temporary test inputs;
no ignored logs or probe files are required to reconstruct these cases. Follow-up
acceptance requires successful verified source/source-free execution and preserved
negative proof checks, not only disappearance of the current diagnostics.

## Shared declaration identity and Runtime-local instance identity

Recorded at the user's request on 2026-11-09. This historical review motivated
FA01. The [architecture](architecture.md#definition-identity-ownership) describes
current declaration and Runtime-local identity ownership.

**Observed model at the review checkpoint.** [DefinitionAdmission](https://github.com/kagari-lang/kagari/blob/2c6e22dfd/crates/kagari-runtime/src/module/admission.rs)
imports immutable Program declarations into each Runtime's definition context.
This unifies independently supplied Program and host metadata in one local lookup
space. It is an implementation choice: sharing one declaration does not require
assigning it a different semantic identity in every recipient. The post-migration
language failures exposed missing conversions between product and Runtime keys;
their repair preserves the current model rather than resolving this design issue.

**Direction to evaluate.** Keep declaration identity in shared immutable products;
keep heap objects, installations, host bindings, mutable state and execution
authority local to each Runtime. Conceptually, both recipients can refer to the
same Program's `Player` declaration while their Player objects carry different
Runtime owners and generational heap handles. A shared declaration key grants no
permission to use another Runtime's values or providers. Product/table scope must
remain explicit; equal numeric indices from unrelated products establish nothing.

Preparation/linking should own correspondence between independently compiled
products and hot-reload revisions, sharing immutable results where their inputs
and contracts permit it. Recipients still validate installed provider contracts
and bind local services. Evaluate removing redundant per-Runtime declaration
interning and bidirectional conversions; do not simply delete admission checks,
equate names with compatible contracts or introduce a mutable global ID registry.

The review must distinguish declaration identity, cross-version correspondence,
retained layout/body provenance and Runtime instance authority. Preserve source-free
verification, generic/associated-type and enum identity, incompatible-update
rejection, exact retained bodies with current ordinary inner calls, and foreign
Runtime/installation handle rejection. Compare memory, loading and invocation
costs with the current mapping model before claiming a benefit. This review does
not activate the separate frame/slot/Native-adapter proposal or R13 reclamation.

## Interpreter instruction and operand model follow-up

**BO02/BO03 implemented; BO04 evaluated but blocked by four lifecycle timing gates.**
Prefer a compact general value/operand/control-flow model before introducing
specialized counting-loop instructions. The
[bytecode optimization plan](bytecode-optimization-plan.md) owns BO01-BO04,
slot/commit/observation decisions, verification, performance gates and the sole
ledger for this migration. On 2026-10-19 the user requested a separate plan that
can proceed before the earlier interpreter work finishes. Its current-revision
baseline and acceptance do not depend on IP12 completion; the older plan retains
its outstanding lifecycle gate. The user's subsequent instruction authorized
implementation and one commit per BO phase. BO02 removed eligible scalar transport;
BO03 added predicate branches and prepared scalar-constant operands. Targeted
arithmetic/branches passed; unrestricted integrated gates did not. After one bounded
fixed-core diagnosis/publication-owner repair, original and forms suites pass, but
four lifecycle timing gates remain. The
[measurement report](performance-baseline.md#bytecode-slot-and-operand-evaluation-windows-2026-10-19)
and plan retain failures, accepted boundaries and the required scope decision before
further tuning. This section's
original counts below describe the pre-migration baseline, not the current product.

The historical pre-migration `i64` probe initializes `s = 0`, `i = 0`, runs
`while i < n { s = s + i; i = i + 1; }` and returns s.
Actual `kg emit` / `kg disasm` output contains 17 instructions. Each successful
iteration traverses ten bytecode positions: load i/n, compare, branch, load s,
add, store s, add, store i and jump. Constants zero/one are already outside the
loop in that historical hoisted image, not the current block-local implementation.
The function declares three locals and twelve temporary registers, not twelve
simultaneously live values. [Physical allocation](../crates/kagari-runtime/src/module/execution/allocation.rs)
reuses temporaries but separates named locals; preparation converts local transport
into moves. The [scalar execution loop](../crates/kagari-runtime/src/frame/cursor/scalars.rs)
already uses prepared scalar slots and kernels, not repeated source type inference.
See the [existing attribution](performance-baseline.md#instruction-stream-and-scalar-execution)
for the distinction between excess logical work and per-operation machinery.

The comparable PUC Lua 5.4.9 while function has eleven stored instructions, directly
updates local registers and couples comparison with a jump; successful numeric
arithmetic skips metamethod fallback instructions. Numeric-for specialization is
separate. Consult [Lua opcodes](https://www.lua.org/source/5.4/lopcodes.h.html) and
[execution](https://www.lua.org/source/5.4/lvm.c.html) (pages track the 5.4 series).
Adopt direct destinations/control flow, not wrapping arithmetic or incompatible
root/ownership rules; stored opcode counts are not dispatched-handler counts.

Proposed general shape, **illustrative pseudobytecode, not existing opcodes**:

```text
; r0 = n, r1 = s, r2 = i
00  load_i64          r1, 0
01  load_i64          r2, 0
Lcheck:
02  branch_ge_i64     r2, r0, Lexit
03  add_i64_checked   r1, r1, r2
04  add_i64_checked   r2, r2, #1
05  jump              Lcheck
Lexit:
06  return            r1
```

The intended ownership/model changes are:

- Let locals occupy execution slots directly; keep temporaries only where aliasing,
  old-value liveness, once-only evaluation or calls require them. Compiler value
  placement and runtime physical preparation must agree on ownership.
- Write arithmetic directly to its destination only after checked success; retain
  one numeric semantic owner and no partial assignment on failure.
- Branch directly on comparisons used only for control flow; keep materialized bools
  when they are observable values. Support suitable immediate/constant operands.
- Preserve logical origins, debugger-visible ranges, effect/trap order, roots and
  pinned calls through explicit mappings, not unconditional local transport.
  Removing initialization/ownership checks requires adequate verification evidence.
- Review portable encoding and prepared execution together, without prematurely
  multiplying type/operand opcode combinations or creating duplicate semantics.

This example targets seven general instructions and four positions per successful
iteration, rather than adding a one-off sum instruction. Assignments, branches and
other arithmetic should benefit too. It is a structural target, not a dispatch-time
ratio, register-allocation result or promise that fewer serialized bytes run faster.
No closed-form replacement, JIT route or weaker overflow semantics is implied.
Cancellation feature/polling policy is a separate execution-contract decision, not
an implicit change authorized by this representation proposal.

Only after the general model is coherent and measured should a specialized numeric
loop combine increment, comparison and backedge. Require explicit step/bound rules,
initial zero-iteration behavior, counter mutation/liveness and trap/debug mappings;
do not hide unresolved local transport beneath growing superinstruction cases.

When activated, inspect MIR, bytecode, prepared records and release machine code.
Reuse the fixed benchmarks and scalar/control-flow, source-free, debug, overflow/trap,
GC/callback and reload contracts, including negative/zero bounds and effectful failures.
Measure warmed execution separately from preparation, code size and slot traffic.
Current cancellation/slice guarantees remain unless explicitly revised; do not use
benchmark-only unchecked execution.

## Hash lookup equality receiver clarification

Owner: NC reconstruction. The privileged table implementation is removed by
Runtime detachment, so there is no current lookup body to repair. Before restoring
it, reconcile [value semantics](spec/value-semantics.md) query-receiver ordering
with the former implementation's stored-receiver ordering. An asymmetric or
effectful equality case must distinguish results and completed effects under
current-call reload selection. This retains the semantic decision without treating
retired files as a live Runtime defect or activating new collection work.

## Temporary scripts referencing existing installations

This unimplemented requirement is separate from the implemented
[installed Program/live Module API](spec/embedding-api.md#installed-programs-and-public-paths)
and [current-call publication](spec/module-activation.md#live-installations-and-call-selection).
Public navigation alone does not link independently loaded installations.

Related user requirement: execute newly supplied temporary scripts against
current player objects and game services, without reloading the game or creating a
second copy of its state. Uses include queries, diagnostics, administration and data
changes; repairing player data is one example, not the capability's definition.
For a mutation example, a script function accepts the retained Player object,
updates its level through public methods and returns. The change must affect the
original object; calls into game services must use the existing installation's
static cells.

Temporary use is a host lifetime choice, not another executable kind. A temporary
script should be an ordinary Program with the same verification, typed calls, GC,
cancellation and async scheduler as long-lived programs. Do not introduce a
TemporaryProgram, separate evaluator, privileged visibility mode or duplicate
load/call surface. One-shot scripts and persistent administration tools differ in
how long the host retains and invokes their handles.

Current [loading](../crates/kagari-runtime/src/loading.rs) installs a complete
verified Program; independently loading another closure containing the game does
not establish shared game-instance state. The proposed missing capability is an
explicit reference from new code to an existing installation:

- Compilation consumes a versioned public contract for the referenced program,
  rather than inferring types from heap contents. Determine the metadata needed
  when original source is unavailable, including trait evidence and generic bodies
  or installed specialization limits; signatures alone do not establish arbitrary
  new generic specialization support.
- Loading validates the versioned compilation contract against the selected runtime
  installation and fixed declaration/type relationships. An ordinary callable
  reference targets that installation's stable identity/current implementation;
  required computation/type/native evidence has its own retention contract. Loading
  must not silently select another same-named program, copy its objects or initialize
  another set of its statics. The new program still owns its own declarations and
  state. Compilation references and installation bindings must agree before
  publication or execution; exact cross-installation linker details remain open.
- Reuse ordinary function/object bindings and call/call_async after loading. Access
  remains public and checked. Execution is serialized by the existing runtime
  driver; suspension does not freeze shared game state. Completed mutations survive
  later traps and program retirement. Transactional script operations require an explicit
  business transaction or validation/commit operation, not implicit rollback.

As a comparative mechanism, [.NET AssemblyLoadContext shared dependencies](https://learn.microsoft.com/en-us/dotnet/core/dependency-loading/understanding-assemblyloadcontext#shared-dependencies)
(.NET 5+/Core conceptual documentation, reviewed 2026-10-23) shares a loaded
assembly instance rather than treating equal type names as equal instances.
Kagari can reuse that ownership principle, not its one-version-per-name resolution
or equal-or-higher version policy: Kagari must retain checked installation/type
identities, selected-computation lifetimes, GC roots and host-boundary guarantees,
without confusing those with pinning ordinary method bodies. Exact API and linker
representation remain undecided; this capability is not implemented by the
current source compilation and load_program entrypoints alone.

### Reload boundary for independently loaded temporary scripts

A temporary script references the game; it does not become part of the game's own
module/export inventory. Current [reload validation](../crates/kagari-runtime/src/reload.rs)
compares the selected active Program with its candidate, not all code loaded in
the Runtime. Preserve that boundary when adding installation references:

```text
Target before: temporary script computation -> game declaration in installation A (v1 body)
Update: compare game v1 with game v2, not (game v1 + temporary script) with game v2
Target after: retained script computation -> same game declaration (v2 body)
Retained script body/resume state is unchanged; its next ordinary call uses v2
```

A later game update must not need the temporary script's source or its function
definitions. Injecting script declarations into the game's own Program would make their
absence relevant to its compatibility checks; that is not the proposed model.
An ordinary Program is not automatically in the same update unit as every program
that it references. Retaining selected old computations does not waive game v2's
existing signature, layout, export or static compatibility requirements. This is
the target behavior with explicit installation linking, not evidence that ordinary
current-call dispatch already supplies the missing cross-installation linker.

When temporary script execution has finished and no code-bearing references remain,
its code may be reclaimed according to ordinary ownership. Completed mutations
remain. A selected script computation, closure, precreated Future or task retains
the body/resume/capture state it needs, plus required type/native evidence; do not
require the next game artifact to reproduce temporary script code or unload reachable
code. A captured callback stored in game state may therefore keep its script body
alive. Ordinary calls from
that body into the game select the current implementation through stable identity,
without preparing/binding again merely to observe game v2. This does not migrate
the callback's capture layout or substitute a new body into a precreated Future.
Exact cross-installation lifetime/linker representation remains deferred.

On activation, cover shared object identity and static state, rejected dependency
identity/version mismatches, source-free metadata limits, game reload without any
temporary script declarations, suspended/retained scripts across reload calling current game
methods, escaped callbacks retaining capture-compatible bodies, fixed trait/type
relationships with current method bodies, and cleanup after final owners end.
Persistent REPL environments remain separate; this linking requirement does not
introduce a state-migration framework. This is a recorded requirement and proposed
contract only, with no implementation authorization or executed
behavioral acceptance for cross-installation linking.

## Artifact reachability follow-up

Whether executable artifacts should prune unreachable contracts remains an open
question separate from completed registration-sharing work. Review artifact
construction and verified dependency closure ownership before proposing pruning;
measure artifact size and preparation costs on a current baseline. Preserve
source-free validation, declared native contracts and generation-pinned dependencies.
Historical startup costs do not establish the benefit of this change.

## Native expansion gates

The mechanism inventory below was rechecked against `88acbdb5`. The acceptance
requirements remain future expansion constraints, not current accepted-subset
miscompilations or a new phase sequence. The [Cranelift expansion plan](cranelift-expansion-plan.md)
retains ownership; the current review adds the evidence and limitations below.

The narrow scalar backend is intentional. The following gates apply when adding
calls, GC-bearing values, compiled callbacks or optimizations that depend on callee/memory facts. Wider scalar arithmetic and
scalar locals/control flow can progress independently with appropriate trap and
polling semantics. These are not bugs caused merely by lacking a larger backend.

| Gate | Boundary observed at the reviewed baseline | Required decision and evidence |
| --- | --- | --- |
| General calls and values | [native_call.rs](https://github.com/kagari-lang/kagari/blob/88acbdb5/crates/kagari-abi/src/native_call.rs) transports runtime/result/status for zero arguments and Unit/Bool/i32 results | Define argument/result representation, helper calls, error propagation and cleanup once for both native backends |
| Native GC roots | [native.rs](https://github.com/kagari-lang/kagari/blob/88acbdb5/crates/kagari-contract/src/native.rs), logical stack-map declarations, records logical Register/Local locations; no runtime physical map reader was found | Choose a shadow-root protocol or real physical frame/PC/location maps; prove objects survive collecting helpers, returned allocation, reentry and traps |
| Verified cross-module calls | [codegen/lib.rs](../crates/kagari-codegen/src/lib.rs) accepts a module seal; full binding proofs live in `VerifiedMirProgram` | Pass program-scoped verified target bindings or a typed runtime trampoline; backends must not redo name/type resolution |
| Effect interpretation | Script calls carry `calls`/`may_trap`, not transitive allocation/write facts | Treat calls as conservative memory/GC barriers or compute conservative graph summaries before emitting LLVM `readonly`/`readnone`-style assumptions |
| Tier-neutral callbacks | Synchronous `ScriptInvoker` selected the interpreter | Preserve pinned generation, captures, argument/result checks, shared call depth/cancellation, observers and trap origins when selecting compiled callbacks |
| Code lifetime and hot reload | Installed handles retain exact versions and their dependency closure | Extend dependency assumptions to direct calls, inlining and module/SCC compilation units; reclaim code only when its owners and retained dependencies permit it |

**Chapter-review attribution at `5b57c9a8`:**
[Cranelift emission](../crates/kagari-codegen-cranelift/src/emit.rs) inserts a resource
check before each MIR instruction and return; [the scalar helper lowering](../crates/kagari-codegen-cranelift/src/scalar.rs)
emits a helper call, status test and continuation/error branch. The
[runtime helper](../crates/kagari-runtime/src/jit_abi.rs) publishes the origin and
services ordinary GC/cancellation. This is intentional current behavior, not a
miscompile. Intermediate values live across these helper calls are subject to the
machine calling convention; whether they spill or rematerialize requires generated
code inspection. A textbook instruction scheduler cannot remove that effectful
boundary.

Within the existing J02 acceptance owner, include actual-native input-dependent
arithmetic/CFG cases and attribute helper-call count, final frame/spill traffic,
code bytes and preparation versus execution cost. This is an assessment of the
existing gate, not activation of J02 or permission to remove/coalesce polls. Any
later change needs a runtime-owned fast/slow safepoint contract preserving GC,
sticky cancellation, logical origin and no post-effect fallback. Do not mark the
helper pure, expose private runtime layout or add a Kagari machine allocator to
compensate for it. Cranelift `0.136.2` in `Cargo.lock` owns machine register
allocation; VM scalar-bank colors identify reusable VM storage, not CPU registers.

At the reviewed baseline, the poll helper recorded a logical offset and invoked
ordinary registered-root GC; it did not publish native stack roots. Cranelift rejected heap-bearing
slots and emitted empty root maps for its accepted subset. Do not mistake the logical
metadata schema for completed GC integration.

Effect caution is similarly forward-looking. In
[instruction.rs](../crates/kagari-mir/src/instruction.rs), reviewed script calls
used `EffectSet::call`; [effects.rs](https://github.com/kagari-lang/kagari/blob/88acbdb5/crates/kagari-contract/src/effects.rs)
set only `calls` and `may_trap`. A callee can still allocate and mutate.
The reviewed constant propagation treated calls as barriers and dead-code
elimination required an empty effect set, so no miscompile was demonstrated. Individual
false effect bits must not become absence proofs in a future optimizer.

Recommended order: establish calls/roots and tier-neutral runtime services with
Cranelift, grow the semantic conformance matrix, then implement LLVM against the
same checked contract. Keep LLVM lowering and optimization local to that backend.
MIR need not become LLVM IR, and an additional SSA IR is justified only by concrete
optimization requirements. Simple baseline native compilation and optimizing
compilation may use different strategies without duplicating language semantics.

For each newly accepted native feature, use the same semantic cases through source,
serialized artifact, interpreter and **asserted actual native execution**. Tests
that successfully fall back do not establish native coverage. The important rows
are checked overflow/trap order; left-to-right once-only effects; nested calls and
call-depth failure; objects live across collection/reentry; cleanup after traps and
cancellation; old callbacks/interfaces surviving reload; and observer-triggered
pre-entry fallback. Add differential generated-program testing only within the
supported subset, with reproducible seeds and finite bounds.

Keep recoverable HIR distinct from checked executable types. Readonly collection
interfaces do not prove frozen storage, noalias or an exclusive native borrow;
use the current [collection contracts](spec/collection-access.md) rather than
historical type spellings. Preserve once-only evaluation, trap order, completed
effects and pinned generations. The [shared-crate boundary](architecture.md#crate-responsibility-target)
remains separate; renaming a mixed crate alone does not fix ownership.

## Package ownership and documentation consistency

Reviewed at `a82c7afd9` and reconciled with the source assembly and package ID
changes through `d4f43d292`. These findings do not activate implementation work.

- **One `host` dependency names two different things.** Strict acquisition uses
  the manifest's `host` string as a catalog key, then uses the canonical
  `PackageId` derived from `PackageFamily::host` to match the authored provider.
  Editor analysis looks up that same manifest string as the exact exported
  `PackageId`. Clarify how one manifest and one authored declaration batch can
  serve both [strict acquisition](spec/packages.md#authored-native-provider-captures)
  and [editor exports](spec/packages.md#editor-declaration-exports) without
  requiring a catalog key equal to the derived identity.

- **Local package identity and checkout relocation disagree.**
  [Package identity](spec/packages.md#package-identity) derives local filesystem
  identity from the canonical absolute manifest path, but the
  [module loading acceptance criteria](spec/module-loading.md#acceptance-criteria)
  still require identities to survive checkout relocation. Decide whether relocation
  intentionally changes artifact/reload identity or local packages need a stable
  logical origin; keep the source/artifact agreement requirement distinct.
- **Exported provider aliases belong to the consumer's manifest today.** Each
  project supplies another provider's alias edges through `[declaration_imports]`
  because the export tree carries no scope metadata. Strict provider captures
  instead carry their own package scopes. Revisit the ownership if sharing
  multi-package exports makes consumers repeatedly reconstruct the same alias graph.
- **Remaining wording drift.** The [language server foundation](architecture.md#language-server-foundation)
  says there is no project discovery despite `DiskProject` and export watching.
  [Trait coherence](spec/traits.md#coherence-guidance) says conflicts include
  unused sibling dependencies, while the [package rules](spec/packages.md#checking-and-host-entries)
  include sibling modules within participating packages, not unreferenced
  dependency packages.

## Core, alloc and std library boundary

User direction recorded 2026-12-05 at `82c0f471b`. The source and executable
ownership split is in place; acceptance remains partial. This work is independent
of the `FA01`–`FA06` phases and the Native/Host syntax plan.

### Observed boundary drift

At the recorded baseline, `library/core` shipped mostly traits, enums and Script
bodies, with private `kagari-runtime` helpers in `core::ops` and `core::result`.
`library/std` and `kagari-stdlib` supplied the rest of the Native-backed
foundation by injecting supplemental modules into `kagari-core` and `kagari-alloc`:

- `library/std/core/num.kgr` mixed fundamental
  scalar conversions (`From`/`TryFrom`/`Default`/`FromStr`), checked/wrapping/
  saturating/overflowing integer policies, and IEEE-754 float bit/classification
  utilities together with libm-dependent transcendental math (`sin`, `cos`,
  `exp`, `ln`, `powf`, etc.).
- `library/std/core/{char,array,task}.kgr` belonged to the `core` namespace
  but was unavailable without optional `kagari-stdlib`.
- `library/std/alloc/string_defaults.kgr` and `library/std/std/string.kgr` split
  `String`'s type declaration, `Default` impl, and inherent methods across three
  files and two packages.

Because Kagari relies on explicit conversion traits, putting `core::num`
conversions behind optional `kagari-stdlib` left minimal embeddings without
those basic conversions. The same split made character conversion and array
indexing/length depend on optional stdlib.

### Current boundary

Ownership follows **language-foundation semantics vs. optional library ecosystem**,
not whether an operation has a Rust native implementation:

1. **`kagari-core` + `kagari-alloc` (always present; owned exclusively by `library/core`, backed by `kagari-runtime` built-in bindings):**
   - **Runtime built-in core bindings.** The verified
     [`core.kbc`](../crates/kagari-core-image/core.kbc) supplies compiler admission
     evidence and, with Runtime's exact [`core.map`](../crates/kagari-core-image/core.map)
     selector map, Runtime registrations. Both are generated from the same checked
     `library/core` source. Runtime does not consume source, HIR, the std image or
     application bytes to prepare core. Normal declaration, storage and callable
     validation still applies. The private `FoundationNative` path is unchanged.
     See [image regeneration](native-registration.md#regenerate-the-bundled-images).
   - **`core::num`.** Owns scalar `From`/`TryFrom`
     (`TryFromIntError`), `Default`, `FromStr` (`ParseError`), `Sum`/`Product`,
     explicit integer arithmetic/bit policies (`checked_*`, `saturating_*`,
     `wrapping_*`, `overflowing_*`, `rotate_*`), and IEEE-754 float utilities
     (`to_bits`/`from_bits`, classification, `abs`/`floor`/`ceil`/`round`/`trunc`/
     `clamp`/`min`/`max`, correctly rounded `sqrt`).
   - **`core::char` and `core::array`.** Own `char` conversions/`Default` and
     builtin `[T]` operations (`len`, `is_empty`, `Index<u64>`, `PartialEq`).
   - **`core::task`.** Owns `Task<T>`, `TaskScope`, `SpawnError`, `join` and
     `try_join`, backed by Runtime. `std::task` re-exports all five.
   - **`alloc::string`.** Owns `String`, `Default for String` and the inherent
     methods in one module. The std facade does not define a cross-package impl.
2. **`kagari-std` (optional standard library; owned exclusively by `library/std` + `kagari-stdlib`):**
   - **Math library (`std::math`).** The `FloatMath` extension trait owns
     extended float math (`sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2`,
     `exp`, `ln`, `powf`, `powi`), with impls for `f32` and `f64` and a re-export
     in `std::prelude`. With std selected, `x.sin()` / `x.powf(y)`
     can use that prelude or an explicit `use std::math::FloatMath;`. This
     preserves package coherence without introducing a compiler exemption for
     cross-package inherent impls on primitive types.
   - **Collections and I/O.** Own the collection interfaces (`std::collections`)
     and separately selected host-facing I/O (`std::io`). The split does not
     restore deferred concrete collection providers.
   - **Prelude and re-exports.** `library/std` contributes only `kagari-std`
     modules. Its facades such as `std::num`, `std::char`, `std::array`,
     `std::task` and `std::string` re-export the canonical definitions; the
     prelude can also export `FloatMath` from `std` itself. Project/provider
     inputs and editor exports cannot add or replace core/alloc modules.

### Validation status

Local focused tests passed for [runtime-only execution and name isolation](../crates/kagari-runtime/tests/core_foundation.rs),
checked binding and storage admission, optional math through both imports, and
Std provider loading with and without the output sink. The runtime-only client
executes from direct verified bytecode and from a decoded source-free KBC. The
SDK samples additionally exercise async composition, cancellation, host provider
admission and hot-reloaded collection comparisons. The bundled image pairs pass
`generate_standard_image --check`, and `scripts/check_features.py --core-only`
passes for a standalone artifact consumer without the source frontend or stdlib.

The sampled `kagari-stdlib` collection/standard tests still include 14 failures
at source analysis: they reference concrete containers and operations absent
from the pre-split library. Restoring them remains owned by the
[native collections plan](native-collections-plan.md), not this split. The full
workspace and feature/platform matrices were not run locally.

The follow-up separates the authoring catalog from the checked provider batch:
only Runtime may supply core/alloc owners, including when the incoming catalog is
projected from verified bytecode. Bundled image installation compares ordered
callable requirements as well as Host policy before sealing. The core KBC and
selector map share the image crate; their generator can run with `source` alone.
`cargo test --locked -p kagari-compiler --lib host_contracts` passed all 10
cases after the cutover. Runtime ownership rejection, stale Std adapter
requirements, and image `--check` with and without stdlib also passed.

The boundary review follow-up also:

- Rejects editor declaration exports claiming any canonical Core or Alloc owner,
  including a new module, without replacing the previous editor snapshot. A
  separate prelude-rescan test checks that bare `String` follows the published
  prelude, while array `len` still navigates to its Core declaration.
- Retains verified provenance for public source nominal types in mixed Core/Alloc
  modules, separately from Rust bindings and storage. A structured Native facade
  can re-export `alloc::string::String` when it reaches the declaration through
  its own dependencies; reachability from a sibling is insufficient. The positive
  case also loads with the source-free Runtime.
- Hashes both embedded image/map pairs in the WASM product fingerprint. A change
  to any of the four files invalidates an existing product; no browser build was run.
- Filters ordinary extension methods at lookup and completion by the canonical
  traits in lexical scope (including preludes and `as _` imports). For example,
  importing `std::num::ParseError` can make Std implementations available for
  trait proofs, but does not expose `x.sin()`. Receiver bounds, inherited interface
  methods and language protocol resolution retain their separate rules.
- Routes the SDK artifact async-pair case through the `std::task` facade and
  leaves the Runtime-only case on `core::task`.

Focused checks passed for editor rescans and completion, package participation,
Runtime-only Core and declaration/storage admission, SDK float methods and trait
inheritance, default methods (26 cases), hot-reloaded collection comparison, and
SDK artifact loading. The Std documentation examples now pass with explicit
trait imports where needed. Both image checks passed after those edits. The site
provenance, product and WASM Worker tests passed (28 cases, one Unix-only skip on
Windows). The local structure, Rust formatting, workspace Clippy and diff checks
passed. Full-workspace tests, the exhaustive feature/platform matrix and browser
validation were not run.

### Known costs (deferred)

- **Embedded image size.** [Core KBC](../crates/kagari-core-image/core.kbc)
  is 357,178 bytes and [Std KBC](../crates/kagari-stdlib/image/standard.kbc)
  is 407,477 bytes. An embedding that links both images carries the Core
  dependency closure twice because the Std image includes its own verified
  copy. These are artifact sizes, not measured binary-size overhead.
- **Per-runtime setup.** `Runtime::new()` reuses the prepared installation but
  [`NativeInstallation::runtime`](../crates/kagari-runtime/src/native/installation.rs)
  still clones its `NativeRegistry`, including the `BTreeMap` indexes, for each
  instance. A future optimization could share the immutable baseline while
  keeping per-runtime registrations isolated. No startup cost was measured.
- **Provider preparation.** Preparing an installation with structured Native
  modules copies the built-in registry into an owned seed and
  [`install_batch`](../crates/kagari-runtime/src/native/module.rs) copies it again
  for transactional staging. This is separate from the per-runtime copy after an
  installation is prepared. No preparation cost was measured.

These optimizations are outside the current library-boundary work.

The [architecture](architecture.md#language-contracts-and-native-implementations)
and [native declaration contract](spec/standard-declarations.md#core-image-and-bindings)
own the continuing boundaries.
