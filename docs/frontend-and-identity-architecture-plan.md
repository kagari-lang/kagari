# Frontend, Identity and Shared-Crate Architecture Plan

Status: FA01–FA06 implementation and scoped local acceptance complete. Full
workspace and exhaustive feature/backend/platform acceptance remain pending CI.
Retain this ledger until full acceptance; the roadmap owns deferred work and
existing test failures are recorded at their checkpoints.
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
2. **Compiler/HIR boundary and typed executable keys (`FA02`):** separates compiler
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
[ModuleIdentity](../crates/kagari-base/src/identity.rs)). Retire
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

The [context-free name](../crates/kagari-base/src/identity/definition.rs)
replaces `DefinitionPath` in authoring, lookups, diagnostics and built-in names.
`ModuleIdentity` replaces `ModuleHandle` in the graph, compiler, and provider
boundaries. The namespace catalog owns lexical prefixes and exact source keys;
admitted body keys identify the analysis that produced their facts. Neither
source nor body lookup uses a definition-table number to establish ownership.

At this checkpoint, the [wire module](../crates/kagari-base/src/identity/wire.rs)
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

## 3. Phase FA02 — Compiler/HIR Boundary and Executable Identity

### FA02 completion

- **Source boundary:** HIR keeps checked declaration/body ownership and semantic
  queries. Compiler admission matches independent Native/Host evidence and owns
  packaging, authored-source and initializer evidence. HIR has no normal dependency
  on `kagari-contract` or `kagari-abi`. Authored Native items carry only their
  implementation kind; the canonical conversion role is derived in `TraitSignature`.
- **Shared analysis:** reachable module views share immutable aggregate indexes.
  Eligible impl pairs are checked once, with every conflict projected only to roots
  reaching both definitions. Body queries continue constant prerequisite resolution
  and build the published binding projection once. No speedup is claimed without
  measurements.
