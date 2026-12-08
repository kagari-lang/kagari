# Backend & Runtime Execution Implementation Plan (`RE00`–`RE04`)

**Status:** `RE00`, `MC01` and `MC02` are implemented. `MC03` implements the
Host contraction and internal compact product through Slice 2; see its local
evidence, unsupported cases and carried baseline failures below. `RE01`
implements the internal synchronous kernel. `RE02` implements private Compact
async execution and scalar Host field access; see its local evidence and cutover
limits below. `RE03` has private Compact execution and cutover-readiness
work in progress. Public cutover and `RE04` are not activated.
Prerequisite milestones complete on branch `design/hir-native-model`:
`FA01`–`FA06` (`f66cff432`), `SY01`–`SY04` (`089370cb8`), `SE01`–`SE04`
(`2faa82413`), and subsequent sema hardening up to **`d8962fdd1`**.
**Immediate pre-`RE00` paired baseline:** `d8962fdd1`
(`fix(sema)!: Guard trait scans and projection replay`).
**Frozen post-`SE04` cumulative reference:** `2faa82413`.
**Per-phase attribution rule:** Measure every phase against its **immediately
preceding accepted phase** using the same benchmark driver (`RE00` pairs against
`d8962fdd1` via `--baseline-executable <frozen_bin>`); use `2faa82413` only for
cumulative end-to-end reporting.
**Known pre-existing baseline failure on `d8962fdd1`:**
`kagari::runtime::tests::language::callable_traits::admission::forged_constraint_operations_are_rejected_before_execution`
currently fails on `d8962fdd1` (`panicked at crates/kagari/src/runtime/tests/language/callable_traits/admission.rs:74:9: forged witness 3`).
Because that test compiles a generic virtual method on a dynamic interface
(`val runner: Invoke = Runner {}`), under `RE00`'s whole-trait rule it would
otherwise fail earlier at its compile `.unwrap()`. In `RE00`, explicitly
**split** its coverage: cover the old generic-method-on-interface shape via a
source-free interface-admission negative test, and preserve the valid concrete
forged-target / signature / owner verification assertions on a legal concrete
artifact (never misclassifying a new compile-time rejection as the old baseline
failure).
**Target audience:** Implementing agents executing **one phase per PR/branch**
(larger phases may naturally use 2–3 ordered commits inside the same phase
branch, e.g., emit then delete). Full-workspace test suites and exhaustive
feature/backend/platform matrices remain CI-only.

**Authoritative architecture references (do not duplicate full sketches here):**
- [Compiler, MIR, and Bytecode Architecture Design (`MC01`–`MC03`)](compiler-mir-architecture-design.md)
- [Runtime Execution Architecture Design (`RE00`–`RE04`)](runtime-execution-architecture-design.md)
- [Parallel Compilation Architecture Design](parallel-compilation-design.md)
- [Runtime Ownership & Host API](runtime-ownership-and-host-api-design.md)
- [Execution Specification](spec/execution.md) and [Module Activation](spec/module-activation.md)

---

## 1. Strategic Order, Target Footprint, and Non-Negotiable Rules

### 8-Phase Sequential Execution Order (Zero Broken-Workspace Phases, Zero Throwaway Rewrites)

The backend and public facade currently total ~207.5k production lines across
`kagari-runtime` (108.1k), `kagari-gc` (6.5k), `kagari-exec` (30.3k),
`kagari-compiler` (21.6k), `kagari-bytecode` (21.5k), `kagari-mir` (11.1k), and
`kagari` (8.4k), plus consumers in `kagari-stdlib` (1.0k prod), `kagari-derive`,
`kagari-cli`, and `kagari-web`.

Executing sequentially across **8 crisp, 100%-compiling phases** eliminates
merge conflicts, keeps every performance attribution single-variable, and avoids
writing any throwaway runtime LSRA bridge:

```text
Track 1: Compiler, MIR & Compact .kbc (existing runtime stays green throughout!)
  1. RE00 (Whole-trait object safety + IteratorExt + full monomorphization + delete shared templates)
       └─▶ 2. MC01 (Object-safe Iterable migration + retire PortableMir/mir::codec + incremental demand closure eliminating candidate rebuilds)
             └─▶ 3. MC02 (Slice 1: Block-Param SSA MIR + legacy_bridge + Cranelift 1:1 parity; Slice 2: Sound SSA Opt Suite)
                   └─▶ 4. MC03 (Slice 0A: Host single-field migration; Slice 0B: .kbc v2 format & window/verify spec; Slice 1: Unfused .kbc v2 + verify + Cranelift lift; Slice 2: Exact-type LSRA, oracle-backed fusions & async liveness)

Track 2: Zero-RefCell Runtime Kernel & Full Cutover (zero duplicate LSRA!)
  5. RE01 (Slice 1: 128B-PageHeader heap + GcSlot + Miri; Slice 2: MC03 sync kernel + full-image reload; Slice 3: end-to-end sync objects/closures/interfaces/fusions)
       └─▶ 6. RE02 (kernel/{task,host}: inline-tail FutureObj, 4-step park, drive_bounded, HostStore)
             └─▶ 7. RE03 (kernel/native + first-class Engine/Runtime + derive + thin kagari + stdlib/cli/web cutover)
                   └─▶ 8. RE04 (Delete legacy runtime, kagari-gc, .kbc v1, redundant exec machinery + final bench)
```

### Target Global Footprint (Backend & Facade Production Code)

| Crate / Subsystem | Current Prod LOC (`d8962fdd1`) | Target After `RE04` | Architectural Outcome |
| --- | ---: | ---: | --- |
| `kagari-exec` | 30.3k | **~3–5k** | Pure concrete POD contracts (zero symbolic witness/proof/shadow-verifier/duplicate-wire bloat). |
| `kagari-mir` | 11.1k | **~5–7k** | Pure in-memory Concrete Block-Param SSA + interpreter/Cranelift passes (zero wire codec). |
| `kagari-compiler` | 21.6k | **~10–13k** | Incremental concrete demand closure + direct SSA lowering + compile-time Two-Pool LSRA & `O(N)` peephole. |
| `kagari-bytecode` | 21.5k | **~4–6k** | Compact ~108 `CompactOp(u32)` `.kbc` v2 + independent verifier (linear structural scan + budgeted init/access + async-only `park_liveness`). |
| `kagari-runtime` + `kagari-gc` | 114.6k | **~14–20k** | Single crate, 6 zero-`RefCell` subsystems, 7-class 4 KB paged GC, first-class `Engine`/`Runtime` API. |
| `kagari` (SDK umbrella) | 8.4k | **~0.5–1k** | Razor-thin feature-composed SDK umbrella (zero second `Engine`/`Runtime` wrapper layer). |
| **Total Backend + Facade** | **~207.5k** | **~37–52k (~4×–5× leaner)** | Higher throughput, ~5–16 KB/actor idle RSS, sub-ms reload, ready for parallel compile & LLVM AOT. |

### Master Phase Summary

| # | Phase | Focus | Primary Crates | Retires / Unlocks |
| --- | --- | --- | --- | --- |
| 1 | **`RE00`** | Whole-trait object safety, `IteratorExt`, full monomorphization & symbolic-shared deletion | `kagari-sema`, `library/core`, `library/std`, `kagari-types`, `kagari-exec`, `kagari-compiler`, `kagari-mir`, `kagari-bytecode`, `kagari-runtime`, `kagari`, `kagari-stdlib`, `kagari-core-image`, `docs/spec/` | Retires method-generic dynamic interfaces, `SharedCall`/`GenericBody`/`ConstructionTarget::Bound`/`SharedTuple` templates & symbolic witnesses; retains concrete `NativeCallableApplication`, concrete `TypeNormalization`, closed `Iterable` views, `?`, and `Protocol::Fn`; refreshes `core.kbc` & `standard.kbc` once. |
| 2 | **`MC01`** | Object-safe `Iterable` protocol migration, `PortableMir`/`kagari-mir::codec` retirement & freeze-plan collector | `library/core`, `kagari-types`, `kagari-sema`, `kagari-compiler`, `kagari-mir`, `kagari-bytecode`, `kagari-exec`, `kagari-runtime`, `kagari`, `kagari-core-image`, `kagari-stdlib`, `docs/spec/` | Migrates `Protocol::Iterable` (dropping `type Iter`) & `Sum`/`Product` callbacks, retires `InterfaceViewRecord` / `InterfaceResultAdapter` / `views.rs`, explicitly retires `PortableMir` + `kagari-mir::codec` (Route A rhythm 1), replaces `program.rs` candidate rebuild loop with pre-freeze discovery (retaining per-module IDs), and removes throwaway `candidate.rs` `verify_mir`. |
| 3 | **`MC02`** | Concrete Block-Param SSA `kagari-mir`, `legacy_bridge`, Cranelift & sound SSA opt suite (2 slices) | `kagari-mir`, `kagari-compiler`, `kagari-codegen-cranelift` | **Slice 1:** Replaces flat non-SSA `MirFunction` with semantic-typed Block-Param SSA + `legacy_bridge` + Cranelift (preserving boxed `Option`, typed-path ops, scalar TCO & 1:1 parity vs. `MC01` `f5743e022`). **Slice 2:** Adds sound SSA opt suite (function-local constructor projection, path-safe CSE/load forwarding, pure non-trapping LICM; call rewrites move to `MC03`/`RE03`) + `None` vs. `Release` differential oracle. |
| 4 | **`MC03`** | Host single-field contraction, `.kbc` v2 format & verification spec, Dual-Bank LSRA & Cranelift v2 lift | `kagari-sema`, `kagari-analyzer`, `kagari-exec`, `kagari-bytecode`, `kagari-compiler`, `kagari-runtime`, `kagari-codegen-cranelift` | **Slice 0A:** Contracts Typed Path Mutation to single-level `HostGetField`/`HostSetField` + immediate `define_host_field`/`bind_host_field` API (rejecting Host-field `+=` in `kagari-sema`). **Slice 0B:** Freezes 5-consumer `.kbc` v2 encoding, overflow rules, outgoing-window verification contract & `VerifiedCompactProgram` tables/diagnostics. **Slice 1:** Unfused sync `.kbc` v2 emit → decode → independent verify → Cranelift `Native` execution. **Slice 2:** Exact-type LSRA reuse, oracle-backed fusions only (non-scalar/multi-block fusions activate in `RE01`), async `park_liveness` & Gate 4 fuzzing. (Public CLI `kg run --jit file.kbc` opens in `RE03`.) |
| 5 | **`RE01`** | New zero-`RefCell` runtime core (`kernel/{heap,vm,code}`) in 3 slices | `kagari-runtime`, `kagari-bytecode`, `kagari-compiler` | **Slice 1:** 128B-`PageHeader` 7-class 4 KB `4×u64` bitmap GC + `GcSlot(Option<GcPtr>)` + standalone Miri/GC stress. **Slice 2:** Minimal sync `kernel/{code,vm}` executing `MC03`'s existing scalar/branch/`CallDirect` `.kbc` v2 (exact Dual-Bank handoff, full `Arc<ProgramImage>` reload retention, spec-preserving static init & full cancellation boundaries). **Slice 3:** End-to-end compact emitter + verifier + VM for core sync heap objects, `Switch`, `JumpIf*`/`ForLoop*`/`StrConcatN`, `static`, closures/cells, interfaces/vtables & scalar `TailCallSelf` (boxed `Option`; ref tail-transfer & unboxed `OptionScalar32`/`OptionRef` deferred). |
| 6 | **`RE02`** | Async `kernel/task/` & host `kernel/host/` | `kagari-runtime` | Inline-tail Dual-Bank `FutureObj`, 4-step overlapping-window parking, `drive_bounded`, `HostStore`/`HostHandleObj` (incl. `rt.scope_host` RAII scoped borrows) + 3-gen reload GC gates. |
| 7 | **`RE03`** | Three-Tier `native/`, first-class facade, `kagari-derive` & full workspace cutover | `kagari-runtime`, `kagari-derive`, `kagari-stdlib`, `kagari`, `kagari-cli`, `kagari-web`, `kagari-core-image` | Tier-0 / Tier-1 (`LeafRead`+`LeafMut`) / Tier-2 natives (`(r_arg_base, s_arg_base)` reentry-safe + `with_traced_mut`), first-class `Engine`/`Runtime` + `Program`-scoped `TypedFunc`, `#[derive(HostType)]` auto-fields, collapses `kagari` to ~0.5k thin umbrella, migrates stdlib/CLI/web, refreshes `core.kbc` & `standard.kbc` in `.kbc` v2, and owns publication/admission and runtime acceptance for deferred call rewrites. |
| 8 | **`RE04`** | Legacy retirement, `kagari-exec` POD slimming & final benchmark acceptance | `kagari-runtime`, `kagari-gc` (deleted), `kagari-bytecode`, `kagari-compiler`, `kagari-exec`, `Cargo.toml`, `docs/` | Deletes all 3 temporary bridges, legacy runtime (43 modules), `kagari-gc`, legacy `.kbc`/placement and internal-mirror tests; closes final benchmark gates. |

### Finite Temporary-Coexistence Registry (Mandatory Removal in `RE04`)

Per `AGENTS.md`, temporary bridges are strictly bounded and MUST be deleted at
their named checkpoint — never retained as permanent compatibility layers:

| Temporary Bridge | Introduced In | Purpose | Hard Removal Gate |
| --- | --- | --- | --- |
| `kagari-compiler::bytecode::legacy_bridge` (Block-Param SSA MIR → legacy `BytecodeModule`) | `MC02` | Validates `MC02` SSA passes against existing runtime & full semantic suite before touching runtime. | **Deleted in `RE04`** |
| `kagari-bytecode::compact` alongside legacy `BytecodeInstruction` | `MC03` | Allows standalone `.kbc` v2 emission, linear `O(N)` verifier & fuzzing before runtime cutover. | **Promoted to sole `kagari-bytecode` in `RE04`** |
| `kagari-runtime::kernel` alongside legacy 43 runtime modules | `RE01`–`RE03` | Keeps workspace 100% compiling while building & cutting over the zero-`RefCell` kernel. | **Legacy modules + `kagari-gc` deleted & `kernel/` promoted in `RE04`** |

### Non-Negotiable Rules for Implementing Agents

1. **No freelancing on architecture:** Follow exact layouts, invariants, and
   ownership rules in [compiler-mir-architecture-design.md](compiler-mir-architecture-design.md)
   and [runtime-execution-architecture-design.md](runtime-execution-architecture-design.md).
   Do not introduce unauthorized `pub use` re-exports
   (`scripts/structure-exceptions.toml`), `foo/mod.rs`, or production glob
   imports.
2. **Zero `RefCell` / `Rc` inside `kagari-runtime::kernel`:** All
   internal runtime state uses plain Rust `&mut` split borrows across
   `Runtime { heap, vm, code, hosts, tasks, debug }` (narrow, non-reentrant
   `std::cell::Cell` is permitted only for the thread-local `Scratch` pool in
   `vm/scratch.rs` and the copy-only `BorrowState` counter in `host/store.rs`,
   with zero `RefCell` dynamic borrow panics and zero `Rc`).
3. **Never trust serialized `park_liveness` or unverified slots from `.kbc`:**
   `.kbc` v2 does NOT serialize `park_liveness`. The independent verifier runs
   linear structural/type/boundary checks plus budgeted definite-assignment
   initialization and access checks on all functions, and independently derives
   `PreparedFunc::park_liveness` (preserving debug-active refs) for `is_async`
   functions.
4. **Preserve Kagari semantics at every phase:** Left-to-right once-only
   evaluation, checked arithmetic trap order, alias-mutable readonly views,
   hot-reload call selection (never statically inline reloadable user named
   calls — including same-module `private` helpers that a retained v1 closure,
   parked `Future`, or in-flight frame must still dispatch to v2 after reload;
   only calls with verified immutable publication authority are candidates for
   the deferred sealed inlining, and future reloadable-user inlining requires
   a separate contract, such as an epoch guard or a non-reloadable release/AOT
   mode), exact `ErrorOriginTable` / `FuncDebugInfo` source attribution, and
   deterministic output across runs.
5. **No fake green or weakened coverage:** Do not delete failing semantic tests
   to hide regressions; only retire tests specifically targeting explicitly
   removed mechanisms (documenting each retirement in the commit body).
6. **Mandatory local acceptance at every phase:**
   ```text
   uv run --locked scripts/check_structure.py
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   git diff --check
   ```
   Plus each phase's focused contract tests and paired benchmark checks below.
   Full-workspace `cargo test --workspace --no-fail-fast` remains CI-only.

---

## 2. Phase `RE00` — Whole-Trait Object Safety, Full Monomorphization & Symbolic-Shared Retirement

### Objective
Adopt the Rust/Go/C++ **whole-trait object-safe dynamic interface rule**, move
`Iterator` generic combinators to `IteratorExt`, monomorphize all reachable
script bodies, layouts, vtables, concrete tuple bridges, and native applications
concretely, and immediately retire all dead symbolic/shared-generic machinery —
while **explicitly retaining concrete native callback bindings
(`NativeImport::callables`), concrete `TypeNormalization`, closed `Iterable`
erased views, `Protocol::Fn`, and `Protocol::Try`/`FromResidual`**.
*(Implementation discipline: prove the new concrete path first using the
existing verifier in Slice 1 — object safety + `IteratorExt` + concrete
emission/tuple bridges — then delete unreachable symbolic/wire code in Slice 2;
commit regenerated embedded images once the final `RE00` wire schema lands, or
regenerate in each commit if committing two independently runnable commits.)*

