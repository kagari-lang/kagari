# Parallel Compilation Architecture Design

**Status:** Deferred design. No implementation, dependency addition, or schedule
activation is authorized by this document.

## 1. Context and Foundations

Kagari's current compilation pipeline — from source parsing through HIR lowering,
semantic checking, MIR lowering/optimization/verification, bytecode emission,
and Cranelift codegen — executes sequentially on a single thread.

The completed `FA01`–`FA06` architecture work has already established the data
ownership boundaries needed for safe, deterministic parallelism:

- **Context-free canonical identities (`FA01`):**
  [`DefinitionId`](../crates/kagari-base/src/identity/definition.rs) and
  [`ModuleIdentity`](../crates/kagari-base/src/identity.rs) are immutable,
  `Send + Sync` reference-counted values with no shared mutable table lock.
- **Typed executable identities (`FA02`) and strict shared layers (`FA03`):**
  `kagari-base`, `kagari-types`, and `kagari-exec` separate language semantics
  from executable contracts, and
  [`ConcreteFunctionIdentity`](../crates/kagari-exec/src/exec_types.rs) gives
  every monomorphized or generated executable entry a canonical ordering key.
- **Per-body isolated HIR (`FA04`):**
  [`HirNodes`](../crates/kagari-hir/src/hir/nodes.rs) stores each executable
  body in an independent frozen `Arc<Body>` + `Arc<BodySourceMap>`, and
  [`LoweringId`](../crates/kagari-hir/src/hir/ids.rs) allocates via `AtomicU64`.
- **Unified `Ty` and split semantic facts (`FA05`):**
  [`Ty`](../crates/kagari-types/src/ty.rs) is immutable and `Send + Sync`,
  `BodyCheckResult` isolates per-body checking outputs, and `SemaQueries`
  defines a read-only borrowing boundary over checked signatures and
  [`AggregateCatalog`](../crates/kagari-sema/src/aggregates.rs).
- **Unified immutable views and bounded caching (`FA06`):**
  [`SemanticDb`](../crates/kagari-sema/src/db.rs) and `ProjectView` separate
  source-bound snapshot views from reusable pure semantic facts, with
  non-blocking cancellation isolation.

**Explicit non-goals:**

- No lock-based concurrent query graph (e.g., concurrent Salsa).
- No change to language semantics, diagnostic ordering, compile limits,
  cancellation contracts, or `.kbc`/MIR/ABI wire formats.
- No mandatory global thread pool in embedded hosts or browser WASM.

## 2. Core Model: Staged Fork-Join Data Parallelism

### Selected mechanism

Use **staged fork-join data parallelism** across explicit immutable phase
barriers:

1. **Freeze** the previous stage's output into an immutable `Sync` input view.
2. **Fork** independent work items (files, modules, top-level bodies, compiled
   functions) across workers through a host-controlled executor.
3. **Join** all worker outputs at the stage barrier and **merge in canonical
   order** (`FileId` / `ModuleIdentity` / `DefinitionId` /
   `ConcreteFunctionIdentity`) before starting the next stage.

### Why fork-join instead of fine-grained concurrent queries

Fine-grained concurrent query graphs require per-key locking, cycle detection
across threads, and thread-safe memo tables on hot paths. In a compiler with
mutually recursive imports, traits, and associated projections, that introduces
deadlock risk, lock contention, and non-deterministic cycle diagnostics.

Staged fork-join keeps hot checking and lowering loops completely lock-free,
prevents deadlocks by construction, guarantees byte-identical outputs across
thread counts, and collapses cleanly to zero-overhead sequential iteration on
`wasm32` or small scripts.

### Primary references and differing assumptions

| Reference | Mechanism borrowed | Kagari assumptions that differ |
| --- | --- | --- |
| `rustc` parallel compilation (`-Z threads`, Rayon fork-join over frozen HIR/MIR/CGU phases) | Barrier-phased data parallelism over immutable per-item inputs with deterministic ordered collection. | Kagari is an **embedded scripting runtime** (not only a CLI binary) and targets **`wasm32`** (`kagari-web`). It cannot unconditionally spawn a global Rayon pool, must honor cooperative [`CancellationToken`](../crates/kagari-base/src/cancellation.rs), and must preserve deterministic prefix-debit compile limits across modules. |
| Cranelift per-function compilation (`cranelift_codegen::Context` + shared `Arc<dyn TargetIsa>`) | Share one immutable [`TargetIsa`](../crates/kagari-codegen-cranelift/src/lib.rs) across workers while each worker reuses a thread-local `codegen::Context` and `FunctionBuilderContext`, publishing compiled buffers in canonical order. | Kagari's JIT/AOT outputs remain subject to runtime ABI verification, source-free loading, and deterministic AOT manifests; parallel codegen only accelerates per-function compilation, never bypassing publication or correspondence checks. |

