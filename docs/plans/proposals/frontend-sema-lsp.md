# Frontend, Sema convergence and shared LSP architecture

## Status and links

Design proposal only, based on `main @ 16f48867e`.
[Architecture](../../architecture.md) and
[toolchain tools](../../spec/toolchain-tools.md) own shipped contracts.
Coordinate with [10M-LOC build scale](ten-million-loc-build-scale.md),
[incremental compilation](../incremental-compilation.md) and
[host interop and async](host-interop-and-async.md).

## Goal and non-goals

Remove algorithmic bottlenecks and structural duplication across `kagari-sema`
(~54.7k prod LOC, ~84k incl. tests) and `kagari-analyzer` (~42.6k prod LOC,
~75.6k incl. tests) while keeping full type-system expressiveness (GATs,
associated types/constants, blanket impls and trait interfaces) and recoverable
IDE diagnostics:

1. **Single-pass bidirectional `BodyChecker`:** collapse four checking modes and
   whole-body rollback cloning into one constraint-generation pass + obligation
   solver + final substitution pass.
2. **Eliminate `O(N^2)` Sema hot spots and arbitrary depth cliffs:** remove
   unmemoized `completion` walks, align expression inference depth with the
   parser, and index trait candidate/overlap lookup tightly.
3. **One declaration view, zero raw-text edit heuristics:** delete 4-layer
   declaration shadow copies and raw-source `impl` byte-slicing heuristics.
4. **Unify LSP and compiler analysis caches:** share one `SourceCache` +
   `SemanticReuse` pool across `kagari-analyzer` contexts and eliminate `1 + N`
   double parsing on every keystroke.

**Non-goals:** Do not restrict generics/traits/GATs, change surface syntax, or
replace recoverable HIR/Sema diagnostics for incomplete editor buffers.

## Key decisions and invariants

### 1. Collapse 4-mode `BodyChecker` and fix `O(N^2)` body checking

Today [`typeck/body.rs`](../../../crates/kagari-sema/src/typeck/body.rs) maintains
four modes (`LegacyNonInfer`, `Direct`, `Solving`, `Final`): it speculatively runs
`try_direct`, discards all work on any inference variable, then
[`solving.rs`](../../../crates/kagari-sema/src/typeck/body/solving.rs) clones
`BodyCheckResult` and re-traverses the entire function body from scratch on each
fixpoint round (up to 128 iterations) plus a final pass. Worse:
- Every block and expression invokes unmemoized
  [`completion::block_can_complete`](../../../crates/kagari-sema/src/typeck/completion.rs)
  / `expr_can_complete`, allocating a fresh `HashMap` and walking the entire
  subtree (`O(N^2)` on nested blocks).
- `const MAX_INFERENCE_DEPTH: usize = 32` (`typeck/body.rs:374`) rejects flat
  chains of 33 `+` or `else if` expressions that already passed the parser (128).

**First-principles replacement:**
- **Single bidirectional traversal + deferred obligations:** walk each body once
  to generate type variables and deferred trait/projection/coercion obligations,
  solve the obligation queue to fixpoint (without cloning or re-walking the HIR
  body!), then run one linear table substitution pass to finalize `TypeTable`.
- **Bottom-up `can_complete: bool`:** propagate completion bottom-up directly as
  part of `infer_expr`/`infer_block` (zero per-node subtree re-walks).
- **Iterative flat chains + aligned depth:** iterate left-associative binary,
  postfix and `else if` chains iteratively and align remaining recursion depth
  with parser `max_tree_depth`.

### 2. Prune trait candidate and overlap work earlier

At 500k LOC, body checking spent the majority of wall time in ~13.2M
implementation checks inside
[`aggregates/implementations.rs`](../../../crates/kagari-sema/src/aggregates/implementations.rs),
and reversed trait declaration order exposed a refinement-order sensitivity.

- **Normalize before first comparison:** canonicalize trait assumptions and
  associated projections ahead of the first overlap/selection comparison so
  acceptance is strictly independent of declaration order.
- **Borrowed canonical keys + early disjoint-head pruning:** query existing
  receiver/trait CSR buckets with borrowed canonical keys (avoiding per-query
  owned `Ty` clones) and prune provably disjoint concrete heads before invoking
  full unification, while keeping wildcard/blanket impl buckets exact.
- **Centralize `ImplementationSearchLimits`:** replace the 7 scattered
  production literal constructions of `ImplementationSearchLimits` across Sema
  with one shared default constant.
- **Reuse `TypeFlags(u16)` spare bits (`kagari-types/src/ty.rs`):** `Ty(Arc<TyData>)`
  already caches a 64-bit hash and 7 `TypeFlags` bits; pack Block 4's
  `MAY_CONTAIN_HOST` bit into the remaining 9 spare bits at zero per-`Ty` memory
  cost.