- **Design reference:**
  [Runtime §10 `RE00`](runtime-execution-architecture-design.md#10-staged-evolution-plan-and-open-detail-design-topics),
  [Runtime §3 retained-demand coverage](runtime-execution-architecture-design.md#code-fixed-width-compactop-monomorphized-preparedfunc-vtable-and-o1-hot-reload),
  [Compiler §1 Defect 1](compiler-mir-architecture-design.md#1-current-state-diagnosis-why-the-middlebackend-costs-126k-lines).

### Owned Files & Key Changes
1. **Language & Core Library — Whole-Trait Object Safety & `IteratorExt`
   (`kagari-sema`, `kagari-bytecode`, `library/core`,
   `library/std/std/prelude.kgr`, `docs/spec/`):**
   - **Whole-trait interface admission (no silent member stripping):** Any
     `trait` that declares or inherits a method-level generic member (or bare
     `Self` in non-receiver positions) **cannot be used as a dynamic interface
     value type at all** (e.g., `fn store(v: Forward) {}` is rejected even if
     `forward` is never called, and `trait Sub: Forward {}` →
     `fn store(v: Sub) {}` is rejected). Enforce this at **both** `kagari-sema`
     interface-type admission and source-free executable admission
     (`kagari-bytecode` verifier) — never only at call expressions.
   - **Trait-level type parameters stay 100% valid:** Static generic bounds
     (`F: Forward`) and generic interfaces with fixed non-generic method
     signatures (`Forward<i32>`) remain completely legal.
   - **Retire Host generic-interface bindings:** Remove dynamic generic-method
     binding support on Host interfaces; existing host interface tests retain
     fixed-slot, type-check, GC, and hot-reload assertions.
   - **Single mechanism for `Iterator` combinators — ordinary blanket
     `pub trait IteratorExt: Iterator` + `impl<I: Iterator> IteratorExt for I`:**
     - Move `map<U>`, `filter_map<U>`, `zip<R>`, `chain<R>`, `collect<D>`,
       `fold<A>`, `sum<D>`, and `product<D>` out of `trait Iterator` into
       `pub trait IteratorExt: Iterator` + `impl<I: Iterator> IteratorExt for I`
       (zero `Iterator`-specific method-lookup privilege).
     - Verify uniform ordinary trait-method lookup covers **all 3 receivers**:
       concrete (`Once`), generic (`I: Iterator`), and dynamic interface
       (`Iterator<Item = T>`).
     - **Visibility:** `--core-only` requires explicit
       `use core::iter::IteratorExt;`; `library/std/std/prelude.kgr` re-exports
       `IteratorExt` alongside `Iterator`/`Iterable`.
     - **Intentional breaking cleanup (documented in `docs/spec/`):** Removing
       `map` from `trait Iterator` intentionally removes overriding
       `Iterator::map` (the existing `Override.next()`/`map` override test
       becomes an explicit migration/rejection test). Preserve all laziness and
       evaluation-order assertions (`map`/`filter_map`/`fold` drive
       `self.next()`, `zip`/`chain` eagerly invoke `other.iter()` at
       construction, `collect`/`sum`/`product` dispatch statically to
       `FromIterator`/`Sum`/`Product`).
   - **Explicitly kept untouched in `RE00`:**
     - **Keep closed `Iterable` erased views (`InterfaceViewRecord` /
       `InterfaceResultAdapter`) in `RE00`:** `List<T>`, `Map<K, V>`, `Set<T>`
       currently inherit `Iterable<Item = T>` without `Iter`; `RE00` keeps
       closed `Iterable` views and eliminates only symbolic applications.
       Making `Iterable` itself object-safe (dropping `type Iter` so `iter()`
       returns `Iterator<Item = Self::Item>`) and deleting `InterfaceViewRecord`
       happens cleanly in **`MC01`**.
     - **Keep `Protocol::Fn` (permanently) and `Protocol::Try`/`FromResidual`
       (`ControlFlow?`) untouched:** Both specialize concretely with their
       callers; `Protocol::Fn` enables zero-overhead monomorphized/inlined
       `F: Fn(...)` higher-order callbacks.
2. **Full Concrete Monomorphization & Deduplicated Concrete Tuple Bridges
   (`kagari-compiler` — keep existing `Scheduler`, do NOT start `MC01` early):**
   - Monomorphize every reachable script body, closure, async resume entry,
     layout, fixed-slot vtable, and native application concretely; ensure
     infinite generic recursion still trips `CompileLimitExceeded`.
   - **Concrete deduplicated tuple interface bridges:** Emit deduplicated
     concrete bridges per supplying module and concrete `(tuple_ty, target_interface)`.
     Preserve boxing to compatible interfaces (for example, `(42, true)` as
     `Hash`), Host calls and reload coverage. `PartialEq`/`Eq` keep static
     calls, bounds and callbacks; `PartialEq::eq(self, other: Self)` already
     excludes both from dynamic interface values.
   - **Hot-reload retained demands (dynamic call demands != flat old instance
     list):** Keep using existing `Scheduler` and demand closure. Retained
     demands preserve **dynamic interface call demands** (over fixed non-generic
     interface slots) alongside live concrete entries and recompute coverage
     against live + newly introduced v2 implementations; source-free candidates
     missing any required concrete target reject publication atomically without
     advancing the epoch.
3. **Retire Symbolic Shared-Generic Machinery (Retain Concrete Callbacks,
   Concrete Construction Evidence & `TypeNormalization`):**
   - **DELETE (`kagari-types`, `kagari-exec`, `kagari-compiler`, `kagari-mir`,
     `kagari-bytecode`, `kagari-runtime`, `kagari`, `kagari-stdlib`):**
     `SharedCall`, `CallTarget::Shared`, `GenericBody`,
     `ConstructionTarget::Bound`, `ConstructionRequirement::bound_valid` and
     symbolic `ConstructionWitness` forwarding (`Forward`) paths,
     `SharedAdapterWitness`, `InterfaceTableKey::SharedTuple`, `TupleBinder`,
     `TupleProtocol`, symbolic `OperationWitness::{SharedMethod, SharedAdapter,
     Forward}`, shared-only proof checks in `exec_types/proofs/` and
     `kagari-bytecode/src/trait_bounds/`, `source/lower/instances/shared.rs`,
     `source/lower/expr/shared.rs`, `GenericEnv` / `environment_transport.rs`,
     retired host generic-interface handlers, and the legacy shared-reader
     rewrite in `shared_application` (retaining concrete native callback
     binding, return-value, and cleanup assertions).
   - **RETAIN & NARROW (`kagari-exec` + `kagari-bytecode` — verify closed
     artifacts with the existing verifier first, then prune strictly by real
     consumers rather than deleting by type name):**
     - Keep concrete callback bindings on `NativeImport::callables` (narrowed to
       concrete `NativeCallableApplication`) and their independent source-free
       verification in `kagari-bytecode` (protecting `[MyType]::eq`,
       `Sum`/`Product`, and collection equality against forged `.kbc` targets).
     - Keep **concrete `ConstructionWitness` and `ConstructionRequirement`**
       (used as fields of concrete construction evidence checked by fixed-slot
       `InterfaceCallContract` verification against applied bounds; only delete
       `Bound`/`Forward`/symbolic forwarding).
     - Keep concrete `TypeNormalization` on ordinary fixed-signature
       `InterfaceCallContract`s and its independent link verification (until
       `MC03`/`RE04`'s `[MirTy; total_regs]` linear verifier explicitly takes
       over).
4. **Regenerate Embedded Images (Two-Stage Build Order) & Isolate Migrated
   Benchmark:**
   - Regenerate `crates/kagari-core-image/{core.kbc,core.map}` and
     `crates/kagari-stdlib/image/{standard.kbc,standard.map}` once the final
     `RE00` wire schema lands (or per commit if committing two independently
     runnable slices) using the required two-stage order: **(1)** run generator
     with `--core-only` to write `core.kbc`, **(2)** rebuild the generator binary
     so `include_bytes!("../core.kbc")` embeds the freshly written Core image
     (a single process writing Core and Std still sees the old build-time Core!),
     **(3)** generate `standard.kbc`, and **(4)** run `--check`.
   - Move migrated `forms_shared_generic` (static `F: Forward` or fixed
     `Forward<i32>`) onto an independent migration-comparison run path, separate
     from the unchanged paired `--source-forms` fixture.

### Invariants & Local Acceptance (`RE00`)
- **Full-artifact zero-shared audit:** Across core, stdlib, and generic/interface/
  reload fixtures, assert zero generic function bodies and Native template
  applications, no `ValueType::Generic` in executable slots, no symbolic interface
  templates/bridges/retained-demand records, zero open layouts referenced by
  executable instructions (`MakeEnum`/`TestEnumVariant`/`ReadEnumPayload` and
  all frame slots MUST reference only concrete closed layouts), and zero
  remaining references to `CallTarget::Shared`, `ConstructionTarget::Bound`,
  `SharedCall`, `GenericBody`, `SharedTuple`, `TupleBinder`,
  `SharedMethodWitness`, `SharedAdapterWitness`, or `OperationWitness::Forward`.
  Verified declaration-owned generic `EnumLayout` blueprints (e.g., `Option<T>`,
  `Result<T, E>`, `ControlFlow<B, C>`, `Choice<T>`) may remain strictly as cold
  declaration metadata for closed Host/Native type application via
  `prepare_enum_layout` (retaining cross-installation type-argument rejection)
  and may never serve as open executable slots.
- **Focused tests (concrete module filters):**
  - `cargo test -p kagari-sema --lib -- typeck::interfaces typeck::supertraits`
    (never-called `fn store(v: Forward) {}` & inherited `trait Sub: Forward {}`
    negative tests; `IteratorExt` resolution across `Once`, `I: Iterator`, and
    `Iterator<Item = T>`)
  - `cargo test -p kagari-exec --lib -- call_contracts::interface native_import`
  - `cargo test -p kagari-mir --lib -- verify`
  - `cargo test -p kagari-bytecode --lib -- verifier` (concrete native-callback
    forged-target rejection, `TypeNormalization` link checks, source-free
    object-safety admission rejection)
  - `cargo test -p kagari-compiler --lib -- tests::interface_signatures tests::source_programs tests::abi_contracts tests::bytecode`
    (`kagari-compiler` has no `--test` integration target)
  - `cargo test -p kagari --lib -- runtime::tests::language::iteration_traits runtime::tests::language::interface_identity runtime::tests::language::trait_inheritance runtime::tests::language::instantiation runtime::tests::language::callable_traits runtime::tests::language::try_protocols runtime::tests::embedding::generic_reload`
    (hot-reload closure/parked `Future` inner-call dispatch to v2 / new impl —
    migrating the custom-carrier `generic_reload` case to static `Keep` so it
    still verifies old-closure ordinary `?` selecting the reloaded v2 impl —
    source-free reload missing-target atomic rejection, and split concrete
    forged-target / signature / owner assertions replacing the old `Invoke`
    shape in `forged_constraint_operations_are_rejected_before_execution`)
  - `cargo test -p kagari-stdlib --lib -- tests::execution::native_boundary tests::execution::source_programs`
    (concrete `shared_application`, fixed-slot host interfaces, concrete tuple
    boxing to Host, `[MyType]::eq`, `Sum`/`Product`)
  - `uv run python scripts/check_features.py --core-only` + regenerated
    `core.kbc` / `standard.kbc` `--check`
- **Paired benchmark vs. `d8962fdd1`:**
  - Freeze pre-`RE00` binary at `d8962fdd1` (`--freeze-baseline`) on a strict
    paired `--source-forms` manifest containing **only** unchanged inputs
    runnable on both revisions (covering the actual read fixture), then run
    `uv run python scripts/benchmark_lua.py --source-forms --baseline-executable <frozen_bin>`.
  - Report migrated `forms_shared_generic` separately as a **migration delta**.
  - Record a **multi-type, multi-implementation compilation workload**
    (specialized instance count, compile time, user `.kbc` size) alongside
    `core.kbc` / `standard.kbc` sizes.
- Required quality gates.

### Implementation and validation

Both slices are implemented. The compiler emits closed methods, Native callables,
layouts and tuple bridges. Executable contracts, MIR/KBC encoding, reload demand
records and Runtime no longer have symbolic execution routes or a legacy reader.
The final Core and Std images and selector maps were rebuilt in order and passed
`--check`; format and ABI identifiers were retained. Generic declarations and
concrete operation, construction and associated-type normalization evidence remain
independently verified. The migrated SDK admission test checks forged concrete
selections separately from rejecting method-generic interface value types.

**Enum scope:** RE00 keeps the cold declaration schema exception specified above.
The compiler's final wire audit checks that frame slots and enum instruction
operands are closed. A source-free Host/Native request can apply `Choice<T>` to
`Choice<i32>` with a validated type argument from its own installation, even if
no script previously emitted that application. A nested declaration payload
such as `Packet<T>::Data(Cell<T>)` checks the nested declaration without an open
`Cell<T>` execution layout. Forged schema references and mismatched dependencies
are rejected. The proposed later compiler-only enum inventory and fixed built-in
representations (`IntoSlot`/`FromSlot`, potential `Option` niches) are **not** an
RE00 acceptance rule. Before removing the cold schema path in a later phase,
decide whether to replace or deliberately narrow the public Host construction
contract and migrate its check without weakening provenance validation.

**Local results:** Structure, formatting, workspace Clippy, whitespace, the
Core-only feature check, dependency boundaries, and image consistency passed.
Focused source-free admission, callback, reload and lifecycle samples passed,
including SDK integration targets `artifact_features`, `async_facade` and
`async_execution`. The broader compiler filter had one baseline failure:
`range.end_bound()` without an import of `RangeBounds`. The missing-provider
Runtime enum assertion also failed identically on `d8962fdd1`, at native
identity validation rather than the expected type-application diagnostic. The
CLI probe `trait Inferred<T: Neg> { fn inferred(self, a: T) -> T::Output; }`
with an `Inferred<i8>` value type reaches MIR `InvalidGraph` on both revisions:
interface admission checks declared slot types before proving the closed
associated-type projection. The explicitly bound `Neg<Output = T>` control
works. These pre-existing issues are not fixed here.
The broader Std sample passed 155 of 178 tests; the remaining tests fail at
source setup on unavailable legacy collection imports or unresolved `Vec`.
One representative of each failure category was reproduced at `d8962fdd1`;
the remaining failures were not individually rerun on that baseline. Full-workspace
and exhaustive backend/platform tests remain CI-only.

**Measurement:** See [RE00 measurements](performance-baseline.md#re00-concrete-execution-windows-2026-12-06)
for the matched execution results, separate dispatch migration and concrete
instance/bytecode growth check.

---

## 3. Phase `MC01` — Object-Safe `Iterable` Protocol Migration, `PortableMir`/`codec` Retirement & Freeze-Plan Collector

### Objective
Execute three cleanly separated, independently attributable slices ahead of
`MC02`'s Block-Parameter SSA overhaul:
1. **Slice 1 — Full `Iterable` protocol migration (explicit `Iterable`, zero
   implicit `Iterator -> Iterable` magic):** Make `core::iter::Iterable`
   natively object-safe by removing `type Iter`
   (`fn iter(self) -> Iterator<Item = Self::Item>`), remove the implicit
   language `Iterator -> Iterable` adaptation in favor of explicit `impl
   Iterable` (Option A; evaluate constraint-aware blanket `impl<I: Iterator>
   Iterable for I` after the full backend/runtime plan completes), migrate
   language-item contracts, `IteratorExt` forwarding, and `Sum`/`Product`
   native callbacks, and delete `InterfaceViewRecord` /
   `InterfaceResultAdapter` / `views.rs` with zero collection-hierarchy
   breakage.
2. **Slice 2 — Explicit `PortableMir` & `kagari-mir::codec` retirement (Route A,
   Rhythm 1):** Under Early Development Policy, intentionally narrow unpublished
   source-free `.kbc` artifacts to **bytecode-only** during `MC01`–`MC02`
   (source-backed sessions continue to retain in-memory MIR for Cranelift JIT
   and `kg build --aot`) so `MC02` never rewrites 1.7k lines of throwaway MIR
   wire codec; source-free `.kbc` JIT returns cleanly in `MC03` by lifting
   `.kbc` v2 directly into Cranelift without dual representations.
3. **Slice 3 — Incremental demand closure before one candidate & per-site
   `verify_mir` deduplication:** Lower each body once. Close current and
   cumulative historical demands over borrowed products, then move the frozen
   products into one candidate. Build pre-optimization evidence, optimize
   where enabled, and independently verify the linked program and its retained
   coverage without a candidate rebuild loop.

- **Design reference:**
  [Compiler §4 Stage A](compiler-mir-architecture-design.md#4-stage-a--incremental-concrete-monomorphization-and-freeze-mc01),
  [Compiler §6.4 Native Backends](compiler-mir-architecture-design.md#64-future-native-backends-cranelift-jit-and-llvm-aot-readiness),
  [Parallel Compilation Stage 6–7](parallel-compilation-design.md#4-pipeline-stage-map).

### Owned Files & Key Changes
1. **Slice 1 — Object-Safe `core::iter::Iterable` Protocol Migration & Retiring
   `InterfaceViewRecord` (`library/core`, `kagari-types`, `kagari-sema`,
   `kagari-compiler`, `kagari-bytecode`, `kagari-exec`, `kagari-runtime`,
   `kagari-core-image`, `kagari-stdlib`):**
   - **Language-item contract (`crates/kagari-types/src/language/iteration.rs`):**
     Update `Protocol::Iterable` validation to expect exactly 1 associated type
     (`Item`) and `fn iter(self) -> Iterator<Item = Self::Item>` (dropping
     `type Iter: Iterator<Item = Self::Item>`).
   - **Core library, `IteratorExt` & explicit `impl Iterable` (Option A —
     `library/core/core/iter.kgr`, `kagari-sema`, `kagari-compiler`, tests):**
     - Simplify `pub trait Iterable` to
       `pub trait Iterable { type Item; fn iter(self) -> Iterator<Item = Self::Item>; }`.
     - **Retire implicit `Iterator -> Iterable` adaptation completely** (delete
       `explicit_precedes_adaptation` / `iterator_requirement` implicit fallback
       in `kagari-sema/src/aggregates/implementations.rs`, **only** the
       `Protocol::Iterable` branch producing `MethodOperation::Identity` in
       `kagari-compiler/src/source/lower/instances/methods.rs` — **keep** the
       `MethodOperation::Identity` enum variant because `From<T> for T` still
       uses it — and the `protocol == Protocol::Iterable && typed.return_type == receiver`
       shortcut in `function.rs`; do **not** add an overlapping blanket
       `impl<I: Iterator> Iterable for I` here — evaluate constraint-aware
       overlap + blanket impl after the full backend/runtime plan completes).
       Keep builtin `[T]` and `Range` iteration status unchanged (do **not**
       re-enable them in `MC01`).
     - **Allow explicit `Iterator` + `Iterable` on the same type:** Remove the
       cross-trait `Iterator` vs. `Iterable` conflict rule in both `kagari-sema`
       and the source-free verifier (`kagari-bytecode`) so a concrete cursor can
       explicitly implement both `Iterator` and `Iterable`, while preserving
       same-trait overlap checks.
     - Keep explicit `impl<T> Iterable for Iterator<Item = T>` returning `self`
       without double-boxing, and add explicit 3-line `impl Iterable` on each
       concrete `core::iter` adapter (`MapIterator`, `FilterIterator`,
       `TakeIterator`, `FilterMapIterator`, `SkipIterator`, `EnumerateIterator`,
       `ZipIterator`, `ChainIterator`) returning `self` via ordinary interface
       boxing (`Iterator<Item = ...>` pointing to the same underlying cursor).
     - **Migrate default methods on BOTH `Iterator` and `IteratorExt` that
       previously relied on implicit `Self: Iterator -> Iterable`:**
       - On `trait Iterator`: rewrite `count`, `find`, `any`, `all`, and
         `for_each` (currently using `for item in self`) to call `self.next()`
         directly, preserving first-`None` stop, short-circuiting, and shared
         cursor progress.
       - On `trait IteratorExt`: rewrite `fold` to call `self.next()` directly
         (staying static on concrete `I: Iterator`), and update
         `collect`/`sum`/`product` to bind
         `val cursor: Iterator<Item = Self::Item> = self;` and pass `cursor`
         (which satisfies `Iterable` via `impl<T> Iterable for Iterator<Item = T>`).
     - Migrate user/test `Iterable` implementations (and custom `Iterator` test
       cursors passed directly to `for`/`Iterable` bounds to explicit 3-line
       `impl Iterable`). Every collection supertrait (`List<T>`,
       `MutableList<T>`, `Map<K, V>`, `MutableMap<K, V>`, `Set<T>`,
       `MutableSet<T>`, user-derived sub-traits, generic bounds `C: List<T>`,
       and dynamic `List<T> -> Iterable<Item = T>` upcasts) becomes natively
       object-safe with **zero** changes to `library/std/std/collections.kgr`,
       zero coherence overlap, and zero special-case erasure rules. *(Builtin
       `for i in 0..n` and `for x in arr` compile directly to counted/indexed
       loops in `MC02` with zero iterator allocation.)*
   - **Native `Sum`/`Product` callbacks
     (`crates/kagari-runtime/src/native/bundled/core/numeric/aggregation.rs`):**
     Migrate `requirements()` from projecting `<Source as Iterable>::Iter` to
     selecting `Iterator::next` on the applied `Iterator<Item = item>`
     interface type, keeping independent source-free callback verification
     intact.
   - **Delete erased view adapters & enforce exact associated types:** Enforce
     exact associated-type specification on **all** dynamic interface types
     with zero `Iterable` special-case in `kagari-types`, `kagari-sema`, and
     `kagari-bytecode`, and delete `InterfaceViewRecord`,
     `InterfaceResultAdapter`, and `instances/views.rs` across
     `kagari-compiler`, `kagari-bytecode`, `kagari-exec`, and `kagari-runtime`
     (keep existing parent-interface upcast view construction/caching untouched
     in this slice). Regenerate `core.kbc` and `standard.kbc` in two-stage
     order (`--core-only` → rebuild generator → Std → `--check`).
2. **Slice 2 — Explicit Retirement of `PortableMir` & `kagari-mir::codec` +
   `AotBuild` Input Cutover (Route A, Rhythm 1 — `kagari-mir`,
   `kagari-bytecode`, `kagari-compiler`, `kagari`, `kagari-cli`,
   `docs/spec/`):**
   - Explicitly narrow the unpublished artifact contract (not a dead-code
     deletion): remove `NativeInputExport::PortableMir`,
     `ArtifactSectionId::PortableMir`, `PortableMir` payload fields/options,
     `kagari-compiler::native_input::verify_native_input`, and
     `crates/kagari-mir/src/codec.rs` + `crates/kagari-mir/src/codec/`
     (1,658 lines), adding a lightweight `Display` pretty-printer for
     `MirFunction` for diagnostics/tests.
   - **Replace `AotBuild::compile` input API directly (no legacy `KbcArtifact`
     overload):** Currently `crates/kagari-cli/src/aot.rs` builds a
     `KbcArtifact` and `crates/kagari/src/program/aot.rs` extracts `PortableMir`
     from it. Replace `AotBuild::compile` so it consumes a single
     source-compiled, verified `Compilation` (holding the paired
     `VerifiedProgram` + `VerifiedMirProgram` produced together by
     `KagariEngine::compile` with `retain_native_input: true`), rejecting
     missing native input and never accepting arbitrary caller-stitched
     `(KbcArtifact, MIR)` pairs. Update `crates/kagari-cli/src/aot.rs` to
     compile directly to that verified pair.
   - **Explicit `kg run --jit <FILE.kbc>` CLI contract during `MC01`–`MC02`:**
     Do **not** silently fall back to interpretation when the user explicitly
     passes `--jit` on a `.kbc` file; reject `kg run --jit <FILE.kbc>` with
     exit code `2` and a clear English message explaining that `.kbc` artifacts
     are bytecode-only until `MC03` (run without `--jit`, use
     `kg run --jit <FILE.kgr>`, or use `kg run --aot <BUNDLE_DIR>`).
   - Preserve in-memory `retain_native_input` for source-backed Cranelift JIT
     sessions (`kg run --jit <FILE.kgr>`); update `docs/spec/artifacts.md`,
     `docs/spec/embedding-api.md`, `docs/spec/toolchain-tools.md`, examples,
     and tests to reflect bytecode-only `.kbc` artifacts until `MC03` restores
     source-free JIT directly from `.kbc` v2.
3. **Slice 3 — Incremental Demand Closure & Per-Site `verify_mir`
   Deduplication (`kagari-compiler`, `kagari-mir`, `kagari-exec`):**
   - **Freeze after once-only incremental MIR lowering, before assembly.**
     `Scheduler` and `Discovery` keep the emitted bodies, interface and native
     applications, and layouts. Summarize each new body's executable update
     edges without canonical instruction encoding; use the same bounded walker
     as final coverage to obtain any further requests. Drain requests through the
     existing queues until no product is missing. Consume the scheduler to move
     the products, finalize bridge IDs and Host linkage, and assemble one
     candidate. There is no second body recipe or speculative candidate.
   - **Scope discipline (keep existing roots, per-module numbering & cold enum
     schemas):**
     - Preserve existing root sets (including private entry/test roots),
       compile budgets (`max_generic_instances`, `max_instructions`), and
       **per-module numbering semantics** in `MC01` — do **not** introduce
       `MC03`/Runtime global dense IDs prematurely.
     - **Executable layouts must be closed:** All frame slots and executable
       enum instructions reference only concrete closed layouts; retain
       `RE00`'s verified declaration-owned cold generic `EnumLayout` schemas
       strictly for checked source-free Host/Native `prepare_enum_layout`
       requests (which a static collector cannot predict) until/unless the
       public Host construction contract is explicitly narrowed.
     - **Cumulative hot-reload demand seeding (`RetainedBody` vs. current
       targets):** Seed reload compilation from the installation's **cumulative
       published `RetainedDemands` history**
       (`crates/kagari-runtime/src/reload/updates.rs`, independent of whether
       historical closures/objects are still live on heap) plus dynamic
       interface slot coverage over both surviving v1 and newly introduced v2
       implementations. Distinguish clearly between:
       - **Current targets & layout requirements** (`Direct`, `Interface`,
         `Native`, `Operation`, `Construction`, `Layout`): reject unsatisfied
         current targets or layout requirements **before** freezing the lowered
         products; and
       - **Historical bodies (`CallRequirement::RetainedBody`)**: traverse
         historical body edges and preserve their original evidence without
         requiring v2 to regenerate v1 closures or resume bodies.
       Final candidate products still pass independent coverage and program
       verification.
   - **Per-site `verify_mir` classification (no blind `debug_assertions`
     gating):**
     - **Eliminate throwaway redundancy:** Remove the discarded
       `verify_mir(module).map(VerifiedMirModule::into_unverified)` in
       `candidate.rs::prepare_modules` (which is immediately re-verified by
       `update_records::optimize` when optimization is enabled), together with
       the `N×` re-verification eliminated by removing the candidate rebuild
       loop. Verify explicitly that pre-optimization evidence extraction
       (`updates::build`) handles unsealed `MirModule`s cleanly when
       `options.optimization` is `None` (where `update_records::optimize`
       returns early without running `verify_mir`) and that final
       `verify_program` still runs unconditionally on both `optimization: None`
       and `optimization: Some(...)`.
     - **Preserve required analysis and safety boundaries:** Do **not** gate
       `verify_mir` / analysis refreshes behind `#[cfg(debug_assertions)]`
       where downstream passes consume the produced `FunctionAnalysis`
       (`passes.rs` CFG rewrite → `dead::find` liveness, final `bytecode.rs`
       lowering consuming `ir.analysis(function.id)`) or on any untrusted
       input boundary.
   - Consume `SE01`–`SE04`'s frozen `CatalogView` and `BodyCheckResult` directly
     where redundant `Declarations` cloning remains; avoid expanding `MC01`
     into `MC03` IDs or `kagari-exec` POD rewrites.

### Local Acceptance (`MC01`)
- **Static audits:**
  - Zero remaining references to `InterfaceViewRecord`,
    `InterfaceResultAdapter`, `PortableMir`, or `kagari_mir::codec` across the
    workspace, and zero implicit `Iterator -> Iterable` fallback paths in
    `kagari-sema` / `kagari-compiler`.
  - Once demand closure succeeds, consume the scheduler so no code can admit
    new instances after the freeze. Verify one candidate build on successful
    compilation, and zero builds when a retained current target or layout is
    missing.
- **Focused enabled test suites (all verified active — do NOT rely on
  0-test filters like `typeck::interfaces` or commented-out
  `ordinary_execution` cases):**
  - **Slice 1 (`Iterable` explicit protocol migration):**
    - `cargo test -p kagari-sema --lib -- tests::typeck::traits typeck::trait_solver::tests tests::language_contracts`
      (exact associated-type enforcement, `Protocol::Iterable` 1-assoc-type
      contract, explicit-only `Iterable` rejecting an `Iterator`-only struct
      passed directly to `for`/`Iterable` while accepting `Iterator` default
      methods `count`/`find`/`any`/`all`/`for_each`, `IteratorExt` combinators,
      and explicit dual `Iterator` + `Iterable` impls on the same type, plus
      `List`/`MutableList`/`Map`/`Set`/`Iterable` resolution)
    - `cargo test -p kagari-bytecode --lib -- verifier`
    - `cargo test -p kagari --lib -- runtime::tests::language::conversion_traits::native_aggregation`
      plus explicit behavioral tests covering **(1)** an `Iterator`-only cursor
      running `count`/`find`/`any`/`all`/`for_each`/`fold`/`collect`/`sum`/`product`
      (preserving first-`None` stop, short-circuiting, and shared progress),
      **(2)** a concrete cursor explicitly implementing **both** `Iterator` and
      `Iterable` passing a full source-free `.kbc` artifact round-trip (proving
      both Sema and the source-free verifier accept dual impls and preserve
      shared cursor progress), **(3)** an already-boxed `Iterator<Item = T>`
      not double-boxing on `iter()`, and **(4)** source-free `Sum`/`Product`
      callbacks passing independent verification
    - `cargo test -p kagari-stdlib --lib -- tests::execution::library_collections tests::execution::native_boundary::native_boundary_interfaces tests::execution::source_programs`
      (authored `List` source-free equality/dynamic-interface/GC tests)
    - `uv run python scripts/check_features.py --core-only` + regenerated
      `core.kbc` / `standard.kbc` `--check`
  - **Slice 2 (`PortableMir`/`codec` retirement & `AotBuild` cutover):**
    - `cargo test -p kagari-mir --lib`
    - `cargo test -p kagari-cli --features jit` (explicitly enabling `jit` since
      `kagari-cli` has `default = []`; covering explicit exit-code-2 rejection
      of `kg run --jit <FILE.kbc>`, source JIT `kg run --jit <FILE.kgr>`, and
      ordinary source-free `kg run <FILE.kbc>` interpreter execution) plus SDK
      JIT execution test asserting the execution report's `Native` status
      (CLI exit code `0` alone cannot distinguish native execution from
      interpreter fallback)
    - Real Windows AOT bundle build/deploy/run verification
      (`uv run python scripts/check_aot.py` / `kagari` AOT tests) confirming
      `AotBuild::compile` consumes the paired verified `Compilation` end-to-end
  - **Slice 3 (Pre-freeze collector & per-site `verify_mir` deduplication):**
    - `cargo test -p kagari-compiler --lib -- source::program::scheduler::tests source::program::update_requests::tests source::program::update_records::tests tests::source_programs::worklist tests::source_programs::update_demands tests::bytecode::interfaces tests::abi_contracts specialized_never_operand_does_not_admit_later_calls_or_layouts`
      including **(a)** at least one late-demand multi-candidate scenario (e.g.,
      retained-demand cross-module backfill where `3afd1a260` records
      `counts.candidates > 1`) asserting `counts.candidates == 1` after
      Slice 3, and **(b)** explicit coverage of **both** `optimization: None`
      and `optimization: Some(...)` confirming unsealed pre-opt evidence
      extraction and unconditional final `verify_program`
    - `cargo test -p kagari --lib -- runtime::tests::embedding::generic_reload program::update::tests engine::tests::source_modules::execution`
      (retained-demand & stale-publication reload regressions, verifying
      `RetainedBody` historical bodies retain evidence while missing current
      targets/layouts fail before candidate assembly)
- **Paired compile-time & determinism benchmark vs. `3afd1a260`:**
  - Baseline commit: **`3afd1a260`** (backend unchanged from `RE00`). Freeze a
    fixed multi-module workload (including at least one late-demand
    multi-candidate reload scenario where `3afd1a260` builds >1 candidate) and
    an identical explicit artifact mode (`BytecodeOnly`, so `PortableMir`
    removal does not distort apples-to-apples timings).
  - Report stage timings separately (**collection**, **lower/verify**, and
    **serialization**) plus candidate build counts to attribute gains cleanly
    across Slice 1–3; do **not** substitute historical single-file `kg emit`
    end-to-end numbers.
  - Within each revision, repeat compilation and assert full byte-for-byte
    `.kbc` equality across runs.
- Required quality gates.

### MC01 implementation and local evidence

Slices 1–3 are implemented. The object-safe iterator result uses ordinary
interface dispatch and checked source-free callbacks; explicit cursor impls do not
restore array or range iteration. Checked declarations admit `Self::Item` in the
iterator result only under its exact enclosing trait and binder context. Concrete
slot admission still requires exact outputs. Both bundled images and selector
maps were regenerated. Artifact execution is bytecode-only; the AOT builder
consumes one source-compiled MIR/bytecode pair, and compiler-free deployment
remains supported.

The discarded pre-optimization `verify_mir` seal and the outer candidate rebuild
loop are gone. Demand planning uses edge summaries of newly lowered bodies and a
borrowed view of current products. Final verification runs on the actual linked
and, when enabled, optimized candidate. Missing retained current targets and
layouts fail before candidate assembly. The worklist samples exercise disabled
and enabled optimization.

**Freeze boundary:** The
[`specialized-call-reachability.kgr`](../crates/kagari-compiler/tests/fixtures/specialized-call-reachability.kgr)
regression observes `finish(callback(), late(Payload { value: 7 }))` in a generic
body. With `T = !`, only the callback is reachable; lowering omits both direct
calls and the `Payload<i32>` application, and the compilation fits a one-instance
budget. With `T = i32`, all three demands are present. A flat facts scan
invented edges; an ordered prototype found the right edges but repeated decisions
that emission would have to make again unless it consumed the same recipe. The
prototype was discarded; the regression remains.

MC01 therefore freezes after once-only incremental MIR lowering and before
candidate assembly, not before body lowering. Body lowering remains the sole
owner of specialization reachability. The freeze moves completed products and
preserves per-module numbering; final coverage uses independently verified
records, not provisional summaries. MC02 has not started.

**Matched BytecodeOnly probe vs. `3afd1a260`:** Run the
[worklist harness](../crates/kagari-compiler/src/tests/source_programs/worklist.rs):

```text
cargo test --locked --offline --release -p kagari-compiler --lib tests::source_programs::worklist::bounded_worklist_measurements -- --exact --ignored --nocapture --test-threads=1
```

The detached baseline uses test-only instrumentation: replace its MIR encoding
probe with `lower_program_to_bytecode` and `KbcArtifact::from_verified(...).to_bytes()`
with `portable_mir: None`; time scheduler closure and planning separately from
assembly. Use the same workload order, default features, default Cargo
parallelism/target, and `optimization: None` on Windows x64 MSVC, i9-12900K,
rustc 1.100.0 / LLVM 23.1.5. Prebuild both release probes with cached dependencies;
start fresh source/checker/compiler inputs for each of three in-process samples
per workload. Exclude history creation, frontend checking and Rust builds from
MIR total. Timings are medians in µs (baseline → MC01):

| Retained workload | Candidates | Bodies lowered / unique | Collection | MIR assembly / optimize / verify | MIR total | Bytecode lower / verify | KBC export |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| `Chain(4)` | 2 → 1 | 5 / 5 in both | 136 → 104 | 416 → 249 | 636 → 490 | 525 → 475 | 341 → 299 |
| `Fanout(4)` | 2 → 1 | 6 / 6 in both | 173 → 123 | 522 → 296 | 790 → 515 | 579 → 555 | 377 → 367 |

Collection includes scheduling, body lowering and request expansion, but not
final retained validation. On the baseline, request expansion also builds and
unions provisional publication demands. MIR assembly includes snapshot copying
on the baseline, and moving and linking on MC01. MIR total includes checked
source admission, collection, candidate work and final retained validation.
Bytecode verification and KBC export are timed separately. Within each revision,
three full KBC byte sequences match exactly for each workload; cross-revision
byte equality is not required. Encoded sizes are 13,276 → 13,275 and 16,055 →
16,054 bytes. These small synthetic programs exercise candidate rebuild cost;
no frontend, application-scale or serialization speedup is inferred.

**Local validation:** Slice 3 focused compiler (35), Exec (28), MIR (8) and
Bytecode (8) cases passed, plus the release measurement. The SDK reload/execution
sample passed 24 cases; its one baseline failure is listed below. Two SDK cases
passed for real native source JIT and imported traits through source/artifact/JIT;
two feature-gated CLI cases passed for explicit source JIT and source-free Std
I/O. The new layout regression fixture passes `kg fmt --check`. Image consistency,
structure, formatting, workspace Clippy and whitespace checks passed. Earlier
Slice 1/2 checks additionally covered compiler-free Windows AOT deployment, the
Core-only consumer, and focused Sema, type, Runtime and Std cases.

**Known failures and pending scope:**
`complete_package_batch_adds_modules_and_preserves_state_and_failed_baseline`
reaches `MirLowering` (`requested output module`) on both `3afd1a260` and MC01:
removing the last use of `rules` removes that module from the checked graph while
the retained envelope still requires its target. The assertion on SDK signature
rejection is unchanged; review the checked-graph/retained-provider contract at the
reload boundary, not by rebuilding a candidate. The authored Std case
`custom_receiver_failures_preserve_completed_writes_and_removals` still relies on
the withdrawn `Vec` provider, owned by the
[collections plan](native-collections-plan.md). Neither baseline failure is a
passing check. Full-workspace tests and platform matrices remain pending CI.

---

## 4. Phase `MC02` — Concrete Block-Parameter SSA `kagari-mir`, `legacy_bridge`, Cranelift & Sound SSA Opt Suite

### Objective
Deliver `MC02` as **two independently verifiable slices** so IR replacement is
never conflated with optimization regressions, Host-contract changes, or
`MC03`/`RE01` physical layouts:

1. **Slice 1 — Pure IR Cutover (Zero Observable Semantic Change vs. `MC01`
   `f5743e022`):** Replace flat non-SSA `MirFunction` (`locals + temps`) with
   concrete **Block-Parameter SSA** carrying exact semantic types, plug cleanly
   into `MC01`'s incremental once-only demand-closure pipeline, bridge back to
   the existing `BytecodeModule` (`legacy_bridge`) while preserving boxed
   `Option` ABI, existing Typed Path Mutation ops, and existing scalar
   self-tail-call semantics, update `kagari-codegen-cranelift` to consume
   Block-Parameter SSA, and prove **1:1 semantic parity vs. `MC01`
   (`f5743e022`)** on the existing VM plus real native Cranelift execution.
2. **Slice 2 — Sound SSA Optimization Suite (Backed by Differential Oracle &
   Measured Wins):** Build the default-on pure-interpreter optimization passes
   on top of Slice 1's parity-verified SSA IR — strictly preserving hot-reload
   call selection (no call rewrites), cross-branch alias soundness in CSE/load
   forwarding, and non-trapping first-batch LICM — and prove equivalence via
   `OptLevel::None` vs. `OptLevel::Release` alongside measured
   instruction/allocation/timing gains. Sealed-foundation inlining, local
   devirtualization, and Tier-0 call substitution move to
   [`MC03`/`RE03`](#deferred-call-rewrites-mc03re03).

- **Design reference:**
  [Compiler §5 `kagari-mir`](compiler-mir-architecture-design.md#5-kagari-mir--in-memory-concrete-block-parameter-ssa--optimization-suite-mc02),
  [Compiler §7 Gates 1–3](compiler-mir-architecture-design.md#7-semantic-preservation-contracts-and-falsifiable-verification-gates).

### Owned Files & Key Changes

#### Slice 1 — Concrete Block-Parameter SSA IR, `legacy_bridge` & Cranelift (1:1 Parity vs. `MC01`)
1. **Semantic-Typed Block-Parameter SSA IR (`crates/kagari-mir/src/`):**
   - **Separate SSA semantic types from `MC03`/`RE01` physical layouts:**
     Every `ValueId` and unpromoted `LocalSlot` carries its exact concrete
     semantic type (`MirTy` / interned concrete `Ty` / applied `NominalTy` —
     explicitly distinguishing exact scalar widths `I8..U64`/`F32`/`F64`,
     applied `Struct`/`Enum` instantiations, and applied `Interface` types with
     all type arguments and associated outputs so `InterfaceCallContract` and
     existing bytecode verification stay exact).
   - **Keep boxed `Option` ABI and existing Typed Path Mutation intact in
     `MC02`:** Do **not** assume `OptionScalar32`, null-pointer `OptionRef`, or
     Dual-Bank ref-slot clearing (all belong to `MC03`/`RE01`). Preserve
     `ReadPath`, `SetPath`, `ModifyPath`, `MakePathView`, and `PathRef` with
     their existing single-operation lease, multi-segment indexing, virtual
     member, and failure-atomicity contracts (single-field fast paths may only
     be added if they preserve the identical contract; deciding whether to
     keep or contract Typed Path Mutation happens explicitly before
     `MC03`/`RE03`).
   - `BasicBlock { params: Vec<ValueId>, insts: Vec<MirInst>, term: MirTerminator }`
     with `Return`, `Jump`, `Branch`, and `Unreachable` in Slice 1 (`Switch` is
     not required in Slice 1; if introduced in Slice 2, specify per-edge
     block-param passing and lower back to compare/branch in `legacy_bridge`).
     Retain existing scalar-only self-tail-call candidate semantics (`tail.rs`:
     frame reuse only when ordinary call selection resolves to the currently
     executing body, with automatic fallback otherwise; ref-bearing
     self-tail-call waits for `MC03`/`RE01` Dual-Bank ref clearing).
   - **Mandatory debug local-variable contract (NOT optional):** Existing
     debugger contracts and regressions require named locals to be invisible
     before assignment, readable by name with the exact value after assignment,
     retained as GC roots in snapshots, and kept live across `await` when
     debug-active — source spans alone are insufficient. In Slice 1, either
     keep the named debug slots required by the debugger contract unpromoted
     or emit program-point-varying debug variable locations mapped cleanly
     through `legacy_bridge` with identical visibility, snapshot rooting, and
     across-`await` liveness.
   - **Verification & evidence boundaries:**
     - `#[cfg(debug_assertions)]` gating applies **only** to redundant
       internal structural assertions between optimization passes; the final
       `VerifiedMirProgram` handed to `legacy_bridge` (bytecode) and Cranelift
       is **always verified unconditionally** (checking SSA dominance,
       block-param arity/types, exact concrete semantic types, and terminators).
     - Preserve the exact update-evidence split: installation history
       (`RetainedDemands`) is imported separately during demand planning;
       `updates::build` captures the **current candidate's pre-optimization
       evidence** (including static initializer recipes and body inventory),
       and `updates::refresh` refreshes post-optimization actual evidence over
       the matching body inventory.
2. **Integrate with `MC01`'s Incremental Pipeline (`kagari-compiler`):**
   - Plug SSA body lowering directly into `MC01` (`f5743e022`)'s existing
     `Scheduler` + `Discovery` once-only incremental lowering and pre-assembly
     demand closure (preserving `counts.candidates == 1` and single lowering per
     body; do **not** reintroduce a pre-lowering `ConcreteProgramPlan` recipe
     layer or a second body-lowering pass).
   - Normalize eligible uncaptured scalar and reference homes into block
     parameters before applying any optimization level. Keep ABI parameter
     homes, authored debug homes, and explicit `Cell<T>` storage. Direct SSA
     lowering does not manufacture temporary homes just to promote them.
3. **Temporary `legacy_bridge` & Cranelift Cutover:**
   - Implement `crates/kagari-compiler/src/bytecode/legacy_bridge.rs` (marked
     `REMOVE IN RE04`) lowering concrete Block-Parameter SSA into existing
     `BytecodeModule`:
     - Lower CFG edge arguments (`Jump`/`Branch` block-param arguments) into
       legacy slot **parallel copies** (resolving swap cycles via scratch slot,
       preserving evaluation/rooting safety);
     - Reconstruct exact legacy physical slots, semantic slot types, GC root
       metadata, source spans, and debug/origin tables required by the existing
       bytecode verifier and runtime (normal boxed `Option` ABI, existing
       typed-path records, existing scalar self-tail-call markers).
   - Update `crates/kagari-codegen-cranelift` (1,055 lines) to consume verified
     Block-Parameter SSA for the **currently supported native subset only**
     (zero-parameter, single-basic-block scalar functions — preserving exact
     entry-time `BackendCompileError::unsupported` fallback for multi-block
     CFG, GC references, and async resume bodies; do **not** expand native
     codegen scope inside Slice 1's IR cutover). Source-backed JIT sessions and
     `kg build --aot` continue with zero `kagari-mir::codec` overhead.

#### Slice 2 — Default-On Sound SSA Optimization Pipeline (`kagari-mir/src/passes/`)
Built on top of Slice 1's parity-verified SSA IR. SDK preparation and artifact
export default to `OptLevel::Release`. `Debug` omits memory forwarding and
elision, CFG threading/merging, dominator CSE, and LICM. `None` runs only the
normalization required to build and verify SSA.

**Frozen-inventory & construction-site invariant (mandatory for
`updates::refresh` & no scheduler re-entry):** Optimizations MUST NOT alter the
frozen candidate's lowered function inventory, break closure/Future capture
evidence, or require re-running the scheduler:
- DCE may remove dead blocks and dead instructions **within** a function, but
  **never** deletes already-lowered function bodies or alters their
  `ConcreteFunctionIdentity`;
- Optimizations (including SCCP dead-branch pruning and DCE) MUST **not**
  delete the last `MakeClosure` / `MakeFuture` construction site of a lowered
  closure/resume body or move it to a different lexical owner (otherwise
  `updates::refresh` re-extracts an empty capture list and fails evidence
  consistency).

1. **SCCP (Sparse Conditional Constant Propagation):**
   - Global sparse worklist over SSA def-use and reachable CFG edges.
   - **Legacy-ISA trap preservation:** Because legacy `BytecodeInstruction` has
     no typed-reason `Trap` terminator, when an overflowing/div-by-zero
     constant op is reachable on the legacy target, **retain the original
     checked op** that triggers the identical runtime trap (never silently wrap,
     drop, or fold it into `Unreachable`).
2. **CFG Simplification (and Optional MIR `Switch` Lowered by `legacy_bridge`):**
   - Prune unreachable blocks, thread `Jump → Jump`, merge single-predecessor
     blocks, and simplify boolean branches.
   - Because legacy `BytecodeInstruction` has no jump-table `Switch` opcode, if
     Slice 2 introduces `MirTerminator::Switch` in MIR, specify per-edge
     block-param passing explicitly and let `legacy_bridge` lower it back to
     comparisons + branches (do **not** attribute jump-table speedups to
     `MC02`; real jump-table dispatch lands in `MC03` `.kbc` v2).
3. **Sound CSE, Path-Safe Load Forwarding & Non-Escaping Constructor-Projection
   Forwarding:**
   - **Dominator-tree scoped CSE applies only to proven immutable, non-trapping
     SSA expressions:** bit-exact scalar literals and selected scalar comparison
     and floating-point operations. Aggregate accesses are not assumed pure;
     the separate forwarding and constructor rules below own their proofs.
   - **Mutable load forwarding (`GetField` on mutable fields / `ArrayGet`)**
     MUST be sound across diamond CFG joins: restrict mutable forwarding to
     **basic-block-local** regions (killed by any `Call`, `Await`, `WriteCell`,
     `ReadPath`/`SetPath`/`ModifyPath`, or type-compatible `SetField` /
     `ArraySet`) or a proven cross-path kill/availability analysis — **never**
     naive dominator-tree cache scoping that misses a write on one branch of a
     join!
   - **Function-local non-escaping constructor projections:** Keep general heap
     allocations effectful (`allocates` / `may_trap`). Under the narrow elision
     rule, a `MakeEnum` or unmutated `MakeStruct` may be removed only if all uses
     are proven projections of that construction in the same function, no
     intervening barrier invalidates the proof, and forwarding leaves no uses.
     Constructor and projection checks must be proven redundant or preserved.
     The exception is only for that allocation: `OptLevel::Release` may succeed
     where `OptLevel::None` exhausts allocation resources, but all other traps
     and effects remain intact. Escaping `Option` values still use the boxed ABI.
     This proof never crosses a call boundary, including `Option::unwrap_or`.
4. **Loop Rotation & Pure Non-Trapping LICM (First Batch):**
   - Rotate eligible natural loops and hoist nonallocating scalar literals
     from unobservable source points to a proven unique preheader. Leave
     static, aggregate, length, and string operations in place without an
     equivalent non-trapping and observation proof.
   - Trap-capable checked-op hoisting is **excluded from the first batch** and
     gated behind separate trap-order verification if added later.
5. **Global Worklist DCE and Legacy Selection:**
   - Preserve the existing counted `while` rotation and scalar self-tail-call
     selection. Match the induction shape for `ForLoopI32`/`ForLoopI64` at its
     first consumer in `MC03`; no placeholder MIR idiom or legacy opcode is
     needed.
   - Compact dead pure instructions and unused block parameters via global
     worklist DCE, preserving lowered function bodies and identities.
   - **Defer `StrConcatN` fusion to `MC03`:** Legacy `BytecodeInstruction` has
     no `StrConcatN` opcode; do **not** temporarily extend legacy `.kbc` v1 ISA
     for string-concat fusion — introduce and execute `StrConcatN` once `MC03`
     `.kbc` v2 can validate and run it directly.

### Local Acceptance (`MC02`)
- **Slice 1 Acceptance (1:1 Parity vs. `MC01` `f5743e022`):**
  - **Baseline Parity Oracle (`MC01` `f5743e022` vs. `MC02` Slice 1
    `OptLevel::None`):** Run representative language, stdlib, **debugger
    (`debug_protocol` / `reentry_debug` — verifying pre-assignment invisibility,
    post-assignment named lookup, snapshot GC rooting, and an explicit
    across-`await` debug-only liveness assertion extending
    `async_debugger_drive_contract`: create a named reference local before
    `await` that script code never reads again after resume, trigger GC while
    suspended, resume, and read it via debugger `watch`)**, Host typed-path
    (multi-segment index, virtual member, `ModifyPath` lease/failure,
    `MakePathView`), trap, async, and hot-reload suites on the existing VM,
    asserting identical return values, trap kinds/spans, diagnostic origins,
    completed Host writes, and post-suspend/post-reload call selection.
  - **Cranelift Native Subset Parity:** Execute real Cranelift JIT (`Native`
    execution status asserted on previously supported scalar single-block
    entries, and `BackendCompileError::unsupported` pre-entry fallback asserted
    on multi-block CFG, GC ref, and async resume entries) plus Windows AOT
    build/deploy tests through the new Block-Param SSA input.
  - **Unconditional Final Verification & Evidence:** Confirm final
    `VerifiedMirProgram` verification runs unconditionally before
    `legacy_bridge` and Cranelift, candidate pre-opt evidence capture
    (`updates::build`) and post-opt refresh (`updates::refresh`) stay intact,
    and `counts.candidates == 1` still holds.
- **Slice 2 Acceptance (Differential Oracle, Soundness & Measured Gains):**
  - **Gate 1 — Differential Semantic Oracle (`MC02 OptLevel::None` vs.
    `MC02 OptLevel::Release`):** Compare return values, trap kinds/spans,
    diagnostic origins, completed Host writes, post-suspend/reload call
    selection, debugger variable behavior, and (where scalar tail-call elision
    triggers) existing elision markers and origin contracts (without requiring
    identical physical frames when a tail frame is legitimately elided).
  - **Gate 2 — Hot-Reload Call-Selection Safety, Frozen-Inventory &
    Non-Escaping Allocation Elimination:**
    - Verify a retained v1 closure or parked `Future` calling a same-module
      `private helper()` still selects v2's `helper()` after reload (never
      inlined into v1);

    - Verify optimizations preserve the frozen lowered-body inventory and
      closure/Future construction evidence without re-entering the scheduler —
      including a regression with a capturing closure inside a constant-false
      dead branch passing `updates::refresh`, final MIR verification, and
      bytecode verification;
    - Measure zero allocations attributable to the selected function-local
      `MakeEnum`/`MakeStruct` projection witnesses in `Release`, with a `None`
      control that still allocates and returns the same value without resource
      pressure. Select witnesses whose projections and constructor checks are
      proven locally (for example, an eligible `Option` variant test/payload
      read, not a call to `Option::unwrap_or`; no withdrawn `Range::next` or
      `for i in 0..n`). Record measured cases individually; enum evidence does
      not establish struct elision. General allocations remain effectful.
  - **Gate 3 — Diamond-Alias CSE, Trap-Preserving SCCP & LICM Negative Tests:**
    - **Mandatory diamond-CFG alias test:** `bb0` reads `obj.f`, only `bb1`
      mutates `alias.f` (including through a readonly-view alias), `bb2` does
      not write, and join `bb3` reads `obj.f` — assert `bb3` observes the
      mutated value (never stale `bb0` value);
    - Verify reachable overflowing/div-by-zero constant expressions still trap
      with the exact runtime error kind/span on legacy bytecode (never folded
      to `Unreachable`);
    - Verify `while`-based counted loops and pure non-trapping LICM never
      hoist a trap-capable checked op ahead of an earlier side effect or trap.
  - `cargo test -p kagari-mir --lib`, `cargo test -p kagari-compiler --lib`,
    `cargo test -p kagari-codegen-cranelift --lib`, plus focused `kagari` /
    `kagari-stdlib` parity, debugger (`debug_protocol`, `reentry_debug`), and
    reload suites.
  - **Two-point paired performance comparison** on runnable workloads,
    recording dynamic instruction events, allocation counts, and wall time:
    1. **`MC01` (`f5743e022`, passes off) → `MC02 None`** isolates the SSA
       cutover and legacy bridge.
    2. **`MC02 None` → `MC02 Release`** isolates the optimization suite.
    Also compare MC01 with its old passes enabled to MC02 `Release` for the
    net production comparison.
- Required quality gates.

### MC02 implementation and local evidence

The narrower implementation is present. Querying a temporary or local yields
`MirTy::Value(&Ty)` or `MirTy::Cell(&Ty)`: producer-owned exact facts distinguish
`i8` from `i32` despite shared physical width, and a `Cell<i8>` is a heap
reference, not an `i8` slot. Host path views keep their Host type while the
retention verifier tracks their provenance separately. Named and ABI parameter
homes remain; the canonical promotion pass uses definite assignment and pruned
dominance-frontier insertion for eligible scratch homes. Existing source joins
emit SSA directly. MIR tests cover scalar and managed joins, a loop backedge,
and debug and cell exclusions. The dominance implementation follows the
iterative reverse-postorder algorithm used by Cranelift 0.137.1's
`SimpleDominatorTree`; Kagari also tracks successor ordinals and unreachable
predecessors for exact parallel edge copies and evidence preservation.

The legacy bridge lowers only the taken edge's parallel copies and reanalyzes
roots and debug metadata without minting a MIR seal. Independent bytecode
verification, the one-candidate scheduler, frozen body identities and capture
evidence, and the existing Cranelift scalar subset remain intact. Release adds
SCCP, CFG threading/merge for synthetic edges, dominator-scoped scalar CSE,
block-local memory forwarding, proven enum/struct projection elision, bounded
loop hoisting/rotation, and evidence-aware DCE. Call rewrites are owned by
[`MC03`/`RE03`](#deferred-call-rewrites-mc03re03), with no old-runtime exception.

**Two-layer local parity.** Against detached `f5743e022`, optimizer-off paths
agree on the strengthened late-attach async `watch` after forced GC, readonly
alias diamond, checked overflow kind/origin and completed writes, source-free
dead-closure capture evidence, and retention of the old closure selecting the
new private helper. The same witnesses run with MC02 `None` and `Release`.
Representative Cranelift scalar entries actually ran as `Native`; multi-block,
reference, and async cases selected fallback before script entry in both modes.
Compiler-free Windows AOT deployment passed on both checkouts, including
explicit-only bundle execution.

**Paired interpreter sample.** Modes below are **MC01 off / MC01 old passes /
MC02 None / MC02 Release**. Use the workspace release profile and default Cargo
parallelism, Rust/Cargo 1.100.0 x64 MSVC (LLVM 23.1.5), Windows 11 build
26300.9974, i9-12900K (16 cores/24 threads, 64 GiB, Balanced power). The
source-only SDK probe used `default-features = false, features = ["source"]`,
`JitPolicy::Disabled`, and identical 39 locked registry dependencies. The final
rerun used a warm dependency cache and rebuilt the candidate from the final
source. No CPU affinity or frequency lock. Compile and load verified source-free
KBC before measuring. Take three fresh process count samples per mode using
`BeforeInstruction` and separate 128-call GC allocation batches with automatic
collection disabled. For timing, use 20 fresh-process paired rounds with
balanced mode order, rotated workload order, and an untimed warm-up batch.
Use 20,000 calls per branch/projection batch and 500 per loop batch, timing
`execute_typed` without an observer. This includes host entry and return, not
Rust build, source compilation, artifact admission, or GC-enabled throughput.

| Workload (expected value) | Instruction events/call in mode order | Median µs/call in mode order | Managed objects/call in mode order |
| --- | --- | --- | --- |
| `branch(18, true/false)`: compare the two arms of `a + b` / `a - b` with `a = b = x + 7` (50/0; alternate arms for timing) | 7/6 · 11/10 · 7/6 · 11/10 | 4.402 / 4.450 / 4.409 / 4.442 | 0 / 0 / 0 / 0 |
| `counted(512)`: `i` and `sum` start at zero, `sum += i + 7; i += 1` while `i < n` (134400; import `core::cmp::PartialOrd`) | 2564 / 2052 / 2564 / 2052 | 9.217 / 8.372 / 9.107 / 8.457 | 0 / 0 / 0 / 0 |
| Direct `Some(18)` match (19) | 10 / 10 / 10 / 10 | 5.406 / 5.385 / 5.291 / 4.008 | 1 / 1 / 1 / 0 |
| Direct `Ok(18)` match (20) | 10 / 10 / 10 / 10 | 5.358 / 5.391 / 5.312 / 4.002 | 1 / 1 / 1 / 0 |
| Direct struct field (18) | 4 / 4 / 4 / 1 | 4.912 / 4.897 / 4.845 / 3.976 | 1 / 1 / 1 / 0 |

All values matched. The optimizer-off comparison has identical instruction
and allocation counts; all paired timing ranges crossed zero. Against both
MC02 `None` and MC01 old passes, the three direct projections were faster in
20/20 rounds. Paired median deltas versus `None` were −24.50%, −24.46%, and
−17.70%, respectively (full ranges −27.68% to −21.29%, −28.79% to −22.13%,
and −21.92% to −15.44%). Against MC01 old passes: −25.52%, −25.56%, and
−18.74%. The loop saves 512 events versus `None` (paired median −7.95%,
18/20 rounds faster, range crosses zero); it matches MC01 old passes on events
with no clear timing win. The branch adds four events versus `None`, also
matching the old optimized shape with no clear timing change.

The [direct projection fixture](../crates/kagari/tests/fixtures/optimization_differential/direct_projections.kgr)
allocates no managed objects in `Release`: growth fell from 104 to 0 bytes per
call for each enum and from 80 to 0 for the struct, with no collection. These
are not host allocator counts. The separate tight-quota exception is not
exercised through the SDK: its GC thresholds trigger collection, not a hard
heap limit. No Runtime limit or contract was added for the benchmark.

**Local verification:** MIR 68; Compiler 264 passed (one manual probe ignored,
one baseline case filtered); Cranelift 19 passed (one baseline case filtered);
SDK 34 including the two-level parity witnesses and four AOT cases; Runtime
5 and Std rotated-loop parity 1. Core/Std image and map pairs passed
`generate_standard_image --check` without a format or ABI bump. Structure,
Rust/fixture formatting, workspace Clippy, and `git diff --check` passed.
Unfiltered package runs are not claimed green: the baseline failures below
remain outside this change. Full-workspace tests and platform matrices are CI
scope.

**Baseline failures:** The following reproduce in both the working tree and
detached `f5743e022`. They are recorded for the relevant fixture/contract
owners; no assertions were relaxed.

- `cargo test -p kagari-compiler --lib range_construction_rejects_forged_shapes_and_endpoints`:
  source reports `UnknownName` for `end_bound`.
- `cargo test -p kagari-codegen-cranelift --lib cranelift_backend_compiles_scalar_mir_and_products_outlive_the_backend`:
  source reports missing `PartialOrd` for the `i32` `<` comparison.
- `cargo test -p kagari-stdlib --lib signed_overflow`: bytecode rejects
  `invalid collection access flow` with optimization disabled, before reaching
  the optimized/runtime comparison.

---

## 5. Phase `MC03` — Host Contract Contraction, `.kbc` v2 Unified ISA, Exact-Type LSRA, Independent Verifier & Cranelift v2 Lift

### Objective
Execute `MC03` in **four clean, independently verifiable slices** so Host
migration, `.kbc` v2 format/verification contracts, unfused native lifting, and
oracle-backed optimizations stay cleanly isolated without building a throwaway
`.kbc` v2 interpreter inside the legacy runtime:

1. **Slice 0A — Explicit Host Single-Field Contraction & Immediate Binding
   API:** Under Early Development Policy, contract multi-segment Typed Path
   Mutation (`ReadPath`/`SetPath`/`ModifyPath`/`MakePathView`) to single-level
   `HostGetField`/`HostSetField` + ordinary Host methods, reject compound
   assignment (`+=`, `-=`, etc.) on Host fields in `kagari-sema` (Option A —
   requiring explicit `world.tick = world.tick + 1` or Host methods like
   `world.increment_tick()`), and replace `define_path`/`bind_path` immediately
   with a clean single-field Host binding API (`define_host_field`/
   `bind_host_field`) in `kagari-runtime` (without waiting for `RE03`
   `ModuleLinker`).
2. **Slice 0B — Authoritative `.kbc` v2 Format, Outgoing-Window Verification &
   `VerifiedCompactProgram` Contract:** Freeze one shared **5-consumer
   instruction-word specification** (emitter, verifier, disassembler, Cranelift
   lifter, `RE01` VM) including explicit overflow/limit handling (`i32`
   long-jump forms + explicit `u16` format limits with `CompileLimitExceeded`
   diagnostics), product-level independent verification rules for the outgoing
   call window (distinguishing arg-evaluation `Await` from post-call chain
   suspension owned by `RE02`), and the complete list of program-level tables
   and mandatory `FuncDebugInfo` diagnostic origins carried and verified by
   `VerifiedCompactProgram`.
3. **Slice 1 — Unfused Minimal Synchronous End-to-End Loop:** Emit unfused
   compact `.kbc` v2 for the synchronous subset → encode → decode →
   independently verify the complete `VerifiedCompactProgram` (linear
   structural scan + budgeted definite-assignment initialization, outgoing
   window, and access analysis — no single-pass LOC target) → lift verified
   `.kbc` v2 (retaining its cold `[MirTy]` type facts) directly into Cranelift
   and actually execute supported scalar functions as `Native`.
4. **Slice 2 — Exact-Type LSRA Reuse, Oracle-Backed Fusions & Async Liveness:**
   Enable exact-executable-type LSRA slot/scratch reuse, enable **only**
   peephole fusions that have an actual execution differential oracle in `MC03`
   (e.g., scalar single-block `Add*Imm`/`Sub*Imm`/`MulI32Imm` against Cranelift
   execution; defer `JumpIf*`, `ForLoop*`, `StrConcatN`, and scalar self-tail
   activation & differential validation to `RE01` when the
   synchronous `.kbc` v2 interpreter lands), add independent async
   `park_liveness` derivation (preserving debug-active references across
   `Await`), run Gate 4 fuzzing, and measure itemized size & timing breakdowns.
   *(Public CLI/SDK `kg run --jit <FILE.kbc>` with interpreter fallback waits
   for `RE03`, after `RE01` sync and `RE02` async/Host interpreters land.)*

- **Design reference:**
  [Compiler §6](compiler-mir-architecture-design.md#6-compile-time-kbc-emission--fast-on-verifier-mc03),
  [Runtime §4 ISA Blueprint](runtime-execution-architecture-design.md#prepared-isa-blueprint-108-compactopu32-opcodes-and-specialization--fusion-policy).

### Owned Files & Key Changes

#### Slice 0A — Explicit Host Single-Field Contraction & Immediate Binding API
1. **Explicit Host Typed Path Contraction (`kagari-sema`, `kagari-analyzer`,
   `kagari-exec`, `kagari-compiler`, `kagari-mir`, `kagari-bytecode`,
   `kagari-runtime`, `docs/spec/`):**
   - Explicitly narrow the unpublished Host API from multi-segment Typed Path
     Mutation (`ReadPath`/`SetPath`/`ModifyPath`/`MakePathView`, `PathRecord`,
     `HostPathDeclaration`, path fingerprints, and path-view borrowing) to
     **single-level `HostGetField` / `HostSetField` + ordinary Host methods**
     (nested Rust-owned mutations use Host methods or independently registered
     child `HostHandle`s; GC-managed `NativeObj` types are completely
     unaffected).
   - **Reject compound assignment (`+=`, `-=`, etc.) on Host fields in
     `kagari-sema` (Option A — no HIR changes needed):** In
     `crates/kagari-sema/src/typeck/body/statements.rs`, emit a clear semantic
     diagnostic when a compound assignment targets a Host field, guiding users
     to explicit read-compute-write (`world.tick = world.tick + 1` — explicitly
     documented as **two independent accesses**, NOT an atomic replacement for
     old `+=`) or an explicit Host method (`world.increment_tick()` when atomic
     read-modify-write is required). Ordinary script `struct` field compound
     assignments remain unaffected.
   - **Immediate single-field Host binding across BOTH existing registration
     routes (`ModuleBuilder` & SDK `HostRegistrations`):** Because single-field
     `player.hp` currently registers through both `ModuleBuilder::define_path` /
     `bind_path` (`crates/kagari-runtime/src/native/builder/paths.rs`) and SDK
     checked-source `HostRegistrations`, replace both routes in Slice 0A on top
     of one shared single-field contract (`define_host_field` /
     `bind_host_field` accepting one field name + getter and optional setter)
     without waiting for `RE03` `ModuleLinker`. Enforce readonly-handle write
     rejection and admission-time field-binding mismatch rejection.
   - Define and test explicit rejection rules for withdrawn multi-segment path
     views/leases and Host-field compound assignments across `kagari-sema`,
     `kagari-analyzer`, and source-free admission; migrate/retire obsolete
     `typed_path_views` / `atomic_host_path` contracts cleanly before freezing
     `.kbc` v2 opcodes.

**Slice 0A implementation and evidence:** Both registration routes now bind the
same portable `HostFieldRef` against the checked `TypeDeclaration`. The artifact
carries the field identity, not path steps, duplicate type facts, or Rust
callbacks. Loading checks the installed schema and placement, and publication
rechecks the selected callbacks. Direct handles preserve readonly authority;
write preparation and commit keep the existing termination, cleanup and
quarantine boundary without implicit reads or a dirty ledger. Public export and
script-object lookup paths are unrelated and retain their lookup contract.

The builder and checked-source source-free tests write and read the same backing
state and reject invalid or missing bindings. Compiler and SDK regressions check
root capture, deferred intermediate getters, RHS termination and separate setter
commit. Direct runtime tests cover reentry, loan release, cancellation and commit
quarantine. The Core and Std images were regenerated after retiring the old
layout, without changing the artifact or runtime ABI identifiers; the image
consistency check passed. Workspace Clippy, formatting, structure and diff
checks passed locally. Full-workspace tests remain CI-only.

#### Slice 0B — Authoritative `.kbc` v2 Format, Window Verification & `VerifiedCompactProgram` Contract
1. **Authoritative 5-Consumer Instruction-Word Spec & Overflow Rules
   (`crates/kagari-bytecode/src/compact/`):**
   Freeze a single normative `CompactOp(u32)` encoding shared by emitter,
   verifier, disassembler, Cranelift lifter, and `RE01` VM (little-endian bits
   `31..24 | 23..16 | 15..8 | 7..0`, `op: u8` always in low bits `7..0`):
   - **Single-word (1 word, `+1` PC):**
     - `ABC`  : `[c:8][b:8][a:8][op:8]`
     - `ABx`  : `[bx:16][a:8][op:8]`
     - `AsBx` : `[sbx:i16][a:8][op:8]`
   - **Inline 2-word (2 words: Word 0 at `pc`, Word 1 at `pc + 1`, `+2` PC):**
     - `Call*`    : Word 0 `[ret_reg:8][s_arg_base:8][r_arg_base:8][op:8]`,
       Word 1 `[flags:8][target_id:24]` (**strictly 24-bit `target_id` + 8-bit
       `flags`** — max 16,777,215 entries).
     - `JumpIf*`  : Word 0 `[flags:8][rhs_or_imm8:8][lhs:8][op:8]`,
       Word 1 `[branch_offset:i32]`.
     - `ForLoop*` : Word 0 `[step_imm8:8][limit:8][idx:8][op:8]`,
       Word 1 `[back_offset:i32]`.
     - `JumpLong` / `JumpBackLong` / `JumpIfTrueLong` / `JumpIfFalseLong`:
       Word 0 `[0:8][0:8][cond_or_0:8][op:8]`, Word 1 `[offset:i32]`.
   - **Explicit overflow & format-limit rules (never silent truncation):**
     - **`Op::Wide` expands register operands ONLY (up to `u16` = 65,535 per
       bank):** 1-word prefix `[c_hi:8][b_hi:8][a_hi:8][OP_WIDE:8]` providing
       the upper 8 bits of the 3 byte register fields of the immediately
       following primary instruction word. Chained `Op::Wide`, trailing
       `Op::Wide` at EOF, and non-zero unused high-byte lanes are rejected.
       Total length is `1 + primary_len` (2 words for wide single-word ops, 3
       words for wide 2-word ops); **only `pc_wide` is a legal jump/`Switch`
       entry** (jumping to the primary word after `Op::Wide` or to Word 1 of
       any 2-word op is rejected).
     - **Jumps/branches exceeding `i16`:** Automatically emit the 2-word `i32`
       long-jump/branch form (supporting full `i32` relative offsets; functions
       exceeding `i32::MAX` words fail compilation with `CompileLimitExceeded`).
     - **`ABx` constant/static/field indices exceeding `u16::MAX` (65,535):**
       Provide a 2-word 24-bit `LoadConstWide` (`Word 1 = [0:8][const_id:24]`)
       for large constant pools and enforce explicit per-module format limits
       (e.g., `u16::MAX` statics/fields, `2^24 - 1` call/const targets) that
       return a deterministic `CompileLimitExceeded` diagnostic in the emitter
       and bounded decode rejection in the verifier.
   - **Relative offset base:** All relative branch/jump offsets (`AsBx` `sbx`,
     2-word `i32`, and `Switch` side-table targets) are relative to the
     **instruction start PC** (`pc_wide` if prefixed by `Op::Wide`, else Word
     0's PC), targeting a verified instruction-start PC in `0..ops.len()`.
2. **Complete `VerifiedCompactProgram` Product Tables & Mandatory Diagnostic
   Origins:**
   Independent verification validates the **entire portable `.kbc` v2
   product**, not just an isolated opcode stream:
   - `ISA_VERSION` header & bounded wire decoding limits;
   - Module identity, dependency/export tables, and program entrypoint;
   - Closed concrete `StructLayout` and `EnumLayout` tables (plus verified cold
     declaration-owned Host/Native enum schemas), `VTable` tables,
     `StaticDescriptor` tables, `ConstantPool`, concrete `NativeImport` &
     `NativeCallableApplication` callback bindings, single-level Host field
     descriptors, and verified **`UpdateEvidence`** (binding current executable
     bodies to stable `ConcreteFunctionIdentity`, closure/Future capture
     evidence, and static initializer evidence so hot-reload validation remains
     intact without waiting for `RE01`);
   - Per-function Dual-Bank counts (`ref_param_count`, `total_refs`,
     `max_out_refs`, `scalar_param_count`, `total_scalars`,
     `max_out_scalars`), `is_async`, `Switch` jump-table side tables, and cold
     `[MirTy]` bank type headers (**retained on `VerifiedCompactProgram` for
     Cranelift lifting**; discardable only in pure-interpreter `RE01`
     `PreparedFunc` when JIT is unused). **Does NOT serialize
     `park_liveness`.**
   - **Mandatory `FuncDebugInfo` diagnostic origins:** Bind sites to logical
     word PCs and, for authored code, file indices in the shared source manifest.
     Traps, calls, Host accesses, polls, returns and `Await` require origins
     independently of optional Watch metadata. Do not confuse a manifest file
     index with a process-local source ID or a word PC with a machine offset.
3. **Exact-Type Slot & Independent Outgoing Call-Window Verification Contract:**
   - **Exact-executable-type slot & scratch reuse:** Every local slot in
     `refs[0..total_refs)` and `scalars[0..total_scalars)` has one fixed exact
     executable `MirTy`; LSRA and parallel-copy cycle-breaking scratch slots
     reuse slots **only within the same exact executable `MirTy`**.
   - **Product-level outgoing call-window verification rules (NOT merely an
     emitter convention):**
     - Outgoing window slots `refs[total_refs .. total_refs + max_out_refs)`
       and `scalars[total_scalars .. total_scalars + max_out_scalars)` may
       **ONLY** be written by designated outgoing-window move instructions
       (`MoveToOutRef` / `MoveToOutScalar`) and **NEVER** read by ordinary
       instructions;
     - On **every CFG path reaching a `Call*`**, every outgoing slot required
       by that callee's signature (`[r_arg_base .. r_arg_base + r_argc)` and
       `[s_arg_base .. s_arg_base + s_argc)`) MUST be definitely written with
       the exact callee parameter `MirTy`, with **zero intervening `Await`,
       nested `Call*`, or cross-path type conflicts**;
     - Immediately after `Call*` completes, the outgoing window transitions
       back to uninitialized/invalid until written for the next call.
   - **Dynamic-call signature & receiver scoping (`CallDirect` first):**
     - `CallDirect` resolves its exact callee signature directly from the
       verified function target table and is the **only** call form required in
       Slice 1's window verifier (with Slice 1's first actual Cranelift
       `Native` execution witness still using a zero-arg single-block scalar
       entry).
     - Before freezing `CallClosure` and `CallInterface` binary layouts,
       explicitly specify how the closure value / interface receiver register
       and the verified signature / interface-call contract evidence are
       encoded and resolved by the verifier (rather than assuming `(r_arg_base,
       s_arg_base, ret_reg, target_id)` alone carries them).
   - **Explicit suspension-boundary split:**
     - **`Await` during argument evaluation** (`f(make_obj(), await g())`) is
       solved by evaluating all arguments into typed `0..total_refs` /
       `0..total_scalars` staging locals first (covered by current-frame
       `park_liveness` and debug-ref liveness), then moving them into the
       outgoing window immediately before `Call*`;
     - **Whole call-chain suspension *after* a callee is already pushed onto
       the call stack** is explicitly owned by **`RE02`'s `FutureObj`
       call-chain suspension / frame-freeze contract**, not by the current
       frame's `Await` mask.

#### Slice 1 — Unfused Minimal Synchronous End-to-End Loop
1. **Unfused Sync Emitter (`crates/kagari-compiler/src/bytecode/compact_emit/`):**
   - Lower verified `MC02` Block-Parameter SSA (synchronous subset, zero
     peephole fusion yet) into complete `.kbc` v2 using exact-type slot
     assignment, parallel edge copies (with per-type scratch), the
     staging-to-window call protocol, and mandatory `FuncDebugInfo` origins.
2. **Independent `.kbc` v2 Verifier (`crates/kagari-bytecode/src/compact/verify.rs`):**
   - **Linear structural scan:** Bounds against `total_refs`/`total_scalars`/
     `max_out_*`, canonical `Op::Wide` & 2-word instruction boundaries,
     `valid_pc` jump/`Switch` targets, program-level table indices/arities,
     concrete `NativeCallableApplication` callbacks, mandatory diagnostic
     origin coverage, and valid terminators.
   - **Budgeted initialization, outgoing-window & access analysis (NOT omitted
     for single-pass line count):** Run independent, budgeted definite-
     assignment initialization checks (preventing reads of unassigned non-null
     `Ref` slots across joins even though `refs` is zeroed for GC), per-path
     outgoing call-window completeness & signature-type checks, and single-
     level Host-field access checks. Do **not** impose a "single-pass, 600–800
     LOC" gate; measure structural scan, CFG init/window verification, async
     liveness, and linking separately.
3. **Source-Free `.kbc` v2 → Cranelift Native Lift (`crates/kagari-codegen-cranelift/`):**
   - Lift verified `.kbc` v2 functions from the complete
     `VerifiedCompactProgram` (consuming its retained cold `[MirTy]` headers
     and verified program tables) directly into Cranelift IR via
     `cranelift_frontend::FunctionBuilder` `Variable`s and **actually execute
     supported scalar functions as `Native`** (proving the unfused emit →
     encode → decode → full-artifact verify → native-execute loop end-to-end
     without adding a throwaway `.kbc` v2 interpreter to the legacy runtime).

#### Slice 2 — Exact-Type LSRA Reuse, Oracle-Backed Fusions & Async Liveness
1. **Exact-Type Dual-Bank LSRA (`O(N log N)`):**
   - Add live-interval reuse strictly within matching exact executable `MirTy`
     classes (preserving signature-fixed `0..ref_param_count` /
     `0..scalar_param_count` prefixes and debug-visible local contracts).
2. **Oracle-Backed Peephole Fusions Only (`MC03` vs. `RE01`):**
   - In `MC03`, enable **only** peephole fusions that can be differentially
     verified against an actual execution consumer in `MC03` (e.g., scalar
     single-block `Add*Imm`/`Sub*Imm`/`MulI32Imm` verified through Cranelift
     `Native` execution, proving unchanged overflow traps and diagnostic source
     spans; disabled in `OptLevel::Debug`).
   - **Defer activation & differential execution validation of `JumpIf*`,
     `ForLoopI32`/`ForLoopI64`, `StrConcatN`, and scalar self-tail reuse
     to `RE01`** (their first actual synchronous `.kbc` v2 interpreter
     consumer), rather than shipping unexecuted fusions in `MC03`.
3. **Async `park_liveness` & Debug-Ref Retention:**
   - For `is_async` functions only, independently derive `Vec<ParkLiveness>`
     over `0..total_refs` at every `Await` PC (incorporating both execution
     liveness and debug-visible named reference locals across `Await`, never
     trusting serialized bitmasks).

### Deferred Call Rewrites (`MC03`/`RE03`)

Plan sealed-foundation leaf inlining, local devirtualization, and Tier-0 call
substitution on the compact executable path only. `MC03` owns compiler lowering
and independent `.kbc` v2 validation; `RE03` owns the executable publication,
linking, and method/native admission contracts (plus enabling public SDK/CLI
`kg run --jit <FILE.kbc>` with `RE01`/`RE02` interpreter fallback) and enables
the rewrites only once both contracts are in place. If those prerequisites are
missing, emit the ordinary call. Do not add a temporary rewrite path to
`legacy_bridge`, legacy `.kbc`, or the old runtime.

- **Immutable publication:** For sealed inline and Tier-0 substitution, require
  verified authority for the exact non-replaceable body or provider on every
  applicable publication path, including source-free loading. Package names,
  source annotations, and local MIR facts are not authority. Rewrites may only
  reference targets, layouts, and declaration evidence already frozen in the
  candidate.
- **Method and native admission:** A known interface target does not make its
  method computation dispensable. Preserve the receiver/application checks and
  resource admission, and keep ordinary current-implementation selection rather
  than pinning the resolved body. For all three rewrites, preserve required call
  and debugger states, cancellation, trap order and origins, and effects under
  the [execution contract](spec/execution.md#common-executable-contract).

See [Compiler §6.5](compiler-mir-architecture-design.md#65-deferred-call-rewrites-mc03re03)
for candidate rewrites and [RE03 acceptance](#local-acceptance-re03) for the
separate end-to-end evidence.

### Local Acceptance (`MC03`)
- **Slice 0A Acceptance (Host Single-Field Migration):**
  - Zero remaining multi-segment Typed Path / `MakePathView` / `ModifyPath`
    code paths across `sema`/`analyzer`/`exec`/`compiler`/`bytecode`/`runtime`;
  - Positive end-to-end tests on **both** registration routes (`ModuleBuilder`
    `define_host_field`/`bind_host_field` AND SDK checked-source
    `HostRegistrations` sharing the same single-field contract);
  - Explicit negative tests confirming `kagari-sema` rejects Host-field
    compound assignments (`world.tick += 1`) and withdrawn multi-segment path
    views/leases, readonly Host handles reject writes, and mismatched field
    bindings are rejected at admission time (while `world.tick = world.tick + 1`
    is documented as two independent accesses and atomic updates use Host
    methods).
- **Slice 0B Acceptance (`.kbc` v2 Format, Overflow & `VerifiedCompactProgram`
  Spec):**
  - Normative `CompactOp(u32)` encoding/decoding/disassembly unit tests
    covering `ABC`/`ABx`/`AsBx`, 2-word `CallDirect`/`JumpIf*`/`ForLoop*`/
    `JumpLong`/`LoadConstWide`, `Op::Wide` + 1-word/2-word combinations,
    non-zero unused high-byte rejection, relative offset bases, and
    `CompileLimitExceeded` diagnostics at format boundaries;
  - Complete `VerifiedCompactProgram` wire-table schema coverage including
    `UpdateEvidence` and mandatory `FuncDebugInfo` origins across traps, calls,
    and polls/`Await` (plus explicit specification of receiver/signature
    encoding before freezing `CallClosure` / `CallInterface`).
- **Slice 1 Acceptance (Unfused Minimal Sync Loop & `CallDirect` Window
  Verifier):**
  - Verifier contract tests enforcing outgoing-window isolation for
    `CallDirect` (rejecting ordinary reads of window slots, missing window
    writes on one CFG branch reaching `CallDirect`, signature type mismatch in
    window, `Await`/nested `CallDirect` between window write and `CallDirect`,
    and stale window reads post-`CallDirect`);
  - End-to-end unfused `.kbc` v2 emit → encode → decode → independent verify
    of the **complete `VerifiedCompactProgram`** (program tables,
    `UpdateEvidence`, mandatory `FuncDebugInfo` origins across traps/calls/
    polls, definite-assignment rejection of a one-branch-initialized slot read
    after a join, and access-check rejection) → Cranelift lift from
    `VerifiedCompactProgram` → **actual `Native` execution** of supported
    zero-arg single-block scalar functions (matching `MC02` baseline results
    and trap origins).
- **Slice 2 Acceptance (Gate 4 Fuzzing, Oracle-Backed Fusions & Breakdowns):**
  - **Gate 4 (Untrusted `.kbc` v2 Verifier & Fuzzing):** Unit + fuzz corpus
    tests injecting out-of-bank ref/scalar regs, unassigned slot reads after
    joins, wrong `MirTy` operands, invalid outgoing-window writes/reads/types,
    `Await` between window write and `Call*`, chained/trailing/dirty
    `Op::Wide`, mid-`Op::Wide` or Word-1 2-word-op jumps, missing diagnostic
    origin entries, truncated `Switch` tables, forged callback targets, and
    malformed `Await` CFGs — asserting 100% safe `Err(...)` rejection and zero
    panics.
  - **Oracle-backed fusion equivalence:** Verify unfused vs. each fusion
    enabled in `MC03` (scalar `Add*Imm`/`Sub*Imm`/`MulI32Imm`) through actual
    Cranelift `Native` execution, preserving exact overflow traps and
    diagnostic source spans (`JumpIf*`, `ForLoop*`, `StrConcatN`, and
    scalar self-tail reuse are activated and differentially verified in
    `RE01`).
  - **Async `park_liveness`:** Verify independently derived masks over
    `0..total_refs` match ground-truth live-ref sets across loops, diamonds,
    nested `await`s, argument-`await` staging, and debug-active refs.
  - **Itemized size & timing breakdown** (do NOT extrapolate whole-artifact
    ratios from 4B instructions alone): report **instruction stream**,
    **metadata/tables**, and **complete `.kbc` v2 vs. legacy `.kbc` bytes**
    separately, plus separate timings for **structural scan**, **CFG
    init/window/access verification**, **async liveness**, **linking**, and
    **Cranelift native execution**.
- `cargo test -p kagari-bytecode --lib -- compact`,
  `cargo test -p kagari-compiler --lib -- compact_emit`,
  `cargo test -p kagari-codegen-cranelift --lib` (source-free verified
  `.kbc` v2 → Cranelift `Native` execution parity).
- For any deferred rewrite representation introduced on the compact path,
  verify that artifact validation rejects invalid proof references and does not
  trust serialized claims of sealing or admission. This does not substitute
  for the `RE03` publication/execution tests.
- Required quality gates.

### MC03 implementation and local evidence

The [word grammar](../crates/kagari-bytecode/src/compact/word.rs) and
[bounded file codec](../crates/kagari-bytecode/src/compact/wire.rs) are the
encoding owners. `KBC2` (ISA 2) is an internal compact product, not a new public
loader route. It carries exact local types (including the carrier distinction),
a global function table, module-owned data and mandatory origins. Decoding grants
no execution authority. The verifier admits the complete supported product,
including exact declaration scopes, initialization, call-window contents and
canonical update evidence. Wire indices are not reload identities. Dynamic call
layouts remain unassigned: a future closure/interface consumer must define the
receiver and exact callable evidence before activating those forms.

The [compact emitter](../crates/kagari-compiler/src/bytecode/compact_emit.rs) takes
sealed whole-program MIR. `None` provides unfused, non-reusing placement;
`Debug` reuses only identical slot types; `Release` also fuses adjacent single-use
checked `i32` add/sub/mul immediates. Parameters and named local homes stay pinned,
and edge scratch is exact-typed. The internal
[Cranelift harness](../crates/kagari-codegen-cranelift/src/compact/tests.rs) executes
finalized native code from the verified compact product. Differential tests
compare values and overflow source spans; cancellation before arithmetic or
return takes precedence and never publishes a failed result. No compact code is
installed through the old Runtime as a substitute for native execution.

The verifier admits exact cold factory/resume pairs, checks capture types and
surviving `MakeFuture` evidence, and derives `Await` reference masks from validated
control flow. It rejects paths with possibly dirty outgoing windows. Watch is
an initialized read at each visible PC, including refs first observed after
resume; a new `Await` result does not retain an overwritten ref. Source-free
verification here means no retained source text, not no origin metadata. Tests
cover the portable async product and mask derivation, not parking or GC on a
compact runtime. The compact compiler currently emits only the sync subset and
omits optional Watch intervals; async source emission, Task operands, and actual
parking and Watch integration belong to `RE02`. Installed field callbacks,
production native admission and the public loader/JIT remain on their existing
routes. Dynamic calls, general closure/cell support, executable vtables and
native callback applications are not admitted by the current compact subset;
unsupported contract data fails closed rather than acting as a verified stub.

Selected final checks: 43 compact bytecode, six compact compiler and eight
compact Cranelift tests; compiler Host contracts (10), MIR Host tests (3), SDK
Host-field tests (4), async stale-root retention and source-free Host interface
integration (8), plus Runtime, Sema, Analyzer and Stdlib Host cases. The four
broader Host setup failures reproduced on MC02 `6aa6ade1f`: the two Runtime
`value::closures::tests` cases fail `InvalidImports` for the closure fixture,
and the two SDK `host_reject` evaluation cases cannot resolve `std::io::print`.
The broader Cranelift run passed 27 and failed only the already recorded
`PartialOrd` case. The other MC02 baseline failures above were not rerun.

Gate 4: the [compact fuzz target](../fuzz/README.md#compact-bytecode-fuzzing-mc03-slice-2)
passed stable replay and 10,000 AddressSanitizer iterations (seed 1, scalar
compiler seed, limits as documented). On Windows, the unsanitized build did not
link the coverage symbols; the ASan build ran after putting the installed MSVC
ASan runtime directory on `PATH`. The guided sample does not replace the direct
async, proof, origin and CFG rejection tests. Workspace Clippy, Rust formatting,
structure, diff checks, formatting of all 23 changed ordinary fixtures and the
regenerated Core/Std image consistency check passed. Source-free library checks
also passed for Runtime and Bytecode (`--no-default-features`). Full-workspace test and
feature/platform matrices remain CI-only.

### MC03 attributable measurements

Windows 11 build 26300, i9-12900K (16 cores / 24 hardware threads),
`x86_64-pc-windows-msvc`, Rust/Cargo 1.100.0, LLVM 23.1.5 and Cranelift 0.137.1.
Used the workspace `--release` profile, default build parallelism, and warm
in-process samples on one test thread. Compile and JIT finalization are not
included in execution times. Each source was lowered once and the same verified
MIR was fed to both encodings; `Release`/`None` below select compact emission.
Compare actual serialized instruction records in v1 (wire 116) with raw v2 word
bytes including prefixes/extensions. `Other` includes metadata, tables and
framing. Every product round-tripped and passed its independent verifier.

| Tracked fixture | v1 instruction / other / total B | v2 Release B | v2 None B |
| --- | ---: | ---: | ---: |
| [Compact branches and calls](../crates/kagari-compiler/tests/fixtures/compact-scalar.kgr) | 521 / 23,499 / 24,020 | 248 / 14,096 / 14,344 | 272 / 15,160 / 15,432 |
| [Scalar add](../crates/kagari-codegen-cranelift/tests/fixtures/scalar-add.kgr) | 45 / 3,252 / 3,297 | 16 / 1,684 / 1,700 | 20 / 1,808 / 1,828 |
| [Scalar immediates](../crates/kagari-codegen-cranelift/tests/fixtures/scalar-immediates.kgr) | 133 / 5,683 / 5,816 | 40 / 2,812 / 2,852 | 52 / 3,392 / 3,444 |

Phase timings are medians in µs per resident product from nine batches of 4,000
iterations with warm-up. Instrumentation bracketed only the named phases, and
compared decoded instructions and masks with the uninstrumented verifier.

| Compact fixture | Word scan | Static checks | CFG init/window | Async liveness | Decode / catalog / evidence |
| --- | ---: | ---: | ---: | ---: | ---: |
| Branches/calls, Release | 1.50 | 1.74 | 2.69 | — | 100.65 / 31.67 / 88.10 |
| Branches/calls, None | 2.41 | 1.92 | 2.87 | — | 107.24 / 33.36 / 92.80 |
| Two-body async verifier fixture, three awaits | 0.43 | 0.82 | 1.00 | 0.85 | not measured |

For actual native runs, nine rotating-order batches of two million direct ABI
calls followed 100,000 warm-up calls per route. The scalar add median was
5.62 ns compact Release, 5.67 ns compact None and 6.47 ns for same-MIR direct
native lowering. The compact immediates medians were 8.07 and 8.18 ns; the MIR
native subset rejects that fixture's `StoreLocal`. The scalar-add routes differ
in poll count (three vs. four); these samples do not establish a fusion speedup
or a v1-native-artifact comparison. No compact runtime linker exists in MC03.
Catalog validation is not linking, and the fixture size results are not claims
about the bundled images or whole-program performance. `RE01`–`RE03` own the
runtime and cutover measurements.

---

## 6. Phase `RE01` — New Zero-`RefCell` Runtime Core (`kernel/{heap,vm,code}`)

### Objective
Build and verify the zero-`RefCell`/`Rc` runtime kernel (`heap/`, `code/`, `vm/`)
inside `crates/kagari-runtime/src/kernel/` across **three independently
verifiable slices** so unsafe heap invariants, minimal `MC03` execution, and
full synchronous compact-bytecode feature bringup are never conflated (legacy
runtime continues compiling and serving public loaders/async/Host until
`RE03`–`RE04`):

1. **Slice 1 — `kernel/heap/` (Exact 128 B `PageHeader`, `GcSlot`, Drop-Free
   GC Core, Standalone Miri & Stress):** Finalize exact 7-class 4 KB page math,
   complete `Layout` small-page admission, alignment, strict provenance &
   heap-ownership checks, and nullable `GcSlot(Option<GcPtr>)` root carrier
   before writing `unsafe`, and verify drop-free managed objects independently
   with stress tests and Miri (deferring real `NativeObj` finalizers — with
   detach-before-drop, no early slot reuse, and panic-safe cleanup — to `RE03`
   when Native bindings connect).
2. **Slice 2 — `kernel/code/` + `kernel/vm/` (Minimal Sync Kernel Strictly on
   Existing `MC03` Output):** Execute **strictly what `MC03` (`9aadc7563`)
   already emits and verifies** (scalars, branches, sync `CallDirect`, checked
   arithmetic & trap origins, complete Dual-Bank outgoing-window lifecycle,
   complete cancellation boundaries, TLS `VmScratch` reentry, idle hot-reload
   publication + stable-identity relinking + old-`Arc<ProgramImage>` retention
   lifecycle) with dedicated zero-fallback new-kernel benchmarks.
3. **Slice 3 — End-to-End Compact Synchronous Feature Bringup (`kagari-bytecode`
   + `kagari-compiler` + `kernel/vm`):** Explicitly extend compact emission,
   independent verification, and `RE01` VM together for core synchronous heap
   objects (`Struct`/`Enum`/`Array`/`String`), `StringLiteralPool` cross-reload
   survival, `ErrorOriginTable` `Result::Err` propagation, `Switch`,
   `JumpIf*`/`ForLoop*`/`StrConcatN`, spec-preserving lazy `static` init,
   closures/cells (including live cross-reload "retained v1 closure calls v2"
   verification), interfaces/vtables, and **scalar-only** `TailCallSelf`
   (reference-bearing tail calls keep the verified ordinary `Call`+`Return`
   path because managed tail transfer is outside the current execution spec).
   *(Explicit deferral: unboxed `OptionScalar32` / `OptionRef` niches change
   call signatures, bank classification, and verifier rules — keep normal boxed
   `Option` throughout `RE01` bringup and deliver unboxed `Option` niches in a
   dedicated follow-up slice once the full compact runtime is green.)*

- **Design reference:**
  [Runtime §3](runtime-execution-architecture-design.md#3-crate-consolidation-module-layout-and-core-data-structures),
  [Runtime §4](runtime-execution-architecture-design.md#4-target-architecture-four-orthogonal-pillars-and-core-flows),
  [Runtime §5](runtime-execution-architecture-design.md#5-gc-architecture-design-heap-keep-vs-replace-memory-layout-and-evolution).

### Owned Files & Key Changes

#### Slice 1 — `kernel/heap/` (Exact Memory Layout, Nullable Root Carrier & Miri)
1. **Nullable vs. Non-Null Root Representation & Target-Width Layout (Zero UB,
   `wasm32`-Safe):**
   - Keep `GcPtr(NonNull<ObjHeader>)` strictly for guaranteed-live non-null
     object pointers.
   - Define `#[repr(transparent)] pub(crate) struct GcSlot(Option<GcPtr>)`
     (`GcSlot::NULL = Self(None)` = `0usize`) for `VmScratch::refs`, nullable
     object fields, and future `saved_refs` — never zero-initializing or
     storing `0` into `NonNull<ObjHeader>`.
   - **Target-width layout discipline (preserve `wasm32` / Pages builds):**
     Compute layout sizes from target pointer width (`size_of::<GcSlot>() ==
     size_of::<usize>()` — `8 B` on 64-bit targets, `4 B` on `wasm32`; gate
     `size_of::<GcSlot>() == 8` and `size_of::<CallFrame>() == 24` assertions
     under `#[cfg(target_pointer_width = "64")]`), rather than asserting 64-bit
     sizes unconditionally.
2. **Exact 128-Byte `PageHeader` & 7-Class 4 KB Page Geometry (Fixed Before
   `unsafe`):**
   - `PageHeader` occupies **`0..128` bytes** (2 cache lines, `size_of::<PageHeader>() <= 128`
     checked by `const` assertion): `occupied: [u64; 4]` (32 B) + `marked: [u64; 4]`
     (32 B) + `slot_size: u16`, `slot_count: u16`, `data_offset: u16` (`128`),
     `size_class: u8`, `mark_epoch: u64`, and page-list links.
   - Exact usable payload (`4096 - 128 = 3968` bytes, all slots ≥ 16-byte
     aligned starting at `page_base + 128`, unused high bitmap bits permanently
     `0`):
     - `16 B`: 248 slots (`<= 256`) | `32 B`: 124 slots | `48 B`: 82 slots |
       `64 B`: 62 slots | `128 B`: 31 slots | `256 B`: 15 slots | `512 B`: 7 slots.
   - **Complete `Layout` admission & strict ownership/provenance rules for
     Miri:**
     - An allocation enters a small-page size class **only** if its complete
       `Layout` (8B `ObjHeader` + payload + inline tail + padding + alignment
       `<= 16 B`, plus exact traced-slot/scan length) fits inside `slot_size`;
       any larger or over-aligned allocation routes to `large_objects` via
       exact `std::alloc::Layout`.
     - Derive slot pointers from the page allocation's base raw pointer
       (`page_base.byte_add(128 + idx * slot_size)`). Remember that
       `ptr.map_addr(|a| a & !0x0FFF)` only preserves existing provenance — it
       does **not** prove `ptr` belongs to *this* heap, resides in a small page
       (vs. `GC_LARGE` / `GC_IMMORTAL`), or names an occupied live slot. Always
       check `GC_IMMORTAL`/`GC_LARGE` flags on `ObjHeader` first, enforce
       heap-ownership boundaries before calling internal heap helpers, and
       assert page-slot bounds and occupied bits in debug/Miri tests.
3. **Unified `ObjHeader`, Drop-Free Flat Objects & 2-Phase Bitmap Sweep (Real
   `NativeObj` Finalizers Deferred to `RE03`):**
   - 8B `ObjHeader` (`gc_color` incl. reserved `GC_OLD` & `GC_IMMORTAL` bits,
     `kind`, `layout_id`, `aux`), split `ObjKind` (`ArrayScalar`/`ArrayRef`,
     `CellScalar`/`CellRef`, `InterfaceScalar`/`InterfaceRef`), and inline
     `heap.write_barrier(parent, child)` hook (no-op in Phase-1 STW).
   - Drop-free flat `#[repr(C)]` objects: `StructObj`, `EnumObj` (normal boxed
     `Option` in `RE01`), `ArrayObj` (8B header; explicit `len <= u32::MAX`
     overflow trap), `StringObj` (lazy-hashed, `GC_IMMORTAL` support),
     `CellObj`, `ClosureObj` (16B header), `InterfaceObj` (16B).
   - 7-class 4 KB lazy pages backed by shared `PagePool`, `large_objects`,
     `4 × u64` bitmap sweep (`occupied[i] &= marked[i]; marked[i] = 0`) +
     `tzcnt` slot allocation, single-slice `scratch.refs[0..ref_top)` root
     scan, `HandleScope` (`Vec<GcPtr>`), and `RootSlab`.
   - Sweep order in Slice 1 (standalone `kernel/heap/` — zero reverse
     dependency on unbuilt `code/` or `vm/`): **(1)** invoke standalone
     weak-table pruning callback BEFORE freeing any slot/page (tested with a
     standalone weak-key table inside `kernel/heap`, not by coupling `heap/` to
     not-yet-implemented `code/`/`vm/` diagnostics) → **(2)** 4-word bitmap
     sweep, return empty pages to `PagePool`, and free unmarked
     `large_objects`. *(Retiring/detaching old `Arc<ProgramImage>` diagnostics
     hooks into that weak-before-free phase in Slice 2/3, and real `NativeObj`
     finalizers — detaching traceable state first, forbidding premature slot
     reuse during drop, and continuing cleanup even if a destructor panics —
     land with Native integration in `RE03`.)*

#### Slice 2 — `kernel/code/` + `kernel/vm/` (Minimal Sync Kernel Strictly on Existing `MC03` Output)
1. **`kernel/code/` (`ProgramImage`, `SharedProgram`):**
   - `ProgramImage` (`Send + Sync`, `lineage_id: u64`, `epoch: u64`): linked
     `PreparedFunc`s, `active_funcs`, `layouts`, `vtables`, `static_meta`;
     constructed from verified `.kbc` v2 (`VerifiedCompactProgram`) via direct
     stable-identity linking (pure-interpreter `PreparedFunc` may drop cold
     `[MirTy]` headers when JIT is unused).
   - **Full old-image retention & explicit image identity (no pointer guessing;
     skipped-epoch `A → C` static recipes):**
     - Do **not** guess an owning `ProgramImage` from a shared
       `*const PreparedFunc` pointer: either do not share `PreparedFunc` across
       images in `RE01` or carry explicit image identity on retained frames and
       closures so every retained computation unambiguously pins its exact
       `Arc<ProgramImage>` (keeping its epoch's constants, layouts, and type
       environment alive while ordinary inner calls resolve through current
       `active_image.active_funcs`) via actor-private `retained_images` /
       `retained_image_marks`. Per-function fine-grained reclamation remains a
       deferred optimization.
     - **Spec-preserving static initialization & bounded `PublishHistory`
       release across skipped epochs:** Preserve
       [module-activation.md](spec/module-activation.md#lazy-static-activation)
       including the `A → B → C` skipped-epoch case **without permanently
       pinning `B`**:
       - `PublishHistory` holds strong references to `B`'s introduction-time
         recipe/image **only while subscribing actors could still adopt it from
         an epoch older than `B`** (once all active subscribers have advanced
         past `B` or dropped, `PublishHistory` releases `B`'s recipe);
       - When an actor jumping `A → C` adopts `B`'s recipe into its cold
         `Uninitialized` cell, that cell owns the strong reference; first read
         executes `B`'s recipe while ordinary inner calls inside it select
         `C`'s current implementations (never substituting `C`'s recipe);
       - As soon as the cell transitions to **`Ready` or `Failed`**, or when
         the actor is dropped, the cell immediately releases its strong
         reference to `B`'s recipe/image so `B` becomes reclaimable.
2. **`kernel/vm/` (Dual-Bank `VmScratch`, Complete Outgoing-Window Lifecycle &
   Cancellation Boundaries):**
   - `RuntimeConfig::actor()` (lock-free `thread_local!` `Vec<VmScratch>` LIFO
     pool — 0B idle, safe for same-thread cross-actor reentry) and
     `RuntimeConfig::dedicated()` (embedded `VmScratch`), with
     `refs: Vec<GcSlot>` and `scalars: Vec<u64>`.
   - **Complete Dual-Bank physical call-window lifecycle (handles `arg_base == 0`
     AND non-first `r_arg_base` within the caller's outgoing window):**
     - **Active logical-length & GC-scan invariant:** Whenever frame `F` is the
       active top frame, `scratch.refs.len() == F.r_base + F.total_refs + F.max_out_refs`
       (and `scratch.scalars.len() == F.s_base + F.total_scalars + F.max_out_scalars`),
       and GC always scans `scratch.refs[0 .. scratch.refs.len())`.
     - **Call (`F` → `G`) — fallible reservation BEFORE mutating caller state
       (atomic failure safety):**
       1. Compute `G.r_base = if G.ref_param_count > 0 { F.r_base + r_arg_base } else { F.r_base + F.total_refs }`,
          `G.s_base = if G.scalar_param_count > 0 { F.s_base + s_arg_base } else { F.s_base + F.total_scalars }`,
          and required end lengths `new_ref_len = G.r_base + G.total_refs + G.max_out_refs`
          and `new_scalar_len = G.s_base + G.total_scalars + G.max_out_scalars`.
       2. **Check committed-capacity stack budgets and reserve BEFORE mutating
          caller state:** Account stack budgets against **actual committed
          capacity** (including capacity inherited from a TLS-pooled
          `VmScratch`, not merely target `len` before `try_reserve`), then
          perform fallible capacity reservations (`refs.try_reserve`,
          `scalars.try_reserve`, `frames.try_reserve`). Exceeding stack/frame
          budget returns **`StackOverflow`**; an in-budget reservation failure
          returns **`AllocationFailure`** — leaving caller `F`'s outgoing
          window values and `frames` completely untouched and publishing no
          callee frame *(note: this does not require shrinking already-committed
          vector capacity back down)*.
       3. **Infallible commit after reservations succeed:** Clear any unused
          prefix of `F`'s outgoing window below `G.r_base`
          (`refs[F.r_base + F.total_refs .. G.r_base].fill(GcSlot::NULL)`),
          resize `refs`/`scalars` within already-reserved capacity, clear
          `refs[G.r_base + G.ref_param_count .. new_ref_len].fill(GcSlot::NULL)`
          (preserving incoming `ref_param_count` args in place), and push `G`'s
          `CallFrame`.
     - **Normal return (`G` → `F`) — infallible (never allocates):** Write
       return value into `F`'s `ret_reg`, resize `refs` back to
       `F.r_base + F.total_refs + F.max_out_refs` (using existing capacity) AND
       clear `F`'s entire outgoing window
       `refs[F.r_base + F.total_refs .. F.r_base + F.total_refs + F.max_out_refs].fill(GcSlot::NULL)`,
       and resize `scalars` back to `F.s_base + F.total_scalars + F.max_out_scalars`
       (so callee dead refs & spent outgoing args are never retained by GC, AND
       `F`'s outgoing window stays immediately initialized and in-bounds for a
       subsequent `MoveToOutRef`!).
     - **Trap / unwind — infallible (never allocates):** Unconditionally resize
       `refs` back to the surviving frame's `r_base + total_refs + max_out_refs`
       with its outgoing window cleared to `GcSlot::NULL` (or `0` at top-level
       unwind).
   - **Preserve ALL cooperative cancellation boundaries:** Merging flags into
     `safepoint_flag` (`GC_DUE | INTERRUPTED | TASK_CANCELLED | DEBUG_STEP`)
     MUST preserve existing cancellation checks at **entry, calls, back-edges,
     explicit `Opcode::Poll`, and returns** (never dropping entry/return/
     explicit-poll checks).
   - Execute strictly `MC03`'s currently emitted & verified `.kbc` v2 subset
     (scalars, branches, sync `CallDirect`, checked arithmetic & trap origins,
     cancellation, TLS reentry, zero legacy fallback).

#### Slice 3 — End-to-End Compact Sync Feature Bringup (`kagari-bytecode` + `kagari-compiler` + `kernel/vm`)
- Extend compact emission, independent verification, and `kernel/vm::run_loop`
  **together** (no unverified stubs; execute all 3 slices sequentially with
  each slice as a verification checkpoint, stopping only if forced to change
  language semantics, pull in general Native/Host calls, or alter public switch
  boundaries):
  1. **Heap objects, real `?` propagation & unfused strings first:**
     - `StructObj`, boxed `EnumObj`, `ArrayObj`, `StringObj`, `Switch`, and
       `StringLiteralPool` cross-reload immortal string survival (once ref
       `LoadConst` / `StringObj` emit).
     - **Real `?` & `ErrorOriginTable` ("no general Native" ≠ "no narrow
       builtins"):** Preserve the checked `Try::branch` / `FromResidual` script
       calls that real `?` already lowers to, and provide narrow internal
       builtins strictly for precisely identified `core` error-origin transfer
       bindings (validating with real Kagari source, not synthetic mock enums).
  2. **Dynamic calls (`CallClosure` / `CallInterface`) encoding & admission:**
     - Keep `CallDirect` unchanged; give `CallClosure` and `CallInterface`
       explicit receiver encoding (allowing an explicit extension word rather
       than forcing receiver + contract into `CallDirect`'s 2-word layout).
     - **Separate hidden captures from user parameters:** Verify and lay out
       closure captures independently of user parameters (e.g., a `Cell`-captured
       `i32` occupies a **ref-bank** `CellObj` slot, never an ordinary scalar
       `i32` parameter slot).
     - Generated closure bodies retain their selected `ProgramImage`; named
       function values and ordinary interface methods still select the current
       implementation after reload. Scope `CallInterface` in `RE01` strictly to
       verified synchronous script targets (no general Native/Host calls yet).
  3. **Spec-preserving lazy `static` initialization:** Cycle trap +
     introduction-time recipe preservation including the skipped-epoch `A → C`
     case (`COUNT` introduced in `B` runs `B`'s recipe with inner calls
     selecting `C`).
  4. **Sync fusions & conditional self-tail-call (real-source differential
     validation against unfused execution):**
     - **Strings:** Land the existing **`MakeArray → StringPartsJoin`**
       unfused path first (preserving fragment evaluation order, length checks,
       and long-operation polling), then enable `StrConcatN` over those
       already-evaluated, in-order `String` fragments (tested on real Kagari
       source, not hand-assembled fused ops).
     - **Loops (`ForLoopI32` / `ForLoopI64`) & `JumpIf*`:** Restrict first-round
       loop fusion strictly to provable **`checked update → compare →
       back-edge`** patterns where overflow leaves the index slot unmodified
       and the successful index update occurs strictly **before** the back-edge
       `safepoint_flag` poll (never inferring fusion from arbitrary `for` or
       loop shapes).
     - **Scalar-only self-tail-call (keep ref calls on ordinary `Call`+`Return`):**
       Keep the verified ordinary `Call` + `Return` path intact. Because the
       current [execution spec](spec/execution.md) explicitly excludes managed/
       reference tail transfer, `RE01` enables **scalar self-tail-call reuse
       only** (preserving existing argument snapshot, cancellation/GC boundary,
       diagnostic elision markers, and fallback to ordinary `Call`/`Return`
       whenever an observer is active or the selected target differs from the
       currently executing body). Reference-bearing tail calls continue using
       ordinary `Call` + `Return` until the execution spec explicitly defines
       managed tail transfer.
  *(Unboxed `OptionScalar32` / `OptionRef` niches stay explicitly deferred to a
  dedicated follow-up slice.)*

### Local Acceptance (`RE01`)
- **Slice 1 Acceptance (`kernel/heap/` standalone drop-free GC + Miri):**
  - Standalone `kernel::heap` stress & strict-provenance suite (zero dependency
    on `code/`/`vm/`) running under `cargo test` and Miri (where supported):
    target-width layout checks (keeping `wasm32` / Pages builds compiling),
    complete `Layout` admission (small-page vs. over-aligned/oversized
    `large_objects`), all 7 exact 128B-header size classes (`248..7`
    slots/page), `GcSlot::NULL` zeroing with zero UB, `GC_IMMORTAL`/`GC_LARGE`
    flag checks before page lookup, `4×u64` bitmap `tzcnt` alloc/sweep for
    drop-free managed objects, `PagePool` reuse, `MakeArray` `u32::MAX`
    overflow trap, `HandleScope`/`RootSlab`, standalone weak-key-table pruning
    strictly before slot/page free, and OOM threshold handling. *(Real
    `NativeObj` finalizer tests land in `RE03`.)*
- **Slice 2 Acceptance (Minimal Sync Kernel Strictly on `MC03` Output):**
  - End-to-end execution of `MC03` `.kbc` v2 fixtures strictly through
    `kernel/` (zero legacy fallback): return values, checked arithmetic & trap
    origins, sync `CallDirect` (explicitly testing **(a)** `ref_param_count == 0`
    callee with ref locals, **(b)** a **hand-built compact fixture passed
    through encode → decode → independent verify** exercising non-first
    `r_arg_base > caller.total_refs` → call → return → GC → same caller
    performing a second `MoveToOutRef` + call — where **the test host allocates
    an object on the same `kernel/heap` and passes it in through a type-checked
    entry parameter** without opening ref `LoadConst` or bypassing validation,
    **(c)** call-entry failure distinguishing committed-capacity
    `StackOverflow` vs. in-budget `AllocationFailure` and asserting no callee
    frame is published and caller window values stay intact, **(d)** a
    **pre-execution admission negative test** confirming a product that passes
    the general compact verifier but contains an instruction unsupported by the
    current `kernel/` slice is rejected **before the first script instruction
    executes**, and **(e)** infallible unwind `refs` cleanup), full
    cancellation boundaries (**entry, call, back-edge, explicit `Opcode::Poll`,
    and return**), and same-thread cross-actor TLS `Vec<VmScratch>` reentry.
  - Hot-reload checks matching Slice 2's top-level switch boundary (no
    artificial mid-frame switch backdoor): idle top-level publication switch
    (v1 → v2), exact old `Arc<ProgramImage>` retention & GC reclamation
    lifecycle, and stable-identity linking when compiled function wire indices
    are renumbered across v1 → v2.
- **Slice 3 Acceptance (Full Compact Sync Features — Real Source):**
  - End-to-end emit → decode → independent verify → `kernel/` execution on
    real Kagari source (no synthetic mock enums or hand-built fusion ops) for:
    - `Struct`/`Enum`/`Array`/`String`, `StringLiteralPool` survival across
      retired images, real `?` (`Try::branch` / `FromResidual` + narrow `core`
      error-origin transfer) & `ErrorOriginTable` traces, and `Switch`;
    - Real unfused `MakeArray → StringPartsJoin` concatenation (preserving
      order, length checks, and long-operation polling) followed by unfused vs.
      fused differential tests for `StrConcatN`, `JumpIf*`, and provable
      `checked update → compare → back-edge` `ForLoopI32`/`I64` (verifying
      overflow leaves index unmodified and successful update precedes back-edge
      poll);
    - Spec-preserving lazy `static` init & cycle trap — explicitly including
      the **skipped-epoch `A → C` reload test** proving both that `COUNT`
      introduced in `B` executes `B`'s recipe on first read (with inner
      ordinary calls selecting `C`) **and** that once `COUNT` becomes
      `Ready`/`Failed` or its holding actor drops, and no older subscriber or
      other exact computation needs B, `B`'s `ProgramImage` is actually
      reclaimed (`Weak::upgrade().is_none()`). Adoption alone must not release
      a cold cell's recipe;
    - Closures/cells (explicitly testing `Cell`-captured `i32` in the ref bank,
      named function values selecting current implementation, and **real
      cross-reload test: retained v1 closure keeps v1's image while its
      ordinary inner call selects v2**) and synchronous script-target
      interfaces/vtables;
    - **Scalar-only** self-tail-call (verifying frame reuse only on exact same
      active body with diagnostic markers and fallback to ordinary
      `Call`/`Return` under active observer or post-reload target change, while
      reference-bearing tail calls remain on ordinary `Call`/`Return`).
- **Structural & Dedicated New-Kernel Benchmarks (No Legacy Numbers):**
  - Structural check confirming **zero** `RefCell`/`Rc` and only the documented
    `Cell` exceptions in `crates/kagari-runtime/src/kernel/`, plus a release
    assembly spot-check on `run_loop` (`AddI32`, `GetField`, `ArrayGet`,
    `CallDirect`).
  - Dedicated **new-kernel-only micro-benchmarks** executing strictly on
    `kernel/` with zero legacy interpreter fallback (do **not** report legacy
    `scripts/benchmark_lua.py` or `scripts/benchmark_gc.py` numbers as `RE01`
    results), plus standalone `kernel/heap` GC stress timing and 50k-actor idle
    RSS probe.
- Required quality gates.

### RE01 implementation and local evidence

- `kernel/heap` owns 4 KiB pages with a reserved 128-byte header and seven size
  classes. Nullable, pointer-sized `GcSlot` entries carry provenance in traced
  tails and VM banks. Allocation checks complete `Layout`; mark, weak cleanup
  and bitmap sweep are ordered. External root ingress checks the owning heap.
  Immutable literal leases, closure image leases and detached `Err` traces have
  different owners; diagnostics do not pin executable images.
- `kernel/code` accepts independently verified KBC2, resolves stable operands
  once, and retains one packed word stream per body. The frame PC stays at a
  logical word start, including `Wide`; relocated words are not re-exported as
  wire artifacts. The kernel's support check rejects unsupported code before
  execution. The source-free linker has no production compiler dependency.
- `kernel/vm` runs one synchronous dispatch loop with 24-byte frames and typed
  ref/scalar banks. It checks committed scratch capacity (including pooled
  capacity) before transfer and preserves entry/call/back-edge/explicit/return
  cancellation. Calls leave both caller banks unchanged above the logical
  boundary on failed admission. Public loaders still use the legacy runtime.
- Private publication captures the exact base before preparation and checks
  source-free declaration correspondence, public namespace continuity,
  concrete demand coverage and initializer recipes. Stable slots carry their
  introducing image identity, so competing candidates cannot exchange new
  named bindings. The coordinator uses a cold mutex for the current image and
  subscriber history; dispatch never locks it. Skipped recipe ownership is
  transferred to the actor's cold cell. Old closures keep their exact frames
  and environments; ordinary calls from them and from old interface boxes
  still dispatch in the actor's current snapshot.
- Source-to-wire execution witnesses cover typed aggregate writes, arrays,
  boxed enums, real `Result ?`, cold statics, captures/cells, closed local
  script vtables, and unfused vs. fused control flow and interpolation. Fused
  loops retain separate overflow and cancellation origins. `StrConcatN`
  fuses dispatch, not allocation: it still roots the intermediate array and
  preserves the original sizing, allocation and polling phases. Scalar
  self-tail eligibility is derived from verified code without changing the
  ordinary call and return words. Ref tails continue to use the ordinary path.
- This is a bring-up subset, not general synchronous language or Core/Std
  parity. General Native, Host, async and public cutover remain in their
  existing later phases. Omitted compact forms include generic/inherited/
  default/cross-module interface witnesses, non-String display and array
  repeats of composite values. Keep rejecting them at the owning boundary;
  do not widen RE01 by routing them through legacy execution.

**Local checks (Windows x64):** 51 kernel tests passed in the release test
harness (3 manual probes below); 59 compact bytecode, 32 compact compiler and
8 compact Cranelift tests passed, plus 7 legacy `core_calls` (2 manual tests
ignored). The 9 standalone heap tests passed in in-crate Miri with strict
provenance; the `wasm32-unknown-unknown` runtime build with `web` passed.
Workspace Clippy, formatting, structure and whitespace gates passed. The full
source-driven interface test under Miri requires disabling isolation for source
folder discovery and then exceeded the 120-second bound; the minimal interface
receiver trace is covered by the passing strict-provenance heap suite. A broader
interface filter exposed `static_bound_calls_preserve_explicit_self_typed_arguments_and_checked_signatures`
in the unchanged legacy interpreter: it expects a different verification error
than `ArityMismatch` for a forged call. It is not a KBC2 failure; no clean-tree
baseline run is claimed for that test. Full-workspace tests remain CI-only.

**New-kernel measurements:** Windows 11 x64, Intel i9-12900K, Rust 1.100.0,
workspace release profile. Serial test execution; 10,000 warm-up and 200,000
measured invocations per dedicated VM workload, with source preparation, link,
and input rooting excluded. The probes ran in the release test executable
from `cargo test --release -p kagari-runtime --lib kernel::`, filtered with
`kernel:: --ignored --nocapture --test-threads=1`.

| Workload | Total time for 200,000 calls |
| --- | ---: |
| Scalar | 65.63 ms |
| Aggregate | 200.03 ms |
| Array | 208.36 ms |
| Closure | 178.43 ms |
| Preboxed interface (two method calls) | 131.65 ms |

The 100-round heap probe (4,096 allocations and 2,048 surviving objects per
round) observed 8.14 ms allocation, 1.11 ms collection, and 3.6 µs final sweep.
The 50,000-idle-actor probe observed 4.82 ms construction and a 28,004,352-byte
process working-set delta. These are single-run observations, not speedup
claims; MC03 has no matched compact interpreter baseline. The packed storage
witness measured 12 and 20 bytes for three and five words respectively,
excluding side tables.

**Release assembly spot-check:** the optimized test-harness assembly export
exceeded its 150-second bound. Instead, the matching release PE/PDB pair
(GUID and age checked) supplied `Execution::run_loop` boundaries via the x64
unwind table. `llvm-pdbutil` and `llvm-objdump` were used to follow the packed
opcode dispatch. `AddI32` calls an out-of-line arithmetic helper that checks
signed overflow. Struct field and array reads inlined their bank/tail loads
and retain bounds checks. `CallDirect` polls cancellation/GC, then calls the
helper that selects the current body and performs admission or tail reuse.
This binary includes the test observer and has stack traffic for VM state (for
example, its scalar frame base is reloaded on the `AddI32` path). It does not
establish spill-free production codegen or an achieved speedup. Consider
eliminating the arithmetic redispatch only after measuring its contribution.
The design's later lock-free publication and SDK/CLI prerequisites are not
implemented here.

---

## 7. Phase `RE02` — Compact Async/Host Pipeline, `kernel/task/` & `kernel/host/`

### Entry Gate (Pre-RE02 Remediation)
The pre-`RE02` remediation gate in [pre-re02-remediation-plan.md](pre-re02-remediation-plan.md) is complete (with shared owner/definition write-side codec bounds explicitly deferred to `RE04`). `RE02` executes as one continuous phase across the three internal checkpoints below, without intermediate approval stops.

### Objective & Scope Split (`RE02` vs. `RE03`)
Wire real Kagari source through compact emission, verification, and kernel linking for named async functions and single-level host fields, and complete the private `kernel/task/` and `kernel/host/` subsystems—proving unified suspension/resume, bounded scheduling, cancellation, watch separation, host authority/scoped borrow soundness, and 3-generation `CodeLease` reload GC.

- **In `RE02` (private kernel admission, zero public SDK cutover):**
  - Source → compact emit → wire encode/decode → source-free verify → `kernel/code` link → kernel execute for **named `async fn`** (`MakeFuture`, `Await`, dual-bank parameter capture, plus `Cell` locals created by a sync closure inside a named `async fn`) and **narrow `HostGetField` / `HostSetField`** bindings.
  - Private checked task/completion admission inside `kernel/task/` (including a controllable pending `Future` entrypoint for true `Await` testing, without `RE03` Native adapters) covering shared waits, wait-vs-complete/cancel races, and pre-resume + pre-`Completed` arbitration.
- **Explicitly deferred to `RE03` (before public runtime cutover):**
  - Public `scope.spawn` API change (replacing factory-based `scope.spawn(factory)` with evaluated `Future` admission), public `Task.await`, `core.kbc`/`standard.kbc` refresh, and Tier-2 Native return cancellation checkpoint.
  - Any async surface not explicitly opened here (`async {}` blocks, async closures, public `Task` combinators) must be completed in `RE03` before public cutover. Remove the remaining synchronous-only Compact instruction restrictions for otherwise supported operations before exposing async execution through the public facade; named `async fn` witnesses do not establish general async parity.
- **Design reference:**
  [Runtime §3 `host/` & `task/`](runtime-execution-architecture-design.md#native-shared-nativeentry--hosttypemeta-actor-local-hoststore-and-ergonomic-nativectx),
  [Runtime §6 `host struct`](runtime-execution-architecture-design.md#62-symmetrical-native-object-models-native-struct-vs-host-struct),
  [Runtime §7 Async & Scheduling](runtime-execution-architecture-design.md#7-async-execution-and-host-scheduling-design-task),
  [Runtime §8.3 Verification Gates](runtime-execution-architecture-design.md#83-falsifiable-engineering-verification-gates).

### Owned Files & Three Internal Checkpoints
1. **Checkpoint 1 — Executable Input (`compact_emit`, `kagari-bytecode`, `kernel/code`):**
   - Enable compact emission, wire codec, verification, and `kernel/code` linking for named `async fn` (`is_async`, `MakeFuture`, `Await`, dual-bank parameters) and narrow single-level `HostGetField`/`HostSetField` bindings—without switching public CLI/SDK entrypoints.
   - **Verifier clean-window proof for yieldable back-edges:** update `crates/kagari-bytecode/src/compact/verify/structure.rs` so `JumpBack`, `JumpBackLong`, `ForLoopI32`, and `ForLoopI64` require a clean outgoing window (`Window::Clean`), matching `Await` and static accesses (preventing staged arguments from being lost on back-edge yields).
   - **Per-savepoint liveness & watch separation (`verify/liveness.rs`):** derive or provide exact liveness masks for **every** savepoint class (not top-frame `Await` alone), and keep **program-live refs** separate from **watch-only refs** across both top and caller frames:
     - `Await`: live-after-`Await` refs, excluding the old value of the overwritten `Await` result destination.
     - Suspended callers (`Call*`): live-after-call refs, excluding the old value of the overwritten call-return destination and excluding staged args already transferred to the callee (owned by the callee frame).
     - Back-edge yield (`JumpBack*` / `ForLoop*`): live refs at the jump target (`start_pc + offset`).
     - Call / tail-call entry yield: live refs at `callee.entry_pc` (its admitted parameters/captures).
     - Debug watches must never cause a legal suspension to fail parkability due to a dead-for-execution scoped host handle; watch-only unparkable values are omitted from the parked snapshot and reported as unavailable to the debugger, while normal watched values remain readable.
2. **Checkpoint 2 — Unified Suspension, Bounded Scheduling & Cancellation (`kernel/task/`, `kernel/vm`):**
   - Lazy `Option<Box<TaskRuntime>>` on the actor runtime (8 B cost for sync actors).
   - **Task GC rooting & lifecycle ownership:** `TaskRuntime` (actor-owned runnable/waiting/terminal task state) supplies all active execution roots (queued/waiting tasks, parked frames, captures, awaited operands) **and** surviving terminal cached-result roots to **every** `GcHeap::collect` / `poll_heap` entrypoint (not only scheduler or `Execution::poll`—including direct `poll_heap` paths such as `ArrayRepeat` and `StringPartsJoin`; the `FutureObj` weak-keyed side table owns `Arc<CodeLease>` leases only, never execution roots). On completion, transfer the result to the terminal owner *before* notifying waiters and release only execution roots (frames/captures/awaited operand), so any surviving task alias can re-read the exact same cached result after a forced GC (shared wait contract); release terminal roots when the task/handle dies, and ensure late completion signals after cancellation/teardown never resurrect a finished task.
   - **Single unified per-frame logical-local spill/restore protocol** (never two separate spill mechanisms) covering both `Await` and `drive_bounded(budget)` yields:
     - **Consumed/clean outgoing-window yield timing:** every suspension point guarantees no unconsumed staged arguments remain in any frame's outgoing window so only live logical locals (`0..total_refs`, `0..total_scalars`) are spilled. **Each frame—whether top or parent—selects its liveness mask and result slot from its own pending operation** (e.g., in `A` awaiting `B` where `B` suspends, parent `A` is suspended at `Await`, not `Call*`):
       - `Await` (top or parent frame): outgoing window is verified clean; apply that `Await` site's live mask (plus watch-only filtering); on resume write `A`'s result once and advance to the next instruction (never re-running `Await` or skipping).
       - `Call*` (suspended parent frame): apply that call site's live mask (plus watch-only filtering).
       - `JumpBack` / `JumpBackLong` / `ForLoop*`: outgoing window is verified clean by Checkpoint 1; advance `frame.pc = start_pc + offset` **before** yielding (so `ForLoop*`, whose index update has already committed, never double-increments and `JumpBack*` never double-charges on resume), using target-PC liveness.
       - `Call*` / `TailCallSelf` entry yield: keep cancellation polling before call admission; trigger budget yield at `callee.entry_pc` **after** `CallHandoff::enter` or scalar tail-arg copy has consumed the caller's outgoing window (leaving stale scalar bits in the consumed scalar outgoing area is fine—do not add extra physical zeroing for yielding), using `callee.entry_pc` liveness for the top frame and each parent frame's own pending-operation mask.
     - **Explicit `CodeLease` binding & drop-free GC ownership:** before spilling, bind every `frame.image == 0` frame to the current `Arc<CodeLease>` (since `0` means "current image" and would silently rebind after reload). Keep parked `FutureObj` payload drop-free in `GcHeap`, storing its `Arc<CodeLease>` references in a weak-keyed side table pruned before GC sweep (same contract as `CallableTable`) so dropped/uncompleted `Future`s release old `CodeLease`s on GC.
     - **Upfront chain-wide resume reservation:** before restoring frames onto a freshly loaned `Scratch`, reserve capacity for the **maximum `bank_ends` across every frame in the restored chain** (not merely the top frame) so `CallHandoff::restore` never lacks caller outgoing capacity after a TLS `Scratch` swap; handle resume `StackOverflow`/`AllocationFailure` cleanly without corrupting task state.
     - **Static initialization boundary:** active static initializer chains (`Cell::Initializing`) are **non-yielding** (still cancellable) in `RE02` so another task accessing the same static cannot trigger a false `StaticCycle`.
   - `drive_bounded(budget)` decrementing on every taken back-edge (incl. `ForLoop*`), `TailCallSelf`, script call, and task switch, plus private checked admission for shared waits, wait-commit vs. completion/cancellation races, and pre-resume + pre-`Completed` cancellation arbitration.
3. **Checkpoint 3 — Host Authority, Field Binding, Scoped Borrow Soundness & 3-Generation `CodeLease` Reload (`kernel/host/`, `kernel/code`, Miri):**
   - **Host field binding admission:** `kernel/code` / `kernel/host` binds installed single-level host field getters/setters against the exact verified `HostType` schema (declaration, field name/type, mutability) at link/admission time—rejecting missing or mismatched bindings before execution—and preserves **pre-commit cancellation** before setter side effects (alias-mutable readonly views preserved).
   - Dense `HostStore` slab (empty until first `insert_host` / `scope_host`, retiring exhausted `u32` slot generations without wrapping) + `HostHandleObj` enforcing full host authority: registry identity, object identity, schema, readonly permission, and actor authority on external tokens (never reducing checks to raw `(slot, generation)` alone).
   - **Sound `scope_host` borrow boundary:** pass a non-swappable scoped execution handle (never an unrestricted `&mut Vm`/`&mut Runtime` that safe Rust could `mem::swap` to leak a dangling pointer) whose lifetime prevents the capability from escaping the scope, and forbid slot revocation or reuse while borrowed; unconditionally clear the pointer and bump `generation` on both normal exit and trap/panic unwind.
   - **Two distinct storage vs. computation-retention contracts (per [host-interop.md](spec/host-interop.md)):**
     1. **Ordinary script storage** (`static`, struct fields, array elements): reject **any direct Host root** (owned or scoped, including nested inside tuples) **at write time**, never after scope exit.
     2. **Computation retention** (closures, cold `Future`s, capture `Cell`s, parked frames): permit persistent same-registry Host roots, while rejecting active scoped loans and operation guards (including inside tuples or behind mutable aliases).

### Local Acceptance (`RE02`)
- Mandatory falsifiable tests:
  1. **Three distinct constructible source/kernel witnesses:**
     - **Named `async fn` + `Cell`:** dual-bank (ref + scalar) parameters preserved through a cold `FutureObj`, plus a `Cell` local created by a sync closure inside the named `async fn` surviving across `await`; narrow `HostGetField`/`HostSetField` compiled from real source → encode/decode → source-free verify & link → execute; negative verifier tests rejecting non-clean outgoing windows at `JumpBack*` / `ForLoop*`.
     - **True async `Await` chain:** `async A → await async B → await pending Future` (pending `Future` supplied by private checked kernel admission, zero `RE03` Native dependency), confirming parent `A`'s `Await` result is written once and resumes at the next instruction, proving a dead caller ref is reclaimed by GC while the callee's live arg survives, and proving shared-wait cached results survive forced GC across surviving task aliases. For Watch: test normal watched values end-to-end along real source → Compact (`DebugLocal` intervals emitted) → suspend, and verify watch-only unparkable scoped host values report unavailable while program-live scoped host values reject parking (testing at the save boundary directly if private admission forbids scoped handles from entering cold `Future`s—never weaken admission to construct the test).
     - **Sync-subchain budget yield & fairness:** `async A → sync B → sync C` yielding mid-stack via `drive_bounded(budget)` on `ForLoop*` (verifying no double-increment), `JumpBack`, `Call*`, and `TailCallSelf`, resuming on a freshly loaned TLS `Scratch` (covering chain-wide `max(bank_ends)` reservation and resume `StackOverflow`/`AllocationFailure`); **two-runnable-task fairness test** (tight-loop task repeatedly exhausting budget while sibling task advances); non-yielding cancellable static initialization; wait-commit vs. completion/cancellation races; pre-resume & pre-`Completed` cancellation arbitration; dropped external task handle completing/cleaning up per scope semantics without late-completion resurrection.
  2. **3-generation `CodeLease` reload GC test** (anchored to `CodeLease`, without reviving `retained_images` or cross-epoch `PreparedFunc` reuse): `v1` creates/parks a `FutureObj` and admitted frame → reload `v2` → reload `v3` → verify old `Future` and admitted frames keep executing their bound `CodeLease` while resumed ordinary inner calls select current `v3` dispatch → drop/complete (and separately GC an uncompleted `Future`) → verify old `CodeLease` is reclaimed while detached error/spawn origin metadata remains readable.
  3. **Host binding, authority & scoped borrow soundness tests:** missing/mismatched host field binding rejection before execution; setter pre-commit cancellation; store-time rejection of **any** direct Host root (owned or scoped, including tuple-wrapped) into `static`/struct/array; computation retention accepting persistent same-registry Host root while rejecting active scoped loans (incl. tuple/mutable-alias); same-slot generation bump invalidating surviving handles on normal exit and trap/panic unwind; non-wrapping generation exhaustion retirement; cross-actor / foreign-registry / schema / readonly permission checks; scoped borrow conflict; alias-mutable readonly view; and a `compile_fail` witness proving the `scope_host` capability cannot escape or swap the actor.
  4. **Directed Miri** on `kernel/host` and `kernel/task` (plus `kernel/heap` and `kernel/vm::scratch`), synchronous-path parity check, and required local quality gates (`check_structure.py`, `cargo fmt --check`, workspace Clippy, `git diff --check`).

### RE02 implementation and local evidence

- **Executable input:** `compact_emit` lowers named async factories and their
  separate resume bodies, with typed dual-bank captures, `MakeFuture`, `Await`,
  sync closure Cells, and `DebugLocal` intervals. After wire decoding, the
  source-free verifier derives before/continuation liveness, separates program
  and Watch roots, and enforces clean outgoing windows at back-edges. Static
  accesses in resume bodies retain exact slot, mutability and clean-window
  checks; initializer bodies remain synchronous. Host field descriptors carry
  exact owner/field/operand facts. Update evidence derives the Host effect
  independently as `Unknown(NativeReentry)`. No wire version or embedded image
  was changed.
- **Execution:** `kernel/vm` uses one parking path for pending `Await` and
  bounded dispatch. It saves each frame at its own continuation, registers a
  heap-visible aggregate root, and reserves the recovered chain before restoring
  locals. Rooted terminal results follow surviving handles, not the queue.
  The private pending endpoint admits scalar/Unit completions; task results can
  also carry managed roots. Waiting scopes retire abandoned endpoints, and
  closing one scope does not cancel another. Static initialization can run past
  the transfer budget without yielding, but still polls cancellation. Across
  three generations, cold Futures and parked frames execute their selected
  `CodeLease`; ordinary inner calls select current code. Collection can reclaim
  the old lease while detached diagnostic metadata remains readable.
- **Host boundary:** `kernel/code` links exact installed scalar field adapters
  before execution. The private adapter cannot reenter; reference field
  operands fail linking rather than falling back. `kernel/host` keeps payloads
  actor-local, validates the complete proxy authority, and revokes scoped loans
  on return, trap and unwind. Setter cancellation is checked before commit.
  Ordinary storage rejects Host roots; computation retention permits owned
  roots and rejects scoped loans and active guards. Watch-only values that
  cannot be retained report unavailable rather than blocking a legal park.
  Tuple lowering and general Native adapters are not part of this checkpoint.

**Local validation (Windows x64):**

- `cargo test -p kagari-runtime -p kagari-bytecode -p kagari-compiler --lib
  --no-fail-fast -- kernel:: compact:: compact_emit`: **104 Runtime, 63
  Bytecode, 37 Compiler** passed. The runtime selection includes the RE01
  synchronous behavior regressions and RE02 source-to-wire execution: nested
  waits, forced GC and Watch, bounded fairness, non-yielding static initialization,
  resume stack exhaustion, scope isolation after dropping a handle, late
  completion retirement, Host binding/authority, and three-generation reload.
- **28 directed strict-provenance Miri tests** passed across `kernel::heap::tests`,
  `kernel::host::tests`, `kernel::task::tests`, and `kernel::vm::scratch::tests`.
  The broader source-backed Host integration under Miri timed out at 180 seconds
  with isolation disabled. Both cases in the [scoped Host compile-fail fixture](../crates/kagari-runtime/src/kernel/host/tests/scope_compile_fail.rs)
  failed with lifetime errors in a separate harness using the real scoped API;
  this fixture is not a normal Cargo test target.
- Structure check, `cargo fmt --all -- --check`, workspace Clippy with
  `-D warnings`, `git diff --check`, and `kg fmt --check` for the seven new
  source fixtures passed. `cargo check -p kagari-runtime --no-default-features
  --features web --target wasm32-unknown-unknown` passed (build only).
  `cargo run -p kagari --example generate_standard_image --features stdlib
  -- --check` passed without regenerating images.

**Limits:** No full-workspace test or platform matrix ran locally. The sync
regressions establish behavioral coverage, not measured performance parity;
no paired throughput result is claimed for RE02. The public SDK, CLI, and
legacy runtime routes are unchanged; RE03 owns the cutover and missing public
async and Native surfaces.

### Post-RE02 remediation

- Treat a checked Host schema with a visible, readable field as context for
  a preserved `Unknown(NativeReentry)` demand after DCE. Check this once per
  importer under the evidence budget. It authorizes no executable operand and
  does not preserve dead Host field descriptors. The Release wire round-trip
  and the negative visibility/readability witnesses cover this distinction.
- Dropping a private `TaskScope` may request cancellation off-thread. A weak
  subscription forwards to each task token; the task publication lock orders
  cancellation against terminal success. Explicit close remains actor-local
  and synchronously retires active tasks. Bounded initializer tests cover
  cancellation in an active slice and sticky `StaticFailed` on later access.
- Host witnesses cover durable-root storage rejection, unchanged prior effects,
  a durable root surviving collection across a pending `await`, and a live
  operation guard reached through an authored closure's capture cell. The
  resume witness replaces Scratch with empty banks and verifies that a wider
  caller can resume and call again. Temporarily reserving only the top frame's
  bank ends fails the caller-capacity assertion; the chain-wide reservation
  was restored.
- The linker consumes one park table per verified body; no-Watch bodies do not
  allocate a Watch mask. Dedicated scoped Host entry no longer borrows TLS
  scratch. Host vtables, the public scoped API, and remaining sync-only
  instruction support in resume bodies remain RE03 work.

**Local validation (Windows x64):** `cargo test -p kagari-runtime -p
kagari-bytecode -p kagari-compiler --lib --no-fail-fast -- kernel:: compact::
compact_emit` passed (113 Runtime, 64 Bytecode, 38 Compiler). Strict-provenance
Miri passed 31 directed tests across task, heap, Host, Scratch and the scope
publication witness. Structure, Rust and fixture formatting, workspace
Clippy with `-D warnings`, and `git diff --check` passed. The Wasm `web` build
and bundled image `--check` passed; Wasm execution and the full workspace test
matrix were not run. No wire or bundled image changed.

---

## 8. Phase `RE03` — Compact Completeness, Native/Host/Async Cutover & Workspace Migration

### Objective & Cutover Policy
Complete the ordinary Compact executable contract (`emit → wire → verify → link → execute`), bring `kernel/native/`, full public async, full Host interop, retained-demand hot reload, `kagari-derive`, Cranelift Native/AOT, and `kagari-runtime`'s first-class embedding API (`HostPackage` → `Engine` → `Program`/`SharedProgram` → `Runtime`) to full parity, then atomically cut over `crates/kagari` (collapsed to a thin ~300–600-line feature-composed SDK umbrella), `kagari-stdlib`, `kagari-cli`, `kagari-web`, and `core.kbc`/`standard.kbc` onto the single Compact `.kbc` v2 path—leaving legacy code strictly for whole-block deletion in `RE04` with **zero public fallback**.

- **Continuous phase with 3 internal checkpoints** (no intermediate approval stops):
  1. **Checkpoint 1 — Compact Executable Completeness (private path, public entrypoints untouched)**
  2. **Checkpoint 2 — Public Cutover Readiness (SDK ownership, full async/Host/reload/Cranelift/Core→Std bootstrap)**
  3. **Checkpoint 3 — Atomic Workspace Cutover & Separate Optimization/Benchmark Attribution**
- **Explicit Scope Boundaries (preventing scope drift):**
  - **Ordinary Compact first, boxed `Option` throughout `RE03`, non-blocking optimization gate:** Keep the existing **boxed `Option` ABI across the entire `RE03` phase** (deferring unboxed `OptionScalar32`/`OptionRef` to a dedicated follow-up phase, since unboxing changes slot classification, GC scanning, and call-result conventions). Tier-0 intrinsic substitution, Tier-1 `LeafRead`/`LeafMut` fast paths, and local devirtualization are **optional, non-blocking optimization gates**: run differential acceptance for each optimization actually enabled, and if proof or parity is incomplete, retain the ordinary call without blocking `RE03` completion.
  - **No `KagariMsg` or new `ReflectionCatalog` in `RE03`:** Per [Runtime §11 / Post-RE04 hooks](runtime-execution-architecture-design.md#6-native-and-host-binding-api-design-declarationlinking-split), `KagariMsg` and any new `ReflectionCatalog` remain post-`RE04`. `RE03` **preserves existing reflection capabilities** across the cutover without adding a new messaging protocol or reflection architecture.
- **Design reference:**
  [Runtime §6](runtime-execution-architecture-design.md#6-native-and-host-binding-api-design-declarationlinking-split).

### Performance & Anti-Bloat Architecture Guardrails (`RE03`)

To keep the Compact runtime fast and prevent legacy-style wrapper/dispatch sprawl during the cutover, `RE03` enforces six structural guardrails:

1. **Zero-`Ty` / zero-`HashMap` hot-path dispatch (`CallNative` & `CallInterface`):**
   - `CallNative` validates parameter/return contracts, callable adapters, and result adapters once at link time (`ModuleLinker` / `PreparedFunc::link`) into a flat `PreparedNativeCall` (function pointer + precomputed slot/layout metadata)—zero runtime `Ty` comparison, zero `HashMap` lookup, and zero per-call `Vec` allocation.
   - As `RE03` expands full interface support (supertraits, default methods, associated types, `TyKind::Host`), move `CallInterface` signature/contract validation to link time so runtime dispatch resolves `vtable[method_slot]` directly instead of repeating recursive `method.matches(call, &body.signature)` `Ty` deep equality on every call (critical for `Iterator::next()` and `forms_interface`).
2. **Inline `NativeObj` vtable & payload in `GcHeap` (no weak `HashMap` side-table):**
   - Do **not** add a `native_objects: HashMap<GcSlot, Box<dyn NativeData>>` side-table to `GcHeap`. Store `&'static NativeVTable` + payload inline behind `ObjHeader` (`ObjKind::Native`), and track only drop-requiring instances in a compact `finalizers: Vec<GcPtr>` scanned during sweep (detach traceable state → `drop_in_place` → defer slot reuse; panic-resilient). Edge-free non-`Drop` `NativeData` pays zero finalizer registration and zero hot-path hash lookups.
   - *Defer speculative micro-tuning* (such as `drive_loop` local hoisting or small-page runtime `String` allocation) until post-cutover `benchmark_lua.py` hotspots justify them; keep these data structures directly compatible with both.
3. **Zero duplicate `Engine`/`Runtime`/`Program`/`ValueView` wrappers in `crates/kagari`:**
   - `kagari-runtime` directly exports the first-class types (`Engine`, `Program`, `SharedProgram`, `Runtime`, `TypedFunc`, `AsyncFunc`). `crates/kagari` composes `source` compilation and `with_stdlib()` strictly via thin extension traits/helpers—never wrapping them in a second `struct Engine`/`Runtime`/`Program` or reintroducing `ValueView`.
4. **Zero runtime dynamic type-conversion layer in `NativeCtx`:**
   - `ModuleLinker` enforces `ParamExpectation` at link time; runtime `NativeCtx` reads validated `u64`/`GcSlot` arguments directly via static dual-bank coordinates `(r_arg_base, s_arg_base)` with no dynamic `ValueView`/reflection boxing layer.
5. **Restrained `CompactOp` & heap object-model extension:**
   - Keep existing hot `i32`/`i64` specialized opcodes; group lower-frequency numeric ops, `Convert`, and `Unary` under compact general opcodes (e.g., `NumericUnary`, `NumericBinary`, `NumericConvert` carrying a sub-opcode/tag) rather than adding dozens of per-width opcodes.
   - Reuse existing dual-tail aggregate layouts for `Tuple` (with recursive traversal in `reject_host_storage`) and ordinary struct/dual-scalar layouts for `Range`—do not introduce redundant `ObjKind` variants.
6. **Strict module boundaries before `code.rs` and `vm.rs` bloat:**
   - Place new `RE03` subsystems in focused submodules (`kernel/native/{binding,ctx,reentry,finalizer}.rs`, `kernel/code/{native,aot}.rs`, `kernel/api/{engine,program,runtime}.rs`), staying cleanly under `AGENTS.md`'s 1,200 effective LOC limit (note `kernel/code.rs` is already near the limit) and keeping public API, Native provider policy, and AOT mounting out of `code.rs` and `vm.rs`'s generic dispatch loop.

### Owned Files & Three Internal Checkpoints

#### Checkpoint 1 — Compact Executable Completeness (`compact_emit`, `kagari-bytecode`, `kernel/{heap,code,vm,native,host}`)
*Exit condition: ordinary language coverage, ordinary Native/Host, reentry/GC/finalizers, and retained-demand reload all pass on the private Compact path; public entrypoints remain unchanged.*

1. **Close missing Compact language & verifier gaps (`emit → wire → verify → link → execute`):**
   - Complete emission, wire framing, independent verification, linking, and VM execution for remaining ordinary language constructs required by `Core`/`Std` and user programs: numeric conversions (`Convert`), unary operators (`Unary`), all supported binary/numeric widths & operators, `Tuple` / `Range` construction and access (updating `reject_host_storage` to recurse through tuples!), interface upcasts (`UpcastInterface`), full trait/interface support (associated types, supertraits, default methods, `TyKind::Host` vtables), remaining sync-only opcodes inside `is_async` bodies (`LoadString*`, aggregates, arrays, interfaces, `ForLoop*`), and ordinary `CallTarget::Native` (including `NativeCallableApplication` callbacks and result adapters).
   - Carry optional explicit source attachment (`with_source_package` / `SourcePackage`) on the **Compact artifact envelope** (not inside `CompactProgram`'s executable identity), validating its binding to the product's executable fingerprint, manifest, and declarations when present (default `None` / source-stripped). Attaching or stripping a `SourcePackage` must **never** change executable identity.
2. **Ordinary Managed Native, Reentry Suffix Cleanup & Native Finalizers (`kernel/native/`, `kernel/heap/`):**
   - Implement `IntoNativeFn` / `NativeCtx<'a>` with coordinate-based `(r_arg_base, s_arg_base)` (never raw slices surviving reentry realloc), `cx.borrow_mut` for edge-free `NativeData`, and `cx.with_traced_mut` enforcing root-before-overwrite for `impl Trace`.
   - **Synchronous host reentry:** support nested script invocation on top of an active `Scratch` (saving and restoring only the nested call's own frame, bank, `images`, `HandleScope`, and borrow suffix—never assuming an empty `Scratch` or clearing outer frames on trap unwind), including an outer Native catching an inner script trap and continuing execution.
   - **Native object finalizers (`Drop`, handed off from `RE01` Slice 1):** add finalizable Native objects to `GcHeap` with strict Miri-verified teardown order: detach from traceable heap state before running Rust `Drop`, run each finalizer **exactly once**, forbid slot reuse while finalizing, and continue cleaning remaining dead objects if a finalizer panics.
3. **Full Retained-Demand Reload Proof (`LineageReloadState` + `DemandEnvelope`):**
   - Wire full `DemandEnvelope` / `RetainedDemands` verification into `LineageReloadState` before publication so candidates are validated against **all** retained historical demands (including historical Native callbacks invoked by surviving closures or parked frames), rejecting candidates missing any retained target rather than relying on `CodeLease` or stable-slot continuity alone.

**CP1 progress — private Compact path:**

- The ordinary bytecode route covers grouped checked numeric operators with
  specialized hot `i32`/`i64` forms, exact structural tuple construction and
  access, and `Range` construction and reserved `RangeBound` extraction. Tuples
  are transparent to the direct Host-storage check. Named async resume bodies
  now execute existing aggregate/array/string/interface/Result-origin and loop
  operations; the real-await regression collects on both await and budget yield.
  Range iteration and Cranelift lowering for these new forms are not claimed.
- The Compact envelope validates optional source attachments against the exact
  executable fingerprint and source associations. Products are stripped by
  default; attaching sources leaves executable identity unchanged.
- Inline Native objects honor the complete Rust payload layout. Typed allocation
  and access check the exact Rust payload and nominal storage; receiver adapters
  match the declared shared or mutable loan at link time. Rust loans exclude
  GC and reentry. Traced mutation protects the displaced edge before overwrite
  and drops its exclusive loan before any safepoint. Sweep detaches dead
  objects before `Drop`, delays slot reuse, and drains all finalizers on panic.
- Ordinary `CallNative` uses a verified dual-bank outgoing window and an exact
  module-local import. Typed thunks cover scalars, `String`, managed objects
  and explicit script function values; concrete reference results can be boxed
  through an exact linked interface table. A thunk starts from coordinates, so
  no bank borrow survives reentry. Native dispatch does not compare `Ty` or
  allocate argument arrays. Post-call cancellation wins over a provider result
  or error. A captured text service can borrow a short-lived `&str` through an
  exact installed Host passing/effects policy; other manual Host capability
  policies are not admitted by this route.
- An ordinary script-function argument can synchronously reenter the same
  execution. The existing interpreter stops at a recorded frame floor; the
  callback starts above both outer banks, so its calls can grow either bank
  without consuming the Native arguments. A suffix guard retires only nested
  frames, banks, leases and failed initializers. Callback admission separately
  bounds Rust stack depth (32) and checks remaining OS stack where supported,
  following the existing `resource/native_stack.rs` policy without depending on
  the legacy executor. A GC-and-trap regression forces both banks to grow, then
  completes an outer initializer after the inner initializer fails. Reload
  keeps a retained closure's exact body while its ordinary inner calls select
  the current image. Independently checked `NativeCallableApplication` slots
  resolve to stable script/Native entries or an exact generated protocol body
  in the admitted image. Transitive unavailable Native dependencies contribute
  no coverage. Installed cycles are legal and invocation is depth-bounded.
- Publication checks accumulated demands against current coverage, even without
  a current call. Regressions cover historical Foundation, ordinary, and
  inherited Native imports. Unbound metadata grants neither dispatch authority
  nor coverage.
- Interface views use exact lineaged application IDs and dense method slots.
  Generic applications, associated bindings, parent views, authored script and
  Native defaults, and Native vtables preserve checked targets across reload.
  The verifier authenticates the applied target and authored body/provider;
  cross-module result adapters materialize their table in the declaring owner.
  `MakeInterface` rejects scoped Host retention without graph-walking script
  structs; a rooted durable view does not revive revoked Host authority.
- A Native Rust `Option<T>` result uses the exact linked Core boxed layout,
  with precomputed variant tags and payload bank. Source-free tests cover both
  variants, scalar and managed payloads, cancellation, GC, and missing or
  forged layout rejection. This does not change the `Option` ABI.
- **Partial real provider coverage:** Core `String` methods link using the real
  declaration inventory; search, copying, whitespace trimming, and replacement
  poll without holding a mutable heap borrow. The source-free tests cover boxed
  `find` outcomes, managed String results, and exact UTF-8 slicing faults.
  Core arrays link `len`, `is_empty`, indexing, and `PartialEq` by element bank.
  Equality stages each fresh element pair before reentry, does not reread
  types, preserves nested fault locations, and never borrows either array
  across a callback. The candidate runs a Script comparison that mutates a
  later array slot and allocates through the GC boundary, and a nested array
  selecting another Native comparison. Static-only Script implementations no
  longer request boxed dispatch tables. Core integer and float methods,
  defaults, parsing and scalar/character conversions, and Std `FloatMath` use
  exact linked carriers without a `ValueView` conversion. Integer policies use
  the shared width arithmetic; checked and overflowing methods keep boxed
  `Option` and tuple results. Numeric `Result` adapters validate complete error
  enum ordinals and reporting layout before linking and capture the originating
  call frame for `Err`. `Sum`/`Product` prepare the two declared iterator
  callbacks and their exact scalar `Option` layout, then stage bank slots
  before reentry. The stripped candidate exercises reusing a cursor through
  exhaustion, signed narrow values, parsing at the `u64` boundary, and Std's
  odd-exponent power behavior. This also exposed a verifier false rejection:
  inherited trait default bodies use their verified authored lexical scope for
  field access, while operand tables remain placement-local. The stripped
  candidate executes an authored `List<i8>` with its own storage, including
  linked `List::len`, inherited `Iterable::iter`, and `Iterator::next` through
  exhaustion. Native List, Set, and Map comparisons now use that checked
  interface dispatch from one shared comparison algorithm. A stripped fixture
  checks declared-length mismatches, ordered List traversal, and a Map that
  needs an augmenting path, preserving key-before-value callbacks across GC.
  All six collection Debug adapters preserve the legacy `<interface>` preview
  without invoking the hidden receiver. Direct `List<T>` to `Debug` reboxing
  uses the supplier's verified table and keeps the original interface receiver.
- Structural `Option` and tuple equality use the checked memberwise path
  instead of the unsupported non-scalar `Binary` fallback. The focused Compact
  test covers both optimization modes, empty `Option<!>` values, and custom
  comparison short circuiting. Direct `Never` calls have no destination and a
  verified trap guard if they unexpectedly return; actual callee traps retain
  their origin. Closure, interface, Native, and script `Future<!>`/`Task<!>`
  paths use the same no-destination contract; a Native provider must match the
  exact uninhabited Rust output. External pending `Never` completion is not
  supported. The stale integer-range assertion fallback is gone; exact
  arithmetic checks trap at the overflowing operation.

**Local validation (Windows x64):** `cargo test -p kagari-runtime -p
kagari-bytecode -p kagari-compiler -p kagari-mir -p kagari-codegen-cranelift
--lib --no-fail-fast -- kernel:: compact:: compact_emit tuple` passed (172
Runtime, 83 Bytecode, 52 Compiler, 1 MIR, 12 Cranelift). Six directed Native
heap tests, including the traced-edge witness and finalizer tests, passed with
strict-provenance Miri. The source-to-kernel reentry Miri run hit its 210-second
limit; VM policy tests under Miri also did not finish within their local limit.
Do not count those end-to-end cases as Miri passes. Structure, Rust and fixture
formatting, workspace Clippy with `-D warnings`, and `git diff --check` passed.
Full-workspace tests and the public cutover/platform matrix were not run.

#### Checkpoint 2 — Public Cutover Readiness (`kagari-runtime`, `kagari-derive`, `kagari`, `kagari-codegen-cranelift`, `kagari-core-image`)
*Exit condition: SDK dependency boundaries settled; full public async, Host, debugger, reload, `Core → Std` bootstrap, and Cranelift Native/AOT word-PC contracts pass end-to-end.*

1. **First-Class Runtime Facade, Provider/Link Split & Clean SDK Dependency Direction:**
   - `kagari-runtime` owns installation, linking, and execution: `HostPackage`, `ModuleLinker` (with link-time `ParamExpectation` and symmetrical `native struct` / `host struct` `.field` / `.field_mut` / `.derived_fields()`), `Engine` (shared `PagePool` + host bindings; **zero `RefCell` source sessions inside `Engine`**), `Program`, `SharedProgram` (`lineage_id`-validated `Copy` `TypedFunc` / `AsyncFunc` at 0 B/actor), `Runtime` (`1 Runtime = 1 Program`, `rt.scope_host`), preserved existing reflection APIs, and per-runtime Watchdog / heap OOM blast-radius isolation.
   - **Explicit installation vs. concrete-application linking split (no per-artifact provider re-registration):**
     - **Installation layer (`HostPackage`):** install each Native provider once by **host-authorized declaration contract** (`declaration` + expected `binding`, with explicit modeling for authorized trait-default placements—never an unconstrained global `binding`-only lookup that would let an untrusted module forge a `NativeDeclaration` targeting a stdlib/host `binding` ID), declaring its invariant contract (generic parameters and bounds, parameter/return carrier expectations, `receiver_access`, `host_policy`, `result_adapter` policy, and the ordered semantic identities of callable requirements, not merely their signatures). Maintain a single Rust provider set for `Core`/`Std` without reading artifact `native_imports` into `Engine`.
     - **Linking layer (`ModuleLinker`):** validate each independently verified concrete `NativeImport` against the installed provider's contract (enforcing exact ABI/carrier compatibility for the Rust thunk's dual-bank `Arguments`/`Output`), resolve concrete `selected` callbacks, `result_vtable`, and any instantiated dual-bank slot layout into `PreparedNativeCall` (zero runtime `Ty` comparison, `ValueView` boxing, or `selected_method` lookup). Hot-reload `NativeSlots` and `RetainedDemands` continue to key and prove full concrete `NativeWitness` records, never weakening admission to declaration IDs alone.
   - Migrate the real Core/Std adapters through the private installer and run source-free candidate executions before activation. Do not wait for public registration or derives to validate that path; CP3 switches consumers to the same tested provider set, without a parallel callback implementation.
   - Because `kagari-stdlib` depends on `kagari-runtime`, `kagari-runtime` must **not** depend on `kagari-stdlib`. Thin `crates/kagari` owns `source` compilation sessions and `stdlib` composition (`with_stdlib()`).
   - Update `kagari-derive` (`NativeData`, `HostType` with `#[kagari(readonly)]` / `#[kagari(skip)]`, `KagariType`) for `ModuleLinker`.
2. **Full Public Async & Host Surfaces:**
   - **Async:** open `async {}` blocks, async closures, public `scope.spawn(Future)` (updating [spec/execution.md](spec/execution.md) and [spec/embedding-api.md](spec/embedding-api.md) for evaluated-`Future` argument order vs. retired factory `scope.spawn(factory)`), `Task.await`, `join` / `try_join`, public host wakeup, async debugger watches, and the Tier-2 Native return cancellation checkpoint.
   - **Host:** enable reference fields (`HostGetFieldRef` / `HostSetFieldRef`), returning registered Host handles, write pre-commit cancellation, eager installation validation of all artifact-carried `module.host_fields` (matching [spec/host-interop.md](spec/host-interop.md)), durable-root retention checks at Host `MakeInterface` boxing (without adding a graph walk to script-struct boxing), and promote `kernel/host/tests/scope_compile_fail.rs` to a live `/// \`\`\`compile_fail` doctest on the public `scope_host` API.
3. **Reproducible `Core → Std` Candidate Bootstrap & Cranelift Native/AOT Word-PC Contract:**
   - **Core → Std candidate projection (no public file swap yet):** project callback-free module-owned `ExecutableModule` provider evidence from the freshly generated and independently verified in-memory `Core` `.kbc` v2 product, and use it to generate and independently verify the `Std` `.kbc` v2 candidate without overwriting any bundled images or readers and without introducing a second temporary Std callback implementation.
   - **Cranelift Native & AOT:** enable Compact Cranelift outside `#[cfg(test)]` (fixing `abi.poll` vs. checked-overflow trap precedence), define the exact Compact word-PC ↔ AOT metadata coordinate mapping and installation verification, and wire the compiler-free `compact::native::validate` verifier into the AOT loader/installer: validate manifest, digests, Compact `.kbc` v2 bytecode, target entry `(FunctionRef, owning_module)` (using Compact's program-global `FunctionRef`, not legacy module-local indices), and exact word-PC metadata **before** opening the DLL; bind installation to the exact verified executable product/image identity and exact function body (never claiming by raw slot across programs or reload epochs); preserve the explicit `--aot` / `unsafe fn load` trust boundary and verify real Native execution (never counting interpreter fallback as Native backend evidence) plus compiler-free AOT deployment.

**CP2 readiness evidence (private/offline; not an exit claim):**

- The private Native registry now owns installed `NativeDeclaration` templates,
  not concrete `NativeImport`s. One `Engine` executes two source-free products
  with distinct generic instantiations of the same provider, using its
  installed typed Rust variants. The cold linker authenticates the whole
  authored template, including ordered callback requirements, before selecting
  an exact invocation carrier. It resolves verified trait-default placements
  to the authored provider while retaining the full placement witness for
  publication. Independently verified products with a substituted same-signature
  callback or an unauthorized foreign declaration reusing a binding ID are
  rejected. Private `HostPackage`/`ModuleLinker` now seal the registration once,
  including scoped Host fields, typed external Host handles and policy-matched
  loans, and Managed Native storage and receiver loans. Artifacts cannot
  register providers. `HostType` derive feeds the exact field registration
  path, including readonly and skipped fields. Compact `NativeData` derives
  check edge-free fields for copyable payloads; `KagariType` uses an explicit
  package/module/declaration target. Traced and finalizable payloads use the
  existing private registration path. The public facade switch and live
  `scope_host` compile-fail doctest remain.
- The private kernel facade links verified products, shares installed bindings
  and the page pool, and creates fixed-image and subscribed actors with `Copy`
  lineage-checked typed handles. Targeted tests cover closed exported paths,
  scoped Host ingress, isolated stack limits, queued-before-reload selection,
  and readiness notification. The Compact heap enforces an actor-local live
  managed-byte quota at allocation/publication (page slot sizes or individual
  allocation sizes; not process RSS, page-pool retention, or Rust-owned payload
  allocations). Known-size aggregate, repeat and String paths can collect before
  rejecting if the allocation could fit after reclamation. Not every allocation
  has size-aware preflight. The quota is separate from GC pacing: zero quota
  does not collect on idle polls, and reaching the quota does not by itself
  trigger another GC on a non-allocating poll. The shared-program interpolation
  witness rejects over-quota allocation in one actor, lets a sibling finish, and
  permits the limited actor to retry after its ballast root is released.
- Cross-thread task cancellation and scope drop both interrupt an active
  non-yielding static initializer at its loop safepoint. The same actor observes
  sticky `StaticFailed`; a second actor on the same publication computes its own
  initializer successfully. A private Watchdog arm is now a one-shot endpoint
  for a host timer/worker: a timed sync call or active task stops cooperatively,
  with no cancellation of a sibling actor, queued work, or the caller's token.
  Unarmed activations add no atomic poll. This does not time parked work or
  preempt a blocking Rust callback; browser timer delivery and AOT timing are
  not yet witnessed.
- Compact creates cold Futures from named async code, open blocks and async
  closures. Owned Rust `String` completion wakes the actor from another thread
  and is converted and rooted in the actor; cancellation of one shared waiter
  does not cancel the producer. Private paired `join` and `try_join` preserve
  input order and retire only owned branches before terminal publication.
  The latter keeps the winning `Err` payload and error origin, and rejects
  incompatible error types before claiming either operand. The private facade
  can create an evaluated, typed Future without queueing it; scope admission
  separate and rejects foreign scopes and repeat claims. On the private
  Compact path, authored `Task.await` caches and shares the exact result;
  cancelling a waiter does not cancel the producer. Evaluated-Future `spawn`
  and `Task.cancel` use the same actor driver. Script pair constructors remain
  cold until admission or await, and own only their branches. Stripped artifact
  tests cover these paths, including nested pairs and `try_join` error origins.
  The private debugger observes exact old-body PCs on resume, steps independent
  roots, and preserves cross-await Watch roots. Shadowed names select the
  innermost lexical binding without exposing an unavailable inner value as the
  outer one. The canonical library still declares the legacy Task ABI until
  the atomic cutover; public migration and acceptance are not claimed.
- Host reference fields admit managed `String` snapshots and same-actor durable
  Host handles, with exact schemas and pre-commit checks. Other reference
  field carriers remain outside that path. Private Native callbacks can also
  accept durable or scoped Host handles and return a live same-actor durable
  handle; checked shared/unique Rust loans reject conflicts and readonly writes
  before callback entry, and unwind cleanup preserves completed writes.
- The private facade runs the verified artifact entry in synchronous or task
  mode without treating `main` as an export. Queued entry selection retains the
  admitted body, and canonical `Err` remains a rooted typed value with its
  captured origin, not a VM fault. Private reflection reads verified declaration
  metadata, typed public script-struct fields, and actor-checked indexed reads
  for rooted arrays and tuples and in-place writes to arrays. It does not yet
  replace tuple reconstruction or all existing value and method reflection
  routes.
- `cargo test -p kagari --lib --features stdlib offline_core_to_std_candidate`
  passed. It builds and independently verifies fresh Core and Std candidates
  in memory. Std uses Core's callback-free owner projection and separately
  sealed Std evidence. The test also executes a stripped v2 artifact with real
  Core array/String providers and the supplied `std::io` sink, asserting the
  exact UTF-8 message and `print` / `println` suffixes. Provider authorization
  is collected from the checked provider source, before it is used to admit the
  caller; no application import supplies authority. The same Rust text sink
  is adapted for the old entry point and Compact, without lending runtime
  access. Remove the hidden `CompactProviders::run_units` probe at cutover;
  it does not substitute for the public installation contract. The test does
  not use the tracked legacy images for the handoff. The staged generator creates
  both actual Compact image/map pairs, and the source-free installer validates
  the map fingerprints, selector/declaration correspondence and shared Core
  contracts before link. The paired-image test runs a stripped application
  with script Task bindings and real Std providers, and rejects stale maps or
  missing output capability. The tracked images and legacy readers are still
  untouched; the staged task source is replaced by the canonical source at
  cutover.
- `engine::source::compact` composes a source-only `SourceSession` and a
  separate Runtime `Engine` from verified Compact image owners. Core-only and
  Std file/project/captured-memory paths work without initializing legacy
  Core; the old public default still uses the old reader. Verified v2 export
  is stripped by default. Explicit source attachments preserve executable
  identity and authenticate open async blocks and closure/resume ownership.
  `SharedProgram::prepare_update_with` captures one exact committed base,
  lends its retained demands and implementation headers to SDK lowering, and
  stages against that same base. A removed current specialization still serves
  a queued old async body, which calls the new helper; fresh work sees the new
  entry. Stale and cancelled preparations are rejected.
- The doc-hidden `kagari_runtime::compact` facade is exercised across crate
  boundaries: canonical Engine/Program/Runtime, combined bundled and custom
  providers, scoped Host, typed sync/async calls, detached String completion,
  declared-root reflection and interpreted step/Watch. Tuple replacement returns
  a new exact typed root; array writes retain identity. It does not expose raw
  slots. Arbitrary aggregate arguments and field write-back, Host/Native member
  reflection, and synchronous/AOT stepping are not claimed.
- The staged CLI and Web consume these owners without legacy fallback on the
  Compact route. CLI build, inspect and run share one stripped file after
  source deletion; inspection verifies all bodies before a program-global
  `@<function-index>` filter and reports word PCs. Stripped diagnostics use
  verified URI/byte spans when line/column is absent. Web checks `EntryTask`
  completion before actor readiness, preserves the result/status protocol, and
  uses a transfer budget rather than a per-instruction count. The shipped
  defaults have not switched.
- Compact Cranelift reports checked overflow before the operation poll, with
  the exact trapping word PC on real native execution. The compiler-free
  metadata validator checks that PC against the verified body. Production Compact
  object emission and production Compact JIT share the verified scalar
  projection and lowering. The
  compiler-free loader checks both digests, the fully verified v2 artifact,
  entry owner/export and exact word-PC metadata before opening the DLL. Private
  linker tests reject same-slot mounts across different images and reloads;
  a retained lease keeps the exact body and library alive. A separate Windows
  `aot-load`-only process executed real DLLs through the Compact VM: one
  returned `42`, and one trapped on overflow at word PC `4`, distinct from its
  instruction ordinal. This route does not fall back to the interpreter. The
  dependency check excluded the compiler/frontend/Cranelift. Both verified JIT
  and AOT mounts can now run through the normal private Compact artifact entry
  while preserving the verifier seal and exact owner/body. An explicit native
  request never falls back. Public SDK and CLI activation remain part of CP3.
- **Integrated local checks (Windows x64):** `cargo test -p kagari-runtime -p
  kagari-bytecode -p kagari-compiler -p kagari-codegen-cranelift --lib
  --no-fail-fast -- kernel:: compact:: compact_emit` passed (223 Runtime cases;
  the run also passed the selected verifier, compiler and Cranelift suites).
  Five SDK image/export/AOT preflight tests passed with `stdlib,aot-load`.
  Read-only `generate_standard_image -- --compact <staging-directory> --check`,
  `check_features.py --boundaries-only`, structure, Rust formatting, workspace
  Clippy (`-D warnings`), and `git diff --check` passed. These are not a switch
  of the live bundled images. Strict-provenance Miri passed 18 directed Native
  heap, Host, task, and Scratch tests; the authored
  `native_reentry_preserves_outer_banks_and_initializer_after_a_nested_trap`
  witness did not finish within 240 seconds under Miri. The same witness
  passed in the normal Runtime suite. Do not claim an end-to-end Miri pass.

**Buildable handoff — before atomic activation:**

- The selected Runtime/Bytecode/Compiler/Cranelift run above was repeated
  during this checkpoint (224 Runtime cases). After the latest source and
  consumer changes, the four local quality gates passed, along with 8 Runtime
  facade, 3 SDK composition, 4 staged CLI and 5 staged Web tests. The CLI
  Windows deployment test was ignored in that run. Artifact-only Web
  `wasm32-unknown-unknown` and feature boundary checks passed. The staged pair
  generator's read-only `--check` passed. Regenerate pairs on a fresh machine
  with `generate_standard_image -- --compact <staging-directory>`; ignored
  directories are not checkpoint inputs.
- The directed strict-provenance Miri test
  `native_reentry_rebases_both_live_banks_and_recovers_after_inner_trap` passed.
  Its verified test product forces both banks to relocate, collects while the
  outgoing reference is the sole root, traps inside reentry, then proves that
  the outer Native resumes and caches the initialized result. Keep the separate
  authored source witness, which passes normally but exceeds the Miri limit.
- An isolated rehearsal switched the canonical Task source and both real
  image/map pairs. Default CLI source, project, stripped artifact, JIT and
  AOT routes ran, old artifacts were rejected, and default Web loaded v2
  with and without source support. The rehearsal did **not** retire the old
  public SDK builder; it and ordinary compiler admission still attempted to
  decode v1 Core. CLI Compact check/lint and selected Compact fixture builders
  have since been detached from the v1 initialization. Open legacy dependencies
  include `KagariEngineBuilder::empty` (`authoring_catalog`/`NativeInstallation`),
  `CheckedCompilation::from_program_with_provider_evidence`, Task execution
  fixtures using Alloc evidence, and CLI/Web tests that still inspect v1
  artifacts or private legacy state. Preserve their behavioral oracles when
  migrating them; do not keep a dual reader to get the tests green.
- Resume at the atomic change below: replace public SDK/library composition
  and ordinary admission with the Compact owners, migrate those test harnesses,
  then use the Compact CLI/Web routes and switch both official pairs and the
  canonical Task source together. Remove staging selectors/source substitution;
  verify the live defaults, not just injected pairs. Keep RE04 deletion gated
  on that result. Browser execution of the switched defaults, the public
  acceptance matrix and the paired cutover benchmark remain pending. The
  previously diagnosed withdrawn collection APIs and Cranelift lifetime fixture
  are separate legacy failures. No full-workspace test run is claimed.

#### Checkpoint 3 — Atomic Workspace Cutover & Optional Optimization Gate (`kagari`, `kagari-stdlib`, `kagari-cli`, `kagari-web`, images)
*Exit condition: all public consumers, CLI tools, Wasm web build, and bundled images execute exclusively on Compact `.kbc` v2 with zero public fallback.*

The generator builds the tracked provider pairs from the
canonical Core Task source, including the Future-taking `TaskScope.spawn`
declaration. The newly generated Core and Std envelopes both carry KBC2
version 2, and `generate_standard_image --check` passed without writing.
The SDK source sessions, Std installer, CLI and Web have Compact routes in
integration. The old SDK builder, bytecode alias, Runtime wrapper, and v1
source/native preparation now compile only for private SDK tests. Public
source admission always uses exact installed declaration evidence. Direct
legacy constructor, installer, Core reader and v1 codec entrypoints now
require the historical fixture configuration. The ordinary Runtime, compiler,
SDK, Std, CLI and Web dependency graphs exclude it. A standalone consumer
compiled the Compact default and separately received 12 expected errors when
referencing old create and load APIs. Some historical fixture targets still
expect a v1 built-in image and fail during setup with the switched pair. The
Compact owner tests retain the behavior being migrated.
`PackageBuildSet` captures a `SourceSession` directly, and the SDK root exposes
the Runtime-owned engine, program and actor types. Dynamic method reflection
and older runtime reporting still need their contract review. Keep the
remaining private v1 witnesses until their current owners cover the live
behavior.

The Compact auxiliary storage probe decodes one exact stripped product for
shared and independent installations. Non-timed checks passed in ordinary
and diagnostics builds. The reload probe observes the old closure's selected
body and a current ordinary inner call, then clears its explicit script
root. Its post-release row measures execution after that operation.
The earlier Vec-backed storage and enum timing modes still need their
original provider. Their input fixtures and historical methods remain
available. The enum layout model still compiles without source support.

The initial full interpreter baseline run on `4d2452084` compiled in release
mode and stopped in the `arrays` workload at the withdrawn `Vec<i32>` surface.
The baseline retains the original inputs. Release runs of `entry`, `arithmetic`,
`branches`, `calls`, `fibonacci`, and the unchanged source-forms suite then
passed their individual checksums and were frozen for pairing. The observed
`arrays` failure predates activating the Compact images. An interim `entry`
pair passed `scripts/check_benchmark.py`: the baseline VM median was 2,121 ns
per workload and Compact's was 97 ns. The median per-pair ratio was 0.0454
(seven pairs, range 0.0443–0.0468), with all checksums passing. The focused
`--workload entry --runtime-cutover` run used Rust 1.100.0 on an M1 Max with
macOS 26.6.2, the default workspace release profile and Cargo parallelism,
`source,native,stdlib` and vendored Lua 5.4, and sequential fresh processes
with warmed execution. The 34.657 s build and artifact setup are separate
from this comparison. Remaining workloads and the final cutover pair are pending.

The current public candidate ran the five available original inputs plus
the unchanged 11-case source-forms suite against the same frozen
`4d2452084` binaries. Seven alternating baseline/candidate pairs per suite
passed every checksum and content check. `scripts/check_benchmark.py` then
rejected three execution gates at the 1.05 limit. These are warmed
end-to-end VM workload medians, with preparation and link kept separate.

| Workload | Compact / pre-cutover | Range across the seven pairs |
| --- | ---: | ---: |
| `entry` | 0.0473 | 0.0456–0.0475 |
| `arithmetic` | 5.3444 | 5.2694–5.4353 |
| `branches` | 4.2504 | 4.1549–4.2751 |
| `calls` | 0.6570 | 0.6558–0.6620 |
| `fibonacci` | 0.1884 | 0.1857–0.1899 |
| `forms_direct` | 5.9962 | 4.7224–6.2122 |
| Other source forms | 0.0369–0.6812 | Each passed |

The `arithmetic` profile counted 550,015 logical Compact instructions
against 300,008 logical v1 instructions on the same 50,000-iteration
input. Compact emitted 250,004 scalar moves and 50,002 constant loads.
An independent three-second stack sample found 392 of the 2,142 Compact
execution samples in separate tag and form lookup calls, 228 in the generic
numeric operation path, and most other samples inside the general
dispatch loop. The v1 samples were almost entirely inside one admitted
scalar cursor. The measured gap combines more transport instructions and
more work per dispatch. None of those counts alone explains the timing
ratio. The measured pair excluded concurrent builds and suspended two
ongoing Miri interpreters until the timing subprocesses exited.

[Lua 5.4.9's interpreter](https://www.lua.org/source/5.4/lvm.c.html#vmfetch)
keeps the active stack base and instruction cursor local and saves the
state at operations that can invalidate the stack or report a fault.
Kagari has preverified typed banks and requires precise word PCs, active
reload leases, explicit cancellation polls, and debugger observation.
The existing Compact words remain authoritative. A shared opcode table
now resolves the tag and extension bit together without per-program
decoded storage. Follow-up work should remove provably redundant scalar
transports and avoid reselecting the current body between instructions
that cannot transfer it, preserving publication, fault and observation
boundaries. The first public candidate did not meet the throughput gate.

The release emitter can use a scalar local's exact slot for a read whose
uses stay in the same block and precede any intervening store to that
local. The slot remains outside the temporary reuse pool. The
source-to-VM differential passed the case where a later call argument
writes the local after an earlier argument has taken a snapshot. All four
branch and induction-origin checks passed, including the check that the
back edge still targets the original body operation after a move is
elided. All 24 Compact word tests passed with the shared framing lookup.
Exact `i32` remainder now selects the existing checked width-specific
arithmetic at link admission, without a new opcode. Before coalescing
adjacent writes, the same arithmetic input used 400,013 logical instructions
and 100,002 scalar moves. Those are instruction counts from a diagnostic
run, separate from the timed gate.

An arithmetic result with one use can also target the exact scalar slot of
its immediately following store. The operation writes that slot only on
success. A single interpreter cursor now keeps the selected body and bank
bases for a span of instructions. Calls and returns reselect the active frame;
the exact retained lease covers old closures and queued bodies. Frame transfer,
parking, observation and faults publish the logical word PC. The back-edge
poll still scans both banks and checks cancellation, and a scheduler yield
saves the next instruction. The directed Compact VM group passed 116 tests,
including checked numeric origins, back-edge cancellation, forced collection,
suspended debugger observations, reentry and live reload. Formal paired
remeasurement is pending.

The next `arithmetic` diagnostic reported 350,013 instructions and 50,002
scalar moves. One warm process per binary gave 0.881 ms on the frozen
baseline and 1.604 ms on that candidate. `branches` measured 1.532 ms and
2.653 ms in equivalent probes. The probes ran during other validation and
are diagnostic only. A three-second `arithmetic` sample then found 355 of
2,184 samples in calls to checked `Add`, including 175 in `Fault` drops.
Overflow construction now stays on the fault edge, so successful scalar
operations can return a narrow carrier. An adjacent scalar store also shares
the destination with subsequent same-block uses when no other assignment
can overwrite the value first. The subsequent one-process probes measured
candidate ratios of 1.484 for `arithmetic`, 1.571 for `branches`, and 1.588
for `forms_direct`. All three inputs returned their reference checksums.
The ratios remain above the gate, and the quiet seven-pair run is pending.

Inspection of the optimized MIR showed that rotated `while` emits a direct
back edge. The existing induction selector only recognized a forward
transfer through a separate empty block, so the hot workloads still
dispatched the checked update, comparison and back-edge poll separately.
The selector now recognizes both edges. The taken transfer carries its exact
poll origin, and the ordinary fallthrough still uses its original edge. A
same-block back edge requires a prefix that still emits code after slot
coalescing. When MIR copies a dominating exact integer literal into the
comparison, the selector keeps that literal's own slot live across the
loop. The bytecode verifier still rechecks the resulting loop's offset,
types and initialization. Four compiler branch checks and six Runtime
control checks passed, including the original update and poll diagnostics,
forward-copy negatives, no-op exits and fused/unfused execution for direct
back edges. An additional single-process probe took 0.956 ms for
`arithmetic`, 2.153 ms for `branches` and 0.142 ms for `forms_direct`.

The macOS ARM64 assembly showed the scalar dispatch header saving multiple
word, operand and debug values to its own stack when allocating and provider
cases were inlined into the same function. The ordinary cursor now dispatches
those operations through an outlined handler with the exact frame lease and
published PC. The handler reports frame transfer, initialization and waiting
to the same driving loop. The next single-process values were 0.890 ms,
1.957 ms and 0.132 ms. These are still probes, and `branches` needs further
work. Release emission now also uses existing exact `i32` signed immediates
and omits forward transfers that only reach the next emitted block, or moves
a conditional target directly to a no-copy forward edge. Polling edges and
copied edges keep their existing checks.

The seven-pair rerun of all 16 workloads used one executable digest across
all suites and passed every checksum. Thirteen execution gates passed. The
three remaining ratios were `arithmetic` 1.0670 (1.0574–1.0902), `branches`
1.2600 (1.2568–1.2681), and `forms_direct` 1.0607 (1.0556–1.0765). The
30,000-iteration `branches` diagnostic counted 439,934 instructions, with
90,000 remainder dispatches and 90,003 small or pooled constant loads. The
Release emitter can now represent an exact signed `i32` divisor in a
remainder extension word, keeping all divisor bits without a separate load.
Both VM routes reuse the same checked remainder, including zero and signed
overflow and the original arithmetic instruction origin. The Compact Native
backend reports remainder as unsupported. All 24 Compact word tests passed,
including the signed extension with wide register lanes. The stripped
fused/unfused Runtime cases matched the full-width signed result, division
by zero class, overflow class and exact fault origins.

The remainder candidate's diagnostic reduced `branches` to 349,934
instructions. Its 90,000 checked immediate remainders replaced all 90,000
divisor loads. The subsequent quiet comparison used the same six seven-pair
suites and frozen `4d2452084` binaries. All 16 workload checksums and
execution gates passed against the same candidate executable. `arithmetic`
measured 0.8441 (0.8406–0.8706), `branches` 1.0084 (1.0008–1.0135), and
`forms_direct` 0.9221. The other gates ranged from 0.0154 to 0.2585.
The test machine, profile, features and separate preparation measurement
matched the earlier paired run. This is the ordinary Compact interpreter
comparison; it does not measure the deferred call rewrites.

After integrating the retained Native bindings and final validation, the
exact commit candidate passed all 16 checksums and execution gates again
with one binary across all 84 runs. `arithmetic` measured 0.8623
(0.8491–0.8749), `branches` 1.0028 (0.9895–1.0190), and `forms_direct`
0.9212 (0.9069–0.9247). The other execution ratios ranged from 0.0154 to
0.2566. The run used the same M1 Max, Rust 1.100.0, release profile and
warm sequential pairs as the earlier comparison.

The full directed Compact VM selection initially passed 115 cases and
exposed a missed physical prefix in the async aggregate loop. The loop
selector now recognizes the existing field and indexed operations as
emitted instructions, keeping their mutation order ahead of the taken
poll. The corrected async parking and control selection passed seven tests,
including the existing fused-loop shape and Watch of the committed index.

Tracked image byte counts against `4d2452084` are Core 340,897 → 353,948 bytes
and Std 389,948 → 401,543 bytes. Both current envelopes omit source text.
The two bundled products grew by 3.4% in total. Attribute this separately from
user-artifact size and run throughput. In particular, these pairs have a new
Task contract and a Compact reload/diagnostic payload; this observation alone
cannot assign the size difference to bytecode words.

The live CLI built the portable Std fixture as stripped KBC2, listed functions,
and ran the same artifact after removing its source. Std I/O output matched.
Both `kg run` and `kg inspect` rejected the original v1 Core artifact. The first
CLI process suite exposed an existing Compact gap for i32 `Display` in string
interpolation. The Compact formatter and runtime String comparisons now pass
the directed process test with exact Std output. The source and stripped JIT
entry cases and workspace check/format/run parity passed in the same run.
The live CLI also produced byte-identical Compact interpreter and Cranelift JIT
overflow diagnostics from one stripped artifact after the source was removed,
and rejected explicit JIT on the unsupported Std I/O entry without output.
Five CLI file tests, five bytecode attachment tests and eleven Compact
Cranelift tests passed, including cancellation before entry and overflow
after a preceding poll. The two local Compact AOT preflight/publication tests
passed, including rejection before library loading and failed publication
cleanup. Three exact native mount tests passed against the Runtime binary
built before the asynchronous provenance changes. The isolated `aot-load`
consumer compiled locally and its resolved Windows normal/build graph
excluded the frontend, compiler, MIR and Cranelift. Actual Windows DLL
execution and its stripped overflow comparison remain in Windows CI.

The Std test migration replaces the small print fixture with the stripped
portable installation scenario, which checks the matched sink and the two
missing-provider routes. The old Vec/HashMap/HashSet concrete storage cases in
the Std smoke group use withdrawn types. Keep active collection-interface
comparison oracles, including callback ordering and short-circuit effects, and
exercise current managed storage and aliasing at their owners.
Both List comparison and Core reductions exposed the staged verifier's blanket
rejection of foreign private layouts. The caller can carry an exact layout of
a private iterator received through an interface, so admission now checks the
owner's declaration, concrete arguments, field order and access metadata. A
foreign layout alone gives no authority to construct or access private storage.

The relocated-local regression also needs an interface value whose receiver is
an i32. `MakeInterface` carries the receiver bank in its previously zero third
operand, and verification checks it against the substituted vtable receiver.
The existing interface object stores either a traced reference or untraced
scalar bits. Strict-provenance Miri passed the witness where the scalar exactly
equals an unused object's address, and the live CLI built and ran the original
i32 receiver scenario. This is an ordinary interface path.

The Native-created cold `Future<String>` uses the existing pending Future
state and starts once on first drive. The authored SDK provider and the
standalone artifact-only consumer both exercised detached String completion,
failure and independent shared waits from stripped v2 products. The typed
scalar example ran successful completion and cancellation; the stale endpoint
was rejected. Strict-provenance Miri passed the live actor-owned heap transfer
test, with a pointer-free lease retained across the transfer. The SDK facade
also exercised a real Tokio worker transfer.

Task failures now retain the original detached error and a bounded causal
prefix. A producer publishes its exact spawn location once. Parked and late
waiters append their own await locations without mutating the cached failure.
Forwarding through a dependent Task preserves the source Task and the
nearest 32 sites, counting the omitted outer boundaries. The Runtime cache
identity test and both SDK attachment cases passed. Two simultaneous waiters
and a late waiter retained the same division fault and distinct logical
locations. A chain of 20 relays retained 32 boundaries and reported 10
omitted. The same tests passed before-first-drive scope close and explicit
cancellation through an independently scoped relay. A subsequent scope
close preserves the earlier explicit reason. Completion of a separate,
unclaimed cold input cannot restart the cancelled Task.

Scoped script failures also enter a bounded, detached diagnostic stream after
retirement. The event records its Task and scope numbers, spawn site, selected
callable when available, and the same cached failure used by awaiters. The
stripped and attached SDK cases observed one event for an awaited failure.
A separate stripped case observed 256 buffered failures and a suppressed
count of two, verified unawaited failures and cancellation before first
drive, and kept its detached failure data after actor destruction. A Task
returning a business `Err` never enters the stream. The optional public
successful admission metadata is still separate from the scoped failure
stream.

The public Host path uses the same actor-local registration and field checks as
the kernel. `RegisteredHost<T>` names an exact schema and a live actor slot;
`HostRoot<T>` keeps its script proxy alive. Removal revokes old proxies even
after slot reuse. `HostFn` accepts branded arguments and `HostCtx` exposes
payload access only within the admitted call. Returning an issued capability
passes the existing retention and generation checks before creating a result.

On macOS arm64, `nightly-2026-10-22` with `-Zmiri-strict-provenance` passed all
six `kernel::heap::storage::native::tests` and the directed
`native_reentry_rebases_both_live_banks_and_recovers_after_inner_trap` witness.
The source-feature Web native suite passed 10 tests, and its release build
passed for `wasm32-unknown-unknown`, as did the artifact-only release build.
Headless Chrome ran the stripped v2 fixture in both modes and rejected v1
without losing the existing actor. Source mode also compiled a fresh Std I/O
script and verified its Unicode output and integer result. The release WASM
assets passed 11 direct cases, 10 Worker cases and the Node protocol tests.
The clean-output canonical product build and read-only `--verify` also
passed. Chrome 158 and Node 22 ran the exact verified source and artifact
products, including the same compiled v2 fixture and rejection of an actual
v1 input. Both browser runners checked product freshness after teardown.
The final clean products passed the same browser and Worker cases and the
actual v1 rejection again. Linux with Node 24, Pages orchestration, cold
timing budgets and the platform matrix remain in CI.

The public SDK composition target now owns the explicit I/O provider and
Never trap/cancellation scenarios. The trap preserves its function origin,
commits output once, and leaves a bounded actor reusable after repeated traps
and cancellation observed inside the running task. Compact emission previously
rejected the fixture's `fn impossible(value: !) -> i32`; the compiler test now
verifies that the semantic parameter remains while the impossible entry is a
guarded trap with no physical slot for `!`. The verifier test also rejects an
ordinary body for that impossible entry or a forged outgoing value for `!`.

The public `host_objects` example now executes decoded Compact. Script
associated and instance methods bind from verified exported types and their
linked applications. The actor observes field writes through aliases, and an
old typed method handle selects the current body on a new call. A queued
async method retains its selected body. The same example binds a public boxed
interface directly and shows that its retained receiver selects the current
implementation after publication. Seven directed Compact reflection tests
passed, including incorrect applied views, inaccessible methods, unavailable
closed applications, wrong signatures and foreign roots. A generation-stamped
field descriptor rejects an object from an incompatible generation before an
effect. The actor's weak generation metadata clears before address reuse; its
strict-provenance Miri test passed. Direct Native associated and instance
bindings use the canonical public declaration and a unique executable
`CallNative` witness in the selected importer. The existing publication
history retains the exact installed witness. Scalar and String results,
borrowed mutable/shared receivers, generic member arguments and retained
aliases passed from a separately decoded artifact. After publication removed
the sole current `echo` site, a draft with missing history was rejected and
the accepted draft supported both the old and a newly bound handle. A fresh
lineage's metadata-only import and a sibling actor's receiver were rejected.

The SDK shared-operator scenario now compiles separately from the mixed
legacy Native providers and drops the source capture before executing stripped
v2. The normal CLI built and ran it after deleting the source file. Primitive
integer, character and float ordering methods lower through the existing checked
comparisons and canonical `Ordering` and boxed `Option` layouts. The live CLI
built all four generic default and override reload fixtures, and their standalone
harness ran all six directed cases, including exact rejection of changed static
initializer evidence and incompatible static storage in source and decoded paths.
The source-free SDK export fixture passed the aliased namespace, independent
root and nested async calls, alias-only nominal layout, and exact field access
checks with a bounded actor. The typed Native example decoded its boxed optional
Unicode tuple to Rust through the Compact DTO codec, covering `Some` and `None`.
The SDK composition suite passed all 12 tests, including source-free Result,
Option and ControlFlow propagation with the original Err payload and source
span. The Core/Std image generator's read-only check and the production graph
boundary check passed in the same cutover workstream.

The `value_interop` and `serde_interop` SDK consumers use the Runtime-owned
DTO carriers. Finite structural conversion snapshots immediate children into
actor roots, and named conversion binds a Rust schema against independently
trusted authored declaration evidence. Exact schema admission occurs at link,
including when a callback is unreferenced. The direct example passed a stripped
product and rejected the same Rust schema with incorrect field mutability.
Serde uses the same admitted layouts, actor roots and cancellation limits.

Host callbacks previously held an exclusive store loan and borrowed slices
of the argument banks, so entering script would have conflicted with Rust
payload access or left a stale slice after bank growth. `HostCtx` now owns the
logical reservation keys and recovers arguments by coordinate. Each Rust
payload accessor ends before script reentry can borrow the context again.
`TypedFunc` checks the exact lineage and introduction in the active image.
Nested calls use the existing VM suffix, and the first terminal reentry fault
survives a caught error or an attempted successful return. The stripped Runtime
test verified stack exhaustion at the recursive body and a later unique
reservation after unwind. The independent stripped interface scenario also
passed, retaining a script-held Host reader across publication, rejecting a
conflicting nested unique loan before mutation, and recovering after a trap.
The SDK reentry example now runs from independently decoded bytes. It
reenters into an array-returning export and retains an explicit typed root
in Rust through repeated calls and collection on a 4 KiB actor. Reflection
still reads the original entries, 7 and 8. An independent source-disabled
consumer ran the same produced bytes under strict-provenance Miri. The
directed Miri Host (five tests), Task (four) and scratch (four) groups also
passed on macOS arm64 with `nightly-2026-10-22`. The larger authored
public Host witness completed separately under the same strict provenance
mode and preserved the nested stack-exhaustion origin and borrow recovery.

The [JDK 25 JNI design](https://docs.oracle.com/en/java/javase/25/docs/specs/jni/design.html#referencing-java-objects)
keeps call-local references registered while native code can call back into
managed code and separates explicit escaping references from that scope. Its
typed method IDs are resolved separately from invocation. Kagari uses the
existing outgoing banks and actor roots for the equivalent lifetimes; its
Host payloads are Rust-owned, so logical reservations must also outlive
individual Rust accessors. Host reentry uses checked export handles instead of
giving Native code an unrestricted VM reference.

Allocating Host adapters can return tuples of typed scalars and capabilities.
Their prepared return plan checks all Host leaves against the current actor
and reservations before making the first proxy. Each initialized child is
rooted through later allocations, and script storage still rejects tuples
containing direct Host capabilities. The stripped interface return scenario
verified the returned same-actor identity and rejected foreign, borrowed and
revoked leaves after completed Host effects. Composite arguments remain a
separate open case. The migrated scalar, parent-view and associated-bound
cases do not cover those arguments. The independent `source,native` Host
interface target passed all eight cases, including imported generic `Reader`
with a closed associated type and exact applied bounds, parent views,
structurally valid installed-contract mismatches, and the nested and reentry
cases above. Fixed dynamic calls keep scoped type evidence without generating
unused callback dictionaries. Explicit structural tuple-to-`Hash` boxing now
uses the canonical Core trait proof and an exact generated bridge. The
existing composed tuple/default fixture passed through stripped v2. The
verifier rejects a same-signature wrong body role and a malformed helper
receiver. Independently decoded `Option<String>` tuple fields take the
existing symbolic variant/member route and agree with direct member hashing.

The traced array callback scenario now runs in the Runtime owner. The
independently verified v2 fixture calls a typed Native provider twice with
distinct indices, forces collection between callback results, observes 42 in
the script caller, and verifies reclamation after execution. General
closure-typed public registration remains in the deferred plan.
The independent generic storage witness uses the public managed-type owner
and rejects an unregistered exact application, then links the same stripped
product with separate `Counter<i32>` and `Counter<u64>` registrations.
The traced Native lifecycle fixture independently decodes its initial and
successor programs. A generic storage payload roots an array and a previously
created script callback, including that callback's captured array. Its
call-local roots outlive the payload loan across forced collection and
reentry. Three rounds reclaimed the complete graph and finalized each payload
once. The persistent Native static kept the initial closure with current
ordinary call selection and shared state (13 then 27). Actor shutdown
finalized the retained payload even though Rust still held a root. The
sibling actor rejected the foreign root, and releasing it did not finalize
again.

Heap admission of an inline Native payload now uses its actual pending
allocation charge. Polling with zero pending bytes skipped reclamation
when the 1 KiB actor was below the ordinary sweep threshold but the next
object would cross the live-byte limit. Rust ingress and both Native
allocation adapters use the same size class (or individual allocation size)
as the heap allocator before deciding whether to sweep. The stripped SDK
scalar concrete-result cases passed 32 rounds on that bounded actor.
Interface result boxing now checks its separate incoming allocation charge
and protects the exact materialized receiver through any collecting poll.
All eight SDK concrete-result tests passed, including native function and
default dispatch, malformed layout rejection, same-array and nominal
aliasing, publication, and sibling isolation. The independently decoded
sole-owner array case passed strict-provenance Miri on macOS arm64 with
`nightly-2026-10-22`, a 1 KiB actor and 64 allocations through the live
interface. The check installed only the application's trusted contracts.

The independently built `--native-enums-only` case set passed three tests,
including exact nested nominal types, original array aliasing and invalid
variant and payload contracts. The nested payload witness also passed
strict-provenance Miri in the source-disabled consumer. The stripped
`--mixed-only` process passed
three tests with actual Native `Try` and `FromResidual` calls, a traced
application payload, and boxed `Option<!>`. A malformed import was rejected
by the verifier and a valid product with the wrong Rust result adapter was
rejected at link. The separate source-enabled process re-emitted the same
bytes.

Compiler source-program and admission tests passed 41 cases after replacing
v1 writer dependencies with verified Compact products. The pure Std artifact
consumer passed separately with source and Native code generation disabled.
It exercises direct built-in string/array paths on an 8 KiB actor, and proves
that an otherwise valid decoded `trim` declaration pointing at the installed
`replace` selector fails exact Native contract linking before actor creation.

The four directed Std standard cases pass, including source-free native
`sum`/`product`, exact sink output, concrete conversions and shared struct
aliasing. Source-free proof checking now normalizes projections inside the
bound's trait arguments, which are compared to the same concrete implementation
headers. All 18 existing proof-engine cases passed. The broad exploratory Std
execution run still reached v1 artifact readers in legacy test setup and
reported mass failures before their assertions. Migrate these entrances and run
affected Compact cases; avoid repeating the unchanged v1 setup failures.

The first workspace all-target Clippy run reached `allocation_contracts` and
`library_measurements`. Both included `authored_standard.rs`, whose legacy
installation helper is confined to the Std unit-test crate. Preserve the active
allocation witnesses under Compact ownership. The ignored `library_measurements`
sorting benchmark used the withdrawn `Vec` implementation in every route and
was retired, with its historical observations retained in the performance docs.
The repeated Native and Script argument-window cases now measure kept Compact
call instructions in independently decoded products. The scalar-array Native
carrier reads checked elements through call-local loans. Ordinary and inherited
interface width comparisons run against the Compact dispatcher. The four
directed allocation cases passed. Three independently decoded iterator
regressions also passed: lazy mapping with shared aliases, early break with
continued writes, and nested `next` with capture-cycle cleanup under a bounded
heap. Eight further mapping and list cases passed after fixing pending heap
admission for `MakeInterface`. The exact custom iterator ran 256 times with
an 8 KiB heap, where the previous zero-byte poll allowed a valid allocation
to fail below the collection threshold. Source aliases and retained `zip`
across reload keep their authored effects. The fixtures use the current
collection interfaces and a mutable sequence. The separate Native
receiver-default witness moved to its Runtime owner and passed after stripping
the source. It proves exact
selected callback evidence, fresh snapshots under repeated mutation, stable
warm managed allocation growth, and reclamation of each returned object and the
receiver. It uses static selection for the `where Self` default under whole-trait
object safety. The independent Runtime Native vtable test retains dispatch
through a boxed receiver. The unused Std test loader was removed.

The local cutover checks passed for structure, workspace formatting,
workspace all-target Clippy with warnings denied, and whitespace. Both
feature boundary checks and the read-only Core/Std image generator passed.
The Runtime Core/facade target passed 13 cases, and the isolated heap-limit
and watchdog cases kept sibling actors usable. The live `scope_host`
compile-fail doctest passed. The default CLI checks passed five unit and
two real-process cases, plus a stripped artifact run after deleting source
and rejection of the pre-cutover v1 Core image. Explicit CLI JIT passed two
cases and the Compact Cranelift target passed 11. SDK and Runtime AOT
preflight passed five cases. The final Native result target passed ten
source-to-artifact cases, including the independently linked inherent member
test. The benchmark evidence parser passed 17 tests.

The earlier exploratory Std `tests::execution` unit selection showed 238
failures while legacy fixture setup still decoded the new bundled images
as v1. A representative failure was `unsupported artifact magic or format
version` before the test body. The current Compact fixtures cover the live
routes, and RE04 owns removal of the remaining legacy fixture setup. Full
workspace execution and actual Windows DLL loading remain CI checks.

1. **Atomic Consumer Cutover & Bundled Image Swap:**
   - Collapse `crates/kagari` from ~7.6k to ~300–600 lines (deleting duplicate `engine/`/`runtime/`/`program/` wrappers, `ValueView` conversions, and restricted candidate sessions; composing `kagari-runtime` types with thin feature-gated `source`/`stdlib`/`native` extensions).
   - Activate the privately validated Core/Std providers, switch `kagari-cli` (`kg build`, `kg inspect`, `kg run`, JIT/AOT) and `kagari-web` (including artifact-only `wasm32` build) onto Compact `.kbc` v2, and **atomically swap** `core.kbc`, `standard.kbc`, `.map` files, and readers together (verifying source-free installation & execution; keeping `--check` strictly read-only).
   - Update stale boundary assertions in `scripts/check_features.py` (where `compiler` still expects `kagari-core-source` as a normal dependency despite `ae458800c` moving it to a dev-dependency) to match actual ownership—never re-add `kagari-core-source` to normal compiler dependencies.
   - Keep legacy runtime/bytecode strictly unreachable from public entrypoints (retained only until whole-block deletion in `RE04`).
2. **Optional Optimization Gate (after ordinary Compact cutover is green, boxed `Option` retained):**
   - Optionally enable Tier-0 built-in intrinsics (strictly under the [deferred rewrite contract](#deferred-call-rewrites-mc03re03)), Tier-1 `LeafRead`/`LeafMut` complete-adapter fast paths (keeping boxed `Option`, zero `HandleScope` push, zero post-call cancel check), and local devirtualization—running differential acceptance for each actually enabled optimization and retaining ordinary calls for any unproved path without blocking `RE03` completion.

### Local Acceptance (`RE03`)
- **Mandatory falsifiable runtime, GC, reentry & Host tests:**
  1. **`with_traced_mut` sound GC witness:** protect old sole child edge in `HandleScope` → commit overwrite inside `with_traced_mut` → **end exclusive payload loan** → force GC while holding the temporary root; zero aliasing UB.
  2. **Synchronous host reentry suffix & trap-recovery test:** Tier-2 native reenters script deeply enough to grow `VmScratch::{refs, scalars}`, reads outer args via `(r_arg_base, s_arg_base)`, and separately catches an inner script trap while preserving outer frames, roots, borrows, and continued execution.
  3. **Native finalizer (`Drop`) Miri gate:** detach from traceable state before `Drop`, invoke finalizer exactly once, forbid slot reuse during finalization, and continue sweeping remaining dead objects after a panicking finalizer—verified under strict-provenance Miri alongside `kernel::{heap,host,task,vm::scratch}`.
  4. **Watchdog, OOM blast-radius, provider/link split & `TypedFunc` reuse:** one actor hits OOM/Watchdog while sibling actors sharing `SharedProgram` & `Engine` continue unaffected; `TypedFunc`/`AsyncFunc` reused across actors and hot reloads; single declaration-level generic Native provider installation links distinct concrete instantiations across separate artifacts without re-registering per artifact, rejects link-time `ParamExpectation`/policy/carrier mismatches, and rejects an untrusted module forging a declaration that targets another module's installed `binding` ID; `kagari-derive` `#[derive(HostType)]` auto-fields; Host reference fields, returning registered Host handles, eager unused-`host_fields` installation check, Host `MakeInterface` durable positive / scoped negative tests, and live `scope_host` `compile_fail` doctest.
- **Mandatory reload & full public async tests:**
  5. **Retained-demand publication proof & queued-before-reload factory:** reject reload candidates missing historical Native callback demands required by surviving closures/parked frames; separately enqueue/submit an invocation *before* publishing v2 → publish v2 → prove the queued invocation retains its originally selected factory/provider and output type environment while ordinary inner calls select v2, and a new submission on the same typed handle selects v2.
  6. **Migrated public async & debugger contract suites (distinct contracts, not one combined smoke test):**
     - **Native `String` completion & shared-wait isolation:** source-free `.kbc` v2 load → Native completion returning a managed `String` wakes the host while driver is idle → actor transitions once; cancelling one shared waiter does **not** cancel the producer; cover `async {}`, async closures, `scope.spawn(Future)`, and `Task.await`.
     - **`join` / `try_join` contract suite:** preserve paired claiming, deterministic result ordering, and sibling branch cleanup on failure/cancellation.
     - **Async debugger contract suite:** preserve independent stepping across two roots, replacing the observer while continuing to observe an older executing body, and cross-`await` Watch inspection.
- **Public artifacts, CLI, Native/AOT & Wasm tests:**
  7. **`kg build → kg inspect → kg run` single-artifact & envelope attachment tests:** run on the same Compact `.kbc` v2 file after deleting source files; verify `kg inspect --function` still runs full-artifact verification; verify optional envelope `SourcePackage` attachment round-trips cleanly without changing executable identity, stays stripped by default, and rejects transplanting an attachment onto a different valid artifact.
  8. **Real Native execution, compiler-free AOT & artifact-only Wasm:** verify Cranelift Native execution (no interpreter fallback) + overflow-vs-cancellation parity against VM, compiler-free AOT deployment (including pre-DLL rejection of invalid word-PC/manifest metadata and rejection of installing an AOT bundle onto a different program or reloaded body sharing the same slot), and artifact-only `wasm32` build (`kagari-web`).
- **Optional optimization & deferred call-rewrite acceptance (for actually enabled optimizations only):**
  9. For each enabled Tier-0/Tier-1/devirtualization path, compare against ordinary calls (including source-free `.kbc` v2, counting-allocator check on enabled Tier-1 `LeafRead`/`LeafMut`, reload v2 selection on devirtualized interface calls, trap kinds/origins, cancellation, and debugger states), reporting optimization gains separately from ordinary cutover numbers. Unenabled optimizations remain ordinary calls without blocking `RE03`.
- **Workspace consumer, boundary & benchmark checks:**
  - `uv run python scripts/check_features.py --boundaries-only` **and** `uv run python scripts/check_features.py --core-only`
  - Bundled `.kbc` v2 image `--check` (read-only)
  - Focused `kagari-stdlib` (`tests::execution::native_boundary`, `tests::execution::library_collections`, `tests::execution::standard`), `kagari` (facade, hot-reload, host-struct, AOT/source-free), `kagari-cli`, and `cargo check -p kagari-web` + artifact-only Wasm check
  - Paired `scripts/benchmark_lua.py` against direct pre-cutover baseline **`4d2452084`** (retaining earlier phase baselines for cumulative attribution only, with Tier-0/1/devirt gains reported separately)
  - Required local quality gates (`check_structure.py`, `cargo fmt --check`, workspace Clippy, `git diff --check`).

---

## 9. Phase `RE04` — Legacy Retirement, `kagari-exec` POD Slimming & Final Benchmark Acceptance

### Objective
Delete all three temporary bridges, all 43 legacy runtime modules, the
standalone `kagari-gc` crate, legacy bytecode/placement code, redundant
`kagari-exec` shadow verifiers/wire codecs, and
private-structure mirror tests; promote `kernel/` and `compact/` to first-class
module roots; run final benchmark acceptance; and graduate lasting contracts to
architecture/spec docs.

### Exact Deletion & Promotion Checklist
1. **Delete legacy runtime & `kagari-gc`:**
   - Remove the 43 legacy files/directories under `crates/kagari-runtime/src/`
     (`ValueView`, `ValueLocation`, `ManagedMemory`, `ExecutionRoots`, old
     `executor/`, `frame/`, `objects/`, `scheduler/`, `session/`, `cache.rs`,
     etc.) and promote `kernel/{heap,vm,code,host,native,task}` directly to
     `crates/kagari-runtime/src/{heap,vm,code,host,native,task}`.
   - Delete `crates/kagari-gc/` and remove it from workspace `Cargo.toml` and
     all crate manifests.
2. **Delete legacy bytecode, compiler bridges and redundant `kagari-exec` machinery:**
   - Delete `crates/kagari-compiler/src/bytecode/legacy_bridge.rs` and legacy
     `crates/kagari-compiler/src/bytecode/{placement,transfers,selection,tail}`.
   - Delete legacy `BytecodeInstruction`, legacy 3k-line iterative verifier, and
     legacy `artifact/wire`; promote `kagari-bytecode::compact` to the sole
     `kagari-bytecode` instruction/verifier/wire model.
   - Finish slimming `kagari-exec` from 30.3k down to **~3–5k pure concrete POD
     contracts** (`ConcreteFunctionIdentity`, `StructLayout`, `EnumLayout`,
     `VTableSpec`, `StaticDescriptor`, `NativeSignature`,
     `NativeCallableApplication`, `HostTypeDescriptor`, `RetainedDemandSet`,
     `NumericOp`, `AbiVersion`), deleting duplicate wire codecs, shadow
     declaration/update verifiers. As part of wire codec consolidation, enforce
     equivalent write-side nested/size bounds on the remaining shared owner
     record codecs and `PortableDefinitionTable`, then delete the encode-time
     readback in `kagari-bytecode/src/compact/wire/io.rs` (`Output::owner` and
     `Output::definitions`). Typed Path Mutation retired in `MC03`
     Slice 0A; retain the direct Host field contract.
3. **Test suite hygiene (`AGENTS.md` Test Consolidation):**
   - Preserve 100% of `.kgr` behavioral, semantic, GC, borrow, cancellation,
     host-boundary, and hot-reload tests across `kagari-stdlib`, `kagari`, and
     `kagari-runtime`.
   - Retire internal-structure mirror tests coupled strictly to deleted private
     types (`ValueView`, `ExecutionRoots`, old `FrameCursor`, legacy placement
     internals).
4. **Documentation graduation (`AGENTS.md` Documentation Maintenance):**
   - Update [architecture.md](architecture.md),
     [spec/execution.md](spec/execution.md),
     [spec/host-interop.md](spec/host-interop.md), and
     [spec/module-activation.md](spec/module-activation.md) to reflect retired
     execution charging, active embedding APIs for the direct Host field and
     Host method contracts, whole-trait object-
     safe dynamic interfaces (`IteratorExt`, object-safe `Iterable` returning
     `Iterator<Item = Self::Item>`, exact associated types), retired
     `SharedTuple` templates / `InterfaceViewRecord`, simplified `static` reload,
     retired restricted candidate sessions, `CompactOp(u32)` `.kbc` v2, and the
     6-subsystem runtime.
   - Clean stale entries in `scripts/structure-exceptions.toml` and
     [implementation-roadmap.md](implementation-roadmap.md).

### Final Local Acceptance (`RE04`)
- Verify zero remaining references to `kagari_gc`, `ValueView`, `legacy_bridge`,
  `HostPathDeclaration`, or `RefCell`/`Rc` inside `crates/kagari-runtime/src/`.
- Run full attributable benchmark battery (Section 10) comparing `RE04` against
  both `RE03` and cumulative baseline `2faa82413`.
- Required quality gates (`check_structure.py`, `cargo fmt --check`, workspace
  Clippy, `git diff --check`), plus `uv run python scripts/check_features.py --core-only`.
- Record pending CI scope (`cargo test --workspace --no-fail-fast`, Linux/macOS
  platform & sanitizer matrices) explicitly in the final summary.

---

## 10. Attributable Benchmark & Measurement Protocol

Every benchmark report records toolchain, OS/CPU, profile (`--release`), feature
flags, parallelism, and cache state, separating compile cost from run cost:

| Measurement | Harness / Command | Measured At | Primary Signal |
| --- | --- | --- | --- |
| **Interpreter throughput (original & source-forms Lua comparison)** | `uv run python scripts/benchmark_lua.py --baseline-executable <frozen_bin>` and `--source-forms --baseline-executable <frozen_bin>` (migrated workloads reported separately from same-input pairs) | `RE00`, `MC02`, `RE01`, `RE03`, `RE04` | Closing 6x–100x gaps vs. Lua 5.4 (`arithmetic`, `calls`, `fibonacci`, `arrays`, `forms_*`, `entry`). |
| **GC & allocation throughput** | `uv run python scripts/benchmark_gc.py` | `RE01`, `RE04` | Allocation speed, pause time, `PagePool` reuse. |
| **50k-actor idle memory footprint** | Focused `kagari-runtime` actor-density bench (50k `Runtime::new_actor` sharing 1 `SharedProgram`) | `RE01`, `RE04` | Target ~5–16 KB/actor idle RSS (zero `VmScratch`, zero eager GC pages, zero `TaskRuntime` on sync actors). |
| **Cold multi-module & multi-impl compile time** | Multi-module workspace compile timer + multi-type/multi-impl specialization workload (instance count, compile time, user `.kbc` size) | `RE00`, `MC01`, `MC02`, `MC03`, `RE04` | Track specialization bloat honestly in `RE00`; measure compile-time drop from eliminating rebuild loops & 4–6× redundant `verify_mir`. |
| **`.kbc` size & linear load time** | Size of `core.kbc` + `standard.kbc` + user multi-impl `.kbc` + `O(N)` load/verify scaling test | `RE00`, `MC03`, `RE03`, `RE04` | 3–5× `.kbc` compaction & sub-millisecond `ProgramImage` load/reload. |

---

## 11. Explicitly Deferred Post-`RE04` Backlog (Out of Scope for Active Plan)

Do **not** expand `RE00`–`RE04` to pull in any of these independent follow-ups:

1. **Modular per-module `.kbc` archive & `bincode` replacement**
   ([Runtime §11](runtime-execution-architecture-design.md#11-post-re04-follow-up-modular-kbc-archive-and-delta-reload)).
2. **On-disk red-green `.kagari-cache/` incremental build cache**
   ([Frontend §8](frontend-and-identity-architecture-plan.md#8-post-fa06-follow-up-on-disk-red-green-incremental-cache-deferred)).
3. **Staged fork-join parallel compilation activation**
   ([Parallel Compilation Design](parallel-compilation-design.md)) — Stage 7
   per-function parallelism plugs straight into `MC01`'s frozen lowered
   products before optimization and emission.
4. **Advanced runtime features:** Debugger `DEBUG_STEP` single-step protocol,
   `#[derive(KagariEnum)]`, unified `#[kagari::export]` declaration+linker
   proc-macro sugar, closure-typed Native callbacks (`fn(T) -> U`), and
   optional sandbox step/memory budgets.
5. **Native codegen expansion:** Full Cranelift JIT/AOT coverage and future
   LLVM AOT backend (`kagari-codegen-llvm`) consuming Phase 2's Block-Param SSA
   MIR ([Compiler §6.4](compiler-mir-architecture-design.md#64-future-native-backends-cranelift-jit-and-llvm-aot-readiness)).
6. **Optional independent language-surface cleanup (decoupled from `RE00`–`RE04`):**
   Optional future evaluation of narrowing `Protocol::Try`/`FromResidual` to
   built-in `Option`/`Result` (requires an explicit migration spec for
   `core::ops::ControlFlow?`; `Protocol::Fn` is intentionally retained for
   monomorphized zero-overhead `F: Fn(...)` higher-order callbacks).
7. **Asymmetric zero-allocation `Result<T, E>` `Ok` representation (deferred
   post-`RE04`):** While `MC03`/`RE01` unbox single-layer `Option<Ref>` and
   `Option<Scalar32>` immediately, `Result<T, E>` stays a standard `EnumObj`
   during `RE00`–`RE04`. Function-local projection elision does not change
   that representation, and any additional benefit from sealed inlining belongs
   to the separate `MC03`/`RE03` rewrite evidence. If post-`RE04` profiles show
   significant `Result::Ok` allocation churn on `?`-heavy workloads, evaluate
   (a) Kotlin-style single-slot `Result<Ref, E>` (`Ok(ptr)` unboxed directly as
   `GcPtr`; cold `Err(e)` allocates a `ResultErrObj` carrying the unique
   `ErrorOriginTable` key) and/or (b) Swift/Go-style dual-return ABI for
   `Result<T, E>` functions (`Ok` in normal return bank + nullable `err_ptr`
   channel, materializing `EnumObj` only when stored into heap aggregates).