## 3. Concrete Scenario: 1 Thread vs 4 Threads

Consider a 24-module workspace with 400 functions compiled with `threads = 1`
versus `threads = 4`:

- **Input:** one `SourceSnapshot` + `PackageEnvironment` + `CancellationToken`.
- **Stage 1 (Parse + Lower):** 24 physical files fan out across 4 workers. Each
  worker parses its file and lowers any inline submodules sequentially within
  that file's task, returning `(FileId, PreparedFile)`. At the barrier, results
  are assembled in canonical `FileId` / `ModuleIdentity` order.
- **Stage 5 (Body check):** after declarations, signatures, and required
  constant owners are frozen, 400 top-level `BodyOwner` tasks read from the
  immutable `Sync` signature/aggregate snapshot in parallel. Each worker emits
  an isolated `BodyCheckResult`. At the barrier, per-body diagnostics are
  collected in authored declaration order per module and truncated once at the
  module level (`max_semantic_diagnostics`), preserving `is_valid`
  independently of truncation.
- **Failure during parallel lowering (worker 3 fails before worker 1):**
  suppose function #310 hits `MirLoweringError` on worker 3 at `t = 4 ms`,
  while function #12 hits a different `MirLoweringError` on worker 1 at
  `t = 7 ms`. Worker 3 triggers a compilation-local early-stop signal so idle
  work exits quickly, but at the join barrier the driver inspects completed
  slots in canonical order and **returns function #12's error** (or
  `Cancelled` if the caller's external `CancellationToken` was triggered).
  Returning the first error in completion order is forbidden.
- **Output comparison:** diagnostic sequence, emitted `.kbc` bytes (SHA-256),
  and `public_abi_fingerprints` are **byte-for-byte identical** between
  `threads = 1` and `threads = 4`.

## 4. Pipeline Stage Map

| Stage | Current owners | Parallelism | Unit | Read-only inputs | Deterministic merge / barrier |
| --- | --- | --- | --- | --- | --- |
| **1. Parse + HIR Lower** | [`kagari-syntax`](../crates/kagari-syntax/src/parser.rs), [`kagari-hir::lower`](../crates/kagari-hir/src/lower.rs), [`kagari-sema::db`](../crates/kagari-sema/src/db.rs) | **Parallel** | Physical `FileId` (inline submodules run sequentially inside their physical file task) | `SourceSnapshot`, `ParseLimits` | Assemble by `FileId` / `ModuleIdentity`; Tier-1 cache updated once at barrier. |
| **2. Module Graph & Import Solver** | [`kagari-hir::imports`](../crates/kagari-hir/src/imports.rs) | **Serial** | Workspace | Frozen `LoweredModule`s, `PackageEnvironment` | Fixed-point cross-module re-export/glob/prelude pass; small share of wall time, serial guarantees deterministic cycle/conflict diagnostics. |
| **3. Signatures & AggregateCatalog** | [`kagari-sema::typeck`](../crates/kagari-sema/src/typeck.rs), [`aggregates`](../crates/kagari-sema/src/aggregates.rs) | **Parallel signatures -> Serial catalog merge** | Module for signature checking; trait group for large impl-overlap checks | Frozen `ModuleGraph`, `Declarations` | Requires removing `RefCell` in [`TypeCatalog`](../crates/kagari-sema/src/typed_imports/types.rs). Merge `AggregateCatalog` in `ModuleIdentity` order. |
| **4. Constants (On-Demand)** | [`kagari-sema::typeck`](../crates/kagari-sema/src/typeck.rs) | **Parallel across owners** | Constant owner `ModuleIdentity` | Frozen signatures & `AggregateCatalog`, `ConstLimits` | Existing constant evaluation follows local dependencies only; each owner evaluates its own constants in local dependency order, then publishes `(DefinitionId -> (Ty, ScalarValue))` + validity flag. |
| **5. Body Resolve + Type Check** | [`kagari-sema::resolver`](../crates/kagari-sema/src/resolver.rs), [`kagari-sema::typeck`](../crates/kagari-sema/src/typeck.rs) | **Strongly parallel** | Top-level `BodyOwner` (named local functions stay with their enclosing top-level body) | Frozen `SemaQueries`, `AggregateCatalog`, constant owners | Collect `BodyCheckResult` in declaration order; apply module-level `max_semantic_diagnostics` truncation after join. |
| **6. Admission, Layouts & Instance Discovery** | [`kagari-compiler::source::admission`](../crates/kagari-compiler/src/source/admission.rs), [`lower`](../crates/kagari-compiler/src/source/lower.rs) | **Admission/ABI parallel per module; Instance discovery & prefix-debit accounting serial** | Module / Program worklist | Frozen `CheckedProgram`, `ExecutableModule`s | Preserves exact prefix-debit compile budgets ([`ModuleLoweringUsage`](../crates/kagari-compiler/src/source/lower.rs)) and canonical `ConcreteFunctionIdentity` discovery order. |
| **7. MIR Lower/Opt/Verify & Bytecode Emit/Verify** | [`kagari-compiler::source::lower`](../crates/kagari-compiler/src/source/lower.rs), [`kagari-mir`](../crates/kagari-mir/src/lib.rs), [`kagari-bytecode`](../crates/kagari-bytecode/src/lib.rs) | **Strongly parallel** | Per `MirModule` first, then per `ConcreteFunctionIdentity` function once inputs/layouts are frozen | Frozen `ModuleLoweringInputs`, `Layouts`, verified `MirModule`s | Assemble functions and tables in canonical `ConcreteFunctionIdentity` order; run lightweight cross-function link verification after join. |
| **8. Cranelift JIT / AOT Codegen** | [`kagari-codegen-cranelift`](../crates/kagari-codegen-cranelift/src/lib.rs) | **Strongly parallel** | Verified function | Shared `Arc<dyn TargetIsa>`, frozen function list | Each worker reuses a thread-local `cranelift_codegen::Context` + `FunctionBuilderContext` to compile into a `CompiledCode` buffer; main thread defines/publishes into `JITModule` / `ObjectModule` in canonical order. |

