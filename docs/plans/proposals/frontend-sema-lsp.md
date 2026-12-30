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

Fix three live user-visible Sema/LSP correctness cliffs, eliminate duplicated
member classification and coarse resident invalidation, and run targeted,
measured memory/parse reductions — without replacing the sound staged frontend
architecture or weakening diagnostic/recovery guarantees:

1. **P0 observable correctness:** fix flat-chain `E0503` depth exhaustion
   (iterative binary/postfix/`else if` traversal), fix unrelated-impl inference
   budget failure in `constrain_declared_bound` (reproduced at 4,096/4,097 and
   nested 2,047 unrelated impls / 2,049 total rows), fix missing default-method
   `Self` completion in Analyzer (HIR-owner caller bounds), and centralize
   `ImplementationSearchLimits` while preserving distinct policy budgets.
   Separately reconcile the existing failing `kagari-syntax` unit test
   `binding_patterns_preserve_direct_children_and_whole_initializer` to use
   `Option::Some` while keeping explicit pattern type arguments rejected.
2. **P1 shared classification & resident invalidation:** unify Sema/Analyzer
   method classification over `MemberQuery` (`P1a`) and add cross-trait
   `AnyTrait(H)` receiver read tracking for resident edits (`P1b`). Deliver
   the frozen-retry validation contract before Topic 7 integrates dual-source
   reuse in Trial B. Isolated measurements may start earlier.
3. **P2 measured micro-optimizations:** independently measure pass-local
   `CompletionCache` (`Exits`) reuse, `AuthoredDeclarations` payload sharing,
   site-only `ImportedTypes` reprojection, borrowed trait keys, miss-only ready
   parse sharing for `LexicalIndex`, and bounded detached `SemanticReuse`
   sharing across contexts.
4. **P3 Core/Std evidence:** extend prechecked semantic evidence for Core/Std
   jointly with Topic 7.

**Non-goals:** Do not replace the 4-mode `BodyChecker` (`Direct` + `Solving` +
`Final` + `LegacyNonInfer`) with a wholesale constraint-generator rewrite, raise
recursive inference depth to parser depth, delete `sites.rs`/`scope.rs`, remove
the `db/edits/candidates.rs` text fence, debug-gate `visit_body_definition_ids`,
merge distinct declaration layers or global mutable `SourceCache`, inject
`ExecutableModule` into Sema, or add `MAY_CONTAIN_HOST` to `Ty`.

## Key decisions and invariants

### 1. P0 correctness fixes (reproduced in live code)

- **Iterative flat-chain traversal (P0.1):** `MAX_INFERENCE_DEPTH = 32`
  currently rejects parser-valid flat chains at 32 `+` operators, 31 `if /
  else if` nodes, or 32 `.next` accesses (`E0503`). Traverse flat binary,
  postfix and `else if` chains iteratively with explicit continuation frames
  while keeping genuine nesting bounded and preserving evaluation order,
  expected-type propagation, coercions and exact spans.
- **Disjoint-head inference probing in `constrain_declared_bound` (P0.2):**
  adding 4,096 unrelated `Accept` impls (or 2,047 on a 2-scan nested bound)
  currently breaks `apply(Ok(42), Sink {})` (`E0225 + E0224`) because fallback
  scans `declared_trait_implementations` with `receiver = None` under one
  shared 4,096-row budget. Reuse `trait_candidates` with inference-specific
  safe rigid receiver-head (and safe first-input) filtering while preserving
  semantic normalization errors/dependencies (`relations.rs`), unique complete
  shape commitment, uncapped small-case reference equivalence, and invalidation
  reads for any broadened fallback.
- **HIR-owner caller assumptions in Analyzer (P0.3):** `A/methods.rs` currently
  scans spans for the shortest enclosing function and misses the owning trait's
  lexical `Self` bound injected by `S/typeck/check/body_bounds.rs`, causing
  `self.` inside a trait default method to return zero completions even when
  Sema checks the call cleanly. Preserve the HIR owner from `A/file.rs` and
  prepare caller assumptions through Sema's owner-based scope preparation
  across completion, signature help and import effects.
- **Named search-limit policies (P0.4):** replace the 11 scattered
  `ImplementationSearchLimits` literal constructions with named policy
  constants keeping ordinary proof (`4096/64`), wide discovery (`100_000/64`),
  header-only normalization (`0/0`) and inference traversal budgets distinct.

### 2. Sema-owned member classification and `AnyTrait(H)` resident reads (P1)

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

### 3. Keep the staged frontend architecture; measure targeted P2 reductions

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

### 4. Boundary with Topic 7 (Build Scale & Persistent Caching)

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
| **P0 · Correctness** | Iterative flat binary/postfix/`else if` traversal; `constrain_declared_bound` disjoint-head probe; HIR-owner caller bounds in Analyzer; named `ImplementationSearchLimits` policies; independent cleanup of failing `kagari-syntax` test `binding_patterns_preserve_direct_children_and_whole_initializer` (`Option::Some` while keeping explicit pattern type args rejected). | Flat chains >32 check without `E0503` while genuine nesting stays bounded; 4,096/4,097 and nested **2,047 unrelated impls (2,049 total rows)** inference controls pass; default-method `self.` completion matches Sema; direct vs forced solving parity 100%; `kagari-syntax` unit test passes without relaxing explicit pattern type-arg rejection. |
| **P1 · Unify & trace** | **P1a** Sema-owned `MemberSite`/`Probe`/`Group` migration; **P1b** resident `AnyTrait(H)` cross-trait reads with conservative full-invalidation fallback whenever read sets are unclosed, no premature `workspace_key` retirement, shadow verification and trace-loss counters. Require direct promotion of the validated frozen-retry payload handle before Trial B integrates dual-source reuse. | Partial receivers, defaults, `_` imports, `Lens` and argument diagnostics match; shadow fresh-root diff reports zero stale answers across absent -> conditional -> present transitions, comments, blankets and cancellation; warm-edit body checks drop measurably. Verify frozen-only hits and same-key, different-content candidates in both insertion orders against a forced fresh root. |
| **P2 · Measured wins** | Six independent experiments: pass-local `Exits` reuse, `AuthoredDeclarations` sharing, site-only `ImportedTypes` reprojection, borrowed trait keys, miss-only physical parse sharing, bounded detached `SemanticReuse`. | Each experiment promoted only on repeatable paired release win with zero semantic drift, bounded RSS/retention and full `protocol_contexts` / `completion` / `source_cache` parity. |
| **P3 · Core/Std evidence** | Extend prechecked Core/Std semantic evidence jointly with Topic 7. | Match fresh-source diagnostics, specialization and invalidation. |