### 3. Delete 4-layer declaration shadows and source-slicing heuristics

- **Single declaration representation:** eliminate the full-clone chain
  (`SourceDeclarations` -> `AuthoredDeclarations` -> `ImportedTypes` ->
  `AggregateCatalog` -> `SignatureFacts`); borrow immutable module declaration
  arenas by ID and demote duplicate in-process `visit_body_definition_ids` walks
  to `debug_assertions`.
- **Retire [`db/edits/candidates.rs`](../../../crates/kagari-sema/src/db/edits/candidates.rs):**
  stop slicing raw UTF-8 source text around `impl` byte spans (`&text[..span.start]`)
  to guess whether an edit touched a single trait impl. Compute changed impl heads
  structurally from the already-lowered module `Item` headers (100% trivia- and
  macro/attribute-safe, and composable with the unified dependency cache in
  [10M-LOC build scale](ten-million-loc-build-scale.md)).
- **Direct provider ingestion:** pair with [host interop](host-interop-and-async.md)
  to feed `ExecutableModule` declarations straight into Sema without fake `.kgr`
  parsing.

### 4. Unify `kagari-analyzer` (LSP) with shared compiler caches

Today [`coordinator.rs`](../../../crates/kagari-analyzer/src/coordinator.rs) owns
an isolated `SemanticDb` per `ContextKey` (`ContextCache`),
[`lexical_index/summary.rs`](../../../crates/kagari-analyzer/src/lexical_index/summary.rs)
invokes `kagari_syntax::parser::parse` directly (double-parsing every edited
file), and [`sites.rs`](../../../crates/kagari-analyzer/src/sites.rs) /
[`scope.rs`](../../../crates/kagari-analyzer/src/scope.rs) (~1k LOC) rebuild
AST-to-HIR spans and lexical scopes on demand.

- **One shared `SourceCache` + `SemanticReuse` pool** across all analyzer
  contexts and package selections, feeding `LexicalIndex` directly from the shared
  `ParsedFile` (eliminating `1 + N` double parsing on every keystroke).
- **Retain lightweight sub-token spans in `BodySourceMap`:** store the compact
  origin indices during HIR lowering so IDE navigation/hover/completion queries
  read directly without rebuilding AST-to-HIR bridges in `sites.rs` / `scope.rs`.
- **Same cache contract across CLI, SDK and LSP:** route `DiskProject` edits
  through `snapshot_edit` and share the unified incremental query engine so
  resident LSP diagnostics and CLI `kg check` never diverge.

## Remaining steps and acceptance

| Phase | Scope | Deletions / simplifications | Acceptance gate |
| --- | --- | --- | --- |
| **F1 · Immediate Sema wins** | Bottom-up `can_complete`, iterative flat chains + aligned `MAX_INFERENCE_DEPTH`, centralize `ImplementationSearchLimits` defaults, normalize trait assumptions ahead of first comparison, borrowed canonical candidate lookup. | Delete unmemoized `completion` walks and 7 duplicated limit literal blocks. | Reversed trait-order control passes; 33+ flat `+` / `else if` chains compile; 500k LOC body-check time drops measurably with identical diagnostics. |
| **F2 · Single-pass `BodyChecker`** | Replace 4-mode `CheckingMode` and `solving.rs` whole-body cloning with one bidirectional constraint pass + deferred obligation solver + single substitution pass. | Delete `LegacyNonInfer`/`Direct`/`Solving`/`Final` mode split and rollback clones. | Full Sema + GAT + associated-type + inference test suites pass with identical error spans; body-check allocations and wall time drop significantly. |
| **F3 · Declaration & edit cleanup** | Collapse 4-layer declaration clones into borrowed arenas; replace `db/edits/candidates.rs` UTF-8 text slicing with structural header diffing; debug-gate duplicate in-process `DefinitionId` walks. | Delete `AuthoredDeclarations` clone and raw-text `trait_edit` slicer. | Reduced Sema peak RSS on 100k–1M mixed corpus; edit-reuse tests pass across comments, attributes and formatting changes. |
| **F4 · Shared LSP pipeline** | Share one `SourceCache` + `SemanticReuse` pool across `kagari-analyzer` contexts; feed `LexicalIndex` from shared parses; retain compact spans in `BodySourceMap`. | Eliminate double parsing per keystroke and on-demand `sites.rs`/`scope.rs` AST-HIR reconstruction. | Resident 1M/10M leaf-edit P95 diagnostic latency moves toward <=100 ms / <=200 ms targets; zero stale revision leaks. |