## 5. Host-Controlled Executor Abstraction

Because Kagari is embedded into host applications (game engines, servers, IDE
processes) and runs on single-threaded `wasm32` (`kagari-web`), crates MUST NOT
hardcode global thread-pool calls (`rayon::par_iter`) directly in analysis or
compilation loops.

Introduce a narrow execution policy in `kagari-base::parallel` behind an
optional `parallel` Cargo feature (disabled by default on `wasm32`):

```rust
/// Host-configured compilation parallelism policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Parallelism {
    /// Run everything on the calling thread (default on wasm32 and small inputs).
    #[default]
    Serial,
    /// Use a bounded worker count (capped by host/library ceiling, e.g. `min(n, 8)`).
    Bounded(usize),
}

/// Narrow fork-join map over an indexed slice, preserving input order.
pub trait ParallelExecutor: Send + Sync {
    fn map_ordered<T, U, F>(&self, items: &[T], work: F) -> Vec<U>
    where
        T: Sync,
        U: Send,
        F: Fn(&T) -> U + Sync;
}
```

Operational rules:

- **Small-input serial threshold:** when `items.len()` (or total input size) is
  below a measured threshold (e.g., fewer than 4 files for Stage 1, fewer than
  16 bodies for Stage 5, or fewer than 16 functions for Stage 7/8), execute
  directly on the calling thread even when `Parallelism::Bounded` is enabled.
  Short scripts (such as Playground snippets or single-file CLI runs) pay zero
  thread-dispatch overhead.
- **Host-owned thread pools:** hosts that already run their own worker pool can
  supply a `ParallelExecutor` implementation instead of spawning a second pool.
- **Zero-cost `wasm32` compilation:** without the `parallel` feature,
  `map_ordered` compiles down to `items.iter().map(work).collect()`.

## 6. Non-Negotiable Invariants & Current Code Blockers

### Invariants

1. **Byte-for-byte determinism (`threads = 1` == `threads = N`):**
   - No parallel task may push directly into shared order-sensitive tables
     (diagnostics, string/symbol pools, function slots,
     `PortableDefinitionTable`, or artifact tables).
   - Every parallel phase produces ordered per-item results and merges
     deterministically at its barrier.
2. **Cooperative cancellation & deterministic first-error selection:**
   - Every worker shares the caller's atomic `CancellationToken` and continues
     polling at existing cancellation checkpoints.
   - A compilation-local `AtomicBool` early-stop flag lets workers abort early
     after any task returns a non-cancellation error, while the join barrier
     selects the first error in canonical item order (preferring external
     `Cancelled` if the caller cancelled).
3. **Compile budgets and diagnostic truncation:**
   - Prefix-debit resource limits (`ModuleLoweringUsage`: generic admissions,
     instruction charges, generic products) remain evaluated in canonical module
     order; parallel workers compute exact local usage counts without weakening
     or reordering limit checks.
   - `max_semantic_diagnostics` truncation remains at the module/analysis-result
     level after joining ordered body diagnostics, with `is_valid` computed
     before truncation.
4. **Memory ceiling & worker scratch reuse:**
   - `N` workers hold `N` live scratch buffers (`BodyBuilder`, type-check
     workspace, `MirFunction`, `cranelift_codegen::Context`). Cap default
     parallelism (e.g. `min(available_parallelism, 8)`), reuse per-worker
     Cranelift contexts across functions, and measure **peak RSS** alongside
     wall time on every benchmark.

### Concrete `Sync` blockers observed in the current codebase

