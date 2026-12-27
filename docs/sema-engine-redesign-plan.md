# Sema Engine Architecture Redesign Plan (`SE01`–`SE04`)

**Status:** `SE01`–`SE04` implemented and locally validated. Full workspace
tests and exhaustive matrices remain pending in CI.
Prerequisite milestone: `FA01`–`FA06` complete (`f66cff432`, cumulative reference).
Frozen pre-`SE01` parent baseline: `089370cb8`. Attribute each following phase
against its immediately preceding accepted phase.
Target audience: implementing agents executing **one phase per PR/branch**.
Parallel compilation is deferred and outside this plan.

## 1. Problem Statement and Strategic Order

`FA01`–`FA06` established clean crate boundaries (`kagari-base` / `kagari-types` /
`kagari-exec` / `kagari-hir` / `kagari-sema`), compact per-body HIR storage,
unified `Ty(Arc<TyData>)`, and `SemanticDb`/`ProjectView` caching. However, the
core semantic-checking algorithms executed before handing `CheckedProgram` to
`kagari-compiler` still retain three prototype-era architectural defects:

1. **Unindexed flat catalog & repeated per-module copying:**
   [`AggregateCatalog`](../crates/kagari-sema/src/aggregates.rs) stores
   `ModuleIdentity -> ModuleIndexes` nested `BTreeMap`s. Every trait impl lookup
   ([`queries::trait_impls`](../crates/kagari-sema/src/typeck/queries.rs)),
   inherent method/const lookup, and even ID-based lookup in
   [`calls.rs`](../crates/kagari-sema/src/typeck/body/calls.rs) linearly scans
   all reachable modules. `for_module` runs BFS and allocates
   `Arc<BTreeSet<ModuleIdentity>>` repeatedly; `ImportedFunctions` copies all
   reachable inherent methods into each module;
   [`db/full.rs`](../crates/kagari-sema/src/db/full.rs#L33-L37) and
   [`db/body.rs`](../crates/kagari-sema/src/db/body.rs#L98-L102) both clone
   `Declarations`; and
   [`TypeCatalog`](../crates/kagari-sema/src/typed_imports/types.rs#L68-L72)
   retains `RefCell`s that block `Sync` sharing.
2. **Unmemoized, split trait proof, impl selection, and projection normalization:**
   `proves_requirement`, `selected_application`, `selected_declared_interface`,
   and `normalize_type` / `normalize_for_search` use separate matching paths
   and recompute identical proofs (e.g., `i32: Add<i32>`, `Iterator::Item`) at
   every use site. `calls.rs` also instantiates and normalizes
   `AppliedCallSignature` twice per call.
3. **Unconditional multi-round re-walk with non-Union-Find solver:**
   [`solve_root`](../crates/kagari-sema/src/typeck/body/solving.rs) walks
   **every** function body at least twice (Round 0 with `BodyCheckpoint` +
   `env.clone()`, `restore_checkpoint`, then the `self.solving = false` final
   pass) even when zero unresolved `Infer` variables exist, calling recursive
   [`completion::expr_can_complete`](../crates/kagari-sema/src/typeck/completion.rs)
   on every expression on every round.
   Before `SE03`, `Solver` lacked Union-Find path compression and allocated two
   temporary `Vec<Ty>`s in `constrain` on every structural match.

### Prior art and differing assumptions

| Primary reference | Mechanism adopted | Kagari assumptions that differ |
| --- | --- | --- |
| `rustc` (`rustc_hir_typeck`, `rustc_infer`, `rustc_trait_selection`) | Inverted trait/inherent indexes, Union-Find type unifier with separate general/int/float var kinds, and root-only cycle-/budget-safe proof/selection/projection caching. | Kagari has no lifetime/borrow-region solver in script HIR, no macro expansion sites, no Salsa query engine, and MUST preserve explicit cooperative [`CancellationToken`](../crates/kagari-base/src/cancellation.rs) polling, [`ImplementationSearchLimits`](../crates/kagari-sema/src/aggregates/implementations.rs), lexical trait visibility (e.g., `std::math::FloatMath`), recoverable diagnostics with truncation limits, and source-free/reload contracts. Rather than immediately duplicating every expression checker into an eager + deferred dual engine, Kagari first eliminates redundant passes on concrete bodies via an optimistic direct pass with clean bail-out to `solve_root`, gating full `DeferredChecks` behind post-`SE04` profiling. |

### Causal Execution Order

Execute strictly in four focused, buildable, attributable phases — never
combine phases or bundle unrelated representation/naming cleanups (Section 6)
into the core algorithm PRs:

1. **`SE01` — `CatalogBuilder`, CSR `CatalogIndexes`, `CatalogView<'a>` & Zero-Clone Preparation:**
   separates incremental catalog construction (`CatalogBuilder`) from frozen
   CSR `CatalogIndexes`; separates O(1) long-lived `VisibilitySpec` from
   pass-scoped `CatalogView<'a>` (`ActiveModuleFilter`) backed by an SCC-shared,
   globally byte-capped `ReachabilityOracle`; updates `ImplementationOverlapIndex`
   while preserving lazy common-reachability pruning and exact diagnostic
   order; eliminates `Declarations` clones (`db/full.rs` + `db/body.rs`) and
   `ImportedFunctions` inherent-method copies (`kagari-sema` +
   `kagari-analyzer`); and freezes `TypeCatalog` via a private-draft →
   publish-complete-snapshot boundary.
2. **`SE02` — Separated Proof/Selection/Projection `TraitSolver`, `BoundScope` & Cycle-/Budget-Safe Caching:**
   unifies candidate/witness machinery while keeping proof, concrete impl
   selection, budgeted output instantiation, and projection rewriting strictly
   distinct; caches only cycle-free top-level root results with `checks_used` /
   `min_remaining_depth` accounting and cancellation checks; preserves `FA06`
   `Iterable`/`Iterator` priority (`output_mismatches`); and removes duplicate
   call-signature instantiation in `calls.rs`.
3. **`SE03` — Union-Find `InferenceTable` & LIFO Recovery-Preserving `equate`:**
   replaces `Solver` internals with path-compressing Union-Find +
   lower-allocation `equate` (removing the two temporary `Vec<Ty>` allocations
   per structural match while preserving LIFO order and continue-on-conflict
   partial success) in `typeck/inference.rs` (moving callee matching to
   `typeck/generic_match.rs`), retaining `solve_root`'s final checked pass.
4. **`SE04` — Optimistic Single-Pass Direct Trial + Isolated Bail-Out to `solve_root`:**
   introduces an explicit `Direct` trial mode distinct from legacy
   `body_inference = false`, writes only into isolated per-body state, and
   explicitly triggers bail-out whenever a site still depends on non-local /
   later inference (never relying on `TyKind::Infer` scanning after
   `body_inference = false` recovery). Successful trials hand off to the
   existing post-body caller pipeline (`check.rs` / `check/statics.rs`) for
   return-type checking, diagnostic anchoring, and validity; bail-out cleanly
   restarts `solve_root` from the original environment with cancellation taking
   precedence. Existing `completion::*` queries stay unchanged in step 1. Full
   local-obligation `DeferredChecks` remains an unscheduled, measurement-gated
   **`SE05`** (Section 5.4).

### Non-Negotiable Rules for Implementing Agents

- **No freelancing on architecture:** implement the exact invariants,
  builder/view boundaries, CSR pools, cache-separation/cycle/budget rules, and
  phase boundaries specified below. Do not introduce Salsa, global mutable
  caches, speculative abstractions, or unauthorized `pub use` re-exports
  (`scripts/structure-exceptions.toml`).
- **Be explicit about intentional contract changes:** `SE01` intentionally
  updates `ImplementationSearchLimits::max_checks` to count indexed bucket
  candidates (while keeping non-candidate budgets intact); update the owning
  unit test explicitly rather than claiming unchanged behavior.
- **Preserve observable semantics:** identical typing, numeric/propagation/never
  default rules, lexical extension-trait rules (`std::math::FloatMath`),
  `CancellationToken` responsiveness, diagnostic coverage, order, and cap
  truncation, `CheckedProgram` closure validation, and byte-identical `.kbc` /
  Core / Std images.
- **Never poison caches or bypass budgets/cycles:** `Cancelled`, `LimitExceeded`,
  cycle-pruned intermediate branches, and types with
  `HAS_INFER | HAS_UNKNOWN | HAS_ERROR` MUST NEVER enter caches. Cache reads
  and writes occur strictly at explicit top-level root entrypoints (never
  inside `visiting`-bearing recursive searches), and cache hits MUST still run
  `cancel.check()?` and verify `checks_used` and `min_remaining_depth` before
  deducting `checks_used`.
- **Mandatory local acceptance at every phase:**
  ```text
  uv run --locked scripts/check_structure.py
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
  git diff --check
  uv run python scripts/check_features.py --boundaries-only
  uv run python scripts/check_features.py --mixed-only
  cargo run -p kagari --features stdlib --example generate_standard_image -- --check
  ```
- **Attributable benchmarking protocol (see Section 7):**
  - Freeze the pre-`SE01` parent commit (currently `089370cb8`) before starting
    `SE01` for phase-by-phase attribution, comparing each phase against its
    immediately preceding accepted phase (retaining `f66cff432` only as the
    cumulative `FA06` milestone reference).
  - Use `uv run python scripts/bench.py run frontend --group hir` for `plain`, `generic`, and
    `dependency_edit` (note: [`hir_benchmark_results.py`](../scripts/hir_benchmark_results.py#L8)
    only accepts those three workloads).
  - Run `many_small_functions` directly via the Rust bench driver:
    ```text
    cargo bench -p kagari-analyzer --bench hir_baseline -- --workload many_small_functions --size 384
    cargo bench -p kagari-analyzer --bench hir_memory -- --workload many_small_functions --size 384
    ```
  - Supplement with phase-specific targeted workloads (Section 7) reporting
    wall time, allocation requests, retained bytes, and relevant counters.
  - Full-workspace `cargo test` and exhaustive feature/backend/platform
    matrices remain CI-only.

---

## 2. Phase `SE01` — `CatalogBuilder`, CSR `CatalogIndexes`, `CatalogView<'a>` & Zero-Clone Preparation

### Objective

Eliminate O(total impls / methods) linear scans, repeated `BTreeSet` BFS
allocations, per-module `ImportedFunctions` inherent-method copies (across both
`kagari-sema` and `kagari-analyzer`), whole-`Declarations` clones in both
`db/full.rs` and `db/body.rs`, redundant pairwise overlap work, and
`TypeCatalog` `RefCell`s — **without** regressing `FA06a` declaration-only or
selected-body on-demand costs, and **without** retaining O(N²) visibility rows
in either caches or published `AnalyzedModule`s.

### Required Data Structures & Contracts

#### 1. `CatalogBuilder`, `VisibilitySpec`, `ReachabilityOracle` & Pass-Scoped `CatalogView<'a>` (`crates/kagari-hir/src/imports/`, `crates/kagari-sema/src/aggregates.rs`)

Three structural boundaries must stay clean:

1. **Incremental build vs frozen CSR snapshot:**
   Separate mutable **`CatalogBuilder`** (accepting `add_module` across files)
   from frozen immutable **`AggregateCatalog`**, finalized via
   `builder.finish(graph: &ModuleGraph) -> AggregateCatalog` (or
   `builder.finish_standalone()` for unit tests without a `ModuleGraph`, which
   assigns a fresh synthetic `GraphId` and trivial 1-node-per-module SCCs).
2. **Long-lived O(1) visibility identity vs materialized membership table:**
   [`db/signatures.rs`](../crates/kagari-sema/src/db/signatures.rs#L260-L261)
   and batch body-environment preparation construct and retain an
   `AggregateCatalog` view per analyzed module (`AnalyzedModule`). Never store
   materialized O(N) `ModuleFilter` rows directly in `AggregateCatalog` (doing
   so shifts O(N²) memory from any bounded cache into published
   `AnalyzedModule`s!). Store only O(1) `VisibilitySpec` in `AggregateCatalog`,
   and keep `ModuleIdx(u32)` / `SccId(u32)` strictly internal 4-byte ordinals
   whose owning `GraphId` is validated **once** at `AggregateCatalog` /
   `CatalogView` construction (external callers continue to pass
   `&ModuleIdentity`).
3. **Pass-scoped `CatalogView<'a>` (eliminates per-lookup materialization AND parameter threading):**
   Instead of threading an `ActiveModuleFilter` parameter through every catalog
   method — or re-materializing on every `includes_module` / lookup when the
   bounded cache misses — acquire **one** cancellable `CatalogView<'_>` at the
   start of each signature-validation or body-checking pass via
   `aggregates.scope(cancel)?`. All hot consumers (`BodyChecker`, `TraitSolver`,
   `SemaQueries`, `ImplementationOverlapIndex::diagnose`) borrow
   `&CatalogView<'a>`, guaranteeing at most one materialization per pass and
   zero retained filter rows after the pass drops.

```rust
/// 4-byte internal ordinals; NEVER exposed outside `ModuleGraph` / `CatalogIndexes`.
/// Cross-graph aliasing is prevented once at `AggregateCatalog` / `CatalogView` construction
/// by validating `indexes.graph_id == reachability.graph_id` (and `filter.graph_id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ModuleIdx(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct SccId(u32);

/// Long-lived O(1) visibility identity stored in `AggregateCatalog` / `AnalyzedModule`.
/// Does NOT pin materialized O(N) reachability rows onto published analysis results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VisibilitySpec {
    All,
    /// All modules in the same SCC (e.g., one package hub) share one `SccId`.
    Scc(SccId),
    /// Exact intersection of nested `for_module` parent views (`aggregates.rs:389-391`).
    Intersect(SmallVec<[SccId; 2]>),
    /// Rare test-trimmed override (`search.rs:136-137`) where an arbitrary module set was built.
    Custom(Arc<ModuleFilter>),
}

/// Materialized membership table held ONLY inside the globally byte-capped
/// `ReachabilityOracle` cache or transiently inside one pass-scoped `CatalogView`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ModuleFilter {
    /// Small/sparse reachable set (sorted unique module ordinals).
    Sorted {
        graph_id: GraphId,
        ordinals: Box<[u32]>,
    },
    /// Dense reachable set (`ceil(module_count / 64)` words; bounds-checks `ordinal < module_count`).
    Bitset {
        graph_id: GraphId,
        module_count: u32,
        words: Box<[u64]>,
    },
}

impl ModuleFilter {
    #[inline]
    pub(crate) fn contains_ordinal(&self, ordinal: u32) -> bool {
        match self {
            Self::Sorted { ordinals, .. } => ordinals.binary_search(&ordinal).is_ok(),
            Self::Bitset {
                module_count,
                words,
                ..
            } => {
                if ordinal >= *module_count {
                    return false;
                }
                let word = (ordinal as usize) >> 6;
                let bit = (ordinal as usize) & 63;
                (words[word] >> bit) & 1 != 0
            }
        }
    }

    pub(crate) fn intersect(&self, other: &Self) -> Self { /* validates matching graph_id */ }
}

/// Pass-scoped materialized filter owned by `CatalogView<'a>` and dropped when the pass ends.
enum ActiveModuleFilter {
    Cached(Arc<ModuleFilter>),
    Transient(ModuleFilter),
}

/// Immutable long-lived catalog handle stored in `AnalyzedModule` / `SignatureFacts`.
#[derive(Clone)]
pub struct AggregateCatalog {
    indexes: Arc<CatalogIndexes>,
    reachability: Arc<ReachabilityOracle>,
    visibility: VisibilitySpec,
}

/// Borrowed pass-scoped view acquired ONCE via `aggregates.scope(cancel)?`.
/// Reused across every `includes_module`, `trait_impls`, and `overlap.diagnose` call in that pass.
pub struct CatalogView<'a> {
    indexes: &'a CatalogIndexes,
    filter: Option<ActiveModuleFilter>,
}
```

- **SCC-shared, globally byte-capped `ReachabilityOracle`:**
  - `ModuleGraph` assigns canonical ordinals cheaply (zero reachability work
    during declaration-only `FA06a` queries).
  - On first reachability demand during signature/body preparation,
    `ReachabilityOracle` condenses SCCs so all mutually-reachable modules in
    the same package hub share **one** `SccId` and one cached
    `Arc<ModuleFilter>` row.
  - Enforce a **single total retained-bytes cap across ALL cached
    `ModuleFilter` representations (both `Bitset` AND `Sorted`)** inside
    `ReachabilityOracle` (preventing O(N²) retained `Sorted` suffixes on a
    directed chain of `N` distinct SCCs).
  - On cache miss, `aggregates.scope(cancel)?` builds one cancellable
    `ActiveModuleFilter::Transient(ModuleFilter)` reused across the entire
    signature-validation or body-checking pass and dropped on exit.
  - `for_module` is O(1): produces `VisibilitySpec::Scc(scc)` or appends to
    `VisibilitySpec::Intersect` with zero BFS and zero retained O(N) rows.
  - Convenience single-item methods on `AggregateCatalog` (used by rare
    one-shot external callers like `kagari-analyzer`) delegate cleanly without
    affecting hot passes that hold `&CatalogView<'a>`.
  - **Mandatory acceptance tests (Checkpoint 1):**
    1. Same-package hub sharing one SCC row;
    2. **Multi-module analysis on a multi-SCC directed chain, holding all
       published `AnalyzedModule`s alive**, asserting actual live retained
       bytes of visibility/filter storage remain bounded, **counting actual
       filter materializations** (catching per-lookup recomputation), AND
       recording signature-preparation wall time;
    3. Single selected-body (`ModuleView::body`) memory/non-regression.

#### 2. Flat Canonical Arenas + CSR Buckets + 8-Byte `Copy` Refs (`crates/kagari-sema/src/aggregates.rs`)

Avoid duplicating `Arc<ImplementationSignature>` across buckets or bloating
bucket headers with wide `SmallVec`s. Follow FA04's contiguous pool + `IdRange`
pattern:

```rust
/// Concrete structural type head used for candidate bucket selection.
/// Wildcard/generic/projection/unresolved heads return `None` from `type_head(ty)`
/// and live in the dedicated wildcard table, never mixed into `TypeHead`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum TypeHead {
    Builtin(BuiltinType),
    Nominal(DefinitionId), // Struct | ValueStruct | Enum | NativeType | HostType | Trait
    Array,
    Tuple(u32),            // arity-bucketed tuple head
    Function(u32),         // arity-bucketed function head
}

/// Dense canonical index into `CatalogIndexes::impls` (sorted by `(ModuleIdx, DefinitionId)`).
/// `ImplIdx` IS the canonical merge ordinal — no separate ordinal field needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct ImplIdx(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct InherentMethodIdx(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct InherentConstIdx(u32);

/// 8-byte Copy handle stored inside `CatalogIndexes` CSR pools (zero Arc refcount overhead).
/// Filtering checks `filter.contains_ordinal(r.module_ordinal)` BEFORE touching `impls[r.index]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ImplRef {
    module_ordinal: u32,
    index: ImplIdx,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InherentMethodRef {
    module_ordinal: u32,
    index: InherentMethodIdx,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InherentConstRef {
    module_ordinal: u32,
    index: InherentConstIdx,
}

/// 8-byte contiguous slice range into a CSR pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PoolRange {
    start: u32,
    len: u32,
}
```

Inside `CatalogIndexes` (frozen once in `Arc<CatalogIndexes>` by
`CatalogBuilder::finish`):

```rust
struct CatalogIndexes {
    graph_id: GraphId,
    language_items: BTreeMap<LangRole, DefinitionId>,
    module_ids: HashMap<ModuleIdentity, ModuleIdx>,
    modules: Box<[ModuleIndexes]>, // dense indexed by ModuleIdx

    // Single canonical owners (sorted by `(ModuleIdx, DefinitionId)`):
    impls: Box<[Arc<ImplementationSignature>]>,
    inherent_methods: Box<[Arc<InherentMethodSignature>]>,
    inherent_consts: Box<[(DefinitionId, Arc<InherentConstSignature>)]>,

    // Contiguous CSR pools + 8-byte PoolRange indexes:
    impl_pool: Box<[ImplRef]>,
    trait_head_buckets: HashMap<(DefinitionId, TypeHead), PoolRange>,
    /// All impls for `trait_id` whose `for_type` has `type_head == None`
    /// (`Parameter`, `SelfType`, `Projection`, `Infer`, `Unknown`, `Error`).
    trait_wildcards: HashMap<DefinitionId, PoolRange>,
    trait_all_buckets: HashMap<DefinitionId, PoolRange>,

    inherent_method_pool: Box<[InherentMethodRef]>,
    inherent_methods_by_head: HashMap<TypeHead, PoolRange>,
    inherent_methods_wildcard: PoolRange,
    inherent_method_by_id: HashMap<DefinitionId, InherentMethodRef>, // O(1) lookup for sema & analyzer

    inherent_const_pool: Box<[InherentConstRef]>,
    inherent_consts_by_head: HashMap<TypeHead, PoolRange>,
    inherent_consts_wildcard: PoolRange,
}
```

**Mandatory bucket-probing rules:**

- Classify receiver `ty: &Ty` via `type_head(ty) -> Option<TypeHead>`:
  - `TyKind::Builtin(b)` → `Some(Builtin(b))`
  - `TyKind::Struct(n) | Enum(n) | NativeObject(n) | Trait(n)` → `Some(Nominal(n.declaration.clone()))`
  - `TyKind::ValueStruct(n)` → `Some(Nominal(n.declaration.clone()))`, including all six Core range types.
  - `TyKind::Host(id)` → `Some(Nominal(id.clone()))`
  - `TyKind::Array(_)` → `Some(Array)`
  - `TyKind::Tuple(items)` → `Some(Tuple(items.len() as u32))`
  - `TyKind::Function { params, .. }` → `Some(Function(params.len() as u32))`
  - `TyKind::Parameter(_) | SelfType(_) | Projection { .. } | Infer(_) | Unknown | Error` → `None`
- **Lookup query rule (on `CatalogView<'a>`):**
  - When `type_head(ty)` is `Some(head)`: 2-way merge-iterate **both**
    `trait_head_buckets[(trait_id, head)]` AND `trait_wildcards[trait_id]` in
    ascending `ImplIdx` order, keeping only entries visible under `self.filter`.
    (Same 2-way merge for inherent methods and inherent consts.)
  - When `type_head(ty)` is `None`: iterate `trait_all_buckets[trait_id]` (or
    full `inherent_methods` / `inherent_consts`) filtered by `self.filter`.
  - 2-way merge by `ImplIdx` is O(k), zero-allocation, and preserves canonical
    `(ModuleIdentity, DefinitionId)` order.
  - **Cancellation polling on unreachable entries:** CSR bucket iterators MUST
    still poll `cancel.check()?` periodically (or per skipped entry) when
    skipping unreachable candidates so large buckets with many invisible
    providers remain cooperatively cancellable.

#### 3. Explicit Search-Budget Contract (Intentional Contract Update)

In the current unindexed implementation,
[`search.rs`](../crates/kagari-sema/src/aggregates/implementations/tests/search.rs#L94-L118)
asserts that querying an unrelated trait `Other` against a catalog containing
one impl of `Trait` consumes candidate budget before rejection (`max_checks =
0` → `Err(LimitExceeded)`, `max_checks = 1` → `Ok(0)`).

Under the Early Development Policy, `SE01` **explicitly updates
`ImplementationSearchLimits::max_checks`**:

- `max_checks` bounds **actual candidate inspections visited within the
  relevant indexed buckets** (`trait_head_buckets[(trait_id, head)] ∪
  trait_wildcards[trait_id]`, or `trait_all_buckets[trait_id]` when
  `type_head(receiver)` is `None`).
- An empty bucket for an unrelated trait performs 0 candidate checks and
  returns `Ok(0)` even when `max_checks == 0` (cancellation is still checked at
  search entry via `SearchBudget::new`).
- Every candidate actually visited in the relevant bucket (including mismatched
  trait-argument arity or non-matching generic arguments within the same
  `(TraitId, TypeHead)` / `trait_wildcards` bucket) still charges 1 check
  **before** header matching (`max_checks == 0` on a non-empty bucket still
  returns `Err(LimitExceeded)`, and `max_checks == 1` on a single matching
  candidate still returns `Ok(1)`).
- **Non-candidate budget operations stay intact:** intrinsic/builtin protocol
  checks (`standard_holds`), projection rewrites, `check_expansion`, and depth
  checks retain their existing budget accounting — indexing only narrows
  explicit-impl candidate iteration and MUST NOT bypass non-candidate budget
  charges.
- Update [`search.rs#L94-L118`](../crates/kagari-sema/src/aggregates/implementations/tests/search.rs#L94-L118)
  in `SE01` to assert both rules explicitly.

**Step 07 amendment.** For a checked explicit application with a known
first trait input, exclude provably disjoint outer constructors before
charging a candidate. The receiver rule still applies. A missing argument,
interface value (which can canonicalize to error), projection, parameter
or unresolved head cannot disprove a match. Preserve canonical order and
check cancellation on skipped entries. Retain the previous charge for
all surviving candidates including arity mismatches and conflicting
nested arguments. Projection, intrinsic and recursive charges are unchanged.
Caller-scope replay pays the resulting cold cost. Inference without a
complete requested input still visits the full applicable bucket.

#### 4. Separate Conservative Overlap Pruning Contract (Preserve Common-Reachability Pruning & Exact Order)

[`impl_headers_overlap`](../crates/kagari-types/src/ty/matching.rs#L24-L56) and
[`Comparison::compare`](../crates/kagari-types/src/ty/matching/overlap.rs#L70-L93)
are **intentionally conservative**: any `TyKind::Projection` on either side
returns `Some(true)`, and any header exceeding `ShapeBudget` returns `true`
([`matching.rs#L37-L43`](../crates/kagari-types/src/ty/matching.rs#L37-L43)).

Therefore, [`ImplementationOverlapIndex`](../crates/kagari-sema/src/aggregates/implementations/overlap.rs)
MUST NOT eagerly compare all provider pairs across the workspace. Instead:

- **Preserve lazy common-reachability pruning & exact diagnostic order:** keep
  the existing outer-`provider` → inner-`earlier_provider` traversal and pair
  memoization in [`TraitCandidates::diagnose`](../crates/kagari-sema/src/aggregates/implementations/overlap.rs#L99-L122)
  (consuming `&CatalogView<'_>` for O(1) `includes_module`!) so two providers
  are compared **only** when some viewer reaches both of them, and diagnostics
  are emitted in the exact existing `(trait, provider, earlier_provider, right,
  left)` order (for `A, B, C, D`: `AB, AC, BC, AD, BD, CD`).
- **Accelerate per-pair `compare` via conservative overlap buckets:** within
  each provider's candidates for `TraitId`, partition candidates into:
  - concrete `(TypeHead)` buckets **only when** `type_head(&impl.for_type)` is
    `Some(head)` **AND** `(for_type, trait_type.arguments)` passes
    `ShapeBudget` validation;
  - `OverlapWildcard` for all `type_head == None` (`Parameter`, `Projection`,
    `SelfType`, `Infer`, `Unknown`, `Error`) AND any `ShapeBudget`-exceeding
    header.
  When comparing a `(earlier_provider, provider)` pair for the first time, test
  only same-head pairs plus pairs involving either side's `OverlapWildcard`,
  and sort that pair's recorded `[left, right]` conflict indices back into
  exact `(right, left)` order.

#### 5. Zero-Clone Preparation Across `db/full.rs`, `db/body.rs`, & `kagari-analyzer`

- **Split `Declarations` while preserving per-analysis identity:**
  separate immutable module-level `Arc<ModuleDecls>` (declaration identities,
  sites, `imported_types`, `language_items`) from per-analysis `BodyBindings`
  (retaining each analysis's own `analysis_id` / binding identity). Update
  **both** [`db/full.rs`](../crates/kagari-sema/src/db/full.rs#L33-L37) AND
  [`db/body.rs`](../crates/kagari-sema/src/db/body.rs#L98-L102).
- **Remove `ImportedFunctions::include_inherent_methods` and migrate ALL consumers:**
  - Route `kagari-sema` inherent-method lookups through
    `CatalogView::inherent_methods_for(&ty)` and
    `CatalogView::inherent_method_by_id(&def_id)` (fixing the linear scan in
    [`calls.rs`](../crates/kagari-sema/src/typeck/body/calls.rs#L321-L324)).
  - **Migrate `kagari-analyzer` consumers in the same PR:** update
    [`kagari-analyzer/src/calls.rs`](../crates/kagari-analyzer/src/calls.rs#L64)
    and [`kagari-analyzer/src/file.rs`](../crates/kagari-analyzer/src/file.rs#L120-L158)
    (and [`file.rs#L367`](../crates/kagari-analyzer/src/file.rs#L367)) to resolve
    inherent method targets/sites from `facts.aggregates.inherent_method_by_id(...)`,
    and add a regression test covering imported inherent-method go-to-definition
    and signature help.
- **Freeze `TypeCatalog` (`Sync`) with Draft vs Published Snapshot boundary (NO naive `OnceLock::get_or_init`):**
  In [`typed_imports/types.rs`](../crates/kagari-sema/src/typed_imports/types.rs#L68-L103),
  alias preparation reads back into `bindings()` while surfaces/aliases are
  still being built — wrapping existing construction in `OnceLock::get_or_init`
  would deadlock on reentrancy and block independent cancellable callers.
  Separate a private mutable `TypeCatalogDraft` (whose internal reads consult
  the draft directly) from the immutable published `WorkspaceTypeSurfaces`,
  publishing (and similarly replacing `OnceCell` in
  [`db.rs`](../crates/kagari-sema/src/db.rs#L51)) **only after** uncancelled
  completion.

### Execution Logic (`SE01`)

1. **Checkpoint 1:** Introduce `CatalogBuilder` → `AggregateCatalog`, internal
   4B `ModuleIdx`/`SccId` with `GraphId` boundary validation, O(1) long-lived
   `VisibilitySpec`, SCC-shared globally byte-capped `ReachabilityOracle`, and
   pass-scoped `CatalogView<'a>` (`aggregates.scope(cancel)?`) reused across
   signature validation and body checking. Add acceptance tests for
   same-package SCC sharing, multi-module multi-SCC directed chains (live
   retained bytes while holding all `AnalyzedModule`s, actual materialization
   count, and signature-prep wall time), and single selected-body
   (`ModuleView::body`).
2. Build flat canonical arenas, CSR `PoolRange` buckets (with cancellation
   polling on skipped unreachable entries), and 2-way `ImplIdx` merge iterators
   in `CatalogIndexes` / `CatalogView`, wiring `SemaQueries`, `calls.rs`, and
   the updated indexed-bucket budget tests in `search.rs` (keeping
   non-candidate budget ops intact).
3. Update `ImplementationOverlapIndex` to consume `&CatalogView<'_>`, preserve
   lazy common-reachability pair memoization and exact `(trait, provider,
   earlier_provider, right, left)` order, and accelerate per-pair `compare` via
   `(TypeHead)` + `OverlapWildcard` buckets.
4. Split `Declarations` into `Arc<ModuleDecls>` + per-analysis `BodyBindings`
   in both `db/full.rs` and `db/body.rs`; remove
   `ImportedFunctions::include_inherent_methods` and migrate `kagari-analyzer`
   consumers; replace `TypeCatalog` `RefCell`s and `db.rs` `OnceCell` using the
   private-draft → publish-complete-snapshot boundary.
5. Run all local gates, image `--check`, `--mixed-only`, and record `SE01`
   attributable benchmarks against frozen `089370cb8` (Section 7).

---

## 3. Phase `SE02` — Separated Proof/Selection/Projection `TraitSolver`, `BoundScope` & Cycle-/Budget-Safe Caching

### Objective

Eliminate redundant trait proofs, redundant impl selections, redundant
projection normalizations, and duplicate call-signature instantiation — while
strictly separating proof vs concrete selection vs output instantiation vs
projection semantics and preventing cycle cache bypass/poisoning or
budget-limit bypasses.

### Why Proof, Concrete Selection, Output Instantiation, & Projection Cannot Share One Cache

The cold query owner is [`RootSearch`](../crates/kagari-sema/src/aggregates/implementations/search.rs);
[projection matching](../crates/kagari-sema/src/aggregates/implementations/projections.rs)
continues to distinguish declaration headers from bound-verified applications:

1. **Obligation proof (`proves_requirement`, `standard_holds`)** succeeds from
   a caller assumption (`T: Trait`), declared projection bound,
   intrinsic/builtin rule, OR a unique applicable impl. A caller assumption
   proves an obligation, but is **not** a concrete dispatch target. Closed
   predicates also intentionally query with empty assumptions
   (`&GenericBounds::default()`), so caches MUST distinguish `ScopeKind::Body`
   vs `ScopeKind::Empty`.
2. **Concrete impl selection (`selected_application`) vs budgeted output
   instantiation (`selected_declared_interface`) vs iteration precedence**:
   - Selection returns the unique concrete impl identity AND complete
     `TypeSubstitution` (never a caller assumption).
   - Instantiating/normalizing associated outputs from a selected impl MUST
     execute under the caller's remaining budget.
   - Iteration queries MUST preserve `FA06` priority in the
     [application scan](../crates/kagari-sema/src/aggregates/implementations.rs)
     and its [bounded-search tests](../crates/kagari-sema/src/aggregates/implementations/tests/search.rs):
     `applications.output_mismatches == 1` on explicit `Iterable` blocks
     fallback to `Iterator` identity adaptation. Iteration proof/adaptation
     MUST consume the underlying `ApplicationScan` (which preserves
     `output_mismatches`) directly — never through a lossy
     `SelectionOutcome::None`; `Iterator` queries still establish a unique
     candidate first and only then check `Item`.
3. **Projection rewriting (`normalize_type` / `normalize_for_search`)**:
   - Bound-verified assumption lookup uses strict `bound.satisfies(interface)`
     (not `satisfies_for`) and takes the **first** qualifying associated output.
   - `HeaderOnly` and `VerifyBounds` MUST NEVER share cache entries.
   - Results MUST distinguish three outcomes: `Rewritten(Ty)`, `Unchanged`
     (keep symbolic projection), and `AmbiguousOrError` (`Ty::error()`).

### Ownership and query data

[`TraitSolver`](../crates/kagari-sema/src/typeck/trait_solver.rs) is owned by a
body checker and borrows one frozen `CatalogView`. Its three caches are not
retained in checked or published facts. `BoundScope` shares the prepared
receiver-keyed `GenericBounds` across lexical environments; ordinary function
bounds are expanded before checking. The existing ordered bounds per receiver
are the projection lookup index. A secondary `(receiver, trait, member)` index
would add build work and storage to every body to accelerate only cold
assumption projection misses, without removing the strict match or preserving
order automatically. Keep the single index unless profiling shows that scan
matters.

Keys are `(scope, receiver, required application)` for proof and selection,
`(scope, protocol, receiver)` for standard proof, and `(scope, mode, input type)`
for projection. Empty assumptions have a distinct scope key. The checker retains
one nonempty assumption snapshot by `Arc` identity; another nonempty snapshot
runs cold. A proof can be proven, unsatisfied or ambiguous. Selection stores an
impl ID and full substitution, not normalized associated outputs. A projection
stores a rewrite or a symbolic unchanged result when replay-safe; an error is
not replayed.

A cache entry carries the cold root's successful check charges and minimum
remaining depth. For example, standard proof can require one available level
before discharging an assumption even if it never recurses.

### Exact Behavioral Contracts

1. **O(1) non-projection fast path:** a type without the projection flag is
   cloned without walking children or looking up a cache entry.
2. **Root-only caching (BOTH reads AND writes — no cycle bypass or poisoning):**
   cache lookups AND cache insertions occur **strictly at explicit top-level
   root entrypoints** (where no `visiting` cycle stack is active), never inside
   recursive `visiting`-bearing search calls. Any root evaluation that observes
   `hit_cycle == true` is excluded from caching.
3. **Strict cache-admissibility & admission-precondition check on hit:**
   - **No unresolved/error keys:** look up / insert ONLY when
     `!ty.has_infer() && !ty.has_unknown() && !ty.has_error()` for every `Ty`
     in the key.
   - **Never cache transient errors:** `Cancelled` and `LimitExceeded` are
     NEVER stored.
   - **Helper & `standard_holds` boundary audit:** audit every helper that
     currently creates an independent `SearchBudget` or swallows errors (e.g.,
     `selected_declared_interface`, `standard_holds` direct entrypoints, or
     unchecked convenience wrappers) and either bring it under the root
     budget + admission contract or explicitly exclude it from caching in
     `SE02`.
   - **Mandatory hit protocol before returning `entry.value`:**
     ```rust
     budget.cancel.check().map_err(|_| ImplementationSearchError::Cancelled)?;
     let remaining_depth = budget.max_depth.saturating_sub(budget.depth);
     if budget.checks_left < entry.checks_used
         || remaining_depth < entry.min_remaining_depth
     {
         return Err(ImplementationSearchError::LimitExceeded);
     }
     budget.checks_left -= entry.checks_used;
     ```
   - **Per-`BoundScope` isolation:** separately checked bodies own separate
     solvers; lexical environment copies may share their assumption snapshot.
     Closed predicates use `ScopeKind::Empty`.
4. **Preserve lexical visibility separation:**
   `TraitSolver` never performs lexical extension-trait discovery
   (`std::math::FloatMath` remains gated by the module's solved lexical scope
   in `methods.rs`).
5. **Keep normalization policies distinct:** the body checker memoizes explicit
   header normalization without treating it as proof. Verified normalization
   inside proof or output instantiation uses the shared caller budget and does
   not enter the projection cache recursively. Header-only normalization still
   uses its fixed traversal limits and leaves legacy ambiguity symbolic. Its
   infallible declaration/recovery callers keep that surface; body publication
   checks cancellation. Direct catalog consumers outside the body checker
   (including signature preparation, Analyzer lookup and compiler queries) use
   cold entrypoints. SE02 does not strengthen their pre-existing recovery APIs.
6. **Single-pass `AppliedCallSignature` in [`calls.rs`](../crates/kagari-sema/src/typeck/body/calls.rs):**
   compute normalized parameter and return types once from the finalized
   substitution in `check_function_arguments` and pass `AppliedCallSignature`
   directly to `record_applied_signature`, removing the duplicate loop in
   `record_callable_application`.

### Execution Logic (`SE02`)

1. Unify candidate matching and witness construction behind `BoundScope` and
   `TraitSolver<'a>` in `crates/kagari-sema/src/typeck/trait_solver.rs`, with
   root-only `proof_cache`, `selection_cache`, and `projection_cache`.
2. Route `BodyChecker`'s `proves_requirement`, `selected_application`,
   `selected_declared_interface` (budgeted output instantiation), and
   `normalize_type` calls through `TraitSolver`, preserving `FA06`
   `Iterable`/`Iterator` priority.
3. Eliminate duplicate call-signature instantiation in `calls.rs`.
4. Add focused unit tests verifying:
   - (a) caller assumption `T: Trait` proves obligation but does NOT produce
     `SelectionOutcome::Unique`, and `ScopeKind::Empty` closed predicates never
     reuse `ScopeKind::Body` cached proofs;
   - (b) `T: Carrier<Item = i32>` normalizes `<T as Carrier>::Item` via strict
     `satisfies` (first qualifying output), `ProjectionOutcome` separates
     `Rewritten` / `Unchanged` / `AmbiguousOrError`, and `HeaderOnly` vs
     `VerifyBounds` never alias;
   - (c) recursive searches neither read nor write top-level caches (preventing
     active cycle-guard bypass and cycle cache poisoning);
   - (d) cached `standard_holds` / proof entries enforce both
     `min_remaining_depth` (even when `depth` did not recurse) and
     `checks_used`, and respect a cancelled `CancellationToken` on hit;
   - (e) explicit `Iterable` output mismatch never falls back to `Iterator`
     identity adaptation — verified on both the cold cache-miss path AND the
     warm `proof_cache`-hit path (asserting the warm query hit `proof_cache`,
     ran zero candidate scans, deducted the recorded budget, and returned
     `Unsatisfied`, without storing a separate scan cache); `Infer`-containing
     queries bypass caches, and `FloatMath` lexical scope stays enforced.
5. Run all local gates, image `--check`, `--mixed-only`, and record `SE02`
   attributable benchmarks against `SE01` (Section 7).

### SE02 local acceptance

Rust's [search graph at `5f4effd579`](https://github.com/rust-lang/rust/tree/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_type_ir/src/search_graph)
tracks required depth and when cached results are applicable under nested goals.
Kagari adopts the depth witness, not Rust's nested reuse, cycle treatment, or
canonical goals. The explicit `RootSearch` owns candidate charges and active
obligations; the body-local memo only replays successful, independent roots.
The replay cost excludes roots that reach legacy iteration normalization,
projection-bound discovery with its own selections, or dynamic value
canonicalization where independent limits or recovered errors are not reflected
in that cost. A cached selection is successful even when a later output
instantiation exhausts its remaining budget; the latter result is not cached.

Historical command for the paired comparison against frozen `67b771484` (`SE01`):
`uv run python scripts/benchmark_hir.py --size 96 --runs 7 --baseline target/se02-parent --output target/se02-paired-repeat`.
Windows 11 build 26300 x64, Intel Family 6 Model 151, 24 logical CPUs,
Rust 1.100.0 (`0ef1bc386`), release profile, no extra benchmark features and
Cargo default parallelism. Benchmark processes were serial, AB/BA alternating,
with fresh scenario databases and one timing warmup per process. OS caches
were uncontrolled, Cargo reused its build cache, and build time is excluded.
The two-pair pilot and seven-pair repeat matched input manifests and semantic
assertions. The following are process medians and medians of paired ratios:

| Route | SE01 | SE02 | Paired ratio |
| --- | ---: | ---: | ---: |
| `plain/96` cold snapshot | 263.60 ms | 263.05 ms | 0.998 |
| `generic/96` cold snapshot | 272.72 ms | 277.02 ms | 1.013 |
| `dependency_edit/96` cold snapshot | 142.22 ms | 145.20 ms | 1.020 |
| `dependency_edit/96` selected body | 37.68 ms | 37.48 ms | 0.985 |
| `dependency_edit/96` edited snapshot (signature edit) | 141.01 ms | 142.36 ms | 1.009 |
| `dependency_edit/96` release results (signature edit; initial sample) | 2.87 ms | 4.01 ms | 1.358 |

No whole-frontend speedup is established. The measured stages of the original
signature-edit route summed to 288.10 and 291.46 ms. Separate lifecycle memory
sampling (body edit, not signature edit) was nearly flat at 2,399,245 to
2,398,057 allocator requests and 21,042,296 to 21,024,232 peak live bytes above
process baseline.

**Signature-edit release follow-up.** The initial 1.14 ms gap did not reproduce
as a stable SE02 regression. Rerunning the same frozen images for 13 new process
pairs gave 4.04 vs. 4.19 ms for `drop((checked, old, new))` (7 of 13 pairs slower;
median paired ratio 1.091) and 5.69 vs. 5.81 ms including database release
(paired ratio 1.035). Temporary release-profile probes built from both revisions
on the same host followed the same `dependency_edit/96` route and verified the
same input and semantic evidence. Splitting the drops without changing their
order gave a paired ratio of 1.006 for results and 0.998 including the database
(13 pairs). `CheckedProgram` took about 0.07 ms in both builds. The larger swings
moved between the second view and the database, including when the order of the
views was reversed (13 more pairs with thread cycle measurements per order).

The separate counting build confirmed no requests during those drops: the
three results freed 93,490 vs. 93,114 allocations, and live requested bytes
matched after database release (five pairs). Another probe queued deallocations
in preallocated storage, then replayed them through `System::dealloc` in order
immediately after each drop (nine pairs per view order). Result traversal plus
enqueue had paired ratios of 0.995 and 1.001 for the two orders; the roughly
1 ms swings remained in heap release. Moving frees changes timing and heap
interaction, so this isolates the variable cost but does not measure a speedup
or identify a specific Windows heap policy. The checker caches are not retained
in these products. No Sema change is warranted by the original release sample.

A temporary isolated probe in the optimized test profile used one fixed view,
64 same-receiver impl candidates over eight synthetic modules, and a single
query with a unique match distinguished by the trait argument. Seven alternating
in-process batches of 20,000 queries (excluding catalog construction and the
first call) measured a median of 46.42 microseconds for cold root proof versus
0.152 microseconds for warm proof. The cold query charges 64 checks; replay
skips candidate search but still owes that cost, as covered by the persistent
budget tests. This repeats one key in one checker and does not measure real
cache hit rates or predict cold compile performance. The timing probe was removed.

The final 51 focused Sema cases cover scope and inference keys, mode and
assumption order, projection recovery, cycles, replay cancellation and limits,
associated output instantiation after warm selection, explicit `Iterable`
mismatch precedence, and named local callable contracts.
Cross-crate checks cover Analyzer extension completion, SDK `FloatMath` scope,
and Compiler Host contracts and elaboration. Structure, Rust formatting,
workspace Clippy, whitespace, fixture formatting, feature boundaries, mixed
source-free loading and Core/Std image consistency passed locally. No tracked
images were regenerated. Workspace tests and exhaustive matrices remain CI-only.

### SE01–SE02 follow-up: candidate cancellation and projection replay

The raw trait scans used by header projection lookup, standard overlap checks
and declared receiver matching now share the cancellable bucket traversal with
bounded proof search. Scans still match raw receiver types without charging
proof checks. Callers that already own cancellation pass it through instead of
creating a fresh token for the declaration scan. The hidden-bucket assertion
covers both an exact receiver head and the all-head overlap route.

Header normalization reports recovery separately from its output type. A later
binding can mask an inner recovery error, but the result must still stay out of
the root memo. The cache regression reproduced a masked depth failure whose
outer binding produces `i32`; it now checks both the preserved result and the
absence of a memo entry.

Local validation passed: 25 focused Sema cases, two Compiler interface and
cancellation cases, structure, formatting, workspace Clippy, `git diff --check`,
mixed source-free loading and Core/Std image consistency. Cache-pressure
materialization and legacy iteration normalization are outside this follow-up.
No tracked images were regenerated, and no full-workspace tests were run.

---

## 4. Phase `SE03` — Union-Find `InferenceTable` & LIFO Recovery-Preserving `equate`

### Objective

Replace the old substitution table with a path-compressing `InferenceTable`
and lower-allocation `equate`. Keep the checked pass and diagnostic publication
in `solve_root`; removing body passes belongs to `SE04`.

### Ownership and invariants

[`InferenceTable`](../crates/kagari-sema/src/typeck/inference.rs) owns one body's
stable `InferVar(u32)` slots. Expression roles stay `usize` (call, propagation
and closure roles may exceed 255); annotation holes key by `TypeRefId`.
Representatives are unbound or carry an occurs-checked solution. Rank determines
link direction, not the merged kind or deferred `never` bit. An unbound
representative shares its `Ty::infer` handle; finding an existing variable does
not allocate a handle. Path compression and site allocation do not increment
`revision`; unions and bindings do. Numeric and `never` defaults scan the slots
without sorting. Every class gets at most one default, independent of rank.
Integer and float classes have one fixed default each (`i32`, `f64`), so the table
needs no per-variable fallback field. The driver still orders numeric defaults,
propagation residual defaults, and then `never` defaults.

[`equate`](../crates/kagari-sema/src/typeck/inference/equate.rs) compresses outer
variable links and queues direct child pairs on a `SmallVec`. It preserves the
old push order and LIFO traversal, and polls cancellation while checking
work. For `(?U, ?T, ?T)` vs. `(bool, i32, i64)`, the last member binds `?T` to
`i64`, the middle member conflicts, and the first still binds `?U` to `bool`.
`Unknown` and `Error` are recovery types, not constraints. Binding a structured
type checks for the canonical root through links and through other bindings.
Projections can compare equal after substitution, but cannot bind their children.

[`deep_resolve`](../crates/kagari-sema/src/typeck/inference/resolve.rs) returns
inference-free types directly. Otherwise its read-only iterative walk follows
rank-bounded parent chains and rebuilds only changed children, sharing an expanded
binding within that walk. This avoids whole-type retry passes and does not hide
mutation in readers. [`Ty::for_each_child`](../crates/kagari-types/src/ty/operations.rs)
borrows direct children in reconstruction order. The separate
[`generic_match`](../crates/kagari-sema/src/typeck/generic_match.rs) module retains
callee binder matching, not temporary body-local equality classes.

Rust's [`rustc_infer` variable storage and probes at `5f4effd579`](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_infer/src/infer/type_variable.rs)
separate equality classes from their known/unknown values, with separate integer
and float tables in [`infer/mod.rs`](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_infer/src/infer/mod.rs).
Kagari uses one ranked table and merges numeric restrictions into the class.
It does not borrow Rust's snapshots, universe or subtype bookkeeping: Kagari
retains compatible facts after a conflict and diagnoses it in the checked pass.

### SE03 local acceptance

Historical command for the frozen `38b3635ec` (`SE02`) comparison:
`uv run python scripts/benchmark_hir.py
--size 96 --runs 5 --baseline target/se03-parent --output target/se03-candidate`.
Windows 11 build 26300 x64, Intel Family 6 Model 151, 24 logical CPUs, Rust
1.100.0 (`0ef1bc386`), release profile, default Cargo parallelism and no extra
benchmark features. Cargo reused its build cache; build time is excluded. Five
serial AB/BA process pairs, one timing warmup, fresh scenario databases and
uncontrolled OS caches. The same frozen runners also executed
`--workload many_small_functions --size 384` directly in both timing and memory
modes. Inputs and semantic evidence matched. Median times and paired ratios:

| Route | SE02 | SE03 | Paired ratio |
| --- | ---: | ---: | ---: |
| `plain/96` cold snapshot | 264.07 ms | 259.52 ms | 0.983 |
| `generic/96` cold snapshot | 275.26 ms | 269.06 ms | 0.990 |
| `dependency_edit/96` cold snapshot | 142.24 ms | 142.94 ms | 1.013 |
| `dependency_edit/96` cold selected body | 38.44 ms | 37.71 ms | 0.981 |
| `many_small_functions/384` cold snapshot | 199.40 ms | 197.47 ms | 0.984 |

Do not infer a general speedup from these small time changes. Through the two
live snapshots, allocation requests fell by 1.7%–2.2% across the four workloads;
measured peak live requested bytes were unchanged. For example, `generic/96`
went from 4,432,051 to 4,333,044 requests and `many_small_functions/384` from
3,320,940 to 3,255,586. As in the SE02 follow-up, individual teardown blocks
were noisy and are not evidence of a body-checking regression.

Separate instrumented release builds counted `solve_root` iterations in one
correctness-only run of each benchmark suite. Totals were unchanged:
`generic/96` 1,492, `dependency_edit/96` 3,240, and
`many_small_functions/384` 3,480. A temporary counting-allocator probe built
both kernels in one release example. With the tables and inputs prepared
outside the measurement, 2,048 equalities of six-element tuples of arrays
(inference elements versus `i32`) made 165,888 vs. zero requests inside equality;
2,048 equal scalar pairs made 2,048 vs. zero. Three process runs gave identical
counts, and both kernels produced the same nested solutions and binding counts.
The worklist can still spill for wider input. The slot measured 16 bytes on this
host; neither probe counts table preparation as part of `equate` or measures
whole-frontend speed.

The old solver passed the LIFO, alias/default, and projection migration
witnesses before replacement. Seventy focused Sema cases passed after the switch,
including indirect occurs checks, non-progressing compression, cancellation,
and recovery facts; 13 Analyzer, Compiler, and SDK cases passed for selected
body, elaboration, inference diagnostics and propagation. Structure, Rust
formatting, workspace Clippy, whitespace, feature boundaries, mixed source-free
loading, and Core/Std image consistency passed. No tracked artifacts were
regenerated. Full workspace tests and exhaustive matrices remain CI-only.

---

## 5. Phase `SE04` — Optimistic Single-Pass Direct Trial + Isolated Bail-Out to `solve_root`

### Objective

Eliminate redundant multi-pass `solve_root` walks, `BodyCheckpoint` snapshots,
`env.clone()`, and `restore_checkpoint` on concrete / context-typed bodies —
**without** duplicating expression checkers into an eager + deferred dual
engine, **without** conflating `Direct` with legacy `body_inference = false`,
and **without** bypassing the caller's post-body return-checking, diagnostic
anchoring, and validity pipeline.

### Architectural Design: Explicit `Direct` Trial Mode + Isolated Write Boundary

Why this requires explicit mode separation and isolated state:
- On concrete/typed bodies (e.g., `plain/96`, `many_small_functions/384`),
  `solve_root` currently runs **at least 2 full body passes**
  (`self.solving = true` with `BodyCheckpoint` → rollback →
  `self.solving = false`) because Round 0 suppresses final-only checks like
  [`joins.rs#L187`](../crates/kagari-sema/src/typeck/body/joins.rs#L187)
  (`check_enum_coverage`) and
  [`numeric.rs#L45`](../crates/kagari-sema/src/typeck/body/numeric.rs#L45)
  (`ScalarValue`).
- However, three naive shortcuts are **invalid** against the current
  codebase and MUST be avoided:
  1. **Cannot reuse `body_inference = false` and scan for `TyKind::Infer(_)`:**
     in [`solving.rs#L393-L399`](../crates/kagari-sema/src/typeck/body/solving.rs#L393-L399),
     `!self.body_inference` makes `inference_variable` return `Ty::unknown()`
     (e.g., an unconstrained empty array `[]` at
     [`body.rs#L759`](../crates/kagari-sema/src/typeck/body.rs#L759)), and
     generic-argument finalization can turn missing arguments into recovery
     types without ever producing `TyKind::Infer(_)`.
  2. **Cannot "drop the checker" to roll back, or publish from `Direct`:**
     [`BodyChecker`](../crates/kagari-sema/src/typeck/body.rs#L99-L101)
     borrows external `&mut SmallVec<[Diagnostic; 4]>` and
     `&mut TypeCheckState`, so dropping `BodyChecker` does **not** undo
     already-written facts or diagnostics; and
     [`check.rs#L911-L976`](../crates/kagari-sema/src/typeck/check.rs#L911-L976)
     still runs alias validation, `block_can_complete` + `ReturnTypeMismatch`,
     `valid_static_initializers`, `record_body_diagnostics`,
     `set_body_validity`, and `memo.record` *after* `solve_body` returns.
  3. **Cannot assume finished child expressions are immutable for cross-node
     completion caching:**
     [`refine_standard_tail`](../crates/kagari-sema/src/typeck/body/standard.rs#L26-L68)
     mutates already-visited expression types (`type_table.insert_expr`,
     `env.exprs.insert`) and retracts prior `CannotInferGenericArgument`
     diagnostics (`diagnostics.retain(...)`).

```text
Function or runtime static body entry (frozen SE03 baseline: 616e059f7):
    Step 1 — Optimistic trial (`CheckingMode::Direct`, distinct from `LegacyNonInfer`, `Solving`, and `Final`):
        - Writes ONLY into isolated per-body state (isolated `BodyCheckResult` / `owner` slice,
          isolated trial diagnostics buffer, and a moved entry environment whose initially
          empty local, writeability and expression maps can be reset on retry).
        - Concrete-context numeric literals (e.g. `x + 1` with `expected = Some(i32)`,
          `val n: i64 = 1`) resolve directly to the compatible concrete `BuiltinType`,
          parse `ScalarValue`, and write `scalars` inline.
        - Generic calls whose type arguments are completely resolved by explicit args +
          immediate argument/expected context stay on the `Direct` path (no blanket bail-out).
        - Every site whose type still depends on later / non-local inference (unconstrained
          literal, contextless `[]`, unannotated closure param without concrete `Fn` param
          type, `?` propagation needing residual inference, `_` type hole, generic call/
          constructor with still-unresolved type params) explicitly requests fallback:
            -> set the trial's sticky inference-demand flag; traversal checkpoints unwind.
            -> observe cancellation at the retry boundary before considering a retry.
        - Keep existing `completion::*` queries unchanged in step 1 (NO cross-node
          `CompletionCache` during the mutable trial pass).
        - If Step 1 succeeds without bail-out:
            -> Commit the isolated body facts & diagnostics into `TypeCheckState` / caller
               `diagnostics`, and hand `body_ty` back to the existing post-body caller flow
               (`check.rs` / `check/statics.rs`) for alias validation, return-type checking,
               diagnostic anchoring, validity setting, and memo recording.

    Step 2 — Clean fallback (`solve_root` when a trial cannot be committed):
        - Discard the isolated trial facts and diagnostics completely.
        - If uncancelled, start `solve_root` from the original entry inputs and pre-trial facts.
        - Do NOT force sharing `TraitSolver` caches across bail-out in v1; measure late
          bail-out cost first before coupling cache lifetimes across fallback.
```

### Exact Invariants for `SE04`

1. **Explicit `CheckingMode` separation — bail out on "still needs inference", not `TyKind::Infer`:**
   `Direct` is distinct from `LegacyNonInfer`, `Solving`, and `Final`.
   Never reuse `body_inference = false` for `Direct`: in `Direct` mode, every
   site where missing type information would otherwise rely on later
   constraints or silently degrade to `Ty::unknown()` (`inference_variable`,
   contextless `[]`, unconstrained numeric literals, unannotated closure
   params, `?` propagation residuals, `_` holes, and generic calls/constructors
   whose arguments are not concretely determined by immediate context) MUST
   explicitly trigger `NeedsInference`. Conversely, generic calls that resolve
   concretely from immediate call/expected context do NOT need to bail out.
2. **Strict trial write boundary & handoff to existing caller commit flow:**
   - Trial writes MUST stay strictly isolated to the current body's scratch
     state (`owner`'s facts, `inference_holes`, `explicit_arguments` /
     `used_explicit_arguments`, trial diagnostics, and isolated `env`
     mutations), committing into `TypeCheckState` and caller `diagnostics` ONLY
     when the trial finishes uncancelled without bail-out.
   - `Direct` never publishes a body directly: the existing caller in
     [`check.rs`](../crates/kagari-sema/src/typeck/check.rs) or
     [`check/statics.rs`](../crates/kagari-sema/src/typeck/check/statics.rs)
     retains its post-body checks, diagnostic anchoring, validity marking,
     and any memo recording. Constant evaluation does not enter the trial.
   - On bail-out, restart `solve_root` from the original `initial_env`;
     cancellation ALWAYS takes precedence over bail-out. Do not force
     cross-bail-out `TraitSolver` cache reuse in v1 without measurement.
3. **Concrete-context literal fast path (`numeric.rs`):**
   When `expected` is `Some(TyKind::Builtin(target))` and `target` is
   compatible with the literal's integer/float family, resolve directly to
   `Ty::builtin(target)` and parse/record `ScalarValue` inline. When `expected`
   is `None`, non-numeric, or unresolved, trigger `NeedsInference` in `Direct`
   mode so later context (`val y = 1; y + x_i64`) still infers `y: i64`.
4. **No cross-node `CompletionCache` in `SE04` step 1:**
   Because [`refine_standard_tail`](../crates/kagari-sema/src/typeck/body/standard.rs#L26-L68)
   can rewrite already-visited expression types and retract diagnostics during
   a pass, keep existing `completion::*` queries untouched in step 1 and
   measure single-pass gains in isolation. Only explore completion caching
   later if subtree re-walks remain a measured bottleneck and frozen completion
   boundaries are explicitly proven.

### Rollout Order & Validation (`SE04`)

1. **Freeze the `SE03` baseline (`616e059f7`)** before editing code.
2. **Conservative initial scope + test-only parity switch:**
   - First enable `Direct` only for clearly context-typed bodies.
   - Add a `#[cfg(test)]` switch forcing legacy `solve_root` and run
     differential parity tests comparing `Direct` vs forced `solve_root` across
     concrete, error-recovery, and mixed fixtures, asserting **identical
     `BodyCheckResult` facts, identical diagnostic order, identical exact
     diagnostic retained under low diagnostic caps, and identical
     `is_valid()`**.
3. **Incremental fast-path expansion:** once parity is green, expand `Direct`
   coverage (e.g., concrete-context literals and immediately-resolved generic
   calls) under the same differential parity gate.
4. **Focused regression tests:**
   - Contextless `[]` (must bail out rather than silently becoming
     `Ty::unknown()`), unconstrained literals (`val y = 1; y + x_i64`),
     generic calls with missing vs immediately-resolved args (`id(1i32)` stays
     on `Direct`; `val f = id` / unresolved args bail out), bidirectional
     closures (`apply(|x| need_i64(x))`), `if`/`match` `Infer -> never` joins,
     `refine_standard_tail` branches (`Option::None` refined by sibling), `?`
     propagation, and `_` type holes;
   - Concrete bodies with `match` exhaustiveness errors, `[x; N]` errors,
     `ScalarValue` overflow diagnostics, `ReturnTypeMismatch`, and low
     diagnostic-cap truncation (asserting **which exact diagnostic** survives
     and matching forced `solve_root` identically);
   - Bail-out isolation (zero leaked facts/diagnostics from the aborted trial)
     and cancellation precedence (cancelled trial returns `Cancelled` without
     entering `solve_root`).
5. **Granular benchmarks & mandatory local gates:**
   - Report **single-pass hit rate** AND **late-bail-out extra cost**
     separately alongside wall time and allocations on `plain/96`,
     `many_small_functions/384`, `generic/96`, and a late-bail-out workload
     (never reporting only aggregate wall time).
   - Compare against the frozen `SE03` baseline (`616e059f7`), plus cumulative
     context against `089370cb8` / `f66cff432`, and pass all mandatory local
     gates (`check_structure`, `fmt`, workspace `clippy`, `git diff --check`,
     `check_features.py --boundaries-only`, `--mixed-only`, and
     `generate_standard_image -- --check`).

### SE04 local acceptance

[`check_root`](../crates/kagari-sema/src/typeck/body/direct.rs) creates a fresh
checker over scratch facts for one body owner, shared signatures and a private
ordered diagnostic buffer. It moves the entry environment, resetting its three
initially empty mutable maps on retry. The fact table checks that no other body
owner or replacement signature table would be committed. For example,
`val n: i64 = 1` can record the checked scalar on the first walk. In
`val step = 1; total_i64 + step`, the initializer has no immediate context;
`Direct` discards the prefix and the solver can infer `step: i64` from the use.
Cancellation prevents both trial commit and retry. Completion queries, constant
evaluation, the caller's publication path and the executable formats are unchanged.

[Rust's body checker at `5f4effd57950`](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_hir_typeck/src/lib.rs)
checks the function in a local context, applies inference fallback, and resolves
variables during writeback. It separates tentative types from published facts;
it does not run Kagari's optimistic whole-body trial and retry.

The historical paired comparison against frozen `616e059f7` used
`uv run python scripts/benchmark_hir.py --size 96 --runs 5 --baseline target/se04-parent --output target/se04-candidate`.
For `many_small_functions/384`, the same frozen `hir_baseline` and `hir_memory`
executables ran `--workload many_small_functions --size 384` directly. Windows 11
build 26300 x64, Intel Family 6 Model 151 (24 logical CPUs), Rust 1.100.0
(`0ef1bc386`), release profile, default features and Cargo parallelism. Processes
ran serially in alternating pairs, with a warmup and fresh scenario databases;
build time was excluded. Input manifests and semantic evidence matched.

| Route | SE03 median | SE04 median | Median paired SE04/SE03 |
| --- | ---: | ---: | ---: |
| `plain/96` cold snapshot | 248.56 ms | 124.11 ms | 0.497 |
| `generic/96` cold snapshot | 259.20 ms | 126.85 ms | 0.484 |
| `dependency_edit/96` cold snapshot | 137.89 ms | 91.47 ms | 0.661 |
| `dependency_edit/96` cold selected body | 36.95 ms | 37.00 ms | 0.993 |
| `many_small_functions/384` cold snapshot | 198.67 ms | 108.86 ms | 0.546 |

Allocation requests at the two-live-snapshot checkpoint fell from 4,255,012 to
2,143,796 (plain), 4,333,044 to 2,158,255 (generic), 2,356,770 to 1,637,678
(dependency edit), and 3,255,590 to 1,843,352 (many small functions). Peak live
requested bytes were nearly unchanged. For cumulative context, the historical
pre-`SE01` run in [§8](#8-se01-local-acceptance) measured 1,431 / 1,498 / 534 ms
for the first three cold snapshots; the historical `f66cff432` dependency-edit
sample was 531.56 ms with the same input hash and reported semantic evidence.
Those runs are not paired with SE04 and do not isolate its effect.

A separate instrumented release build counted direct successes and retries at
`check_root`, one correctness-only suite per workload: 884/0 (plain), 746/0
(generic), 1,620/0 (dependency edit), and 1,740/0 (many small functions).
These are trial invocations including provider bodies and repeated routes, not a
hit-rate estimate for real projects. To measure late retry separately, generate
96 functions with `var total = x + 0;`, 24 writes `total += 1;`, then
`val step = 1; total + step`. All generated functions retried. In five pairs of
the same instrumented binary, forcing `solve_root` only for generated functions
versus enabling the trial gave 138.47 → 153.48 ms for the cold snapshot (paired
1.091) and 100.12 → 112.86 ms for snapshot after signatures (paired 1.114).
Requests rose from 2,258,119 to 2,453,672 with the same peak. This measures the
cost of discarding a substantial prefix, not a general regression estimate.

Local validation passed: 107 focused Sema cases (including fresh-project
forced-solver parity for checked facts, validity, diagnostic order, the exact
diagnostic retained under cap 1, and cancellation before retry) and 13 Analyzer,
Compiler and SDK cases sampling downstream consumers. Structure, Rust and new
fixture formatting, workspace Clippy, `git diff --check`, feature boundaries,
mixed source-free loading, and Core/Std image consistency passed. No tracked
images were regenerated. Full-workspace tests and exhaustive matrices were not
run locally.

### SE04 follow-up: later operand context

The trial retries before checking a generic update whose base can still inform
its fields, or a callable/associated-type bounded call with missing type
arguments after applying explicit and result context. Final inferred type
arguments alone cannot repair a missed conversion inside an earlier operand.
Missing closure input context and incomplete argument finalization now unwind
without constructing discarded diagnostics or partial result facts.

The [differential fixture](../crates/kagari-sema/tests/fixtures/typeck/direct-later-context.kgr)
reproduced three false rejections before the fix. It now compares checked bodies
and asserts declared `Concrete` to `Reader<i64>` conversions for updates and both
bound kinds. The corresponding annotation, explicit-argument and result-context
controls still take the direct route. This follow-up was not benchmarked.

Local checks passed: 108 focused Sema cases, Compiler struct-update lowering,
SDK callable diagnostic checking, structure, Rust/fixture formatting, workspace
Clippy, `git diff --check`, feature boundaries, mixed source-free loading and
Core/Std image consistency. The SDK command
`cargo test -p kagari --lib --features stdlib -- callable_traits` also ran
`forged_constraint_operations_are_rejected_before_execution`, whose changed
witness is accepted in case 3. The same failure reproduces on unmodified
`2faa82413`; the cause remains an executable admission follow-up, not a change
to source inference. Full workspace tests and exhaustive matrices remain CI-only.

### 5.4 Deferred Measurement-Gated `SE05` — Full Local-Obligation `DeferredChecks` (Unscheduled)

Do **not** implement full `DeferredChecks` / `BodyCheckpoint` removal unless
post-`SE04` profiling on real workloads proves that multi-round `solve_root` on
bail-out inference-heavy bodies is still a major bottleneck. If ever triggered,
`SE05` requires completing this prerequisite audit first:
1. Inventory every `self.solving` / `!self.solving` check across both
   [`typeck/body.rs`](../crates/kagari-sema/src/typeck/body.rs) and
   `typeck/body/*`, plus every early-return fact writer (`infer_numeric_literal`
   `ScalarValue`, `refine_standard_tail`).
2. Model `BranchJoin` completion & sibling-context propagation **before**
   defaulting (with `blocked_default_roots` gating all 3 defaulting tiers),
   preserve bidirectional closure-body inference with uniform `CheckContextId`,
   use 4-byte `BodySlot` handles, and preserve local per-`match` arm-error
   suppression in authored-order `final_checks` (not whole-body batched).

---

## 6. Independent, Profile-Driven Cleanup Backlog (Decoupled from `SE01`–`SE04`)

The following existing-codebase representation experiments and naming cleanups
are **intentionally decoupled** from `SE01`–`SE04` so core algorithm PRs stay
small, reviewable, and cleanly attributable in benchmarks. Execute them
separately under `AGENTS.md` Early Development Policy (replace directly, zero
compatibility aliases).

### Track A — Profile-Driven Memory & Layout Experiments (Measure Before Editing)

| Candidate | Current state | Constraint / measurement required before changing |
| --- | --- | --- |
| [`BodyCheckResult`](../crates/kagari-sema/src/typeck/table.rs#L187-L215) & [`Dense<T>`](../crates/kagari-sema/src/semantic/body_slots.rs#L49) | 18 inline `HashMap`s + 5 `Vec<Option<T>>` (~900–1000B shell). | Profile actual per-field non-empty rates across workloads first. **Critical:** `scalars` is hot on ordinary numeric/literal expressions ([`body.rs#L352,L390`](../crates/kagari-sema/src/typeck/body.rs#L352), [`numeric.rs#L55`](../crates/kagari-sema/src/typeck/body/numeric.rs#L55)) and MUST NOT be moved into a `rare_ops` box. Test freezing `Dense<T>` to `Box<[Option<T>]>` separately. |
| [`BodyResults`](../crates/kagari-sema/src/typeck/table.rs#L218-L221) | `HashMap<BodyOwner, Arc<BodyCheckResult>>`. | If adding dense flat slices for full-module results, **must** retain a `Sparse` variant for selected single-body [`BodyView`](../crates/kagari-sema/src/db/body.rs#L38) queries so checking one function in a large module never allocates a module-sized column. |
| [`NominalTy`](../crates/kagari-types/src/ty.rs#L37-L41) & [`GenericBounds`](../crates/kagari-sema/src/typeck.rs#L82) | `NominalTy` is 56B with `BTreeMap` and uncached hash; `GenericBounds` is a 48B `HashMap`. | Measure both retained bytes AND total allocation count: compare `Arc<NominalTyData>` against inline `Box<[Ty]>` + sorted `Box<[(DefinitionId, Ty)]>` (zero alloc when empty) and flat frozen `GenericBounds = Box<[(Ty, Box<[NominalTy]>)]>`. |
| [`AnalyzedModule`](../crates/kagari-sema/src/lib.rs#L90-L111) / [`ModuleFacts`](../crates/kagari-sema/src/semantic/body.rs#L29-L38) / [`TypeTable`](../crates/kagari-sema/src/typeck/table.rs#L163-L166) | Both `signatures` and `typed.type_table` hold an `Arc<SignatureFacts>`. | The second `Arc` only clones a shared 8B reference (not header data). Simplify only for API/ownership clarity, not as a memory optimization. |

### Track B — Standalone Mechanical Naming Cleanups (Separate Small PRs)

The callee matcher rename and the old solver removal landed in `SE03` and
are not part of this backlog.

| Current location & name | Ambiguity / collision | Target name |
| --- | --- | --- |
| [`db/signatures.rs`](../crates/kagari-sema/src/db/signatures.rs#L74) `SignatureFacts` / [`typeck/table.rs`](../crates/kagari-sema/src/typeck/table.rs#L170) `SignatureFacts` / [`semantic/signatures.rs`](../crates/kagari-sema/src/semantic/signatures.rs#L90) `BodySignatures` | Two unrelated structs share `SignatureFacts`, and `BodySignatures` describes normalized module signatures rather than body-local facts. | `WorkspaceSignatures`, `HeaderTypeFacts`, and `NormalizedSignatures`. |
| [`hir/ids.rs`](../crates/kagari-hir/src/hir/ids.rs#L46-L48) & [`hir/nodes.rs`](../crates/kagari-hir/src/hir/nodes.rs#L101-L116) `arena` / `.arena()` | Historic `arena` field stores `LoweringId`, not a memory arena or allocator. | `lowering` / `.lowering()` across `kagari-hir` and sema callers. |
| [`compile_input/body.rs`](../crates/kagari-sema/src/compile_input/body.rs#L63-L68) `BodyRoot` vs [`hir/nodes.rs`](../crates/kagari-hir/src/hir/nodes.rs#L63-L66) `BodyRoot` | Two nearly identical `BodyRoot` enums exist across `kagari-hir` and `kagari-sema`. | `CompiledBodyRoot` (or reuse `kagari_hir::hir::nodes::BodyRoot` directly). |
| [`lib.rs`](../crates/kagari-sema/src/lib.rs#L163) `CheckedAnalysis(AnalyzedModule)` | Easily confused with whole-program executable admission (`CheckedProgram`). | `ValidModuleAnalysis`. |

---

## 7. Attributable Benchmark & Verification Matrix

Existing `plain/96` and `many_small_functions/384` workloads measure small-body
throughput, but do not isolate multi-module graph reachability, high impl
density, selected-body checking, declaration-only queries, or cold vs warm
trait searches.

Before starting `SE01`, freeze the actual pre-`SE01` parent commit (currently
`089370cb8`) for phase-by-phase attribution and compare each subsequent phase
against its immediately preceding accepted phase (`f66cff432` serves only as
the cumulative `FA06` milestone reference). Record toolchain, machine, profile,
wall time, allocation requests, retained bytes, and relevant counters:

| Measurement slice | Command / driver | Primary owning phase(s) |
| --- | --- | --- |
| Existing suite (`plain`, `generic`, `dependency_edit`) | `uv run python scripts/bench.py run frontend --group hir --baseline target/hir-before --output target/hir-after` | Baseline continuity across `SE01`–`SE04` |
| Many small functions (direct Rust driver; not in the HIR runner's `WORKLOADS`) | `cargo bench -p kagari-analyzer --bench hir_baseline -- --workload many_small_functions --size 384` (and `--bench hir_memory`) | `SE01`, `SE03`, `SE04` |
| Declaration-only query (`FA06a` non-regression) | Targeted `ProjectView` declaration-query benchmark on multi-module graph (verifies zero reachability cost) | `SE01` |
| Multi-SCC directed chain (multi-module analysis) | Targeted chain holding all `AnalyzedModule`s alive: live retained filter bytes, materialization count, signature-prep wall time | `SE01` |
| Selected single-body query (`ModuleView::body`) | Targeted single-body check in a large multi-function module (verifies `db/body.rs` zero-clone & sparse cost) | `SE01`, `SE03`, `SE04` |
| Impl-heavy / multi-module trait search & signature prep | Targeted multi-module, high-impl-count workload reporting candidate scan counts + cold/warm proof counts | `SE01`, `SE02` |
| Concrete vs late-bail-out body checking | Targeted body workload reporting solver rounds, `equate` allocations, single-pass hit rate, and late-bail-out extra cost separately (never aggregate wall time alone) | `SE03`, `SE04` |

## 8. SE01 Local Acceptance

[Rust 1.85.0's `TraitImpls` and `for_each_relevant_impl`](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_middle/src/ty/trait_def.rs)
separate blanket impl IDs from simplified receiver buckets, and can traverse all
non-blanket buckets when the receiver cannot be simplified. Kagari adopts the
candidate split, not Rust's query ownership, parameter treatment or iteration
order. Its frozen snapshot owns the rows, merges exact and wildcard entries in
definition order, and applies package reachability and explicit search budgets
before selection.

The builder freezes canonical candidate arenas and the current import graph's
ordinal space. A retained catalog stores a visibility specification; a checking
pass owns its filter and borrows the declarations. The 1 MiB cap charges cached
row payloads and their shared allocations, not cache bookkeeping or rows held by
active passes. Source signatures use a private type-surface draft; finished
module declaration data is shared by whole-module and selected-body queries,
without sharing their analysis-owned bindings. Imported inherent methods are
borrowed from their canonical records.

The first checkpoint kept the old candidate search and measured reachability in
isolation before CSR was introduced. Its three staged signature preparation
ratios were 0.992, 1.015 and 0.984; the cold selected-body ratio was 0.983.
These are medians of two paired samples, descriptive rather than confidence
bounds. A 24-package directed-chain test in the optimized test profile held all
published analyses: 24 materializations, 1,148 charged cache bytes and 0.826 ms
for one signature-preparation sample. The separate 512-node oracle test forced
both representations through a 224-byte cap and verified that an evicted row is
not pinned by a retained visibility specification.

Historical final comparison: `uv run python scripts/benchmark_hir.py --size 96 --runs 2`
with the frozen parent run as `--baseline`. Windows 11 build 26300 x64, Intel
Family 6 Model 151, 24 logical CPUs, Rust 1.100.0 (`0ef1bc386`), release profile,
no extra benchmark features, default Cargo parallelism and serial benchmark
processes. Each process warms once and uses fresh scenario databases; build
time is excluded. Results below are descriptive paired process medians with
matching input manifests and semantic evidence:

| Route | Parent | SE01 |
| --- | ---: | ---: |
| `plain/96` cold snapshot | 1,431 ms | 252 ms |
| `generic/96` cold snapshot | 1,498 ms | 259 ms |
| `dependency_edit/96` cold snapshot | 534 ms | 138 ms |
| `dependency_edit/96` cold selected body | 41.0 ms | 36.7 ms |
| `dependency_edit/96` lifecycle allocation requests | 9.21 M | 2.40 M |
| `dependency_edit/96` lifecycle peak live bytes above start | 62.4 MB | 21.0 MB |
| `many_small_functions/384` cold snapshot | 991 ms | 196 ms |

`many_small_functions/384` used the frozen timing and memory executables directly
with `--workload many_small_functions --size 384` in alternating pairs. Its inputs
and evidence matched in both modes. The large improvements are for these cold
workloads, not a claim about every view or incremental edit. The directed chain
checks storage and materializations, not a comparative speedup. Candidate work is
covered by bounded-search and wildcard tests; no separate dense-impl throughput
number is claimed.

Focused local tests covered the catalog and overlap, scoped and selected-body
semantics, type-surface reuse and cancellation, Analyzer navigation/signature
help, compiler elaboration and Host contracts, and SDK async/reload integration.
Structure, formatting, workspace Clippy, `git diff --check`, feature boundaries,
and the mixed source-free artifact check passed. The Core/Std image generator's
`--check` passed without regenerating tracked artifacts. Workspace tests and the
exhaustive feature/backend/platform matrix were not run locally.
