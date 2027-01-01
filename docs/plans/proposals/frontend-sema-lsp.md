# Frontend, Sema convergence and shared LSP architecture

## Status and links

Converged Topic 6 design proposal (aligned with
[02 · Frontend & Semantics](architecture/frontend-and-semantics.md)).
[Architecture](../../architecture.md), [HIR and Sema](../../architecture/hir.md),
[editor](../../architecture/lsp.md), [traits](../../spec/traits.md) and
[toolchain tools](../../spec/toolchain-tools.md) own shipped contracts.
Coordinate with [10M-LOC build scale](ten-million-loc-build-scale.md),
[Compact bytecode](compact-bytecode-slimming.md),
[host interop and async](host-interop-and-async.md) and
[incremental compilation](../incremental-compilation.md).

## Goal and non-goals

Build on the [current inference and query contracts](../../architecture/hir.md#trait-search-budget-and-replay).
Eliminate duplicated member classification and coarse resident invalidation,
then measure targeted memory and parse reductions without replacing the staged
frontend or weakening diagnostic and recovery guarantees:

1. **P1 shared classification & resident invalidation:** unify Sema/Analyzer
   method classification over `MemberQuery` (`P1a`) and add cross-trait
   `AnyTrait(H)` receiver read tracking for resident edits (`P1b`). Deliver
   the frozen-retry validation contract before Topic 7 integrates dual-source
   reuse in Trial B. Isolated measurements may start earlier.
2. **P2 measured micro-optimizations:** independently measure pass-local
   `CompletionCache` (`Exits`) reuse, `AuthoredDeclarations` payload sharing,
   site-only `ImportedTypes` reprojection, borrowed trait keys, miss-only ready
   parse sharing for `LexicalIndex`, and bounded detached `SemanticReuse`
   sharing across contexts.
3. **P3 Core/Std evidence:** extend prechecked semantic evidence for Core/Std
   jointly with Topic 7.

**Non-goals:** Do not replace the 4-mode `BodyChecker` (`Direct` + `Solving` +
`Final` + `LegacyNonInfer`) with a wholesale constraint-generator rewrite, raise
recursive inference depth to parser depth, delete `sites.rs`/`scope.rs`, remove
the `db/edits/candidates.rs` text fence, debug-gate `visit_body_definition_ids`,
merge distinct declaration layers or global mutable `SourceCache`, inject
`ExecutableModule` into Sema, or add `MAY_CONTAIN_HOST` to `Ty`.

## Key decisions and invariants

### 1. Sema-owned member classification and `AnyTrait(H)` resident reads (P1)

- **P1a · Shared `MemberSite` / `Probe(Named | Surface)` / `Group`:** unify
  duplicated inherent claim, partial-receiver competitor, trait-scope (`_`
  imports, protocols, receiver bounds) and ambiguity logic between
  `A/methods.rs` and `S/typeck/body/methods.rs` over `MemberQuery`. Sema
  retains call-specific refinement (expected return/argument facts, coercion,
  indexing, diagnostics and complete inherent-bucket reads); Analyzer retains
  presentation, ranking, redaction, snippets and import safety (`Lens` test).
- **P1b · Resident `AnyTrait(H)` cross-trait receiver dependencies:** today
  `receiver_implementations` immediately calls `require_all_candidates()`,
  discarding the module trace so adding `Inspect for Job` invalidates `Packet`
  consumers. Extend `CandidateReads` with a deduplicated cross-trait head set
  `AnyTrait(H)` (invalidated by any trait edit at `H` or any wildcard) starting
  with closed stable receivers, shadowed against forced fresh roots and
  instrumented for remaining trace-loss paths (by-ID lookup, selection
  instantiation, resident memo rebinds). **Soundness rule:** whenever
  `AnyTrait(H)` read sets are not provably closed, fall back conservatively to
  full invalidation, and **never retire `workspace_key` prematurely**; reuse or
  sharded publication in Topic 7 that depends on fine-grained invalidation must
  wait until these read contracts pass. Preserve the single-impl UTF-8 text
  fence in `db/edits/candidates.rs` (comment-joining glob regression in
  `program/root/tests.rs`) and republish updated negative reads even on equal
  outcomes.

### 2. Keep the staged frontend architecture; measure targeted P2 reductions

Shipped baselines already resolved three historical issues: trait candidate
and authored-overlap indexing (100k impl checks down 98.2%: 2.54M -> 45k),
reversed supertrait parent order (symmetric through 2,048 traits), and
Analyzer `snapshot_edit` routing. Likewise `BodyCheckpoint` already shares
`Arc<BodyCheckResult>` rather than deep-cloning every round, `sites.rs` /
`scope.rs` carry path-segment/cursor/lexical-visibility logic absent from
`BodySourceMap`, and `visit_body_definition_ids` enforces release closure
admission (`InvalidModule` regression).

Run six independent, measured P2 optimizations (never bundled):
1. **Pass-local completion summaries:** retain `Exits { normal, breaks }` and
   immutable-input rules (`CompletionCache`); avoid fresh per-query subtree
   walks inside inference without caching tentative exits across `Never` or
   solver-generation changes.
2. **Authored declaration payload sharing:** reduce identity/spelling copying
   in `AuthoredDeclarations::new` while keeping analysis-local `DeclarationId`
   and exact origins distinct.
3. **Site-only `ImportedTypes` reprojection:** avoid rebuilding temporary type
   catalogs during rebind when headers are verified unchanged.
4. **Borrowed trait lookup keys:** adopt only if measured over current compact
   head-key lookups.
5. **Miss-only ready physical parse sharing:** on a `LexicalIndex` miss, borrow
   an already-retained matching physical parse (matching allocation & options)
   without waiting on semantic jobs or holding an extra `Arc` that disrupts
   `Parse::into_source` exclusive handoff.
6. **Shared bounded detached `SemanticReuse`:** keep per-context `SemanticDb`
   and `SourceCache` isolated (`protocol_contexts.rs`), trialing shared
   detached `SemanticReuse` only under full domain/rebind validation.

Separate profiling gates still apply to the optional variable-root wake queue
(only if root revisits dominate) and selective HIR sub-token origins.

### 3. Boundary with Topic 7 (Build Scale & Persistent Caching)

Topic 6 owns checked body semantics, inference, positive/negative semantic read
validation (`typeck/queries.rs`, `body_memo.rs`), resident `AnyTrait(H)`
invalidation and LSP queries. [Topic 7](ten-million-loc-build-scale.md) owns
multi-package orchestration, projected-build frozen retry, persistent disk
query storage and 10M-LOC memory scaling.

**P1 frozen-retry validation.** Before Trial B combines `frozen` and `previous`,
Sema must validate a candidate against the full view and pass the exact
validated `BodyCandidate` payload handle directly to promotion. Today's
[`Layer::promote`](../../../crates/kagari-sema/src/db/persistence.rs#L348-L356)
looks up `previous[key]` again. Adding a second source without changing that
lookup could validate frozen B but publish stale A under the same key, or
lose a frozen-only hit. Isolated Trial B measurements may proceed earlier.

**P3 Core/Std evidence.** Extend prechecked evidence to cover generic bodies,
associated outputs, positive and negative dependencies, prelude variants
and diagnostics.

## Remaining steps and acceptance

| Phase | Scope | Acceptance gate |
| --- | --- | --- |
| **P1 · Unify & trace** | **P1a** Sema-owned `MemberSite`/`Probe`/`Group` migration; **P1b** resident `AnyTrait(H)` cross-trait reads with conservative full-invalidation fallback whenever read sets are unclosed, no premature `workspace_key` retirement, shadow verification and trace-loss counters. Require direct promotion of the validated frozen-retry payload handle before Trial B integrates dual-source reuse. | Partial receivers, defaults, `_` imports, `Lens` and argument diagnostics match; shadow fresh-root diff reports zero stale answers across absent -> conditional -> present transitions, comments, blankets and cancellation; warm-edit body checks drop measurably. Verify frozen-only hits and same-key, different-content candidates in both insertion orders against a forced fresh root. |
| **P2 · Measured wins** | Six independent experiments: pass-local `Exits` reuse, `AuthoredDeclarations` sharing, site-only `ImportedTypes` reprojection, borrowed trait keys, miss-only physical parse sharing, bounded detached `SemanticReuse`. | Each experiment promoted only on repeatable paired release win with zero semantic drift, bounded RSS/retention and full `protocol_contexts` / `completion` / `source_cache` parity. |
| **P3 · Core/Std evidence** | Extend prechecked Core/Std semantic evidence jointly with Topic 7. | Match fresh-source diagnostics, specialization and invalidation. |
