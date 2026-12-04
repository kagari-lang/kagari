# Frontend, Identity and Shared-Crate Architecture Plan

Status: FA01 implementation and local acceptance complete; CI acceptance pending.
FA02 is in progress; FA03–FA06 remain queued.
Source findings: [review.md](review.md#hir-crate-boundaries-and-data-model-review),
[hir-model-review.md](hir-model-review.md).
Target audience: implementing agents executing **one phase per PR/branch**.

## 1. Strategic Order and Execution Rules

This plan resolves the architecture, boundary, memory-layout and API issues
recorded in [review.md](review.md) in **six sequential, self-contained phases
(`FA01`–`FA06`)**. The order is strictly causal:

1. **Identity foundation first (`FA01`):** retiring table-scoped `DefinitionId`
   and 41 `mapping.rs` / 64 `RemapDefinitions` modules before touching HIR or
   crate boundaries avoids rewriting remapping boilerplate on every later phase.
2. **Compiler/HIR boundary and `ExecutableItem` (`FA02`):** separates compiler
   admission, reload provenance and compiler-synthesized bodies from HIR so
   frontend crates have zero executable/contract dependencies.
3. **Shared-crate consolidation (`FA03`):** locks compile-time crate boundaries
   (`kagari-base` / `kagari-types` / `kagari-exec`) before redesigning frontend
   internals.
4. **Compact per-body HIR (`FA04`):** eliminates 24-byte IDs, ~180B node bloat
   and module-wide flat `HirNodes`.
5. **Unified `Ty`, split semantic tables and `kagari-sema` extraction (`FA05`):**
   eliminates dual `TypeId`/`Ty` trees and the 26-field `TypeTable`, then splits
   the frontend into `kagari-hir` + `kagari-sema`.
6. **Unified `SemanticDb` / `ProjectView` API and 3-tier cache (`FA06`):**
   flattens 15+ stage wrapper structs, collapses `kagari-analyzer`'s 6 query
   adapters into 1, and adds lightweight incremental caching.

### Rules for every executing agent

- **One phase at a time:** never combine multiple phases into one branch unless
  explicitly instructed. Each phase MUST compile cleanly across the workspace
  and pass local acceptance before the next phase starts.
- **No hypothetical compatibility:** per [AGENTS.md](../AGENTS.md#early-development-policy),
  delete retired types (`DefinitionContext`, `DefinitionTable`, `RemapDefinitions`,
  `kagari-abi`, old stage wrappers) directly instead of keeping forwarding
  aliases or compatibility shims.
- **No unauthorized `pub use` re-exports:** every `pub use` requires an exact
  entry in [structure-exceptions.toml](../scripts/structure-exceptions.toml).
- **Mandatory local acceptance at the end of every phase:**
  ```text
  uv run --locked scripts/check_structure.py
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
  git diff --check
  ```
  Plus the phase-specific focused `cargo test` commands listed below. Full
  workspace `cargo test --workspace --no-fail-fast` remains CI-only.
- **Update [review.md](review.md)** at the end of each completed phase to close
  resolved entries.

### Incremental-compilation readiness invariants (preserved across FA04–FA06)

To ensure this architecture scales smoothly to Rust-style fine-grained
incremental caching (in-memory Salsa/dep-graph or on-disk `rustc`-style
red-green cache) without later redesigns, preserve five invariants:

1. **Stable cross-query keys:** cache keys, cross-module `ResolvedName`
   references, and query signatures MUST key by path-stable `DefinitionId`,
   NEVER by file-order positional indices (`FunctionId(u32)`, `BodyId(u32)`).
2. **Hermetic symbol numbering:** `ModuleItems` and each `Body` own isolated
   local `SymbolTable`s (never one top-to-bottom file-wide counter), so editing
   function A cannot shift `Symbol(u32)` indices inside function B.
3. **Span-free semantic IR + node-anchored diagnostics:** both `ModuleItems`
   and `Body` store zero `Span`s (paired with `ModuleSourceMap` and
   `BodySourceMap`). Both `ModuleSignatures` (`ItemAnchor`) and
   `BodyCheckResult` (`BodyAnchor`) anchor diagnostics to semantic node IDs
   projected to byte `Span`s only at presentation time so inserting blank lines
   never serves stale diagnostic coordinates.
4. **Narrow, borrowing `SemaQueries` boundary:** `typeck`/`body_check` reads
   external declaration/trait/impl facts through a thin read-only `SemaQueries`
   trait keyed by `DefinitionId` (borrowing from the current semantic context
   in FA05/FA06 without forcing per-lookup `Arc` allocations), so a future
   dependency-recording `QueryDb` can plug in without rewriting type checking.
5. **Deterministic `StableHash` vs process-local `RandomState`:** in-memory
   `RandomState` `hash: u64` fields (`ModuleIdentity`, `DefinitionId`, `Ty`)
   MUST NEVER enter fingerprints or persisted caches; all fingerprints
   (`items_fingerprint`, `Body::content_hash`) use deterministic BLAKE3 over
   canonical ordered semantic content (never `FxHashMap` iteration order).

> **Note on early deduplication:** Confirmed zero-risk deduplication
> (sharing one `AggregateCatalog` with reachable-module filtering, caching
> pairwise impl-overlap comparisons while still diagnosing per reachable
> dependency set, and eliminating redundant `body_environments` work) does not
> depend on changing `DefinitionId` or renaming crates; it may land early in
> `FA02` (or as a standalone prep commit) ahead of compact HIR work.

---

## 2. Phase FA01 — Context-Free `DefinitionId` & `DefinitionContext` Retirement

### Objective

Replace table-scoped `DefinitionId { table: DefinitionTableId, index: DefinitionIndex }`
with an immutable, context-free, 8-byte persistent `Arc<DefinitionNode>` (using
the same `OnceLock<RandomState>` precomputed-hash pattern already landed on
[ModuleIdentity](../crates/kagari-common/src/identity.rs)). Retire
`DefinitionContext`, `DefinitionTable`, `DefinitionTableBuilder`,
`DefinitionMetadata<T>`, `DefinitionMap<T>`, `DefinitionPath`, `ModuleHandle`,
`RemapDefinitions`, and the cross-table adapters. Keep reference traversal for
wire encoding and membership validation; it never establishes authority.

### Target Data Structures (`crates/kagari-common/src/identity.rs`)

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
        depth: u8,              // 1..=MAX_IDENTITY_PATH_SEGMENTS, checked before allocation
        name: Box<str>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefinitionSegment<'a> {
    pub kind: DefinitionKind,
    pub name: &'a str,
    pub occurrence: u32,
}
```

Required API and invariants on `DefinitionId`:

- **Sizes:** `size_of::<DefinitionId>() == 8`, `size_of::<Option<DefinitionId>>() == 8`.
- **Fallible constructors:** `DefinitionId::root(module: ModuleIdentity) -> Result<Self, DefinitionIdError>`,
  `DefinitionId::child(&self, kind: DefinitionKind, name: &str, occurrence: u32) -> Result<Self, DefinitionIdError>`,
  `DefinitionId::from_segments(module: ModuleIdentity, segments: ...) -> Result<Self, DefinitionIdError>`.
  Preserve the existing construction-time checks: `root` rejects an oversized
  module segment count, and `child` checks the next definition depth before
  converting it to `u8` or allocating the node. Depth 64 is valid; appending
  segment 65 returns `PathLimit`. `from_segments` propagates these errors.
  This is separate from `ModuleIdentity`'s UTF-8 path-byte limit.
- **O(1) inspection (zero table lookup):** `module(&self) -> &ModuleIdentity`,
  `parent(&self) -> Option<&DefinitionId>`, `is_root(&self) -> bool`,
  `kind(&self) -> Option<DefinitionKind>`, `name(&self) -> Option<&str>`,
  `occurrence(&self) -> Option<u32>`, `depth(&self) -> usize`,
  `within_path_limit(&self) -> bool`, `contains(&self, member: &DefinitionId) -> bool`,
  `segments(&self) -> SmallVec<[DefinitionSegment<'_>; 4]>` (root-to-leaf order).
- **`Eq` / `Hash` / `Ord`:**
  - `Hash`: `state.write_u64(self.hash())` — O(1), matching `ModuleIdentity`.
  - `Eq`: `Arc::ptr_eq(&self.0, &other.0)` fast path → `self.hash() == other.hash()`
    fast rejection → full `(depth, module, kind, occurrence, name, parent)` comparison.
  - `Ord`: `Arc::ptr_eq` → `self.module().cmp(other.module())` → root-to-leaf
    segment comparison (`(kind, name, occurrence)`). Allocation-order-independent.
- **Membership and authority boundary (critical security/correctness invariant):**
  `DefinitionTable::resolve(id)` checks that an ID belongs to the retained table
  prefix (`ForeignTable`/`InvalidIndex`). That is not a declaration, import, or
  installation check. Keep those checks at their semantic owners when retiring
  the prefix check: **a `DefinitionId` is a canonical name and never grants
  declaration existence, ownership, or execution authority.**
  - `kagari-hir` / `CheckedProgram` verify declaration membership against the
    closure's explicit declaration sets (`DefMap` / `CheckedProgram` modules).
  - `kagari-exec` / `kagari-mir` / `kagari-bytecode` verifiers explicitly check
    every referenced `DefinitionId` against the product's declared/imported
    definition sets, rejecting undeclared or unimported references.
  - `kagari-runtime` retains `InstallationId` and current-publication
    (`ProgramDescriptor` / `ModuleStore`) ownership checks; matching a
    `DefinitionId` by value never bypasses installation, generation or provider
    admission checks.
- **Wire codec (`crates/kagari-common/src/identity/wire.rs`):**
  Keep `PortableDefinitionTable` (`modules`, `symbols`, `nodes: Vec<PortableNode>`)
  and `PortableDefinitionRef(u32)` strictly as a **stateless encode/decode
  codec** preserving `MAX_PORTABLE_IDENTITY_RECORDS` and
  `MAX_IDENTITY_PATH_SEGMENTS` preflight checks:
  - Encoding: collect referenced `DefinitionId`s and their `parent()` chains,
    sort canonically by `Ord`, emit deduplicated `PortableDefinitionTable` +
    `HashMap<DefinitionId, PortableDefinitionRef>`.
  - Decoding: validate limits and topological parent order, construct shared
    `Vec<DefinitionId>` once, resolve `PortableDefinitionRef`s into `DefinitionId`s,
    then discard the temporary `Vec`.

### Execution Logic (Sub-steps)

- **FA01.1 (`kagari-common`):**
  1. Implement `DefinitionId(Arc<DefinitionNode>)` and stateless
     `identity/wire.rs` codec.
  2. Delete `identity/table.rs`, `identity/table/module.rs`, `identity/map.rs`,
     `identity/mapping.rs`, `identity/metadata.rs`, `identity/scoped.rs`, and
     the old `DefinitionPath` struct.
  3. Replace `associated_type_id` / `associated_const_id` with
     `owner.child(DefinitionKind::AssociatedType, name, 0)` /
     `owner.child(DefinitionKind::Const, name, 0)`, propagating construction errors.
  4. Add unit tests for sizes (8B), `Eq`/`Hash` consistency across independent
     constructions, `Ord` canonical path ordering, `contains()`, and the 64/65
     construction boundary for `child` and `from_segments`. Preserve
     `PortableDefinitionTable` bincode round-trip and preflight limit checks.
- **FA01.2 (`kagari-types`, `kagari-contract`, `kagari-mir`, `kagari-bytecode`):**
  1. Unwrap `DefinitionMetadata<T>` → `T`, replace `ModuleHandle` → `ModuleIdentity`,
     replace `DefinitionPath` → `DefinitionId`.
  2. Delete the cross-table mapping modules and `RemapDefinitions` impls; keep
     the reference traversal needed by codecs and verifiers.
  3. Replace `binding::matches(id, expected, table)` in
     [kagari-types/src/language/binding.rs](../crates/kagari-types/src/language/binding.rs)
     with direct zero-alloc inspection (`id.module().package() == "kagari-core"`,
     `id.module().path_eq(&[module])`, `id.depth() == 1`, `id.kind()`, `id.name()`).
  4. Replace `&DefinitionContext` / `&DefinitionTable` checks in verifiers
     (`kagari-contract`, `kagari-mir/src/verify/*`,
     `kagari-bytecode/src/program/verified.rs`) **in the same commit** with
     explicit membership checks against each verified module/artifact's
     `declared_definitions` and `imported_definitions` sets (never accepting a
     structurally valid but undeclared/unimported `DefinitionId`), and simplify
     `kagari-bytecode/src/disassembly.rs`.
- **FA01.3 (`kagari-hir`, `kagari-compiler`, `kagari-analyzer`, `kagari-lint`):**
  1. Remove `DefinitionContext` from `AnalysisDatabase`, `Declarations`,
     `CheckedAnalysis`, `CheckedCompilation`, and compiler lowering structs.
  2. Replace `context.intern_root(m)` → `DefinitionId::root(m.clone())` and
     `context.intern_child(p, k, n, o)` → `p.child(k, n, o)`, preserving caller
     error handling. Compiler synthetic children continue to use the same
     checked `parent.child(...)` constructor until FA02.
  3. Remove all `mapping.rs` files, `identity_mapping.rs`, `identity_records.rs`,
     `analysis/ownership.rs` scope re-walks, and `&DefinitionTable` parameters,
     while verifying that `CheckedProgram` / `CheckedAnalysis` validate
     referenced `DefinitionId`s against the closure's explicit declaration sets.
- **FA01.4 (`kagari-runtime`, `kagari-stdlib`, `kagari`, examples, benchmarks):**
  1. Remove `Runtime::definition_context()`, `DefinitionRemap` on module load /
     reload / native registration, and all runtime `mapping.rs` files.
  2. Unwrap `DefinitionMetadata<T>` across native catalog, installation, reload
     and SDK APIs while explicitly preserving `InstallationId` and
     `ProgramDescriptor`/`ModuleStore` ownership/generation checks (so matching
     `DefinitionId` values never cross installations or substitute for pinned
     execution bodies).

### FA01 checkpoint — declaration names, logical modules, and wire ownership

The [context-free name](../crates/kagari-common/src/identity/definition.rs)
replaces `DefinitionPath` in authoring, lookups, diagnostics and built-in names.
`ModuleIdentity` replaces `ModuleHandle` in the graph, compiler, and provider
boundaries. The namespace catalog owns lexical prefixes and exact source keys;
admitted body keys identify the analysis that produced their facts. Neither
source nor body lookup uses a definition-table number to establish ownership.

At this checkpoint, the [wire module](../crates/kagari-common/src/identity/wire.rs)
owned the unchanged Serde records and preflight checks, while a scoped adapter
still served production encoding and decoding. A parity test compared bytes and
file-reference order before removing the adapter.

The cutover derives membership from declaration records and each
consumer's admitted dependency closure, not from names encountered in a
reference walk or from the portable identity table. Include implicit members
from their owning ABI/Native records. Keep the independent checks at the
[linked MIR verifier](../crates/kagari-mir/src/program.rs) and
[linked bytecode verifier](../crates/kagari-bytecode/src/program.rs), and extend
coverage wherever a check still depends on the scoped prefix. Runtime type
arguments must use the supplying version's admitted types, never current
publication. Remove table-to-table translation, not reload's declaration
correspondence or version selection.

Local validation samples the common identity and wire contracts, HIR source and
body ownership, compiler calls, both source-free export verifiers, and Runtime
reload with generation pins. MIR and bytecode reject both well-formed unbacked
names and real declarations outside the consumed closure. Three Runtime fixtures
now supply authored core sources before analysis; the two Range tests and the
task-storage test pass through their intended admission and execution assertions.
Workspace all-target Clippy, formatting, structure, and diff checks pass. These
samples still used scoped executable records at that checkpoint.

### FA01 checkpoint — shared semantic records and executable admission

The Types, Contract, HIR, MIR and bytecode records now carry the shared ID.
`AbiDeclarations` inventories exact ABI and Native names from supplier records;
MIR and bytecode add their executable-only declarations and validate each module
against its own dependency closure. Standalone checks do not claim a linked
provider seal. The same reference traversal can collect wire operands but never
contributes declaration authority. The file dictionaries, short references,
bincode settings and version identifiers are unchanged.

The initial common identity run passed 37 tests, including live comparison to
legacy file bytes/references and the 64/65-depth boundary. Scoped validation
passed 57 Types unit tests, 110 Contract unit tests, 24 MIR unit tests and two
doctests, 112 bytecode unit tests, and the focused HIR migration suite. MIR and
bytecode both sample real records outside a consumer closure; bytecode also
compared five representative full files to the starting checkpoint's bytes.
The HIR ownership tests still distinguish two analysis snapshots with the same
logical source identity. Runtime admission is migrating separately from record
ownership: the v1 type environment must reject a v2-only declaration even if
another current publication admits it.

### FA01 checkpoint — complete cutover and local acceptance

Compiler, Runtime/Native, SDK and tooling now use the same definition name;
no old common table implementation or cross-table remapping remains. Local
slots and reload correspondence are independent of identity encoding. Runtime
admission resolves nominal types against the supplying generation's closure,
not the current publication or layout cache.

The final review also checks preserved update evidence in the body or authored
source owner's closure; source-to-body publication associations retain their
separate validation. Checked HIR body facts use the existing declaration
inventory, not the wire dictionary or the reference stream. The old binding
index no longer resolves bindings from a different analysis when a lowering is
rechecked. The first-match recovery query for ambiguous source owners is
preexisting and does not admit an ambiguous `CheckedProgram`.

The mixed artifact was stale and has been refreshed with the existing producer;
no compatibility fallback or format bump was needed. The cold-Future fixture
now supplies its missing Host binding record. The lint async fixture now supplies
authored core, fixing `InvalidImports` reproduced on committed `2c6e22dfd`.

All four local gates passed on macOS arm64. The focused owner run passed 246 tests
across Common, Types, Contract, MIR, Bytecode, HIR, Compiler, Analyzer, and Lint.
The compiler source-program sample passed 33 tests (one measurement ignored).
The Runtime/SDK/stdlib library sample passed 36 tests, including genuine
Cranelift execution, and SDK artifact/typed-call and stdlib allocation samples
passed 11 more. The separate `scripts/check_features.py --mixed-only` runner
passed 10 source-free tests and checked the frontend-free dependency graph.
Three Common/MIR doctests passed. The retained `definition_pipeline` example
ran successfully; the removed table probe is no longer invoked by the measurement
script. This is a smoke check, not a performance comparison.

Parity coverage comprises the captured legacy dictionary bytes and reference
order, comparisons with five pre-cutover KBC files (Host path, Native, opaque
MIR, source attachment, and type exports), and a receiver fixture emitted as
both MIR and KBC. The live SDK producer also matched the regenerated fixture
byte for byte. No full-workspace test run or complete platform, feature, or
backend matrix was attempted locally; those remain CI-only. See the current
[identity contract](architecture.md#definition-identity-ownership).

### Validation (`FA01`)

- Local gates (`check_structure`, `fmt`, workspace `clippy`, `git diff --check`).
- Focused tests: `kagari-common`, `kagari-types`, `kagari-contract`,
  `kagari-bytecode` (`identity`, `canonical`, `disassembly`), `kagari-mir`,
  `kagari-hir` (`identity`, `prelude`), `kagari-compiler`, `kagari-runtime`
  (`module::`, `native::`, `reload::`), `kagari-lint`, `kagari-analyzer`.
- Mandatory negative security/ownership test coverage (reusing or strengthening
  existing boundary tests):
  - A structurally valid `DefinitionId` that is NOT declared or NOT imported in
    a verified MIR/bytecode artifact is rejected by the verifier.
  - A same-named `DefinitionId` from a second installation or newer reload
    generation cannot substitute for another installation's or pinned
    generation's selected body/type.

---

## 3. Phase FA02 — Compiler/HIR Boundary Separation, Ghost-Field Removal & `ExecutableItem`

### Objective

Make `kagari-hir` a pure source-semantic crate with zero `kagari-contract` or
`ExecutableModule` dependencies, strip retired-frontend ghost fields from
lowered HIR, fix global impl-overlap repetition, and separate compiler-generated
bodies from source `DefinitionId`.

### Target Data Structures

#### 1. Clean HIR items (`crates/kagari-hir/src/hir/item/`)

```rust
// hir/item/function.rs — remove NativeContract completely
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunctionImplementation {
    Required,
    Script(BlockId),
    Native,
}

// hir/item/behavior.rs — remove `pub conversion_adapter: Option<ConversionAdapter>` from TraitDef
// LoweredModule retains source and structural Module only.
```

#### 2. Compiler-owned `ExecutableItem` and instance keys (`kagari-contract` → later `kagari-exec`)

Replace `declaration: DefinitionId` in both compiler `InstanceKey` and contract
`ConcreteFunctionIdentity` with compiler-owned executable entry keys, without
redesigning `DefinitionId`, artifact-local `InstanceId`, or Runtime version
pinning.

```rust
/// Identifies a compiled executable entry without forging a source DefinitionId.
/// Sketch of the settled core variants; cross-module local placements (`locals.rs`)
/// and intrinsic protocol/tuple bridges are confirmed against existing placement
/// and origin contracts before freezing their exact fields.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExecutableItem {
    /// Ordinary source-declared function, method, or same-module local `fn`.
    Source(DefinitionId),
    /// Lazy initializer body for a source-declared `static`.
    StaticInitializer(DefinitionId),
    /// Closure or `async` block lowered inside `owner` at an entry-local `LexicalSite`.
    /// Distinguishes ordinary closures, `async` closure factories, and `async` blocks
    /// (an `async` block lowers directly as a suspending body without a separate
    /// factory + `AsyncResume` pair).
    Closure {
        owner: Box<ExecutableItem>,
        site: LexicalSite,
        kind: ClosureKind,
    },
    /// State-machine poll/resume body keyed directly by its Future-creating entry
    /// (e.g., `AsyncResume { factory: Source(load) }` vs
    /// `AsyncResume { factory: Closure { owner: Source(load), .. } }`).
    /// Each creating entry derives at most one resume body; no synthetic index is needed.
    AsyncResume {
        factory: Box<ExecutableItem>,
    },
    /// Compiler-synthesized callable coercion at a site in an enclosing executable item.
    CallableAdapter {
        owner: Box<ExecutableItem>,
        site: LexicalSite,
        kind: AdapterKind,
    },
    // Cross-module relocated local `fn` (imported default bodies in `locals.rs`;
    // same-module local `fn` already uses `Source(DefinitionId)`) and intrinsic
    // protocol/tuple bridges remain in FA02 scope; confirm placement/origin fields
    // against existing tests before freezing.
}
```

Key invariants for `LexicalSite`, concrete instance keys, and `BodyClassification`:

- **`LexicalSite` is an entry-local position key, not a source byte offset.**
  Preserve the trivia-insensitive lexical coordinate for static initializers, and
  replace the current non-static `body.span.start as u32` fallback in
  `coercions.rs` with an entry-local site coordinate. Its stability contract is
  explicitly split across two edit classes:
  - **Trivia-only edits (adding/removing whitespace, blank lines, or comments):**
    `LexicalSite` and the resulting complete instance key remain unchanged (both
    in static initializers and in ordinary functions/adapters), while exact
    debug/diagnostic spans update to the new source locations.
  - **Code edits (inserting or reordering actual code):** no guarantee that an
    existing `LexicalSite` still refers to the same construct.
  Keep exact source spans separately as debug provenance.
- **Concrete instance keys must distinguish enclosing parent instances for
  parent-dependent generated bodies (no cross-parent adapter sharing in FA02).**
  For ordinary functions, closures, and `AsyncResume`, inherited or declared type
  arguments already identify the enclosing parent instance. For a
  `CallableAdapter`, two distinct parent instantiations (such as `run<i32>` and
  `run<bool>`) can coerce the same `(receiver, interface)` at the same site; an
  adapter key of only `(ExecutableItem, [receiver, interface])` would collide and
  mismatch the recorded parent instance in reload evidence. Therefore, represent
  concrete instance keys (`ConcreteFunctionIdentity` and compiler `InstanceKey`)
  so that adapter instances explicitly carry their complete enclosing parent
  instance alongside `site`, `kind`, substituted `receiver: Ty`, and applied
  target `interface: NominalTy` (as a structured variant/payload rather than
  flattening parent arguments and `[receiver, interface]` into one untagged
  `Vec<Ty>`).
- **Retain `BodyClassification` and provenance records in FA02, and reject any
  key/classification mismatch at verification.**
  While an entry's kind is structural, reload evidence validation and independent
  extractors still depend on explicit `BodyClassification` (including parent
  instance verification, `Named` dispatch eligibility, and authored-source vs
  cross-module placement facts in `FunctionOrigin` / debug metadata). Keep key
  identity and provenance/classification records distinct rather than deleting
  `BodyClassification` in FA02. The identity key is authoritative for the entry
  kind and concrete enclosing parent instance; every kind or parent instance
  repeated in `BodyClassification` must match the key **exactly**, and admission
  / verification must reject any mismatch (even when both parent instances exist
  and share the same source declaration, e.g., an adapter keyed under `run<i32>`
  whose `BodyClassification` names `run<bool>`).
- **Flat bounded wire encoding (enforce bounds before constructing recursive memory
  trees).**
  KBC/MIR decoding deserializes wire records with `bincode` before calling
  `decode()`. Do **not** deserialize recursive `Box` trees directly in wire
  records: while in-memory `ExecutableItem` and `ConcreteFunctionIdentity` may
  use recursive `Box`, `PortableExecutableItem` and
  `PortableConcreteFunctionIdentity` must use flat, count-bounded node tables
  (following the existing `WireType` / `PortableDefinitionTable` pattern with
  `decode_limits`), where child records only reference strictly earlier parent
  indices. Reconstruction checks index bounds, strict acyclicity, and the
  explicit nesting-depth limit without changing the underlying `bincode` codec.
  Portable instance records and retained reload demands must preserve the
  complete instance key; a key is not authority to replace an already pinned
  body.

### Execution Logic

1. **Ghost-field cleanup in `kagari-hir`:**
   - Replace `FunctionImplementation::Native(NativeContract)` with unit
     `FunctionImplementation::Native`; remove `NativeContract` from `hir/item/function.rs`
     and `semantic/signatures.rs` (`FunctionImplementation::Native`).
   - Remove `TraitDef.conversion_adapter` from `hir/item/behavior.rs` (retain
     derived `conversion_adapter` strictly on `aggregates::traits::TraitSignature`).
2. **Relocate compiler-only code out of `kagari-hir` into `kagari-compiler`:**
   - Split `compile_input`: keep exact source/body ownership, positive completion
     and read-only semantic facts in HIR. Move the provider-evidence checks and
     admitted executable records into `kagari-compiler::source::admission`.
     HIR checks source-level visibility and trait obligations against the matching
     checked environment; compiler admission owns the independent evidence and
     must not expose raw HIR tables or repeat type checking.
   - Move authored-source inspection and reload provenance into
     `kagari-compiler::source::provenance`. Move initializer evidence collection
     with admission so the compiler preserves one traversal budget for the entire
     closure and still validates evidence against the executable inventory.
   - Update `kagari-hir/Cargo.toml`: remove `kagari-contract` and dead `bincode`;
     move `serde` to `[dev-dependencies]`.
   - Migrate SDK, compiler and test consumers to the new owners. Do not add a
     HIR-to-compiler dependency or a forwarding API.
3. **Replace all compiler synthetic `DefinitionId::child(...)` calls with `ExecutableItem` and structured instance keys:**
   - `source/lower/instances.rs` (`"$resume"` → `AsyncResume { factory }`, closures and `async` blocks)
   - `source/lower/instances/locals.rs` (same-module local `fn` uses `Source(DefinitionId)`; cross-module relocated local placements keep explicit placement/origin records)
   - `source/lower/instances/statics.rs` (static initializers)
   - `source/lower/instances/coercions.rs` (callable adapters keyed with complete enclosing parent instance, entry-local `LexicalSite` without `body.span.start` fallback, receiver and applied interface)
   - `source/lower/instances/tuple_bridges.rs`, `bridge_identities.rs`,
     `interface_bridges.rs` (intrinsic bridges)
   - `source/lower/function.rs` (use lookup/direct `DefinitionId` of protocol method)
   - Update `InstanceKey`, `ConcreteFunctionIdentity`, MIR, bytecode, verification,
     disassembly and reload demand matching to use `ExecutableItem` and structured
     instance keys while keeping `BodyClassification`, source declarations
     (`DefinitionId`), artifact-local `InstanceId`, and Runtime version pinning intact.
4. **Eliminate confirmed duplicate frontend work early (low-risk efficiency wins):**
   - **Reachability-preserving impl overlap deduplication:** do NOT collapse
     impl overlap checking into a single whole-workspace error pass (mutually
     unreachable roots must not report false conflicts, and truncating at the
     first conflict per impl — e.g. recording only `A–C` when `C` overlaps both
     `A` and `B` — would drop the `B–C` conflict for a root that only reaches
     `{B, C}`). Instead, share one candidate index and pairwise overlap result
     cache (`(min(a, b), max(a, b)) -> bool`, retaining all overlapping pairs),
     and emit overlap diagnostics strictly over each module/entry's reachable
     impl set with real defining impl spans.
   - Share one workspace `Arc<AggregateCatalog>` queried through a lightweight
     `ReachableModules` filter instead of cloning a filtered catalog per file in
     `body_environments`, and eliminate duplicate full-workspace `resolve_bodies`
     / `Declarations` cloning during constant prerequisite checking.

### FA02 checkpoint — structural cleanup and authored-source inspection

Lowered and checked Native declarations now represent implementation kind without
an empty `NativeContract`. Independent provider records still carry Host policy,
ordered Native operations and concrete results, checked by the existing admission
path. The canonical `TryFrom` relationship is derived into `TraitSignature`;
`TraitDef` no longer carries an unused copy. HIR drops its unused `bincode` edge
and keeps `serde` only for development targets. `lower/identity.rs` was already
absent at the start of this checkpoint.

The compiler's [`source::provenance`](../crates/kagari-compiler/src/source/provenance.rs)
now owns the exact authored-source index used for packaging and SDK update
preparation. It still borrows the admitted HIR view and does not recheck source.
The checked-source handoff and the initializer evidence collector were subsequently
separated at the next checkpoint.

Local validation passed 18 focused tests across HIR, compiler, analyzer and SDK:
conversion role ownership/invalid shape, Native call/default checking and
provider operations/paths, exact source-package anchors, and SDK source-update
locators. Workspace Clippy, formatting, structure and diff checks passed. Full
workspace tests and backend/platform matrices remain CI-only.

### FA02 checkpoint — compiler admission, shared queries, and lexical sites

[`CheckedSourceModule`](../crates/kagari-hir/src/compile_input/program.rs) retains
source identities, checked body completion and name/type facts. The compiler's
[`CheckedCompilation`](../crates/kagari-compiler/src/source/admission.rs) owns
Native/Host record matching, independent reserved ABI checks and the closure-wide
initializer provenance budget. HIR supplies read-only visibility and trait proof
queries for the exact checked declaration. Its normal dependency tree contains
neither `kagari-contract` nor `kagari-abi`.

Aggregate views share immutable indexes while filtering candidates by their
reachable modules. The snapshot compares each eligible impl pair once and reports
all conflicts only in views that can reach both defining modules. Body queries
continue the constant prerequisite resolver and build the published binding
projection once. The compiler now derives generated lexical sites from the
non-trivia token ordinal in the authored body, with one token index per authored
body in the planner. Exact spans remain independent of the site key. The nested
async regression distinguishes the async function and closure factories from
an async block that already contains the suspending body.

Local focused validation covers Native/Host admission and proofs, source and
reload provenance, exact body ownership, reachability and overlap, constant
prerequisites, lexical sites, and nested async entry roles. The SDK retained-old-
closure update and Runtime Native storage regressions also passed. Two wider SDK
failures reproduce on exact baseline `51df0d282`: `complete_package_batch_adds_modules_and_preserves_state_and_failed_baseline`
asserts the error category for an incompatible result update;
`async_failure_provenance_contract` uses a raw snapshot without task/prelude
bindings. Reproduce with `cargo test -p kagari --features stdlib --lib --no-fail-fast -- complete_package_batch_adds_modules_and_preserves_state_and_failed_baseline async_failure_provenance_contract`.
These are existing SDK regression follow-ups, not FA02 migration failures.

### FA02 checkpoint — table applications and tuple binder scopes

Interface table applications have a distinct contract and wire record. Their
`(declaration, arguments)` payload is unchanged by that split, but a table can no
longer be passed where a callable application is required.

[`BinderOwner`](../crates/kagari-types/src/ty/binder.rs) separates authored
parameters from generated tuple-template parameters. A generated owner records
its receiving module, canonical tuple protocol, arity, and scope role. The
canonical `PartialEq`, `Eq`, and `Hash` shapes have no type arguments or associated
outputs; the exact authored protocol member distinguishes a wrapper. The table,
wrapper, and helper each own a different `T0`. Emission substitutes the wrapper
`T0` into the helper call, and substitutes the table `T0` into the table signature;
none of those steps equates the owners. Empty tuples need no generic scope.

HIR transports these owners through shared type conversion but admits authored
parameters through the same source-declaration rules as before. The Contract
checks canonical tuple table and helper shapes, MIR/KBC tie a wrapper binder to
its exact table and member, and Runtime recognizes tuple slots only from verified
records in the supplying generation. Portable binder records contain flat,
file-local module-root and member references, not synthetic declaration paths.
A well-formed reference is not evidence that the supplying program declared it.

Local tests cover a cross-module table → wrapper → helper application, substituted
parameter positions, rejection of structurally valid but wrong-role binders,
MIR/KBC round trips, retained materialization, and Runtime interface/closure
retention across generations. The bundled source-free `standard.kbc` and its
binding map were regenerated after the binder codec changed, without changing
the unpublished format identifiers. The image generator's `--check`, workspace
Clippy, `cargo fmt --all -- --check`, the structure check, and `git diff --check`
passed at this checkpoint. The full workspace test matrix remains CI-only.

**Remaining FA02 cutover:** Tuple binders now have typed owners; the helper, table,
and wrapper still use synthetic `DefinitionId`s for **placement and exact lookup**.
Those IDs are no longer binder authorities. Replace them with typed placements
alongside the remaining generated executable entries. Cut over producers,
portable records, MIR/KBC verification and retained/Runtime lookup together;
keep existing generation pins. The full-parent adapter identity, classification
mismatch, typed nested async keys, and bounded executable-instance wire cases
remain open. This checkpoint does not complete FA02.

### Validation (`FA02`)

- Verify `crates/kagari-hir/Cargo.toml` has **no direct `serde`, `bincode`, or
  `kagari-contract` dependency** in `[dependencies]` (keeping `serde` only in
  `[dev-dependencies]` for benches), and verify `cargo tree -p kagari-hir --edges normal`
  contains neither `kagari-contract` nor `kagari-abi`. Transitive `serde` is expected
  through the common identity codec, and transitive `bincode` through
  `kagari-types`' declaration codecs is allowed until FA03.
- Strengthen callable adapter coverage to distinguish two coercion sites in one
  body, two concrete `(receiver, interface)` applications of one site, and two
  distinct enclosing parent instantiations (e.g., `run<i32>` vs `run<bool>`)
  coercing the same `(receiver, interface)` at the same site. Check their selected
  signatures, `BodyClassification` parent instances and source locations; a
  portable or retained-demand lookup must not merge them. Add a negative admission
  case where both parent instances (`run<i32>` and `run<bool>`) are valid and
  present, but the adapter's `BodyClassification` parent is swapped to the other
  parent instance; verification must reject it.
- Verify `LexicalSite` stability on ordinary-function callable adapters (not only
  static initializers): adding/removing whitespace, blank lines, or comments keeps
  `LexicalSite` and the full instance key identical while updating diagnostic and
  debug spans; inserting or reordering code is not required to preserve the old
  site key.
- Cover nested async creation entries (`async fn` containing an `async` closure
  and an `async` block) to assert explicitly that `async fn` and the `async`
  closure each have their own distinct `AsyncResume` entry while the `async` block
  emits no extra factory/resume pair, with matching `BodyClassification`
  verification.
- Test flat wire decoding bounds on `PortableExecutableItem` /
  `PortableConcreteFunctionIdentity`: reject oversized node tables during
  `bincode` deserialization, forward/cyclic parent indices, and nesting depth
  exceeding the limit during reconstruction.
- Add a focused impl-overlap test where `C` overlaps both `A` and `B`: verify
  a root reaching only `{B, C}` reports `B–C`, and a root reaching only `{A}`
  reports no false overlap.
- Local gates (`check_structure`, `fmt`, workspace `clippy`, `git diff --check`).
- Focused tests: `kagari-hir`, `kagari-compiler`, `kagari-bytecode`,
  `kagari-runtime` (`reload::`, `module::`, `native::`), `kagari` (`update`,
  `authored_providers`).

---

## 4. Phase FA03 — Shared-Crate Consolidation (`kagari-base` / `kagari-types` / `kagari-exec`)

### Objective

Consolidate the 4 overlapping shared crates (`kagari-common`, `kagari-types`,
`kagari-abi`, `kagari-contract`) into 3 self-documenting, strictly layered
crates (Option A from [review.md](review.md#shared-crates-boundary-and-consolidation-review)),
eliminating the 255-line `kagari-abi` fragment, the 3 duplicate `decode_limits.rs`
files, backend declaration leaks in `kagari-types`, and module name collisions.

### Target Crate Topology

```text
kagari-base  (renamed from kagari-common; ~2.8k LOC; ALL workspace crates)
  ├── identity       (PackageId, ModuleIdentity, DefinitionId, DefinitionKind, wire)
  ├── span           (Span)
  ├── cancellation   (CancellationToken, Cancelled)
  ├── identifier     (is_identifier)
  └── decode_limits  (THE single bounded_vec / sequence preflight owner)

kagari-types (slimmed; ~6k LOC; frontend + backend; zero ABI/wire/host-path)
  ├── ty             (Ty, NominalTy, GenericParam, GenericBound, substitution, matching, inheritance)
  ├── scalar         (BuiltinType, IntegerType, error)
  ├── numeric        (Number, arithmetic, conversion)
  ├── range          (RangeKind)
  ├── surface        (builtin type specs)
  ├── visibility     (Visibility)
  ├── names          (NameNamespace — promoted out of declaration/)
  ├── variant        (VariantShape — promoted out of declaration/)
  ├── ownership      (trait_impl_orphan_error — promoted out of declaration/)
  └── language       (Protocol, LangRole, binding, comparison, requirements, adapter + minimal header DTOs)

kagari-exec  (renamed from kagari-contract + absorbs kagari-abi; BACKEND/RUNTIME ONLY)
  ├── abi            (former kagari-abi::{native, native_call, representation::ValueType, version} + semantic_representation)
  ├── declarations   (former kagari-types::declaration::{executable, host, native, path, verify, wire, requirement})
  ├── layout         (StructLayout, EnumLayout, slots)
  ├── call_contracts (former contract::callable — renamed to avoid colliding with types)
  ├── effects / exports / host / native / native_bundle / native_import / operations / statics / source
  ├── proofs         (former contract::types::proofs & verify — renamed to avoid colliding with types)
  ├── updates        (reload update evidence & demand verification)
  └── wire_ops       (former contract::{numeric, language, standard} executable helpers — renamed cleanly)
```

### Execution Logic

1. Consolidate `kagari-types/src/decode_limits.rs` and
   `kagari-contract/src/decode_limits.rs` into `kagari-common/src/decode_limits.rs`,
   then rename crate `crates/kagari-common` → `crates/kagari-base`.
2. Absorb `crates/kagari-abi` into `crates/kagari-contract/src/abi/` (merge
   `ValueType` and `semantic_representation` into `abi/representation.rs`),
   remove `crates/kagari-abi` from workspace `Cargo.toml`.
3. Move backend/host/executable declarations (`executable`, `host`, `native`,
   `path`, `verify`, `wire`, `requirement`, `NativeDeclaration`, `TypeDeclaration`)
   from `kagari-types` into `kagari-contract/src/declarations/`, including the
   declaration fingerprint and module input codecs that use `bincode`. Remove
   `bincode` from `kagari-types`' normal dependencies once those codecs move.
   Promote `NameNamespace`, `VariantShape`, and `trait_impl_orphan_error` to
   top-level modules in `kagari-types`.
4. Rename `crates/kagari-contract` → `crates/kagari-exec`, resolve top-level
   module name collisions (`callable` → `call_contracts`, `types` → `proofs` /
   `exec_types`, `language`/`numeric` → executable-specific names), and update
   all workspace `Cargo.toml` manifests and Rust imports.
5. Verify dependency graph invariants:
   - `kagari-syntax`, `kagari-source`, `kagari-package`, `kagari-format`, `fuzz`
     depend ONLY on `kagari-base` (not `kagari-types` or `kagari-exec`).
   - Pure frontend crates (`kagari-hir`, `kagari-analyzer`, `kagari-lint`, and
     later `kagari-sema`) depend on `kagari-base` + `kagari-types`, NEVER
     `kagari-exec`. (`kagari-web` embeds `kagari-runtime`/`kagari-stdlib` for
     the browser playground and is an execution consumer, not a pure frontend
     crate.)

### Validation (`FA03`)

- Verify `cargo tree --edges normal` enforces the 3-layer dependency invariants
  above and that the pure frontend dependency trees no longer contain `bincode`.
- Local gates (`check_structure`, `fmt`, workspace `clippy`, `git diff --check`).
- Focused tests across `kagari-base`, `kagari-types`, `kagari-exec`,
  `kagari-hir`, `kagari-compiler`, `kagari-bytecode`, `kagari-runtime`,
  `kagari-analyzer`, `kagari-lint`.

### Follow-up after FA03 — Replace the unmaintained artifact codec

[RustSec RUSTSEC-2025-0141](https://rustsec.org/advisories/RUSTSEC-2025-0141.html)
reports that upstream permanently stopped maintaining `bincode`. This is an
unmaintained advisory, not a reported vulnerability in `1.3.3`. FA03 moves
codec ownership without changing the encoding; replacing `bincode` is not an
FA03 acceptance gate.

Start a separate migration with one source-free `.kbc` write/load path at the
[`kagari-bytecode` artifact codec](../crates/kagari-bytecode/src/artifact.rs#L53).
Prefer [postcard](https://docs.rs/crate/postcard/1.2.0) if old artifact bytes do
not need to survive: its documented wire format and Serde support let the
existing wire records stay in place, but its variable-length integers change
the bytes. Consider [wincode](https://docs.rs/crate/wincode/0.6.3) only if
byte-for-byte compatibility is required. Its separate schema traits mean both
encoding compatibility and bounded decoding must be demonstrated, not assumed.
Defer [bitcode](https://docs.rs/bitcode/latest/bitcode/) and
[rkyv](https://docs.rs/rkyv/latest/rkyv/) unless measurements establish a need
for denser disposable caches or direct access to archived data, respectively.

Compare encode and validated load time and artifact size on the same input.
Preserve cancellation, byte and collection limits before allocation, rejection
of trailing bytes and invalid references, and verification before execution.
Use existing source-free and negative-load tests rather than a round trip alone.
If changing the encoding, invalidate affected unpublished artifacts and cached
fingerprints without adding a legacy reader; preserve the source-free fixtures
and their behavioral assertions. Inventory portable MIR, native manifests, and
canonical fingerprint inputs before expanding beyond `.kbc`.

---

## 5. Phase FA04 — Compact Per-Body HIR (`ModuleItems` + `Body`/`BodySourceMap` + 4B IDs)

### Objective

Eliminate 24-byte qualified IDs, ~160–200B `SmallVec<[24B_ID; 4]>` node bloat,
flat module-wide `HirNodes`, `"::"`-concatenated path strings, single-variant
origin shells, and standalone node identifier `String`s.

### Target Data Structures (`crates/kagari-hir/src/hir/`)

```rust
// All body/module-local handles are 4-byte Copy indices
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)] pub struct ExprId(u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)] pub struct StmtId(u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)] pub struct BlockId(u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)] pub struct PlaceId(u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)] pub struct PatId(u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)] pub struct TypeRefId(u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)] pub struct LocalId(u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)] pub struct BodyId(u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)] pub struct Symbol(u32);

/// 8-byte contiguous slice into a Body/Module flat list pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IdRange<T> {
    start: u32,
    len: u32,
    _marker: PhantomData<fn() -> T>,
}

/// Structured path segment replacing `"::"` strings and split `explicit_type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathSegment {
    pub name: Symbol,
    pub args: IdRange<TypeRefId>,
    pub bindings: IdRange<AssocBinding>, // AssocBinding { name: Symbol, ty: TypeRefId }
}

pub struct LoweredModule {
    pub source: Arc<SourceFile>,
    pub items: ModuleItems,                    // span-free semantic headers, uses/imports, attributes, generic_params, sig_types + own SymbolTable
    pub item_sources: ModuleSourceMap,         // spans for declaration headers, separated from ModuleItems for Early Cutoff
    pub items_fingerprint: [u8; 32],           // deterministic BLAKE3 over span-free ModuleItems
    /// Positional owner -> Body/BodySourceMap lookup table (stays on LoweredModule, NOT inside Body).
    pub bodies: Vec<(BodyOwner, Arc<Body>, Arc<BodySourceMap>)>,
}

/// Position-independent, span-free body IR. Contains NO file-order `FunctionId`/`BodyOwner`
/// so inserting a sibling function at the top of the file keeps `Body` byte-for-byte equal.
/// Frozen slices (`Box<[T]>`) and optional `extra` pools avoid per-body container-header
/// bloat on files with many small functions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Body {
    pub symbols: SymbolTable,            // hermetic per-body symbols (editing fn A never shifts Symbol IDs in fn B)
    pub content_hash: [u8; 32],          // deterministic BLAKE3 over span-free Body content (never RandomState hash)
    pub exprs: Box<[Expr]>,              // const assert: size_of::<Expr>() <= 40
    pub stmts: Box<[Stmt]>,              // const assert: size_of::<Stmt>() <= 32
    pub blocks: Box<[Block]>,
    pub pats: Box<[Pat]>,                // const assert: size_of::<Pat>() <= 40
    pub types: Box<[TypeRef]>,           // const assert: size_of::<TypeRef>() <= 40
    pub locals: Box<[Local]>,            // Local { name: Symbol }
    // Common flat pools indexed by IdRange<T>
    pub expr_list: Box<[ExprId]>,
    pub stmt_list: Box<[StmtId]>,
    pub type_list: Box<[TypeRefId]>,
    pub path_segments: Box<[PathSegment]>,
    /// Optional out-of-line pools for less-frequent constructs (8 bytes when None).
    pub extra: Option<Box<ExtraBodyPools>>,
    pub root: BodyRoot,                  // Block(BlockId) | Expr(ExprId)
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExtraBodyPools {
    pub places: Box<[Place]>,
    pub pat_list: Box<[PatId]>,
    pub assoc_bindings: Box<[AssocBinding]>,
    pub match_arms: Box<[MatchArm]>,
    pub field_inits: Box<[FieldInit]>,
    pub closure_params: Box<[ClosureParam]>,
}

pub struct BodySourceMap {
    pub expr_spans: Box<[Span]>,
    pub stmt_spans: Box<[Span]>,
    pub block_spans: Box<[Span]>,
    pub place_spans: Box<[Span]>,
    pub pat_spans: Box<[Span]>,
    pub type_spans: Box<[Span]>,
    pub local_spans: Box<[Span]>,
}
```

### Execution Logic

1. Replace `NodeOrigin { Source(Span) }` with plain `Span` (stored in
   `ModuleSourceMap` / `BodySourceMap`), `DeclarationOrigin { Source(FileSpan) }`
   with `FileSpan`, and `TypeMember::Named(String)` with `Symbol`.
2. Implement `SymbolTable`, `IdRange<T>`, `PathSegment`, span-free `ModuleItems`
   + `ModuleSourceMap`, and hermetic span-free `Body` (with `Box<[T]>` +
   `Option<Box<ExtraBodyPools>>` and NO `BodyOwner` field) + `BodySourceMap`.
   Add `const _: () = assert!(size_of::<Expr>() <= 40);` (and analogous
   assertions for `TypeRef`, `Stmt`, `Pat`).
3. Update `lower/` to emit:
   - Span-free module headers and signature type refs into `ModuleItems` (with
     its own `SymbolTable`) and spans into `ModuleSourceMap`;
   - Each function/const/static body into its own hermetic `Body` (with its own
     `SymbolTable` and deterministic BLAKE3 `content_hash`) + `BodySourceMap`,
     recording `(BodyOwner, Arc<Body>, Arc<BodySourceMap>)` on `LoweredModule`,
     and lowering all paths (`m::run`, `Pair<i32>::make`, `identity::<i32>`,
     `<T as Trait>::Item<U>`) into structured `IdRange<PathSegment>` (eliminating
     `"::"` string splitting).
4. Replace cross-module positional `SourceDeclRef(FileId, FunctionId(u32))`
   references in `ModuleGraph`/`ResolvedName` with stable `DefinitionId` so
   inserting declarations in one module never shifts bindings in another.
5. **Cross-body/cross-version safety for 4-byte IDs:** keep bare 4-byte
   `ExprId(u32)` **internal to a single `Body`** for compact storage and O(1)
   internal indexing — do NOT expose bare unowned `ExprId`s on public
   cross-body APIs where `b_view.expr(id_from_a)` could silently read `b()`'s
   node 0. Public and cross-body APIs MUST either use view-bound traversal or
   a lightweight owner-tagged handle (`BodyNode<ExprId>` carrying a body token
   checked on lookup). Additionally, because `Arc<Body>` may be shared across
   whitespace edits, `BodySourceMap` MUST always be paired through the active
   snapshot's exact `(FileId, Revision, ModuleIdentity)` — never treat
   `Arc::ptr_eq(&body)` as proof of identical source spans.
6. Update `resolver`, `typeck`, `kagari-analyzer`, `kagari-lint`, and
   `kagari-compiler` (`elaborate`, `lower`) to use internal bare IDs within one
   body and owner-checked handles / view-bound traversal across bodies.

### Validation (`FA04`)

- Compile-time node size assertions pass (`Expr <= 40B`, `TypeRef <= 40B`,
  `Stmt <= 32B`, `Pat <= 40B`).
- Run `hir_memory` benchmark before and after FA04, explicitly measuring **both
  total allocation count and retained heap memory**, including a
  **many-small-functions** workload to confirm per-body containers do not
  regress small-function memory/allocation budgets.
- Local gates (`check_structure`, `fmt`, workspace `clippy`, `git diff --check`).
- Focused tests: `kagari-hir` (lowering, paths, generics, closures, patterns,
  typeck), `kagari-analyzer`, `kagari-lint`, `kagari-compiler` (`elaborate`,
  `lower`).

---

## 6. Phase FA05 — Unified `Ty` (`TypeFlags`), Split Semantic Tables & `kagari-sema` Extraction

### Objective

Unify `kagari_hir::types::TypeId` and `kagari_types::ty::Ty` into one compact
`Ty` with `TypeFlags`, split the 26-field `TypeTable` into signature contracts +
one shared zero-copy `AggregateCatalog` + dense per-body `BodyCheckResult`,
establish a strict DAG between name resolution and semantic checking, and
extract **`kagari-sema`**.

### Target Data Structures

#### 1. Unified `Ty` (`crates/kagari-types/src/ty.rs`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TypeFlags(u16);
// Bits: HAS_INFER, HAS_ERROR, HAS_PARAM, HAS_SELF, HAS_PROJECTION

#[derive(Clone)]
pub struct Ty(Arc<TyData>);

struct TyData {
    hash: u64,        // process-local RandomState; O(1) Hash & fast Eq rejection
    flags: TypeFlags, // O(1) is_concrete(), has_infer(), has_error(), has_projection()
    kind: TyKind,     // single canonical enum (includes Infer(u32) and Error; rejected at CheckedProgram/wire boundary via flags)
}
```
- `size_of::<Ty>() == 8`, `size_of::<Option<Ty>>() == 8`.
- `ty.is_concrete()` is O(1) (`!flags.intersects(HAS_INFER | HAS_ERROR | HAS_PARAM | HAS_SELF | HAS_PROJECTION)`).
- Wire serialization (`kagari-exec` / `kagari-types` wire) rejects `HAS_INFER | HAS_ERROR`
  in O(1) before encoding.

#### 2. Split Semantic Tables (`crates/kagari-sema/src/`)

```rust
/// Item-relative diagnostic anchor projected to `Span` via `ModuleSourceMap` at presentation time.
/// Prevents blank-line edits from leaving stale diagnostic spans inside cached `ModuleSignatures`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemAnchor {
    Function(FunctionId),
    Const(ConstId),
    Static(StaticId),
    Struct(StructId),
    Enum(EnumId),
    Trait(TraitId),
    Impl(ImplId),
    TypeAlias(TypeAliasId),
    SigTypeRef(TypeRefId),
    ModuleRoot,
}

/// Module-level checked declaration signatures (zero body maps, span-free diagnostics).
pub struct ModuleSignatures {
    pub functions: Vec<FnSignature>,                // dense indexed by FunctionId
    pub statics: Vec<Ty>,                           // dense indexed by StaticId
    pub consts: Vec<ConstSignature>,                // dense indexed by ConstId
    pub sig_type_refs: Vec<ResolvedTypeRef>,        // dense indexed by ModuleItems::sig_types
    pub diagnostics: SmallVec<[ItemDiagnostic; 4]>, // anchored by ItemAnchor, projected via ModuleSourceMap
}

/// Workspace-wide aggregate catalog shared via Arc (NEVER cloned per module).
/// Queries accept `&ReachableModules` to filter visible impls/traits with zero copy.
pub struct AggregateCatalog { ... }

/// Narrow read-only borrowing query boundary consumed by `typeck`/`body_check`.
/// Borrows from the current semantic context in FA05/FA06 without forcing per-call
/// `Arc` allocations; a future dep-graph / Salsa database plugs in underneath.
pub trait SemaQueries {
    fn fn_signature(&self, id: &DefinitionId) -> Option<&FnSignature>;
    fn struct_signature(&self, id: &DefinitionId) -> Option<&StructSignature>;
    fn enum_signature(&self, id: &DefinitionId) -> Option<&EnumSignature>;
    fn trait_signature(&self, id: &DefinitionId) -> Option<&TraitSignature>;
    fn const_value(&self, id: &DefinitionId) -> Option<&ScalarValue>;
    fn visit_trait_impls(
        &self,
        trait_id: &DefinitionId,
        module: &ModuleIdentity,
        visit: &mut impl FnMut(&ImplSignature),
    );
    fn visit_inherent_methods(
        &self,
        type_id: &DefinitionId,
        module: &ModuleIdentity,
        visit: &mut impl FnMut(&InherentMethodSignature),
    );
}

/// Body-relative diagnostic anchor projected to `Span` via `BodySourceMap` at presentation time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyAnchor {
    Expr(ExprId),
    Stmt(StmtId),
    Pat(PatId),
    TypeRef(TypeRefId),
    Local(LocalId),
    BodyRoot,
}

/// Per-body type checking and resolution result (replaces the body half of TypeTable + ResolvedNames).
/// Span-free so whitespace/comment edits preserve cached results (Early Cutoff).
pub struct BodyCheckResult {
    pub expr_types: Vec<Ty>,                        // dense indexed by ExprId
    pub local_types: Vec<Ty>,                       // dense indexed by LocalId
    pub pat_types: Vec<Ty>,                         // dense indexed by PatId
    pub expr_resolutions: Vec<Option<ResolvedName>>,
    pub selections: FxHashMap<ExprId, SelectedOp>,  // Call | Field | StructInit | EnumCtor | Iteration | Propagation | ProtocolReceiver | AssociatedConst | Scalar
    pub coercions: FxHashMap<ExprId, Coercion>,     // Interface | Callable
    pub pat_facts: FxHashMap<PatId, PatFact>,       // Scalar | Range | Slots | Fields | Variant
    pub closure_captures: FxHashMap<ExprId, Box<[Capture]>>,
    pub diagnostics: SmallVec<[BodyDiagnostic; 4]>, // anchored by BodyAnchor, not byte Span
    pub is_valid: bool,
}
```

### Execution Logic

1. Upgrade `kagari_types::ty::Ty` to `Arc<TyData>` + `TypeFlags` + `Infer`/`Error`
   variants; remove the duplicate `kagari_hir::types::TypeId` and
   `types/semantic.rs` lowering/raising conversion layer (keep diagnostic binder
   names in `GenericParam` metadata on declaration headers rather than duplicating
   the entire `Ty` tree).
2. Move `imports/{types,functions,statics,constants}.rs` and `ImportedTypes` out
   of `imports/` and `Declarations` into the signature/semantic stage so the
   lower layer `{hir, lower, nameres, resolver, def_map}` has **zero** imports
   from `{signatures, aggregates, language, typeck, analysis, program}`.
3. Replace the monolithic 26-field `TypeTable` with `ModuleSignatures` +
   zero-copy `AggregateCatalog` (taking `&ReachableModules` instead of
   `aggregates.for_module(...)` clones) + per-body span-free `BodyCheckResult`
   (with `BodyAnchor`-anchored diagnostics). Route `typeck`/`body_check`
   external lookups through `SemaQueries` keyed by `DefinitionId`.
   Replace `body_environments` full-workspace constant re-checking with one
   topological `CheckedConstants` pass over actual constant bodies.
4. Create new workspace crate `crates/kagari-sema` and move the upper semantic
   layer (`signatures`, `aggregates`, `language`, `builtin`, `typeck`, `analysis`,
   `program`) into it.
   - `kagari-hir` (~10k LOC): depends ONLY on `kagari-base`, `kagari-syntax`,
     `kagari-source`, `kagari-types`.
   - `kagari-sema` (~25–30k LOC): depends on `kagari-base`, `kagari-source`,
     `kagari-syntax`, `kagari-types`, `kagari-hir` (ZERO `kagari-exec`).
   - Update `kagari-analyzer`, `kagari-lint`, `kagari-compiler`, `kagari` to
     depend on `kagari-hir` + `kagari-sema`.

### Validation (`FA05`)

- Verify `cargo tree -p kagari-hir` has no `kagari-sema` or `kagari-exec`
  dependency, and `cargo tree -p kagari-sema` has no `kagari-exec` dependency.
- Local gates (`check_structure`, `fmt`, workspace `clippy`, `git diff --check`).
- Focused tests across `kagari-types`, `kagari-hir`, `kagari-sema`,
  `kagari-compiler`, `kagari-analyzer`, `kagari-lint`.

---

## 7. Phase FA06 — Unified `SemanticDb` / `ProjectView` API, 3-Tier Cache & Downstream Cleanup

### Objective

Flatten the 15+ nested stage wrappers into one ergonomic read-only view API
(`SemanticDb` → `ProjectView` → `ModuleView` → `BodyView`), add lightweight
3-tier incremental caching (without Salsa), collapse `kagari-analyzer`'s 6
query adapters into 1, and close remaining surviving items in [review.md](review.md).

### Target Public API (`crates/kagari-sema/src/db.rs`)

```rust
pub struct SemanticDb {
    limits: AnalysisLimits,
    /// Tier 1a: physical parse cache keyed by `(FileId, Revision, ParseLimits)` (independent of logical module binding).
    parsed: FxHashMap<(FileId, Revision, ParseLimits), Arc<Parse>>,
    /// Tier 1b: logical lowered module cache keyed by `(FileId, Revision, ModuleIdentity, ParseLimits)`.
    /// Including `ModuleIdentity` ensures `SourceSnapshot::project_modules` rebinding the same
    /// physical `(FileId, Revision)` from `pkg_a::m` to `pkg_b::m` never returns the wrong module owner.
    lowered: FxHashMap<(FileId, Revision, ModuleIdentity, ParseLimits), Arc<LoweredModule>>,
    /// Tier 2a: workspace semantic import relations, declaration signatures & aggregates cache.
    /// Keyed by `(all_(ModuleIdentity, items_fingerprint), package_env_fingerprint, max_semantic_diagnostics)`.
    /// Stores span-free, revision-independent semantic facts ONLY; never serves a cached `ModuleGraph`
    /// carrying stale `Revision`s or byte `Span`s into a new `SourceSnapshot`.
    workspace_sigs: Option<CachedWorkspaceSignatures>,
    /// Tier 2b: checked scalar constants cache, SEPARATE from Tier 2a!
    /// Keyed by `(tier_2a_fingerprint, all_const_body_content_hashes, const_limits)` so
    /// changing `const LIMIT: i32 = 10` to `20` ALWAYS invalidates constants and dependent bodies.
    constants: Option<CachedConstants>,
    /// Tier 3: per-body typecheck cache keyed by stable
    /// `(tier_2a_fingerprint, tier_2b_fingerprint, DefinitionId, body_content_hash, const_limits, max_semantic_diagnostics)`.
    /// Prefer conservative recomputation over ever serving stale values or stale diagnostic spans.
    bodies: FxHashMap<BodyCacheKey, Arc<BodyCheckResult>>,
}

impl SemanticDb {
    pub fn snapshot(&mut self, sources: SourceSnapshot) -> ProjectView;
}

impl ProjectView {
    pub fn module(&self, file: FileId) -> Option<ModuleView<'_>>;
    pub fn package_modules(&self, pkg: &PackageId) -> impl Iterator<Item = ModuleView<'_>>;
    pub fn diagnostics(&self, file: FileId, cancel: &CancellationToken) -> Result<Vec<Diagnostic>, Cancelled>;
    pub fn check_program(&self, root: FileId, cancel: &CancellationToken) -> Result<CheckedProgram, ProgramCheckError>;
}

impl ModuleView<'_> {
    pub fn identity(&self) -> &ModuleIdentity;
    pub fn source(&self) -> &SourceFile;
    pub fn items(&self) -> &ModuleItems;
    pub fn signatures(&self, cancel: &CancellationToken) -> Result<&ModuleSignatures, Cancelled>;
    pub fn body(&self, owner: &DefinitionId, cancel: &CancellationToken) -> Result<Option<BodyView<'_>>, Cancelled>;
}

/// Public body handle: accepts owner-qualified `BodyNode<ExprId>` (or provides view-bound
/// traversal) so passing an expression handle from `a()` into `b_view` cannot silently read
/// `b()`'s slot 0. `expr_span` always reads this snapshot's exact `BodySourceMap`.
impl BodyView<'_> {
    pub fn root(&self) -> BodyRootHandle;
    pub fn expr(&self, id: BodyNode<ExprId>) -> Option<&Expr>;
    pub fn expr_span(&self, id: BodyNode<ExprId>) -> Option<Span>;
    pub fn expr_type(&self, id: BodyNode<ExprId>) -> Option<&Ty>;
    pub fn selection(&self, id: BodyNode<ExprId>) -> Option<&SelectedOp>;
    pub fn resolution(&self, id: BodyNode<ExprId>) -> Option<ResolvedName>;
}
```

### Target Analysis Flow (End-to-End)

```text
SourceSnapshot
  └─► Stage 0 (Tier-1a on FileId+Revision+ParseLimits -> Arc<Parse>;
               Tier-1b on FileId+Revision+ModuleIdentity+ParseLimits -> Arc<LoweredModule>)
        └─► Stage 1 & 2a (Tier-2a on (ModuleIdentity, items_fingerprint) + PackageEnvironment + Limits):
              span-free/revision-free import relations + DefMap (8B DefinitionId)
              -> ModuleSignatures (ItemAnchor diagnostics) + single Arc<AggregateCatalog>
              -> protocol/orphan checks + shared pairwise impl-overlap cache (diagnosed per reachable set)
              └─► Stage 2b (Tier-2b on Tier-2a + all const Body::content_hash + ConstLimits):
                    topological CheckedConstants
                    └─► Stage 3 (Tier-3 cache on Tier-2a + Tier-2b + DefinitionId + content_hash, via SemaQueries):
                          Per-body lexical resolve + typecheck -> Arc<BodyCheckResult> (BodyAnchor diagnostics)
                            ├──► Editor/LSP: ProjectView / ModuleView / BodyView (owner-checked BodyNode handles; active snapshot SourceMaps)
                            ├──► Lint:       ProjectView::package_modules(root_pkg)
                            └──► Compiler:   ProjectView::check_program(root) -> CheckedProgram
                                               └─► kagari-compiler::admission (+ kagari-exec + ExecutableItem)
                                                     -> elaborate -> instances/layouts -> mir_lower -> kagari-mir
```

### Execution Logic

1. Implement `SemanticDb`, `ProjectView`, `ModuleView`, `BodyView` (with
   owner-qualified `BodyNode<T>` / view-bound traversal) and the tiered cache
   (with bounded LRU/eviction so retained old snapshots stay valid without
   unbounded cache growth). Split physical parse reuse from logical
   `ModuleIdentity`-keyed lowering; keep Tier-2a strictly free of stale
   `SourceFile` revisions and byte spans; explicitly include
   `PackageEnvironment` (aliases + prelude), `AnalysisLimits`, and all `const`
   body hashes in their owning cache keys; project `ItemAnchor` and `BodyAnchor`
   diagnostics through the active snapshot's `ModuleSourceMap`/`BodySourceMap`
   on presentation.
2. Remove superseded wrappers (`DeclaredAnalysis`, `DeclarationRecord`,
   `FileDeclarations`, `DeclarationSnapshot`, `PreparedSignatures`,
   `SignatureRecord`, `FileSignatures`, `SignatureSnapshot`, `FileAnalysis`,
   `FunctionAnalysis`, `AnalysisSnapshot`) and move all remaining orchestration
   out of `lib.rs` into `db/`.
3. Collapse `kagari-analyzer`'s 6 `AnalyzerQueries` implementations into 1
   unified query adapter over `ProjectView`/`ModuleView`/`BodyView`.
4. Simplify `kagari-lint` to iterate `project.package_modules(root_pkg)` directly.
5. Close surviving small review items if still applicable (`P2: Protocol
   adaptation escapes search context` in `review.md`, `P3: test-only bridges`,
   `CheckedProgram::source_function` O(1) lookup).
6. Update [docs/architecture/hir.md](architecture/hir.md),
   [docs/architecture/hir-flow.md](architecture/hir-flow.md),
   [docs/architecture.md](architecture.md), and remove completed entries from
   [docs/review.md](review.md) and [docs/hir-model-review.md](hir-model-review.md);
   then remove this plan upon full acceptance.

### Validation (`FA06`)

- Unit tests verifying cache invalidation soundness, projection safety and Early Cutoff invariants:
  - **Same physical `(FileId, Revision)` rebound from `pkg_a::m` to `pkg_b::m`**
    via `SourceSnapshot::project_modules` reuses physical parse safely while
    producing distinct logical `LoweredModule`, `ModuleIdentity`, `DefinitionId`
    and import resolution (never leaking `pkg_a::m` into `pkg_b::m`).
  - Passing a `BodyNode<ExprId>` from `a()` into `b_view` is rejected (`None`),
    never silently reading `b()`'s slot 0.
  - Editing inside a non-`const` function body hits Tier 2a & 2b and recomputes
    only the edited `DefinitionId`.
  - Editing `const LIMIT: i32 = 10` to `20` hits Tier 2a (`WorkspaceSignatures`),
    invalidates Tier 2b (`CheckedConstants`), and recomputes dependent bodies
    with the new value.
  - Changing `PackageEnvironment` (alias/prelude) or `AnalysisLimits`
    invalidates the affected cache tiers.
  - Adding a blank line at the top of a file preserves `Body::content_hash`,
    hits Tier 2a/2b/3, and projects BOTH signature (`ItemAnchor`) and body
    (`BodyAnchor`) diagnostics to the active snapshot's shifted spans (never
    reusing old `BodySourceMap` via `Arc::ptr_eq(&body)`).
  - Adding a new identifier in function A does not change function B's hermetic
    `Body` or `Body::content_hash`.
  - Inserting an unrelated function at the top of a file preserves existing
    sibling functions' `DefinitionId`, `Body` equality, and `Body::content_hash`
    (v1 intentionally allows coarse Tier-3 recomputation when workspace
    declarations change, since new declarations can legitimately affect name
    resolution).
  - Editing a signature invalidates Tier 2a/2b and affected bodies while old
    retained snapshots remain valid.
- **End-to-end performance & memory comparison** on the same multi-module
  project workload measuring: (a) cold full analysis wall time, (b) single-function
  body edit query time, and (c) retained memory with an old snapshot kept alive
  (cache-hit counters alone do not substitute for wall-time/memory measurements).
- Local gates (`check_structure`, `fmt`, workspace `clippy`, `git diff --check`).
- Focused tests across `kagari-hir`, `kagari-sema`, `kagari-analyzer`,
  `kagari-lint`, `kagari-compiler`, `kagari` SDK.

---

## 8. Post-FA06 Follow-Up: On-Disk Red-Green Incremental Cache (Deferred)

**Scope boundary:** This section is an explicit **post-FA06 follow-up**, not
part of `FA01`–`FA06` delivery. It documents how the invariants preserved in
`FA04`–`FA06` plug into a lightweight (~500-LOC) on-disk red-green incremental
compilation cache modeled on pinned Rust (`5f4effd5795`:
[`DepGraph` / `QuerySideEffect`](https://github.com/rust-lang/rust/blob/5f4effd5795/compiler/rustc_middle/src/dep_graph/graph.rs#L34-L100),
[`OnDiskCache`](https://github.com/rust-lang/rust/blob/5f4effd5795/compiler/rustc_middle/src/query/on_disk_cache.rs#L54-L74),
and selective [`cache_on_disk`](https://github.com/rust-lang/rust/blob/5f4effd5795/compiler/rustc_middle/src/queries.rs#L733-L735)).

### Target Granularity Sweet Spot

Disk caching carries fixed I/O, serialization and dependency-graph overhead, so
granularity stops at per-declaration / per-compiled-instance level:

- **L1 — Package:** reuse whole `.kbc` products for unchanged dependency packages.
- **L2 — Module / File:** fingerprint span-free `ModuleItems` and `ModuleSignatures`.
- **L3 — Per-`DefinitionId` Body (primary fine-grained target):** cache
  `BodyCheckResult(DefinitionId)` (including `BodyAnchor`-anchored diagnostics
  re-projected through the current `BodySourceMap` on cache hits) and per-body
  MIR.
- **L4 — Per-`CompiledInstanceKey` Instance:** cache lowered bytecode / Cranelift
  machine code keyed by the structured `ConcreteFunctionIdentity` (explicitly
  carrying concrete generic type arguments — and complete enclosing parent
  instances for callable adapters — so `id<i32>` vs `id<bool>` and adapters from
  distinct parent instantiations never collide).
- **Never L5 (per-`ExprId` / per-trait-goal on disk):** recomputing inside one
  function body is far cheaper than serializing and tracking expression-level
  dependency edges.

### Lightweight Red-Green Data Model

```rust
/// Concrete monomorphized compilation key (aligned with `ConcreteFunctionIdentity`,
/// including parent-instance-scoped callable adapter keys).
pub type CompiledInstanceKey = ConcreteFunctionIdentity;

/// Cross-process stable query key (zero local table IDs or file-order indices).
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DepKey {
    FileText(ModuleIdentity),
    PackageScope(PackageId),
    ModuleItems(ModuleIdentity),
    ModuleGraph,
    FnSig(DefinitionId),
    StructSig(DefinitionId),
    EnumSig(DefinitionId),
    TraitSig(DefinitionId),
    TraitImpls(DefinitionId),
    ConstVal(DefinitionId),
    // Selected disk-cached blobs (high compute cost):
    CheckBody(DefinitionId),
    MirBody(CompiledInstanceKey),
    CompiledUnit(CompiledInstanceKey),
}

#[derive(Serialize, Deserialize)]
pub struct DepEntry {
    pub fingerprint: [u8; 16],    // deterministic 128-bit BLAKE3 (never RandomState)
    pub deps: Vec<u32>,           // upstream DepEntry indices recorded via SemaQueries
    pub blob: Option<(u64, u32)>, // (offset, len) inside blobs.bin
}
```

On-disk layout (disposable cache directory):

```text
.kagari-cache/
├── dep_graph.bin   // header (compiler/ABI version, limits, options, target) + Vec<(DepKey, DepEntry)>
└── blobs.bin       // serialized CheckBody / MirBody / CompiledUnit payloads (lazy mmap/pread decode)
```

### Verification and Invalidation Algorithm

Plugged underneath `SemanticDb` via `SemaQueries` with a per-thread read stack
(`dep_stack: Vec<Vec<u32>>`):

1. **Negative-query soundness prerequisite:** every trait/method lookup —
   including a *failed* lookup ("no visible impl found") — MUST record a
   dependency edge on the queried candidate set (e.g., `TraitImpls(trait_id)`
   or `InherentMethods(type_id)`). Otherwise, adding a newly visible `impl`
   would fail to invalidate a previously cached error result.
2. `try_mark_green(key)` inspects the previous `dep_graph.bin` entry for `key`:
   - Leaf inputs (`FileText`, `PackageScope`) compare current BLAKE3 hashes
     directly.
   - Non-leaf dependencies recursively verify; if an upstream turns `Red`,
     recompute it and compare its new 128-bit BLAKE3 `fingerprint` against the
     previous one — if equal (**Early Cutoff**), treat that edge as unchanged.
   - If all upstream edges remain effectively unchanged, mark `key` `Green` and
     lazily decode its blob from `blobs.bin` (re-emitting cached
     `BodyAnchor` diagnostics mapped to current `BodySourceMap` spans).
3. If `key` turns `Red`, push a fresh read recorder, execute the pure query,
   hash its canonical output with BLAKE3, record the new `DepEntry`, and queue
   selected outputs (`CheckBody`, `MirBody`, `CompiledUnit`) for persistence.

### Required Engineering Guardrails

1. **Cache salt:** bind compiler version, ABI version, `AnalysisLimits`,
   `MirLoweringOptions` and codegen target triple into the `dep_graph.bin`
   header; any mismatch invalidates and rebuilds cleanly.
2. **Atomic commit and disposable fallback:** write `.tmp` files and atomically
   rename; any corruption or truncation silently falls back to a cold rebuild.
3. **Active-only GC:** emit only entries and blobs reachable in the current
   build when writing the next cache generation so deleted functions do not
   accumulate stale blobs.
4. **Self-verification mode (`verify_incremental`, like `rustc -Z incremental-verify-ich`):**
   in tests/CI, recompute `Green` hits and assert
   `recomputed_fingerprint == cached_fingerprint` to catch missing dependency
   edges or nondeterministic hashing immediately.