Auditing `kagari-hir`, `kagari-sema`, `kagari-compiler`, `kagari-mir`,
`kagari-bytecode`, and `kagari-codegen-cranelift` at `f66cff432` shows the
pipeline is already close to `Send + Sync`; only four localized spots block
parallel sharing:

| Location | Current field | Required change before parallelizing its stage |
| --- | --- | --- |
| [`crates/kagari-sema/src/typed_imports/types.rs`](../crates/kagari-sema/src/typed_imports/types.rs) | `TypeCatalog::{surfaces, aliases}: RefCell<...>` | Pre-materialize or switch to `OnceLock` / immutable map before Stage 3 parallel signature checking. |
| [`crates/kagari-sema/src/db.rs`](../crates/kagari-sema/src/db.rs) | `SemanticDb::environment_fingerprint: OnceCell<String>` | Replace with `OnceLock<String>` so `SemanticDb` / shared config state has no `!Sync` cell. |
| [`crates/kagari-compiler/src/source/work_metrics.rs`](../crates/kagari-compiler/src/source/work_metrics.rs) | Thread-local `COUNTS: Cell<Snapshot>` | Switch to atomic counters or aggregate per-worker deltas at barriers (or gate metric assertions to `Serial`). |
| [`crates/kagari-hir/src/imports/catalog.rs`](../crates/kagari-hir/src/imports/catalog.rs) & [`resolve.rs`](../crates/kagari-hir/src/imports/resolve.rs) | `observations: &'a RefCell<HashSet<Observation>>` | Stage 2 stays serial, so this does **not** block `PC01`–`PC03`; only revisit if Stage 2 profiling ever warrants parallelizing local observation collection. |

## 7. Phased Rollout Plan (Deferred)

Do not activate implementation until a concrete multi-module profiling baseline
justifies each phase. Follow the measurement-first sequence below:

### `PC00` — Stage-Level Profiling Baseline (No Parallelism Yet)

- Instrument a representative multi-module compilation workload (e.g., 20–50
  modules, generics, trait impls, MIR opt/verify, `.kbc` emission, and
  Cranelift JIT/AOT where supported) and record wall time and peak RSS for each
  of Stages 1–8 on a single thread.
- Record toolchain, machine, profile, cache state, and per-stage percentages.
- Confirm which stages actually dominate compile latency before writing worker
  code; skip or reorder phases if a stage accounts for < 5% of total compile
  time.

### `PC01` — Executor Abstraction, `Sync` Cleanup & Frontend Parallelism (Stages 1 & 5)

- Add `kagari-base::parallel` (`Parallelism`, `ParallelExecutor`, `parallel`
  Cargo feature, `wasm32` serial fallback, small-input threshold).
- Remove the `RefCell` / `OnceCell` blockers in `TypeCatalog` and `SemanticDb`.
- Parallelize Stage 1 (per-file Parse + Lower) and Stage 5 (per-body lexical
  resolve + type check) with deterministic ordered merge and module-level
  diagnostic truncation.
- **Acceptance:** `threads = 1` vs `threads = 4` produce identical diagnostics
  and `CheckedProgram` facts; mid-flight cancellation and deterministic
  first-error tests pass; `wasm32` builds cleanly without `parallel`; measured
  multi-module frontend speedup and peak RSS delta recorded.

### `PC02` — Backend Per-Module / Per-Instance Parallelism (Stage 7)

- Freeze Stage 6 outputs (`ModuleLoweringInputs`, `Layouts`, canonical
  `ConcreteFunctionIdentity` list, and exact prefix-debit budgets).
- Parallelize MIR optimization, MIR verification, bytecode emission, and local
  bytecode verification across modules/instances, assembling `MirModule` and
  `BytecodeModule` in canonical order before cross-function link verification.
- Update `work_metrics` for deterministic multi-thread accounting.
- **Acceptance:** `threads = 1` vs `threads = 4` produce **byte-identical
  `.kbc` artifacts (SHA-256)** and identical `public_abi_fingerprints`;
  Core/Std `generate_standard_image --check` passes identically under both
  modes; prefix-debit compile-limit failures remain deterministic; source-free
  loading and reload contracts remain unchanged; wall time and peak RSS
  measured.

### `PC03` — Cranelift Function-Level Parallel Codegen (Stage 8)

- Compile verified functions in parallel in `kagari-codegen-cranelift` using
  shared `Arc<dyn TargetIsa>` and per-worker reusable `cranelift_codegen::Context`
  + `FunctionBuilderContext`, then publish compiled buffers into `JITModule` /
  `ObjectModule` in canonical function order.
- **Acceptance:** deterministic AOT/JIT symbol and manifest correspondence,
  actual native execution and Windows AOT consumer checks pass, cancellation
  polled between function units, and cold AOT compile time + peak RSS
  measured against the single-threaded baseline.