- **Executable keys:** the `ExecutableItem` sketch became
  [`ConcreteFunctionIdentity` with `GeneratedEntry`](../crates/kagari-exec/src/exec_types.rs).
  Authored callables and statics use real declarations; generated roles use a
  receiving module root and a typed payload. This follows the separation between
  `DefId` and [`InstanceKind` in rustc (5f4effd5795)](https://github.com/rust-lang/rust/blob/5f4effd5795/compiler/rustc_middle/src/ty/instance.rs#L60),
  not its session ownership: Kagari keys cross source-free artifacts and Runtime
  generations. A single instance key carries the complete lexical parent rather
  than splitting item and application trees. `BodyClassification` and origin records
  remain independent evidence; function/table keys do not authorize execution.
  The lasting contract is in [architecture](architecture.md#executable-identity).
- **Portable products:** MIR and KBC share bounded flat executable keys, typed
  bridge table applications, and file-local declaration references. Verification
  checks exact parents, roles, suppliers, table/member routes and binder scopes.
  The standard image and binding map were regenerated without changing ABI/format
  identifiers or replacing `bincode`. Rebuild older disposable MIR/KBC products.

### Local acceptance

Focused tests sampled the HIR/compile boundary (reachable impl overlaps and constant
prerequisites), portable contracts (depth/count/index checks, nested async roles,
adapter sites/concrete parents and applications, exact initializer slots, relocated
locals, and tuple table/wrapper/helper routes), and execution (source-free Native/Host,
retained closures and bridge materialization in the supplying module). The standard
image check, structure check, Rust and changed fixture formatting, workspace
all-target Clippy, and `git diff --check` passed. Full-workspace tests and exhaustive
platform/feature matrices remain CI-only.

Two wider SDK regressions were independently reproduced at baseline `51df0d282`:
`complete_package_batch_adds_modules_and_preserves_state_and_failed_baseline` asserts
the error category for an incompatible result update, and
`async_failure_provenance_contract` sets up a snapshot without task/prelude bindings.
They are not FA02 migration failures. Reproduce with
`cargo test -p kagari --features stdlib --lib --no-fail-fast -- complete_package_batch_adds_modules_and_preserves_state_and_failed_baseline async_failure_provenance_contract`.

---

## 4. Phase FA03 — Shared-Crate Consolidation (`kagari-base` / `kagari-types` / `kagari-exec`)

### Objective

Consolidate the 4 overlapping shared crates (`kagari-common`, `kagari-types`,
`kagari-abi`, `kagari-contract`) into 3 self-documenting, strictly layered
crates (Option A from [review.md](review.md#shared-crates-boundary-and-consolidation-review)),
while fixing three concrete boundary defects left behind after FA02:

1. **`kagari-types` mixes source semantics with executable/Host contracts:**
   `FnDecl`, `TypeDef`, `FieldDef`, and `TraitDef` carry both language
   signatures and execution/installation fields (`CallableImplementation::Native(DefinitionId)`,
   `HostCallPolicy`, `HostTypePolicy`, `HostFieldPolicy`, `MethodPolicy`,
   `NativeStorageLayout`). HIR fills placeholder binding IDs and deny-all Host
   policies, Compiler admission copies provider policies onto HIR expectations
   just to compare signatures, and Runtime catalog preparation clones checked
   source records to inject temporary placeholder policies for shape validation.
   Meanwhile, `kagari-types` drags `WireType`, declaration wire codecs, and
   `bincode` into every pure frontend crate.
2. **Bounded decoding is duplicated across three crates:** `kagari-common`,
   `kagari-types`, and `kagari-contract` each maintain a `decode_limits.rs`
   implementing the same length-preflight mechanism. Unify the generic
   preflight primitives in `kagari-base` while keeping artifact-specific limits
   and reserved wire types in `kagari-exec`.
3. **`kagari-abi` adds crate fragmentation without isolation:** every workspace
   crate depending on the 255-line `kagari-abi` crate already depends on
   `kagari-contract`, while `ValueType` and `semantic_representation` are split
   across two crates. Absorb `kagari-abi` into `kagari-exec::abi`.

### Prior art and ownership

[Rust 1.91.0's `rustc_type_ir`](https://github.com/rust-lang/rust/blob/f8297e351a40c1439a467bbbb6879088047f50b3/compiler/rustc_type_ir/src/ty_kind.rs#L77)
separates generic type vocabulary from the storage and query context supplied by
[`rustc_middle`](https://github.com/rust-lang/rust/blob/f8297e351a40c1439a467bbbb6879088047f50b3/compiler/rustc_middle/src/ty/context.rs#L90).
Its [ABI query](https://github.com/rust-lang/rust/blob/f8297e351a40c1439a467bbbb6879088047f50b3/compiler/rustc_ty_utils/src/abi.rs#L527)
combines semantic signatures with physical layout and target rules downstream.
FA03 follows that ownership direction, not the interner or crate topology: Kagari
must validate carried contracts and bound decoders without source queries, and its
physical ABI has no independent consumer within the workspace.

### Semantic vs Executable Declaration Split

FA03 is a data-model boundary split, not a crate rename alone. Separate
policy-free semantic declarations from complete executable contracts before
renaming crates:

| Concept | Stays in `kagari-types` (policy-free source semantics) | Moves to `kagari-exec` (complete execution contracts) |
| --- | --- | --- |
| Callable target | `CallableKind::{Required, Script, Native}` (no binding ID) | `CallableImplementation::{Required, Script, Native(DefinitionId)}` |
| Function header | Policy-free semantic `FnDecl` (`FnSignatureCore` + `kind: CallableKind`, no policies or binding ID) | Executable function record (`FnSignatureCore` + `implementation`, `host_policy: Option<HostCallPolicy>`, `method_policy: MethodPolicy`); **derive `kind(&self) -> CallableKind` from `implementation`** instead of storing two tags that can disagree |
| Type header | Policy-free semantic `TypeDef` / `FieldDef` with `TypeKind::{Struct, Enum, Native(NativeTypeConstructor), NativeStorage, Host}` (no `HostTypePolicy` or `NativeStorageLayout`) | Executable type contract attaching `HostTypePolicy`, `HostFieldPolicy`, and `NativeStorageLayout` |
| Trait & provider records | Policy-free `TraitDef` (semantic method headers + `ConversionAdapter`) | `NativeDeclaration`, `TypeDeclaration`, `ExecutableModule`, `HostPathDeclaration` |

Invariants that MUST NOT be weakened when removing placeholders:

1. **Exact binding identity on authored Native admission:** previously,
   comparing `native.function == expected` implicitly checked
   `native.function.implementation == CallableImplementation::Native(id.clone())`
   because HIR populated `expected.implementation` with `id`. Once HIR omits
   binding IDs, both
   [source_registration.rs](../crates/kagari-compiler/src/source/admission/source_registration.rs)
   (`match_callables`) and
   [installation/source.rs](https://github.com/kagari-lang/kagari/blob/3ec22ca256bcc0a7aab795bc7755d873eb7f3923/crates/kagari-runtime/src/native/installation/source.rs)
   (`seal_bindings`) MUST explicitly check
   `native.function.implementation == CallableImplementation::Native(id.clone())`
   for authored local Native declarations so another function with an identical
   signature cannot substitute for `id`. Conversely, inherited trait default
   methods may legitimately point to the originating trait method's
   `DefinitionId`, so do **not** impose a global `declaration == binding_id`
   invariant across all executable records. Keep the existing Compiler
   admission sequence: check exact binding target + declared semantic
   signature → prove `callable_requirements` and `concrete_result` against the
   declared signature → normalize the signature and re-run
   `validate_native_records` if normalization changes the function record.
2. **Runtime catalog lifecycle, sealing handoff, and storage layout derivation:**
   - **Pre-seal authoring catalog (`DeclarationCatalog` before sealing):**
     holds policy-free semantic types, traits, impls, and native signatures
     (populated either from HIR `project_provider_modules` or from verified
     source-free images via `verified_provider.rs` without HIR). Authoring
     shape validation runs here on semantic records only, and SDK pre-seal
     queries (`type_reference`, trait/impl/target lookup) read these semantic
     records.
   - **Sealing (`NativeInstallation::seal_checked_source`):** pairs checked
     semantic records with `NativeStorageRegistrations` (`seal_native_storage`),
     `HostRegistrations` (`seal_host`), and configured
     `(NativeDeclaration, PendingBinding)` entries (`seal_bindings`, checking
     exact binding ID, semantic signature agreement, and real Host/Method
     policies) to assemble complete executable records (`ExecutableModule`,
     sealed registry catalog). Linked application, path, and callable-contract
     proofs (`validate_contracts`, `metadata.prepare`, `host_types`) MUST
     complete **before invoking any adapter factory (`target.binding.prepare`)**.
   - **Independent `NativeStorageLayout` expectation:** do not collapse all
     non-constructor Native types into a single undifferentiated `NativeOpaque`
     tag and then trust the registered `storage.layout()` as the expected value.
     In `kagari-exec` / `kagari-runtime`, independently derive the expected
     `NativeStorageLayout` from canonical `DefinitionId` (`Future`, `Task`,
     `TaskScope` vs ordinary `Opaque`) and compare the registered storage
     descriptor against that derived expectation.

Placeholders and workarounds removed by this split:

- [compile_input/native.rs](../crates/kagari-sema/src/compile_input/native.rs),
  [provider.rs](../crates/kagari-sema/src/compile_input/provider.rs), and
  [language/items/projection.rs](../crates/kagari-sema/src/language/items/projection.rs):
  emit policy-free semantic headers with `CallableKind::Native` and no
  placeholder binding IDs or fake `HostTypePolicy`.
- [crates/kagari-compiler/src/source/admission/source_registration.rs](../crates/kagari-compiler/src/source/admission/source_registration.rs):
  compare HIR's semantic signature directly against the semantic slice of each
  provider's `NativeDeclaration` alongside the explicit exact-binding-target
  check, instead of copying `host_policy` / `method_policy` onto HIR output.
- [crates/kagari-runtime/src/native/catalog/source.rs](https://github.com/kagari-lang/kagari/blob/3ec22ca256bcc0a7aab795bc7755d873eb7f3923/crates/kagari-runtime/src/native/catalog/source.rs):
  validate policy-free semantic records directly and delete
  `allow_unconfigured_host` plus temporary placeholder `HostFieldPolicy` /
  `HostCallPolicy` synthesis.

End-to-end boundary for `pub native fn read(player: Player) -> i32;`:

1. **HIR (`kagari-base` + `kagari-types`):** produces the policy-free semantic
   signature (`read(player: Player) -> i32`, `CallableKind::Native`,
   `DefinitionId`) without binding IDs, Host policies, `WireType`, or `bincode`.
2. **Provider assembly (`kagari-runtime` / `kagari` on `kagari-exec`):** checks
   the policy-free source declaration shape in the pre-seal catalog (which also
   serves SDK type/target queries and accepts verified source-free image
   projections), then seals it with Rust-authored `HostCallPolicy`,
   `MethodPolicy`, and callback bindings into `NativeDeclaration` /
   `ExecutableModule`, completing all linked proofs before invoking any adapter
   factory.
3. **Compiler admission (`kagari-compiler` bridging `kagari-hir` → `kagari-exec`):**
   checks exact binding target (`CallableImplementation::Native(id)`) and
   matches HIR's declared semantic signature against the provider's executable
   contract, checks callable proofs and policy completeness, re-validates on
   normalization, and lowers physical slots via `kagari-exec::abi`
   (`HostHandle` → `I32`).
4. **Source-free artifact load (`kagari-bytecode` / `kagari-runtime`):** decodes
   and validates `WireType` and complete executable declarations through
   `kagari-exec` (calling `kagari-base::decode_limits` preflight primitives)
   with zero frontend dependencies.

### Target Crate Topology & Exact Module Placement

```text
kagari-base   (renamed from kagari-common; ALL workspace crates; zero language types/bincode)
  ├── identity       (PackageId, ModuleIdentity, DefinitionId, DefinitionKind, wire)
  ├── span           (Span)
  ├── cancellation   (CancellationToken, Cancelled)
  ├── identifier     (is_identifier)
  └── decode_limits  (generic preflight primitives ONLY: bounded_vec, bounded_unique_map)

kagari-types  (slimmed; frontend + backend; zero ABI/wire/Host-policy/bincode)
  ├── ty             (Ty, NominalTy, GenericParam, GenericBound, BinderOwner + own semantic
  │                   tuple-arity limit, shape, references, substitution, matching,
  │                   inheritance, access + pure type_valid / concrete_type_valid /
  │                   within_wire_limits / wire_node_count; NO WireType / PortableTypeList)
  ├── scalar         (BuiltinType, IntegerType, error)
  ├── integer / arithmetic / numeric / conversion
  ├── range          (RangeKind)
  ├── surface        (builtin type specs)
  ├── visibility     (Visibility)
  ├── names          (NameNamespace — promoted out of declaration/)
  ├── variant        (VariantShape — promoted out of declaration/; bounded via kagari-base)
  ├── ownership      (trait_impl_orphan_error — promoted out of declaration/)
  ├── callable       (Signature, CallableKind, receiver_type_valid — no MethodPolicy/binding ID)
  ├── declaration    (policy-free semantic FnSignatureCore/FnDecl/TypeDef/FieldDef/TraitDef/ImplDecl + DeclarationError)
  └── language       (Protocol, LangRole, binding, comparison, iteration, requirements,
                      schema on policy-free headers, adapter + NativeCallableRequirement,
                      NativeTypeConstructor, language_type, ConversionAdapter,
                      is_library_forwarding_trait)

kagari-exec   (renamed from kagari-contract + absorbs kagari-abi; BACKEND/RUNTIME ONLY)
  ├── abi            (former kagari-abi::{native, native_call, version, representation::ValueType}
  │                   + former contract::representation::{builtin_representation, semantic_representation})
  ├── decode_limits  (thin wrappers over kagari-base::decode_limits + MAX_MODULES, MAX_FUNCTIONS,
  │                   MAX_INSTRUCTIONS, MAX_TABLE_RECORDS, MAX_NESTED_RECORDS, ReservedZero,
  │                   associated_type_map, slot_map)
  ├── declarations   (executable/Host/Native declarations, HostCallPolicy/HostTypePolicy/HostFieldPolicy,
  │                   MethodPolicy, ReferenceAccess, NativeStorageLayout + derived layout rules,
  │                   path, script, forwarding_expression, applications, verify, fingerprint,
  │                   module::input, wire)
  ├── type_wire      (wire records ONLY: WireType, Node, BinderOwnerRecord, PortableTypeList)
  ├── layout         (StructLayout, EnumLayout) / slots
  ├── call_contracts (former contract::callable — renamed to avoid colliding with types)
  ├── exec_types     (former contract::types — renamed to avoid colliding with types; owns proofs/named/verify)
  ├── numeric_exec   (former contract::numeric + former kagari-types::payload raw u64 scalar ops)
  ├── protocol_exec  (former contract::language) / builtin_bridges (former contract::standard)
  ├── effects / exports / host / ids / contracts / native / native_bundle / native_import / operations
  └── statics / source / updates
```

Explicit placement cuts resolving previous audit gaps:

- **Exact cut inside `ty/wire.rs`, `ty/binder.rs`, and `ty/identity.rs` (do not
  move files wholesale):**
  - Keep `ty/shape.rs`, `ty/references.rs`, `NominalTy::within_wire_limits`,
    `Ty::within_wire_limits`, `Ty::wire_node_count`, and `BinderOwner`'s
    semantic tuple-arity limit (decoupled from artifact `MAX_NESTED_RECORDS`)
    in `kagari-types::ty` — HIR and `ty/substitution.rs` depend on them.
  - Move ONLY the flat wire records and encode/decode codecs (`WireType`,
    `Node`, `BinderOwnerRecord`, `PortableTypeList`) to `kagari-exec::type_wire`.
- **`decode_limits` ownership and active call sites:**
  - `kagari-base::decode_limits` owns ONLY parameterized preflight primitives:
    `bounded_vec(de, limit, label)` and `bounded_unique_map(de, limit, label)`
    (generic over `K: Deserialize + Ord`, covering both `PortableDefinitionRef`
    associated-type maps and `usize`-keyed slot maps in
    `kagari-bytecode/src/artifact/wire/slots.rs`).
  - `VariantShape::Named` keeps its bounded deserialization preflight (calling
    `kagari_base::decode_limits::bounded_vec` with `kagari-types`'s semantic
    variant-label limit, or decoding through a dedicated wire record in
    `kagari-exec`).
  - `kagari-exec::decode_limits` owns artifact collection limits (`MAX_MODULES`,
    `MAX_FUNCTIONS`, `MAX_INSTRUCTIONS`, `MAX_TABLE_RECORDS`,
    `MAX_NESTED_RECORDS`), `ReservedZero`, and thin serde helpers (`modules`,
    `functions`, `instructions`, `table`, `nested`, `operands`,
    `associated_type_map`, `slot_map`) delegating to `kagari-base`.
  - **Working-tree cleanup before FA03a:** revert the uncommitted additions of
    `MAX_MODULES`, `MAX_FUNCTIONS`, `MAX_INSTRUCTIONS`, `ReservedZero`, and
    associated-type error strings from `crates/kagari-common/src/decode_limits.rs`;
    do not land them in `kagari-base`.
- **Frontend-consumed semantic helpers retained in `kagari-types`:** keep
  `type_valid` / `concrete_type_valid` (used by `kagari-hir/src/typeck/native_contracts.rs`),
  `NativeCallableRequirement` (used by `kagari-hir/src/aggregates/protocols.rs`
  and `kagari-types::language::adapter`), `NativeTypeConstructor` and
  `language_type` (used by `kagari-hir/src/language/types.rs` and
  `typeck/asynchronous.rs`), `ConversionAdapter` and
  `is_library_forwarding_trait` (used by `kagari-hir/src/aggregates/{traits,implementations}.rs`),
  and `DeclarationError` (used by `kagari-hir/src/analysis/error.rs`).
- **Execution-only modules relocated out of `kagari-types`:** move `WireType` /
  `BinderOwnerRecord` / `PortableTypeList`, `reference::ReferenceAccess`
  (zero frontend consumers), `payload` (raw `u64` scalar-bank execution helpers,
  zero frontend consumers), `decode_limits`, and `bincode` out of `kagari-types`
  into `kagari-exec`.

### Execution Logic (Two Checkpoints with Separate Exit Gates)

Split execution into two reviewable checkpoints so semantic-model splitting is
isolated from workspace-wide crate renames:

#### FA03a — Semantic/Executable Model Split & Boundary Cleanup (keep crate names)

1. Revert artifact-specific constants/`ReservedZero` from
   `crates/kagari-common/src/decode_limits.rs`, keeping only parameterized
   `bounded_vec` and `bounded_unique_map`. Replace the duplicated `bounded(...)`
   in `crates/kagari-contract/src/decode_limits.rs` with thin wrappers over
   `kagari-common`, keeping artifact limits, `ReservedZero`,
   `associated_type_map`, and `slot_map` in `kagari-contract`.
2. Split policy-free semantic declarations (`kagari-types`) from executable
   policy/binding declarations (`kagari-contract`), deriving `CallableKind`
   from `CallableImplementation` on executable records. Update
   `kagari-types::language` shape checks, HIR `compile_input` / `projection`,
   Compiler `source_registration` (preserving explicit exact-binding-target
   checks and normalization re-validation), Runtime `catalog/source.rs` +
   `installation/source.rs` (preserving pre-seal authoring queries, verified
   image entry, derived `Future`/`Task`/`TaskScope` storage layout checks, and
   pre-factory linked proofs), and SDK `source_providers` / `source_bindings`.
   Delete all placeholder policies and `allow_unconfigured_host`.
3. Apply the surgical cut on `ty/wire.rs` / `ty/binder.rs` / `ty/identity.rs`
   (keeping shape checks, semantic binder limits, and reference walks in
   `kagari-types`; moving wire records to `kagari-contract`), move `reference`,
   `payload`, `decode_limits`, and all executable/Host/path/wire/fingerprint/
   module-input declaration modules from `kagari-types` into `kagari-contract`,
   remove `bincode` from `crates/kagari-types/Cargo.toml` normal dependencies,
   and promote `names`, `variant`, and `ownership` to top-level `kagari-types`
   modules.

**FA03a exit gate (using old crate names before any rename):**
- `cargo tree --edges normal` confirms pure frontend crates (`kagari-hir`,
  `kagari-analyzer`, `kagari-lint`) contain neither `kagari-contract` nor
  `bincode`, and base-only crates contain neither `kagari-types` nor `bincode`.
- Placeholder Host policies (`allow_unconfigured_host`, synthetic
  `HostFieldPolicy` / `HostCallPolicy` / `HostTypePolicy`) and placeholder
  native binding IDs are absent from HIR and Runtime catalog preparation.
- Existing Core/Std images and maps pass
  `cargo run -p kagari --features stdlib --example generate_standard_image -- --check`
  **without regenerating first**.
- A pre-migration Host/Native artifact (and its canonical fingerprints) matches
  byte-for-byte after FA03a, and oversized-collection negative tests confirm
  rejection **before element allocation/reading**.
- Local gates (`check_structure`, `fmt`, workspace `clippy`, `git diff --check`)
  and focused tests across `kagari-common`, `kagari-types`, `kagari-contract`,
  `kagari-hir`, `kagari-compiler`, `kagari-bytecode`, `kagari-core-image`,
  `kagari-runtime`, `kagari-analyzer`, and `kagari-lint` pass, plus source-free
  verification (`uv run python scripts/check_features.py --mixed-only`).

**FA03a checkpoint — implementation and local acceptance complete.**
[`kagari-types`](../crates/kagari-types/src/lib.rs) owns policy-free signatures,
shape, and binder checks. Checked HIR returns a declaration ID and its semantic
signature, not a binding or storage policy. The Compiler matches the exact
Native binding ID and authored signature before proving callable requirements;
it revalidates the executable record if normalization changes the signature.
Runtime keeps checked source facts separate from executable image evidence and
seals actual registrations before invoking adapter factories. Future and exact
Task/TaskScope layout checks remain in force. `kagari-contract` owns the
complete executable records, wire codecs, fingerprints, and artifact-specific
limits; `kagari-common` supplies only the parameterized bounded collections.

- **Dependency and rejection checks.** `cargo tree --locked --edges normal
  --all-features --target all -p <package>` passed for HIR, analyzer, lint,
  and the seven base-only packages listed below. The pure frontend reaches
  neither `kagari-contract` nor `bincode`; the base-only graph also excludes
  `kagari-types`. No placeholder Host policies or binding IDs remain in HIR or
  checked-source catalog preparation. Length-prefix-only decoder tests
  distinguish rejection before entry reads from errors in decoded shape.
  Compiler admission rejects changing only the binding ID to another valid
  callable with the same parameter and result types.
- **Wire baseline.** Compare against `d435be4a6` using the same toolchain and
  fixture bytes on both sides. For the mixed Native fixture, apply the current
  formatted [`feature_artifact.kgr`](../crates/kagari/tests/fixtures/feature_artifact.kgr)
  to the baseline as well: its explicit `FromStr` import corrects a pre-existing
  lexical-trait error. Run `cargo run --locked -p kagari --no-default-features
  --features stdlib --example regenerate_feature_artifact -- --fixture` with
  that source and a separate output path in each checkout. The KBCs matched
  byte-for-byte (SHA-256 `3a918c68bd4278c2b3296a15a5d132b38004c43795ab8dbae83585f7ed2ccf67`).
  For Host/Native, temporarily call `fixtures::readable_program` from the
  [Compiler Host tests](https://github.com/kagari-lang/kagari/blob/3ec22ca256bcc0a7aab795bc7755d873eb7f3923/crates/kagari-compiler/src/tests/bytecode/host_contracts.rs)
  with `pub trait Readable<T> { fn get(self) -> T; } pub fn invoke(counter: Counter) -> i32 { counter.get() } fn main() {}`.
  Use `mem://counter.kgr` for the provider document in both checkouts so debug
  metadata does not encode different checkout paths. Build with
  `KbcArtifact::from_program` and default options, validate the decoded KBC,
  then compare `to_bytes()` and `verification.public_abi_fingerprints`.
  The full KBC matched (SHA-256 `137dd02c89ca9e1c74c2845e48fd21f967887c1191e3d47b688f0d013f5f424f`);
  `trait:Readable` and `function:invoke` fingerprints were `5524346620615649637`
  and `3564745787221612142`. These captures used Rust 1.100.0; rebuild the baseline
  with the same toolchain when comparing a later checkpoint.
- **Focused local validation.** Common/Types unit checks, Contract and Bytecode
  artifact/limit checks, HIR compile-input/import checks, analyzer queries,
  and lint contract checks passed. Compiler admission and Host contracts
  passed (17 tests); Runtime checked source, verified providers, and Core
  execution without Std passed (13). The Runtime and Compiler routes verify
  the embedded Core image. SDK source registration and authored providers
  passed (16), as did Std registration and portable Native execution (12).
  `scripts/check_features.py --mixed-only` passed its graph checks and ten tests
  in the independent source-free consumer.
- **Local gates.** Core/Std image and map checks passed without regeneration.
  Structure, Rust and changed Kagari fixture formatting, workspace all-target
  Clippy, and `git diff --check` passed. Full-workspace tests and exhaustive
  feature/backend/platform matrices remain CI-only. No ABI/format or codec
  change was made; crate renames and the ABI merge are still FA03b work.

#### FA03b — Crate Consolidation, Renames & Boundary Enforcement

4. Absorb `crates/kagari-abi` into `crates/kagari-contract/src/abi/` (merging
   `ValueType` and `semantic_representation` into `abi/representation.rs`), and
   remove `crates/kagari-abi` from workspace `Cargo.toml`.
5. Rename `crates/kagari-common` → `crates/kagari-base` and
   `crates/kagari-contract` → `crates/kagari-exec`, apply the collision-free
   module names listed in the topology table, and update all workspace
   `Cargo.toml` manifests (including `crates/kagari-core-image`), Rust imports,
   [scripts/check_features.py](../scripts/check_features.py), and
   [scripts/check_aot.py](../scripts/check_aot.py).
6. Wire `--boundaries-only` in [scripts/check_features.py](../scripts/check_features.py)
   `argparse` CLI and enforce the final 3-layer dependency invariants:
   - `kagari-syntax`, `kagari-source`, `kagari-package`, `kagari-format`,
     `kagari-core-source`, `kagari-std-source`, and `fuzz` depend ONLY on
     `kagari-base` (never `kagari-types`, `kagari-exec`, or `bincode`).
   - Pure frontend crates (`kagari-hir`, `kagari-analyzer`, `kagari-lint`, and
     later `kagari-sema`) depend on `kagari-base` + `kagari-types`, NEVER
     `kagari-exec` or `bincode`. (`kagari-web` embeds `kagari-runtime` /
     `kagari-stdlib` for the browser playground and is an execution consumer,
     not a pure frontend crate.)

**FA03b exit gate (final renamed workspace):**
- `uv run python scripts/check_features.py --boundaries-only` passes and
  enforces the final `kagari-base` / `kagari-types` / `kagari-exec` 3-layer
  graph and zero `bincode` in pure frontend trees.
- Existing Core/Std images and maps still pass
  `cargo run -p kagari --features stdlib --example generate_standard_image -- --check`
  without regeneration, and the captured pre-migration Host/Native artifact and
  fingerprints remain byte-identical.
- Local gates (`check_structure`, `fmt`, workspace `clippy`, `git diff --check`),
  focused tests across `kagari-base`, `kagari-types`, `kagari-exec`,
  `kagari-hir`, `kagari-compiler`, `kagari-bytecode`, `kagari-core-image`,
  `kagari-runtime`, `kagari-analyzer`, and `kagari-lint`, plus source-free
  verification (`uv run python scripts/check_features.py --mixed-only`) pass.

**FA03b checkpoint — crate consolidation complete.** The [shared-crate
architecture](architecture.md#crate-responsibility-target) records the lasting
ownership. `kagari-common` became `kagari-base`; `kagari-contract` became
`kagari-exec` and absorbed `kagari-abi` without a forwarding crate. The
physical `ValueType` and semantic-to-physical mapping now share the
[`abi::representation`](../crates/kagari-exec/src/abi/representation.rs) owner.
Executable call, proof, protocol, numeric/payload and bridge modules have
names distinct from their semantic counterparts. No ABI/format identifiers,
wire records, or external dependency resolutions changed. Regenerate older
AOT bundles when required by the existing source-derived build fingerprint.

- **Graph and gates.** `uv run python scripts/check_features.py --boundaries-only`
  passed for 12 base/frontend normal graphs across features and targets, plus
  production, build and Runtime test dependency checks. Structure, Rust format,
  workspace all-target Clippy, changed documentation links and `git diff --check`
  passed. This is not full-workspace test or full backend/platform acceptance.
- **Compatibility.** The FA03a capture method produced identical complete
  Host/Native and mixed Native KBC bytes and Host public ABI fingerprints
  after the rename. `generate_standard_image --check` passed without
  regenerating the four Core/Std products. `scripts/check_features.py --mixed-only`
  passed ten tests in the independent source-free consumer. On Windows x64
  MSVC, `scripts/check_aot.py` built a new bundle and a compiler-free consumer
  which ran its native entry and returned `42`.
- **Focused contracts.** Selected bounded decoding, executable layouts and
  numeric operations, HIR provider projections, analyzer/lint, Compiler
  admission/Host contracts, Bytecode artifact checks, and SDK registration
  passed. Runtime checked source/storage, verified providers and Core without
  Std passed (nine tests on the isolated Runtime route). Core image verification
  was exercised through compiler admission and Runtime installation.
- **Baseline Runtime failure.** A wider `declarations::` filter also picked up
  `declared_native_enum_signatures_reject_missing_provider_contracts`. The same
  failure reproduces before FA03 at `d435be4a6` with `cargo test -p kagari-runtime --lib
  declared_native_enum_signatures_reject_missing_provider_contracts`: the
  [Runtime declaration test](https://github.com/kagari-lang/kagari/blob/7e4d5f8a85a5268ea0830fe545262165860b4ea2/crates/kagari-runtime/src/module/tests/enum_declarations.rs)
  expects the type-application diagnostic, but the missing nominal ID is rejected
  by native identity validation first. The fixture and assertion were not
  changed; this remains follow-up work at the Runtime declaration boundary.

**FA03 review follow-up.** Checked Native fields remain visible to authoring;
matching a storage descriptor still requires a fieldless source header at seal
time, before any adapter factory runs. Constructor, Future, and core enum shape
checks borrow the same semantic facts from both record families instead of
cloning declarations. Future layout and executable call policies remain separate
checks. Runtime, Compiler admission, and lowering derive storage layout from the
same exact declaration ID. Native admission still matches the authored binding,
proves any requirements, and revalidates a changed signature. Projection fixtures
cover both an admitted `i32` result and rejection after normalization exposes a
Host result without a call policy.

The shared-layer gate now covers 13 transitive normal/build graphs across all
features and targets; Exec permits only Base and Types among workspace dependencies.
A disposable Cargo graph confirmed rejection of a forbidden optional non-host build
edge and an Exec dependency outside its allowlist, without rejecting dev-only
edges. Focused local validation passed (52 changed-boundary tests and 10 Compiler
Host contract tests), as did the mixed source-free consumer (10 tests). The mixed
KBC still matches the baseline; Core/Std image verification passed without
regeneration. Structure, Rust and changed fixture format, workspace all-target
Clippy and diff checks passed. The baseline Runtime diagnostic remains separate;
full workspace and exhaustive feature/backend matrices remain CI-only.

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

### Prior art and ownership

Rust-analyzer's 2025-05-05 release (`3b57c001518aeb42511e177221f98ecf42104016`)
lowers a [`Body` and `BodySourceMap`](https://github.com/rust-lang/rust-analyzer/blob/3b57c001518aeb42511e177221f98ecf42104016/crates/hir-def/src/expr_store/body.rs)
for each definition with a body. Its typed arena indices belong to that body;
source lookup instead uses file-qualified syntax pointers, including expansion
sites. Salsa exposes a body-only projection so inference does not depend on the
map. Kagari takes the ownership split, not the database-interned owner keys or
macro source model: cross-module meaning uses `DefinitionId`, and span lookup
must use the exact retained source view and checked analysis. FA04 does not add
Salsa, persist query results, or claim reuse across edits.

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

### FA04 checkpoint — node source spans

Whole-node spans now have one authoritative source table in `HirNodes`, separate
from expression, statement, block, place, pattern, type-reference and local
payloads. IDs, allocation order, and arena/owner validation are unchanged. The
new span accessors supersede `node.origin` for these records; there is no second
lowering path or copy of a span in the payload. Finer sites and full static
initializer extents keep their existing owners. The cross-revision test inserts
two newlines, checks the new node range has moved, and rejects the old node ID in
the new source lookup; the retained lowering still serves the old range.

**Memory baseline.** On Windows 10.0.26300, Core i9-12900K (16 cores/24 logical
processors), Rust 1.100.0 (`0ef1bc386`, x86_64-pc-windows-msvc), default workspace
features, Cargo bench profile, target directory and parallelism. Each run starts
with a fresh process and fresh analysis database; provider setup and initial
source creation precede the allocation window. Run `cargo bench --locked -p
kagari-hir --bench hir_memory -- --workload plain --size 96` and again with
`--workload many_small_functions --size 384`. To reproduce the before result at
`1e5a3e0a2`, carry only the workload and CLI additions in `hir_baseline/workloads.rs`
and `hir_baseline/report.rs` into that checkout. Use the same toolchain for the
comparison. The two revisions produced matching input hashes for each workload.
The table is the first retained checked snapshot minus the baseline checkpoint:
process allocation requests (including successful reallocations), and live
requested bytes, not RSS or elapsed time.

| Workload | Requests before → after | Retained bytes before → after |
| --- | ---: | ---: |
| `plain`, 96 arithmetic-chain functions plus `main` | 27,925,007 → 27,925,192 | 47,048,129 → 47,053,985 |
| `many_small_functions`, 384 single-addition functions plus `main` | 19,492,927 → 19,493,090 | 46,493,033 → 46,499,081 |

This is an intermediate comparison, not phase acceptance: the side tables add
storage while node rows still carry qualified IDs and inline child lists. Repeat
both workloads after compact body storage replaces those representations.

**Local validation.** 90 focused tests passed across HIR (lowering, source-map
ownership, checked bodies), Analyzer (callable and pattern sites), Lint, and
Compiler (admission and source provenance). Structure, Rust format, workspace
all-target Clippy, and `git diff --check` passed. The bundled-image consistency
check passed without regeneration. The independent mixed source-free consumer
passed ten tests; its emitted KBC still matches the FA03 baseline byte-for-byte.
Full workspace and backend matrices remain CI-only.

This first checkpoint was followed by the header, owner-local storage and
consumer cutovers below. Body-dependent module participation still cannot be
inferred from a header fingerprint alone.

### FA04 step 4 — semantic import identities

The namespace catalog is the boundary between exact graph addresses and semantic
references. After lookup selects a declaration, the catalog projects foreign items
(and enum variants) to `ResolvedName::Definition(DefinitionId)`. The importer's
function, constant, static, type and variant projections use those same keys;
matching local declaration slots are still local. The graph and navigation/admission
continue to use exact `SourceDeclRef` addresses, and import routes still carry their
existing provenance and visibility. Retained transitive type surfaces do not confer
source access. No new interner, persistent cache, or executable identity is needed.

The compiler admission regression now inserts a sibling before an imported
function. The unchanged caller's resolved name stays equal, the source slot and
navigation revision change, and the newer program rejects the older exact address.
Focused HIR import and access tests, Analyzer import, namespace and static tests,
Compiler provenance and imported-constant lowering tests, and Lint capture/usage
tests passed locally. Structure, Rust format, workspace all-target Clippy and
`git diff --check` passed. Full workspace tests and backend/platform matrices
remain CI-only.

### FA04 header/body boundary — type syntax

Function and method headers, including local signatures, generic bounds and
trait arguments, now use the declaration type-syntax owner. Constant and static
annotations do too. `ParamId` still identifies a parameter of its function;
only executable nodes enter the corresponding function or initializer body.
For example, a local `fn identity<T>(x: T) -> T { x }` has declaration-owned
`T` references, a binding ID owned by `identity`, and a body read of that binding.
The enclosing statement keeps its original body owner.

Type resolution still uses explicit generic and receiver contexts. Alias
validation follows the header type trees to preserve function-specific bounds
without classifying syntax by position; shared impl receiver and inherited
binder refs keep their enclosing declaration's bounds. Constant/static checking
selects annotation refs explicitly as well as initializer-owned refs, preserving
diagnostics in selected-body queries. Static provenance still selects only the
initializer's own nodes; the regression retains an initializer-local alias fact
without incorporating the static header.

The focused arena and owner tests pass after migrating the two stale assertions
from the intermediate ownership cut. They assert declaration ownership for
parameter types (including missing types) and constant annotations, and retain
the independent `ParamId` and initializer ownership checks.

### FA04 completion — compact body storage and scoped local acceptance

The [HIR guide](architecture/hir.md#storage-and-ids) owns the continuing model.
`ModuleItems` contains span-free headers. `ModuleSourceMap` contains authored
header/member/attribute sites, including the full static initializer extent.
The declaration type pool and one independently built pool per executable body
retain separate name tables. The lowering's directory pairs each frozen `Body`
with its `BodySourceMap` and is the sole authority for executable roots; header
records no longer store redundant roots. A named local function gets its own
body, with the parent statement's local link resolved in the directory. Closure
and async expression roots stay in their enclosing body. Compact child links
use four-byte typed slots and eight-byte ranges. External views and the existing
semantic fact tables still use qualified handles, not bare four-byte indices.

Lowering stores structured names, ordered applications and explicit projection
qualifiers. Paths used as places or constant pattern bounds do not discard
unsupported applications, and associated bindings on qualified projections
survive until diagnostics. The deterministic BLAKE3 header and body fingerprints
are computed on demand instead of during every lowering. They are structural
values, not persistent cache keys. Equal header digests need not imply equal
file-order slots; cross-query reuse must use stable `DefinitionId` and cannot
reuse positional tables or source maps solely from digest equality. Diagnostic
anchors, query reuse and semantic-table layout remain FA05/FA06 scope.

**Final memory comparison.** Same commands, toolchain, workload input hashes,
allocator accounting and process setup as the node-span checkpoint. These are
first-retained-snapshot deltas from the window's baseline, not speed or RSS:

| Workload | Allocation requests before → final | Retained bytes before → final |
| --- | ---: | ---: |
| `plain`, 96 plus `main` | 27,925,007 → 27,913,673 | 47,048,129 → 44,051,140 |
| `many_small_functions`, 384 plus `main` | 19,492,927 → 19,484,895 | 46,493,033 → 43,595,052 |

**Local validation.** Compile-time row and slot assertions passed. A final
sample passed 149 focused HIR, Analyzer, Lint and Compiler tests, 15 SDK
registration/reload tests, four HIR doctests and ten independent source-free
consumer tests. This covers same-slot foreign body rejection, exact retained
revision spans, stable fingerprints across trivia and sibling edits, local
function and closure scopes, path recovery, and artifact admission. Structure,
Rust and ordinary fixture format, workspace all-target Clippy, dependency
boundaries and `git diff --check` passed. The Core/Std images and maps still
matched without regeneration. The mixed fixture's emitted KBC is not
byte-identical to the FA03 baseline: generated closure display labels now use
module-wide compiler instances for disambiguation, changing serialized text
and derived metadata, not executable identity, instructions, captures or ABI
versions. Full workspace and exhaustive feature/backend/platform tests remain
CI-only. No FA05 or FA06 implementation was started.

---

## 6. Phase FA05 — Unified `Ty` (`TypeFlags`), Split Semantic Tables & `kagari-sema` Extraction

### Objective

Unify `kagari_hir::types::TypeId` and `kagari_types::ty::Ty` into one compact
`Ty` with `TypeFlags`, split the 26-field `TypeTable` into clean signature and
per-body fact owners, define which facts are lowering-local versus reusable by
`DefinitionId` across revisions, and extract **`kagari-sema`** in three
buildable checkpoints.

### Target Data Structures

#### 1. Unified `Ty` (`crates/kagari-types/src/ty.rs`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TypeFlags(u16);
// Bits: HAS_INFER, HAS_UNKNOWN, HAS_ERROR, HAS_PARAM, HAS_SELF, HAS_PROJECTION

#[derive(Clone)]
pub struct Ty(Arc<TyData>);

struct TyData {
    hash: u64,        // process-local RandomState; O(1) Hash & fast Eq rejection
    flags: TypeFlags, // O(1) per-Ty check: is_concrete(), has_infer(), has_unknown(), has_error(), has_projection()
    kind: TyKind,     // single canonical enum (includes Infer(u32), Unknown, and Error)
}
```
- **Pointer-width handles (portable across 64-bit and 32-bit WASM):**
  `size_of::<Ty>() == size_of::<usize>()` and
  `size_of::<Option<Ty>>() == size_of::<usize>()` (8 bytes on 64-bit targets,
  4 bytes on 32-bit targets such as `kagari-web` / `wasm32`). Do not hardcode
  `== 8` in compile-time assertions.
- **First-use singleton reuse for hot leaf types:** `BuiltinType` variants,
  `Unknown`, `Error`, and the empty tuple `()` reuse static `OnceLock<Ty>`
  singletons (allocated once on first use, reused thereafter). Smaller handle
  size does not automatically imply lower total heap memory; verify actual
  allocation counts and retained bytes on the FA04 workloads.
- **Preserved unresolved/error distinction and validation limits:** `TyKind`
  retains `Infer(u32)` (body-local constraint variable), `Unknown` (uninferred
  hole), and `Error` (error-recovery sentinel). `TypeFlags` lets a caller check
  one `Ty` tree for unresolved/recovery flags in O(1), but it does **not**
  validate an entire `CheckedProgram` in O(1) and never replaces `kagari-exec`
  wire shape, identity, or cancellation validation.
- **Allocation-order-independent `Ord`:** `Eq` may use `Arc::ptr_eq` and `hash`
  as fast paths and `Hash` writes the precomputed `hash: u64`, but `Ord` MUST
  compare `TyKind` structurally (never by pointer address or `RandomState`
  hash) to preserve canonical ordering in `BTreeMap` and wire codecs.
- **Diagnostic binder names:** removing `GenericParameterType.name: String` from
  `Ty` keeps binder identity purely `(owner, position)`. Provide a lightweight
  binder-name display context from declaration headers at diagnostic formatting
  sites so errors still render authored names (e.g. `T`) rather than raw
  parameter indices.

#### 2. Split Semantic Tables & Reuse Boundaries (`crates/kagari-sema/src/`)

```rust
/// Item-relative diagnostic anchor projected to `Span` via `ModuleSourceMap` at presentation time.
/// Retains member-level precision (fields, variants, methods, associated items) so signature
/// diagnostics never coarsen to whole declarations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemAnchor {
    Function(FunctionId),
    Const(ConstId),
    Static(StaticId),
    Struct(StructId),
    Field(FieldId),
    Enum(EnumId),
    Variant(VariantId),
    Trait(TraitId),
    Method(FunctionId),
    Impl(ImplId),
    TypeAlias(TypeAliasId),
    SigTypeRef(TypeRefId),
    ModuleRoot,
}

/// Module-level checked declaration signatures for the owning lowering.
/// Dense positional tables serve ONLY the current lowering: inserting a local
/// `fn helper() {}` inside `a()` can shift later `FunctionId` slots even when
/// `items_fingerprint` (which excludes local functions) is unchanged.
/// Cross-revision reuse MUST key and bind by `DefinitionId`, not file-order slots.
pub struct ModuleSignatures {
    pub functions: Vec<FnSignature>,                // current-lowering dense table
    pub statics: Vec<Ty>,                           // current-lowering dense table
    pub consts: Vec<ConstSignature>,                // current-lowering dense table
    pub sig_type_refs: Vec<ResolvedTypeRef>,        // current-lowering declaration TypeRef table
    pub diagnostics: SmallVec<[ItemDiagnostic; 4]>, // anchored by ItemAnchor, projected via current ModuleSourceMap
}

/// Narrow read-only borrowing query boundary consumed by `typeck`/`body_check`.
/// Borrows contracts and candidate sets only; lexical eligibility (e.g., imported
/// extension traits such as `std::math::FloatMath`), caller assumptions, search
/// budgets, and cancellation tokens remain owned by existing checkers.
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
    /// Accepts structural receiver types (e.g., `Ty::Builtin` for Core `impl i32`,
    /// arrays, or nominal heads) rather than nominal `&DefinitionId` only.
    fn visit_inherent_methods(
        &self,
        receiver: &Ty,
        module: &ModuleIdentity,
        visit: &mut impl FnMut(&InherentMethodSignature),
    );
    fn visit_inherent_consts(
        &self,
        receiver: &Ty,
        module: &ModuleIdentity,
        visit: &mut impl FnMut(&InherentConstSignature),
    );
}

/// Body-relative diagnostic anchor projected to `Span` via the active snapshot's `BodySourceMap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyAnchor {
    Expr(LocalExprSlot),
    Stmt(LocalStmtSlot),
    Place(LocalPlaceSlot),
    Pat(LocalPatternSlot),
    TypeRef(TypeSlot),
    Local(LocalBindingSlot),
    BodyRoot,
}

/// Per-body type checking and resolution result (replaces the body half of TypeTable + ResolvedNames).
/// Uses FA04's body-local 4-byte slots internally (`Vec<Option<Ty>>` preserves `None` vs `Some(Error)`
/// at zero extra byte cost). To stay reusable across revisions in FA06, stored VALUES must also
/// avoid lowering-bound IDs and embedded `FileSpan`s: reference cross-declaration targets by
/// `DefinitionId`, body-internal nodes by relative `Local*Slot`, and project spans from the active
/// snapshot on read.
pub struct BodyCheckResult {
    pub expr_types: Vec<Option<Ty>>,                         // dense indexed by LocalExprSlot
    pub local_types: Vec<Option<Ty>>,                        // dense indexed by LocalBindingSlot
    pub place_types: Vec<Option<Ty>>,                        // dense indexed by LocalPlaceSlot
    pub pat_types: Vec<Option<Ty>>,                          // dense indexed by LocalPatternSlot
    pub body_type_refs: Vec<Option<ResolvedTypeRef>>,        // dense indexed by body-local TypeSlot
    pub body_constraints: FxHashMap<TypeSlot, Option<NominalTy>>,
    pub expr_resolutions: Vec<Option<ResolvedName>>,
    pub place_resolutions: Vec<Option<ResolvedName>>,        // assignment-target binding (`x = 1`; read by compiler input, provenance, and lint)
    // Coexisting facts stay in separate sparse maps or composite records (NEVER forced into
    // a single mutually exclusive enum):
    //   - ExprId can carry BOTH `calls` AND `protocol_receivers` (plus `coercions`)
    //   - ExprId can carry BOTH `associated_consts` AND `scalars` (cross-module inherent associated const)
    //   - PlaceId can carry BOTH `place_indexes` (read) AND `place_index_writes` (write + setter)
    //   - PatternId can carry BOTH `pattern_variants` AND `pattern_slots`
    pub calls: FxHashMap<LocalExprSlot, ResolvedCall>,       // uses DefinitionId / LocalExprSlot internally
    pub protocol_receivers: FxHashMap<LocalExprSlot, Ty>,
    pub associated_consts: FxHashMap<LocalExprSlot, ResolvedAssociatedConst>,
    pub scalars: FxHashMap<LocalExprSlot, ScalarValue>,
    // Keep remaining sparse expr maps separate unless mutual exclusion is verified
    // (Field, StructInit, EnumCtor, Iteration, Propagation): do not force one catch-all ExprOp enum.
    pub coercions: FxHashMap<LocalExprSlot, Coercion>,       // Interface | Callable
    pub place_fields: FxHashMap<LocalPlaceSlot, DefinitionId>,
    pub place_indexes: FxHashMap<LocalPlaceSlot, PlaceIndexAccess>, // read interface + optional write interface/setter
    pub pat_variants: FxHashMap<LocalPatternSlot, DefinitionId>,
    pub pat_slots: FxHashMap<LocalPatternSlot, Box<[usize]>>,
    pub pat_fields: FxHashMap<LocalPatternSlot, Box<[DefinitionId]>>,
    pub pat_literals: FxHashMap<LocalPatternSlot, PatLiteralFact>,  // Scalar | Range
    pub closure_captures: FxHashMap<LocalExprSlot, Box<[Capture]>>,
    pub diagnostics: SmallVec<[BodyDiagnostic; 4]>,          // anchored by BodyAnchor, not byte Span
    pub is_valid: bool,
}
```

Key architectural boundaries locked before moving any crate:

- **Cross-revision reuse vs lowering-local tables:** FA05 does not implement
  caching (that belongs to FA06), but it MUST cleanly define which values are
  lowering-local vs cross-revision reusable:
  - Looking up a record by `DefinitionId` does **not** make the returned record
    cross-revision reusable if its fields carry lowering-local IDs or
    navigation sites (`TypedFunction.id: FunctionId`, `TypedParameter.id:
    ParamId`, `AggregateCatalog` method/const `SourceDeclRef` and `Declaration`
    sites). Keep existing within-snapshot index sharing; across revisions,
    reuse ONLY pure semantic values, and rebuild records that still carry
    lowering-local IDs / `SourceDeclRef` / navigation sites from the current
    lowering (do not rewrite `AggregateCatalog` in FA05 solely for caching).
  - Dense positional tables (`ModuleSignatures`, `ModuleSourceMap`,
    `BodySourceMap`) belong to their owning lowering only.
  - Inside `BodyCheckResult`, values must not retain lowering-specific
    `FunctionId`s (`CallTarget::Function(FunctionId)`), lowering-qualified
    `ExprId`s (`ResolvedCall.receiver`), or embedded `FileSpan` navigation
    records; represent cross-declaration targets with `DefinitionId`,
    body-internal links with relative `Local*Slot`, and project source spans
    from the active snapshot.
- **Reuse existing `AggregateCatalog`; fix only actual constant waste:**
  `AggregateCatalog::for_module` already shares underlying `Arc` indexes (only
  rebuilding the module's reachable set), and pairwise impl-overlap checks
  already share an index. Keep those intact unless profiling proves rebuilding
  the reachable set is a real hotspot. For constants, eliminate the actual
  waste in `body_environments` (which currently prepares all modules even for a
  single-file body request): check only the required modules' constant bodies
  per preparation (once per owner module), preserving local constant dependency
  resolution, cycle detection, invalid unused constants, budgets, and
  cancellation — without inventing an unnecessary cross-module topological
  constant scheduler.
- **Module-level vs body-level `resolver` and `Declarations` split (required
  before extracting `kagari-sema`):**
  - `imports/` currently consumes `NameTable` and module-level resolution
    records directly, and `Declarations` mixes source declaration identities,
    `ImportedTypes`, and analysis `BindingId`s.
  - **Stays in `kagari-hir`:** `hir`, `lower`, module namespaces (`NameTable`,
    module-level resolution records), `imports`, and exact source declaration
    identities/addresses (`SourceUnit`, `SourceDeclRef`).
  - **Moves to `kagari-sema`:** body lexical resolution, analysis `BindingId`/
    bindings, `ImportedTypes`, `signatures`, `aggregates`, `language`,
    `builtin`, `typeck`, `analysis`, `program`, and provider projections.
  - Break all reverse references inside `kagari-hir` while keeping the crate
    building cleanly **before** creating `crates/kagari-sema` (no widened
    visibility or forwarding modules).

### Execution Logic (Three Buildable Checkpoints)

#### FA05a — Unified `Ty` & Validation Boundaries

1. Upgrade `kagari_types::ty::Ty` to `Arc<TyData>` + `TypeFlags` + `OnceLock`
   leaf singletons + `Infer`/`Unknown`/`Error` variants + structural `Ord`.
2. Remove the duplicate `kagari_hir::types::TypeId` and `types/semantic.rs`
   lowering/raising layer, wiring binder-name display through declaration
   header metadata.
3. Preserve rejection of nested `Infer`/`Unknown`/`Error` at all existing
   boundaries — `CheckedProgram`, provider projection from `SignatureSnapshot`
   (`compile_input/provider.rs`), `kagari-exec` in-memory contract verification
   (`declarations::verify` / `ty::validation`), and `kagari-exec::type_wire` —
   without adding an extra full-program scan, while still passing valid generic
   templates and preserving wire shape, identity, and cancellation checks.

#### FA05b — Fact Ownership, Queries & On-Demand Constants (inside `kagari-hir`)

4. Split `TypeTable` into lowering-local `ModuleSignatures` (with member-level
   `ItemAnchor`s) + per-body `BodyCheckResult` (preserving coexisting facts in
   composite/separate maps, `Vec<Option<Ty>>`, `BodyAnchor`s, and lowering-free
   internal values using `DefinitionId` / `Local*Slot`). Keep existing
   `AggregateCatalog` shared indexes.
5. Introduce `SemaQueries` supporting structural receiver types (`&Ty` for
   `impl i32`, etc.) while keeping lexical trait eligibility (e.g. `FloatMath`),
   assumptions, budgets, and cancellation in existing checkers.
6. Update `body_environments` to check only required modules' constant bodies
   once per owner per preparation (preserving local constant deps, cycles,
   invalid unused constants, budgets, and cancellation).
7. Split `Declarations` and `resolver` along the module-level vs body-level
   cut so the future `kagari-hir` subset (`hir`, `lower`, module namespaces,
   `imports`, exact source identities) has **zero** reverse references to the
   future `kagari-sema` subset (`body_resolver`, analysis bindings,
   `ImportedTypes`, `signatures`, `aggregates`, `language`, `builtin`,
   `typeck`, `analysis`, `program`, provider projections), keeping the
   workspace building cleanly.

#### FA05c — `kagari-sema` Crate Extraction & Workspace Wiring

8. Create `crates/kagari-sema` and move the upper semantic subset into it:
   - `kagari-hir` (~10k LOC): depends ONLY on `kagari-base`, `kagari-syntax`,
     `kagari-source`, `kagari-types`.
   - `kagari-sema` (~25–30k LOC): depends on `kagari-base`, `kagari-source`,
     `kagari-syntax`, `kagari-types`, `kagari-hir` (ZERO `kagari-exec` or
     `bincode`).
9. Update `kagari-analyzer`, `kagari-lint`, `kagari-compiler`, `kagari`, and
   `scripts/check_features.py` (`--boundaries-only`) to enforce `kagari-sema`,
   `bincode`, and `source` feature dependency graphs.

### Validation (`FA05`)

- **Boundary checks:** extend and run
  `uv run python scripts/check_features.py --boundaries-only` covering
  `kagari-hir`, `kagari-sema`, `bincode`, and `source` feature graphs across
  targets/features (not just default `cargo tree`).
- **`Ty` & semantic contracts:**
  - `size_of::<Ty>() == size_of::<usize>()` and
    `size_of::<Option<Ty>>() == size_of::<usize>()` (portable to `wasm32`).
  - Singleton reuse for `BuiltinType`/`Unknown`/`Error`/`()`, structural `Ord`
    independence from construction order, and authored binder names in type
    diagnostics.
  - Negative tests rejecting nested `Infer`/`Unknown`/`Error` at
    `CheckedProgram`, provider projection (`SignatureSnapshot`), `kagari-exec`
    in-memory contract verification, and `kagari-exec::type_wire` boundaries
    (without adding an extra full-program scan), plus positive tests confirming
    valid generic templates pass.
  - Regression checks for coexisting facts (`Call` + `ProtocolReceiver`,
    `AssociatedConst` + `Scalar`, indexed assignment read + write/setter,
    enum `Variant` + `Slots`), `place_resolutions` for assignment targets
    (`x = 1`), member-level signature diagnostic spans (field/variant), Core
    `impl i32` inherent lookup, and `FloatMath` lexical import boundaries.
- **Image & source-free parity:** `cargo run -p kagari --features stdlib
  --example generate_standard_image -- --check` passes without regenerating
  Core/Std images, and `uv run python scripts/check_features.py --mixed-only`
  passes in the independent source-free consumer.
- **Performance & memory comparison:** measure cold analysis wall time,
  allocation count, and retained bytes before and after FA05 using the FA04
  `hir_memory` workloads (`plain` and `many_small_functions`).
- Local gates (`check_structure`, `fmt`, workspace `clippy`, `git diff --check`)
  and focused tests across `kagari-types`, `kagari-hir`, `kagari-sema`,
  `kagari-compiler`, `kagari-analyzer`, and `kagari-lint`.

### FA05 completion — unified type values and semantic ownership

FA05a–c are implemented. The [HIR guide](architecture/hir.md) and
[analysis handoff guide](architecture/hir-flow.md) own the current model.

- **FA05a:** [`Ty`](../crates/kagari-types/src/ty.rs) shares immutable type
  payloads, unioning child flags at construction. Equality and ordering remain
  structural; the cached process-local hash is not artifact data. As in the
  [FA03 rustc comparison](#prior-art-and-ownership), type vocabulary has a
  separate owner from checking and layout. Kagari uses refcounted values rather
  than session interning so checked types can outlive analysis and be constructed
  by source-free consumers. The HIR type tree and conversions are gone.
  Recovery nodes remain usable for analysis but not for checked source, provider,
  executable contracts or wire types. Existing validation precedes unbounded
  structural comparison or host-policy traversal; direct type and signature
  update leaves charge flat type nodes before building shared values.
- **FA05b:** Signature facts and per-body results have independent storage.
  Relative body slots pair with the current lowering for public lookups; name
  resolution retains distinct expression and write destinations, and checked
  operations that coexist have independent storage. Borrowed semantic lookups
  do not take over lexical eligibility or implementation search. Selected-file
  preparation checks constants once per required owner per request. The final
  review also verified that associated constant types retain their `Self`
  context and synthetic initializer errors stay with their owning constant.
- **FA05c:** [`kagari-hir`](../crates/kagari-hir/src/lib.rs) owns lowering, module
  namespaces and authored declaration addresses. [`kagari-sema`](../crates/kagari-sema/src/lib.rs)
  owns lexical resolution, checking, checked inputs and provider projection.
  Analyzer owns the semantic benchmarks; HIR retains the AST benchmark. The
  dependency checks enforce the production cut and keep Sema under `source`
  for Compiler and SDK. Neither Exec nor the source-free execution paths
  depend on Sema.

**Local evidence.** Scoped library tests across Types, Exec, HIR, Sema, Analyzer
and Lint passed (864 passed, one existing ignore, counting Sema's final rerun).
Ten Compiler `host_contracts` tests, seven SDK `registration_sources` tests,
four HIR/Sema doctests and the benchmark tool tests passed. All 168 relocated
`.kgr` fixtures retained their original bytes, and `kg fmt --check` passed for
the two new ordinary fixtures; the malformed initializer remains a recovery
fixture. The local structure, format, workspace Clippy and diff gates passed,
along with `check_features.py
--boundaries-only`, the independent `--mixed-only` consumer and the Windows AOT
producer/consumer check. Core/Std images and maps matched `generate_standard_image
--check` without regeneration; wire and runtime ABI identifiers did not change.

**Existing SDK failures.** An additional `cargo test --locked -p kagari
--features stdlib --lib -- engine::tests::registration_sources
engine::tests::source_modules` ran 40 tests: 36 passed and four failed with the
same results on an archived FA04 `9f79426a5` checkout. The unchanged failures are
`dependency_generic_implementation_overlap_respects_trait_arguments` (expected
root impl diagnostic absent), `dependency_generic_implementation_checks_specialized_bounds`
(expected successful compilation), `source_and_encoded_programs_execute_transitive_calls_and_shared_struct_layouts`
(expected `kagari-core` artifact membership), and
`wildcard_import_follows_a_public_standard_module_alias` (`KG_RESOLVE_UNKNOWN_NAME`
for `pkg::facade::cmp`). These belong to SDK source-module contract coverage,
not the FA05 migration. No assertions were weakened. Full-workspace tests and
exhaustive feature/backend/platform matrices remain CI-only.

**Measured comparison.** Windows 11 x64, Intel family 6 model 151, 24 logical
CPUs, rustc 1.100.0 (`0ef1bc386`), default Cargo parallelism, workspace optimized
bench profile. The input hashes matched FA04. For each workload, run
`cargo bench --locked -p kagari-analyzer --bench hir_memory -- --workload plain --size 96`
(or `--workload many_small_functions --size 384`), and repeat with `hir_baseline`
for the cold `snapshot` metric. Use `-p kagari-hir` on the FA04 baseline. Each
benchmark is a fresh process; timings exclude Cargo builds and are single-run
observations, not a throughput claim. Memory is first-retained-snapshot growth
above the allocation window's baseline, not RSS.

| Workload | Allocation requests before → after | Retained bytes before → after | Cold snapshot before → after |
| --- | ---: | ---: | ---: |
| `plain`, 96 plus `main` | 27,913,672 → 24,237,743 | 44,050,948 → 30,333,651 | 1,484 → 1,504 ms |
| `many_small_functions`, 384 plus `main` | 19,484,894 → 16,450,196 | 43,594,860 → 32,125,271 | 1,204 → 1,025 ms |

**FA06 handoff.** No incremental cache was added. A diagnostic can retain a
byte range relative to a larger source anchor to preserve current-revision
precision. That subrange does not survive arbitrary trivia edits *inside* the
anchor just because its structural fingerprint is equal. FA06 must either
reproject via a more precise token/node anchor or skip reuse of affected
subranges when their source geometry changes.

---

## 7. Phase FA06 — Unified `SemanticDb` / `ProjectView` API, 3-Tier Cache & Downstream Cleanup

### Objective

Flatten the 15+ nested stage wrappers into one ergonomic read-only view API
(`SemanticDb` → `ProjectView` → `ModuleView` → `BodyView`), add lightweight
3-tier incremental caching (without Salsa), collapse `kagari-analyzer`'s 6
query adapters into 1, and close remaining surviving items in [review.md](review.md),
executed in **three buildable checkpoints (`FA06a` → `FA06b` → `FA06c`)** so
API-migration regressions are cleanly separated from caching regressions.

### Target Public API (`crates/kagari-sema/src/db.rs`)

```rust
pub struct SemanticDb {
    limits: AnalysisLimits,
    /// Bounded shared cache behind `Arc<Mutex<SharedCache>>` so owned `ProjectView`
    /// snapshots remain `Send + Sync` and can publish lazily computed Tier-3 bodies
    /// without holding a lock during analysis or invalidating retained old snapshots.
    cache: Arc<Mutex<SharedCache>>,
}

struct SharedCache {
    /// Tier 1a: physical parse cache. `Parse::source()` retains the original `SourceFile`
    /// (carrying `module_identity`, `inline_range`, and `add_copy` mappings). True cross-binding
    /// parse sharing applies ONLY to source-free parse payloads; whenever caching a source-bearing
    /// `Arc<Parse>`, `ParseCacheKey` MUST match the complete source view:
    /// `(FileId, Revision, ModuleIdentity, inline_extent_key, copy_mapping_key, ParseLimits)`.
    parsed: FxHashMap<ParseCacheKey, Arc<Parse>>,
    /// Tier 1b: logical lowered module cache keyed by `(FileId, Revision, ModuleIdentity,
    /// inline_extent_key, copy_mapping_key, ParseLimits)`. Never reuses a cached
    /// `LoweredModule` across different `ModuleIdentity` bindings, `inline_range` extents,
    /// or `add_copy` source mappings.
    lowered: FxHashMap<LoweredCacheKey, Arc<LoweredModule>>,
    /// Tier 2a: workspace semantic import relations & pure semantic signature values cache.
    /// Keyed by `(all_(ModuleIdentity, items_fingerprint, participation_fingerprint), package_env_fingerprint, max_semantic_diagnostics)`.
    /// Reuses pure semantic values ONLY; records that still carry lowering-local IDs or
    /// navigation sites (`TypedFunction`/`TypedParameter` `FunctionId`/`ParamId`,
    /// `AggregateCatalog` `SourceDeclRef`/navigation sites, dense `ModuleSignatures`, and
    /// `SourceMap` projections) are rebuilt for / bound to the active lowering. Never serves
    /// stale `Revision`s, stale `SourceDeclRef`s, or stale byte `Span`s.
    workspace_sigs: Option<CachedWorkspaceSignatures>,
    /// Tier 2b: per-owner-module pure semantic constant results, SEPARATE from Tier 2a!
    /// NEVER caches `CheckedConstants` directly (which embeds `ConstId`, `TypeTable`, and
    /// byte-span `DiagnosticBuffer`).
    /// `ConstOwnerCacheKey = (owner: ModuleIdentity, tier_2a_fingerprint,
    /// ordered_owner_const_ids_and_body_hashes, ConstLimits)` — explicitly including
    /// `ConstLimits` so lowering `max_steps` invalidates cached constant values even when
    /// source and signatures are unchanged.
    /// Stores per-owner `(DefinitionId -> (Ty, ScalarValue))` plus `has_const_errors: bool`
    /// so an error in ANY constant of a providing module (even an unreferenced one) blocks
    /// importing values such as `LIMIT` from that module. Lowering-local facts and diagnostics
    /// bind to the active lowering.
    constants: FxHashMap<ConstOwnerCacheKey, Arc<CachedOwnerConstants>>,
    /// Tier 3: bounded per-body typecheck cache keyed by stable
    /// `(tier_2a_fingerprint, required_const_owner_results, DefinitionId, effective_body_content_hash, const_limits)`.
    /// References the constant-owner entries (values + validity) that the body depends on without
    /// a per-constant dependency graph. For named local functions, `effective_body_content_hash`
    /// uses the enclosing top-level body's `body_content_hash` so editing a sibling local function's
    /// signature invalidates sibling local functions without a local dep graph.
    /// Prefer conservative recomputation over ever serving stale values or stale diagnostic spans.
    bodies: FxHashMap<BodyCacheKey, Arc<BodyCheckResult>>,
}

impl SemanticDb {
    /// Unified view entry — prepares ONLY up to the Declaration layer (parse + lower +
    /// import solve + declaration identities/sites), with ZERO signature checking, ZERO
    /// constant evaluation, and ZERO body checking. Deepens lazily to signatures ->
    /// constants -> bodies on demand, so declaration-only and signature-only callers use
    /// the same `ProjectView` without extra stage wrappers or eager whole-project work.
    /// Preserves all `AnalysisError` variants (`InvalidSourceRange`, `ModuleIdentity`,
    /// `Cancelled`, `Imports`, `Identity`, `NativeApi`); never collapses errors into
    /// `None` or empty diagnostics.
    pub fn snapshot(
        &mut self,
        sources: SourceSnapshot,
        cancel: &CancellationToken,
    ) -> Result<ProjectView, AnalysisError>;

    /// Recoverable diagnostic-only entry for unrepresentable inline submodule identities
    /// (`recovery.rs`): reports diagnostics and continues, but NEVER yields a compilable
    /// `ProjectView` or feeds `check_program`.
    pub fn recover_diagnostics(
        &mut self,
        sources: SourceSnapshot,
        cancel: &CancellationToken,
    ) -> Result<DiagnosticView, AnalysisError>;
}

/// Owned, `Send + Sync` immutable analysis snapshot.
/// Lazy publication contract:
/// - Only COMPLETE, non-cancelled results are published into per-snapshot `OnceLock` slots
///   and `SharedCache`. A `Cancelled` outcome MUST NEVER be cached or poison later queries.
/// - Concurrent requests with independent `CancellationToken`s MUST NOT block inside a
///   single `OnceLock::get_or_init` waiting for another request that ignores their token
///   (compute outside locks, publish complete results atomically; no `RefCell`).
/// - Retained old snapshots remain completely immune to `SharedCache` eviction.
impl ProjectView {
    pub fn module(&self, file: FileId) -> Option<ModuleView<'_>>;
    pub fn package_modules(&self, pkg: &PackageId) -> impl Iterator<Item = ModuleView<'_>>;
    /// Applies `max_semantic_diagnostics` truncation at the existing module/analysis-result
    /// level (never per body) while keeping `is_valid` independent of post-truncation lists.
    pub fn diagnostics(&self, file: FileId, cancel: &CancellationToken) -> Result<Vec<Diagnostic>, AnalysisError>;
    pub fn check_program(&self, root: FileId, cancel: &CancellationToken) -> Result<CheckedProgram, ProgramCheckError>;
}

impl ModuleView<'_> {
    pub fn identity(&self) -> &ModuleIdentity;
    pub fn source(&self) -> &SourceFile;
    pub fn items(&self) -> &ModuleItems;
    pub fn signatures(&self, cancel: &CancellationToken) -> Result<&ModuleSignatures, AnalysisError>;
    pub fn body(&self, owner: &DefinitionId, cancel: &CancellationToken) -> Result<Option<BodyView<'_>>, AnalysisError>;
}

/// Public body handle: accepts FA04's existing qualified IDs (`ExprId`, `PlaceId`, `PatternId`,
/// `TypeRefId`, `LocalId` carrying `{ arena, owner, index }`) so passing an ID from `a()` into
/// `b_view` is rejected (`None`) instead of silently reading `b()`'s slot 0.
/// `expr_span` always reads this snapshot's exact `BodySourceMap`.
impl BodyView<'_> {
    pub fn root(&self) -> BodyRoot;
    pub fn expr(&self, id: ExprId) -> Option<ExprView<'_>>;
    pub fn expr_span(&self, id: ExprId) -> Option<Span>;
    pub fn expr_type(&self, id: ExprId) -> Option<&Ty>;
    pub fn call(&self, id: ExprId) -> Option<&ResolvedCall>;
    pub fn protocol_receiver(&self, id: ExprId) -> Option<&Ty>;
    pub fn place_type(&self, id: PlaceId) -> Option<&Ty>;
    pub fn place_index(&self, id: PlaceId) -> Option<&PlaceIndexAccess>;
    pub fn place_resolution(&self, id: PlaceId) -> Option<&ResolvedName>;
    pub fn type_ref(&self, id: TypeRefId) -> Option<&ResolvedTypeRef>;
    pub fn resolution(&self, id: ExprId) -> Option<&ResolvedName>;
}
```

Caller migration map (one unified `ProjectView` API, preserving query depth):
- **Declaration-only callers (`KagariEngine::declarations`, Analyzer
  documentation/outline queries):** call `SemanticDb::snapshot(...)` and read
  declarations directly from `ProjectView`/`ModuleView`, stopping before
  signature checking or constant evaluation.
- **Signature-only callers (SDK Native bindings `kagari/src/engine/source_bindings.rs`,
  `source.rs`):** call `SemanticDb::snapshot(...)` and request signatures on
  `ProjectView`/`ModuleView`, stopping before any function-body checking.
- **`kagari-analyzer`:** collapse the 6 `AnalyzerQueries` implementations into
  1 unified query adapter over `ProjectView`/`ModuleView`/`BodyView`, using
  `recover_diagnostics` when an unrepresentable inline submodule identity is
  encountered.
- **`kagari-lint`:** iterate `project.package_modules(root_pkg)` directly via
  `ProjectView`.

### Target Analysis Flow (End-to-End)

```text
SourceSnapshot
  └─► Stage 0 (Tier-1a: source-free parse data OR full-view ParseCacheKey(FileId, Revision, ModuleIdentity, inline_extent, copy_mapping, ParseLimits);
               Tier-1b: LoweredCacheKey(FileId, Revision, ModuleIdentity, inline_extent, copy_mapping, ParseLimits) -> Arc<LoweredModule>)
        └─► Stage 1 (Declaration depth — eager boundary of SemanticDb::snapshot() -> ProjectView):
              import solve + DefMap (DefinitionId) + declaration sites
              ├──► Declaration-only callers (KagariEngine::declarations, doc queries): stop here (zero signature/const/body work)
              └─► Stage 2a (Lazy on signatures(); Tier-2a on (ModuleIdentity, items_fingerprint, participation_fingerprint) + PackageEnvironment + Limits):
                    DefinitionId-reusable pure semantic signatures + lowering-bound ModuleSignatures (member-level ItemAnchor)
                    + current-snapshot Arc<AggregateCatalog> shared across modules + protocol/orphan checks + shared pairwise impl-overlap cache
                    ├──► Signature-only callers (SDK Native bindings): stop here (zero body checking)
                    └─► Stage 2b (Lazy on body/const; Tier-2b keyed by (owner, tier_2a, ordered_owner_const_hashes, ConstLimits)):
                          per-owner pure (DefinitionId -> (Ty, ScalarValue)) + owner validity flag; lowering-local facts/diagnostics rebuilt for active lowering
                          └─► Stage 3 (Lazy on body(); Tier-3 cache on Tier-2a + required const-owner entries + DefinitionId + effective_body_content_hash, via SemaQueries):
                                Per-body lexical resolve + typecheck -> Arc<BodyCheckResult> (lowering-free values + BodyAnchor diagnostics)
                                  ├──► Editor/LSP: ProjectView / ModuleView / BodyView (FA04 qualified IDs; active snapshot SourceMaps)
                                  ├──► Lint:       ProjectView::package_modules(root_pkg)
                                  └──► Compiler:   ProjectView::check_program(root) -> CheckedProgram
                                                     └─► kagari-compiler::admission (+ kagari-exec + executable keys)
                                                           -> elaborate -> instances/layouts -> mir_lower -> kagari-mir
```

### Execution Logic (Three Buildable Checkpoints)

#### FA06a — Unified API Migration (No Cache Yet, Behavior-Equivalent)

1. Implement `SemanticDb`, `ProjectView`, `DiagnosticView`, `ModuleView`, and
   `BodyView` (where `snapshot()` stops at the Declaration layer and lazily
   deepens to signatures → constants → bodies; reusing FA04's qualified IDs and
   preserving all `AnalysisError` variants, declaration-only and signature-only
   depth boundaries, non-compilable diagnostic recovery, and module-level
   diagnostic truncation + independent `is_valid`), backed by fresh uncached
   execution so behavior matches FA05 exactly.
2. Remove superseded wrappers (`DeclaredAnalysis`, `DeclarationRecord`,
   `FileDeclarations`, `DeclarationSnapshot`, `PreparedSignatures`,
   `SignatureRecord`, `FileSignatures`, `SignatureSnapshot`, `FileAnalysis`,
   `FunctionAnalysis`, `AnalysisSnapshot`) and move remaining orchestration out
   of `lib.rs` into `db/`.
3. Migrate callers: collapse `kagari-analyzer`'s 6 `AnalyzerQueries`
   implementations into 1 unified adapter, simplify `kagari-lint` to iterate
   `project.package_modules(root_pkg)`, and migrate `KagariEngine::declarations`
   and SDK Native bindings onto `ProjectView` while preserving their respective
   declaration-only and signature-only depth limits.
4. Close surviving small review items if still applicable (`P2: Protocol
   adaptation escapes search context` in `review.md`, `P3: test-only bridges`,
   `CheckedProgram::source_function` O(1) lookup).

#### FA06b — Tier-1 Parse & Lowering Cache (Complete Source-View Safety)

5. Add bounded Tier-1a / Tier-1b caching in `SemanticDb`: either separate
   source-free parse payloads from source-bound views, or key source-bearing
   `Arc<Parse>` and `Arc<LoweredModule>` by the complete source view
   (`FileId`, `Revision`, `ModuleIdentity`, `inline_range`, `add_copy` mapping,
   `ParseLimits`). Reuse the existing `generated.kgr` / `authored.kgr`
   copy-mapping test through one `SemanticDb` across consecutive queries.

#### FA06c — Tier-2a / Tier-2b / Tier-3 Semantic Caching, Verification & Docs Cleanup

6. Add bounded Tier-2a (pure semantic signature/import values only; lowering-
   bound records rebuilt for the active lowering), Tier-2b (per-owner-module
   pure semantic constant values + whole-module validity flag, keeping
   `CheckedConstants` facts/diagnostics bound to the active lowering), and
   Tier-3 (per-body `Arc<BodyCheckResult>` keyed by required const-owner
   entries and `effective_body_content_hash`), with non-blocking cancellation
   isolation and safe intra-anchor diagnostic projection (finer token/node
   anchor or skip subrange reuse when intra-anchor geometry changes).
7. Update [docs/architecture/hir.md](architecture/hir.md),
   [docs/architecture/hir-flow.md](architecture/hir-flow.md),
   [docs/architecture.md](architecture.md), and remove completed entries from
   [docs/review.md](review.md) and [docs/hir-model-review.md](hir-model-review.md);
   then remove this plan upon full acceptance.

### Validation (`FA06`)

- **FA06a gate (API equivalence without cache):** all existing `kagari-sema`,
  `kagari-analyzer`, `kagari-lint`, `kagari-compiler`, and SDK declaration-only
  (stopping before signature/const evaluation), signature-only (stopping before
  body checking), recovery, and `AnalysisError` tests pass identically before
  any caching is enabled.
- **FA06b gate (Tier-1 soundness):**
  - Existing `syntax_diagnostics_use_the_supplied_copy_mapping_even_for_the_same_revision`
    run through **one `SemanticDb`** consecutively reports `generated.kgr` on
    the first query and `authored.kgr` on the second.
  - **Same physical `(FileId, Revision)` rebound from `pkg_a::m` to `pkg_b::m`**
    via `SourceSnapshot::project_modules` (or with a changed `inline_range`)
    verifies BOTH the parsed view's `source().module_identity()` AND the lowered
    module's owner/imports match `pkg_b::m` (never leaking `pkg_a::m` or stale
    inline extents through `Parse::source()` or `LoweredModule`).
- **FA06c gate (semantic cache soundness, cancellation, diagnostics & perf):**
  - Passing a qualified `ExprId` from `a()` into `b_view` is rejected (`None`),
    never silently reading `b()`'s slot 0.
  - **Cancellation isolation (mid-flight):** a cancelled query does not poison
    the next uncancelled query on the same snapshot or `SemanticDb`. For
    concurrent requests, start request 2 with an **uncancelled** token so it
    enters the query while request 1 is in flight, then cancel request 2's
    token mid-flight and assert request 2 returns `Cancelled` without waiting
    for request 1 to finish (catching implementations that only check
    cancellation at entry before blocking inside `OnceLock::get_or_init`).
  - Editing inside a non-`const` function body **without changing module
    participation** hits Tier 2a & 2b and recomputes only the edited
    `DefinitionId`; conversely, adding an `async` block or new cross-module
    path inside a body invalidates Tier 2a participation facts.
  - **Inserting a local `fn helper() {}` inside `a()`** shifts `b()`'s
    `FunctionId` while leaving `items_fingerprint` unchanged; verify `b()`'s
    signature lookup, `ItemAnchor` diagnostics, and calls still bind cleanly by
    `DefinitionId` and never misalign positional slots.
  - **Editing a named local function's signature** (e.g. changing
    `fn helper() -> i32 { 1 }` to `-> i64` inside `outer`) invalidates sibling
    local functions (`fn read() -> i32 { helper() }`) along with `outer`'s
    top-level body so `read()` re-checks and reports the type mismatch.
  - **Constant owner validity & budget invalidation:** editing
    `const LIMIT: i32 = 10` to `20` hits Tier 2a, invalidates Tier 2b, and
    recomputes dependent bodies with `20`; breaking an **unreferenced** sibling
    constant in the same providing module marks that owner invalid and stops
    `a()` from reusing the previously cached `LIMIT` import; lowering
    `ConstLimits::max_steps` to `0` with unchanged source and signatures
    invalidates Tier 2b, re-checks the owner with budget exhaustion, and stops
    importers from reusing `10`.
  - Changing `PackageEnvironment` (alias/prelude) or `AnalysisLimits`
    invalidates the affected cache tiers.
  - **Diagnostic projection & truncation:**
    - Adding a blank line at file top preserves `Body::content_hash`, hits
      Tier 2a/2b/3, and projects BOTH signature (`ItemAnchor`, including
      field/variant spans) and body (`BodyAnchor`) diagnostics to shifted spans.
    - **Inserting comments or whitespace *inside* a diagnostic's anchor** still
      projects relative byte subranges accurately (either via finer anchor or
      recomputation when intra-anchor geometry changes).
    - Module-level `max_semantic_diagnostics` truncation stays at the
      existing level (not per body), and a truncated diagnostic list with no
      visible error still preserves `is_valid == false`.
  - **Swapping two sibling functions' declaration order** invalidates Tier 2a
    and projects signature diagnostics (`ItemAnchor`) onto the moved function's
    actual span rather than the previous function's slot.
  - Adding a new identifier in function A does not change function B's hermetic
    `Body` or `Body::content_hash`; editing a signature invalidates Tier 2a/2b
    and affected bodies while old retained snapshots remain valid and immune to
    cache eviction.
  - **End-to-end performance & memory comparison** on the same multi-module
    project workload measuring: (a) cold full analysis wall time, (b) single-function
    body edit query time, and (c) retained memory with an old snapshot kept alive
    (cache-hit counters alone do not substitute for wall-time/memory measurements).
- Local gates (`check_structure`, `fmt`, workspace `clippy`, `git diff --check`),
  `scripts/check_features.py --boundaries-only` & `--mixed-only`, and focused
  tests across `kagari-hir`, `kagari-sema`, `kagari-analyzer`,
  `kagari-lint`, `kagari-compiler`, and `kagari` SDK.

### FA06 completion — fallible views and bounded semantic reuse

The [analysis handoff](architecture/hir-flow.md) and [HIR guide](architecture/hir.md)
now own the standing API. The [roadmap](implementation-roadmap.md#post-fa06-on-disk-red-green-cache)
owns the deferred disk-cache work.

- **FA06a:** [`SemanticDb`](../crates/kagari-sema/src/db.rs) opens a project through
  declarations only. Later `ProjectView`/`ModuleView` queries prepare signatures,
  required constants and selected bodies. Compiler checking keeps a reachable
  closure and propagates preparation failure separately from cancellation and
  script diagnostics. The diagnostics-only recovery route cannot create that
  closure. Analyzer uses one adapter and Lint walks package modules. Exact
  source-unit validation still precedes indexed `source_function` lookup.
- **FA06b:** The [source cache](../crates/kagari-sema/src/db/source_cache.rs)
  retains the exact supplied view and parser limits, and matches the syntax
  location and logical file for lowering. Equivalent but independently
  allocated source views may miss, including rebinding and copy changes. Same
  view hits share HIR, not namespace catalog identity. A regression checks that
  an old `SourceUnit` is rejected even when the `LoweringId` was reused.
- **FA06c:** The [semantic cache](../crates/kagari-sema/src/db/semantic_cache.rs)
  hashes ordered structural inputs, not cached process-local identifier hashes.
  It reuses supported pure signature facts, complete per-owner constant
  contracts/validity, and detached function checking results. It does not reuse
  exact addresses or analysis eligibility. Current views rebuild source-bearing
  records and lexical bindings; unsupported signature forms, runtime static
  initializers, and unsafe diagnostic-geometry projections are checked afresh.
  Cache eviction drops only cache ownership. Work runs outside publication
  locks; a cancelled request cannot poison independent queries. The bounded
  Iterator-to-Iterable search also now shares its caller's budget and token
  without allowing fallback to override an explicit Iterable mismatch.

The query ownership choice follows the body-only inference input in
[rust-analyzer `3b57c001`](https://github.com/rust-lang/rust-analyzer/blob/3b57c001518aeb42511e177221f98ecf42104016/crates/hir-ty/src/infer.rs#L88-L100)
and rustc [`TypeckResults` scoped to `'tcx`](https://github.com/rust-lang/rust/blob/5f4effd57950/compiler/rustc_middle/src/queries.rs#L1252-L1255)
only in separating body facts from navigation. Kagari retains old views instead
of cancelling them on edits; source-unit identity and active source maps stay
with the view while only cacheable facts cross revisions.

**Scoped local evidence.** HIR, Sema, Analyzer and Lint library tests: 696 passed,
one existing ignore. Four HIR/Sema doctests, 11 focused Compiler tests, and 23
SDK tests (source snapshots, registration, and iteration) passed. The structure,
Rust formatting, workspace all-target Clippy, and diff gates passed. New ordinary
fixtures passed `kg fmt --check`. Dependency boundary and standalone mixed
source-free checks passed. `generate_standard_image --check` matched both
bundles and maps without regeneration; wire and ABI identifiers are unchanged.

**Baseline limits.** Broader API-cutover probes reproduced the FA05 failures:
65 in the SDK library run (including the four documented source-module cases),
12 in the Stdlib `library_collections` sample, and the existing Compiler Native
enum provider diagnostic assertion. Archived `52500e4c0` produced the same
failing tests in those scopes. No unrelated assertions were weakened. The
complete suite and backend/feature/platform matrices are CI-only and unrun.

**Matched workload.** `kagari-analyzer`'s `hir_baseline` and `hir_memory`,
`--workload dependency_edit --size 96`, five logical user modules and 40 checked
modules. The input hashes and semantic verification matched FA05 `52500e4c0`.
On Windows 11 x64, Intel family 6 model 151 (24 logical CPUs), rustc 1.100.0
(`0ef1bc386`), workspace optimized bench profile and default Cargo parallelism,
run `cargo bench --locked -p kagari-analyzer --bench hir_baseline` with
`-- --workload dependency_edit --size 96`, and repeat with `hir_memory` on both
revisions.
Timing rows are medians of three interleaved fresh-process runs per revision,
excluding Cargo builds. Both full-analysis rows materialize every module; the
unchanged selected-body row reuses the original `ProjectView` in FA06, not just
its source text. Memory comes from a fresh separate run per revision and is
allocation-window growth with both snapshots and checked products retained.

| Metric | FA05 | FA06 |
| --- | ---: | ---: |
| Cold full analysis | 552.414 ms | 571.856 ms |
| Full analysis after a single function-body edit | 541.899 ms | 58.400 ms |
| Unchanged selected-body query | 45.650 ms | 1.895 ms |
| Bytes retained with both checked snapshots | 65,842,894 | 62,414,484 |

Cold analysis still pays for preparing all modules and now builds reusable
products; this measurement does not isolate individual costs or establish a
cold speedup. Warm edit wins reflect reuse, not faster checking of a changed
body. After releasing both FA06 views the session still retained about 2.3 MB
more than FA05 until the database was dropped. After releasing the database,
both runs returned to the same measured live bytes. The cache has entry limits,
not a per-byte admission policy. No on-disk cache was implemented. Full CI
remains pending.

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
