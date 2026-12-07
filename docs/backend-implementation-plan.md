# Backend & Runtime Execution Implementation Plan (`RE00`–`RE04`)

**Status:** RE00 implemented; see its local evidence and remaining baseline
failures below. Later phases remain drafts and require explicit activation.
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
       └─▶ 2. MC01 (Object-safe Iterable migration + retire PortableMir/mir::codec + freeze-plan collector eliminating candidate rebuilds)
             └─▶ 3. MC02 (Block-Param SSA MIR + 9 Pure-Interpreter Opt Passes + HostGet/SetField + Cranelift)
                   └─▶ 4. MC03 (Compile-time Two-Pool LSRA + Peephole -> .kbc v2 + O(N) linear verifier + .kbc v2 -> Cranelift JIT)

Track 2: Zero-RefCell Runtime Kernel & Full Cutover (zero duplicate LSRA!)
  5. RE01 (kernel/{heap,vm,code}: 7-class paged GC + Miri, VmScratch, 24B frame, CompactOp run_loop, ProgramImage)
       └─▶ 6. RE02 (kernel/{task,host}: inline-tail FutureObj, 4-step park, drive_bounded, HostStore)
             └─▶ 7. RE03 (kernel/native + first-class Engine/Runtime + derive + thin kagari + stdlib/cli/web cutover)
                   └─▶ 8. RE04 (Delete legacy runtime, kagari-gc, .kbc v1, Typed Path, exec bloat + final bench)
```

### Target Global Footprint (Backend & Facade Production Code)

| Crate / Subsystem | Current Prod LOC (`d8962fdd1`) | Target After `RE04` | Architectural Outcome |
| --- | ---: | ---: | --- |
| `kagari-exec` | 30.3k | **~3–5k** | Pure concrete POD contracts (zero symbolic witness/proof/shadow-verifier/duplicate-wire bloat). |
| `kagari-mir` | 11.1k | **~5–7k** | Pure in-memory Concrete Block-Param SSA + 9 interpreter/Cranelift passes (zero wire codec). |
| `kagari-compiler` | 21.6k | **~10–13k** | Incremental concrete demand closure + direct SSA lowering + compile-time Two-Pool LSRA & `O(N)` peephole. |
| `kagari-bytecode` | 21.5k | **~4–6k** | Compact ~108 `CompactOp(u32)` `.kbc` v2 + ~700-line `O(N)` verifier (+ async-only `park_liveness`). |
| `kagari-runtime` + `kagari-gc` | 114.6k | **~14–20k** | Single crate, 6 zero-`RefCell` subsystems, 7-class 4 KB paged GC, first-class `Engine`/`Runtime` API. |
| `kagari` (SDK umbrella) | 8.4k | **~0.5–1k** | Razor-thin feature-composed SDK umbrella (zero second `Engine`/`Runtime` wrapper layer). |
| **Total Backend + Facade** | **~207.5k** | **~37–52k (~4×–5× leaner)** | Higher throughput, ~5–16 KB/actor idle RSS, sub-ms reload, ready for parallel compile & LLVM AOT. |

### Master Phase Summary

| # | Phase | Focus | Primary Crates | Retires / Unlocks |
| --- | --- | --- | --- | --- |
| 1 | **`RE00`** | Whole-trait object safety, `IteratorExt`, full monomorphization & symbolic-shared deletion | `kagari-sema`, `library/core`, `library/std`, `kagari-types`, `kagari-exec`, `kagari-compiler`, `kagari-mir`, `kagari-bytecode`, `kagari-runtime`, `kagari`, `kagari-stdlib`, `kagari-core-image`, `docs/spec/` | Retires method-generic dynamic interfaces, `SharedCall`/`GenericBody`/`ConstructionTarget::Bound`/`SharedTuple` templates & symbolic witnesses; retains concrete `NativeCallableApplication`, concrete `TypeNormalization`, closed `Iterable` views, `?`, and `Protocol::Fn`; refreshes `core.kbc` & `standard.kbc` once. |
| 2 | **`MC01`** | Object-safe `Iterable` protocol migration, `PortableMir`/`kagari-mir::codec` retirement & freeze-plan collector | `library/core`, `kagari-types`, `kagari-sema`, `kagari-compiler`, `kagari-mir`, `kagari-bytecode`, `kagari-exec`, `kagari-runtime`, `kagari`, `kagari-core-image`, `kagari-stdlib`, `docs/spec/` | Migrates `Protocol::Iterable` (dropping `type Iter`) & `Sum`/`Product` callbacks, retires `InterfaceViewRecord` / `InterfaceResultAdapter` / `views.rs`, explicitly retires `PortableMir` + `kagari-mir::codec` (Route A rhythm 1), replaces `program.rs` candidate rebuild loop with pre-freeze discovery (retaining per-module IDs), and removes throwaway `candidate.rs` `verify_mir`. |
| 3 | **`MC02`** | Concrete Block-Param SSA `kagari-mir`, 9 pure-interpreter opt passes, `HostGetField/SetField` & Cranelift | `kagari-mir`, `kagari-compiler`, `kagari-codegen-cranelift` | Replaces flat non-SSA `MirFunction` + `SemanticSlots` + 4 legacy `Path` ops (zero `mir::codec` rewrite overhead); lands default-on SSA opt suite + Opt-Off vs. Opt-On differential oracle (Gates 1–3). |
| 4 | **`MC03`** | Compile-time Dual-Bank LSRA + peephole `.kbc` v2, linear `O(N)` verifier & `.kbc` v2 → Cranelift JIT | `kagari-bytecode`, `kagari-compiler`, `kagari-codegen-cranelift` | Lands Dual-Bank (`refs`+`scalars`) `CompactOp(u32)` `.kbc` v2 (with inline 2-word `Call*`/`JumpIf*`/`ForLoop*`), `FileId`-indexed `FuncDebugInfo`, linear `O(N)` verifier + async-only `park_liveness` derivation + Gate 4 fuzzing, and switches Cranelift JIT to lift `.kbc` v2 directly (restoring source-free `.kbc` JIT with zero `PortableMir`). |
| 5 | **`RE01`** | New zero-`RefCell` runtime core (`kernel/{heap,vm,code}`) | `kagari-runtime` | 7-class 4 KB `4×u64` bitmap `tzcnt` GC (with standalone Miri/GC stress), flat `ObjHeader` + unboxed `Option` niches, Dual-Bank `VmScratch` (TLS `Vec` LIFO pool), 24B `CallFrame`, `CompactOp` `run_loop`, `ProgramImage` (`lineage_id`) + per-actor `retained_func_marks`. |
| 6 | **`RE02`** | Async `kernel/task/` & host `kernel/host/` | `kagari-runtime` | Inline-tail Dual-Bank `FutureObj`, 4-step overlapping-window parking, `drive_bounded`, `HostStore`/`HostHandleObj` (incl. `rt.scope_host` RAII scoped borrows) + 3-gen reload GC gates. |
| 7 | **`RE03`** | Three-Tier `native/`, first-class facade, `kagari-derive` & full workspace cutover | `kagari-runtime`, `kagari-derive`, `kagari-stdlib`, `kagari`, `kagari-cli`, `kagari-web`, `kagari-core-image` | Tier-0 / Tier-1 (`LeafRead`+`LeafMut`) / Tier-2 natives (`(r_arg_base, s_arg_base)` reentry-safe + `with_traced_mut`), first-class `Engine`/`Runtime` + `Program`-scoped `TypedFunc`, `#[derive(HostType)]` auto-fields, collapses `kagari` to ~0.5k thin umbrella, migrates stdlib/CLI/web, refreshes `core.kbc` & `standard.kbc` in `.kbc` v2. |
| 8 | **`RE04`** | Legacy retirement, `kagari-exec` POD slimming & final benchmark acceptance | `kagari-runtime`, `kagari-gc` (deleted), `kagari-bytecode`, `kagari-compiler`, `kagari-exec`, `Cargo.toml`, `docs/` | Deletes all 3 temporary bridges, legacy runtime (43 modules), `kagari-gc`, legacy `.kbc`/placement, `Typed Path Mutation`, internal-mirror tests; closes final benchmark gates. |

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
2. **Zero `RefCell` / `Rc` / `Cell` inside `kagari-runtime::kernel`:** All
   internal runtime state uses plain Rust `&mut` split borrows across
   `Runtime { heap, vm, code, hosts, tasks, debug }`.
3. **Never trust serialized `park_liveness` from `.kbc`:** `.kbc` v2 does NOT
   serialize `park_liveness`. Sync functions run pure single-pass `O(N)`
   verification; only `is_async` functions derive `PreparedFunc::park_liveness`
   independently inside the load-time verifier.
4. **Preserve Kagari semantics at every phase:** Left-to-right once-only
   evaluation, checked arithmetic trap order, alias-mutable readonly views,
   hot-reload call selection (never inline reloadable user `pub` or user
   cross-module calls; small non-recursive functions in sealed non-reloadable
   engine foundation packages `core`/`alloc`/`std` may inline cleanly), exact
   `ErrorOriginTable` / `FuncDebugInfo` source attribution, and deterministic
   output across runs.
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

## 4. Phase `MC02` — Concrete Block-Parameter SSA `kagari-mir`, 9 Opt Passes, `HostGetField/SetField` & Cranelift

### Objective
Replace flat non-SSA `MirFunction` (`locals + temps` + `SemanticSlots` + 4
legacy `Path` ops) with concrete typed **Block-Parameter SSA** (`MirTy` per
`ValueId`), enable the 9-pass pure-interpreter optimization suite by default,
update `kagari-codegen-cranelift` to consume Block-Parameter SSA directly, and
prove exact semantic equivalence on the existing runtime via a differential
`OptLevel::None` vs. `OptLevel::Release` oracle.
*(Recommended branch commit split: Commit 1 = Block-Param SSA IR + `mem2reg` +
`DCE` + lowering + `legacy_bridge` + Cranelift; Commit 2 = 7 optimization passes
+ differential oracle Gates 1–3.)*

- **Design reference:**
  [Compiler §5 `kagari-mir`](compiler-mir-architecture-design.md#5-kagari-mir--in-memory-concrete-block-parameter-ssa--optimization-suite-mc02),
  [Compiler §7 Gates 1–3](compiler-mir-architecture-design.md#7-semantic-preservation-contracts-and-falsifiable-verification-gates).

### Owned Files & Key Changes
1. **Concrete Block-Parameter SSA IR (`crates/kagari-mir/src/`):**
   - `MirTy` carrying exact scalar width (`Unit`, `Bool`, `Char`, `I8..U64`,
     `F32`, `F64`), unboxed immediate `Option` niches (`OptionScalar32` in the
     `scalars` bank with `(1u64 << 32) | bits32`, and single-layer `OptionRef`
     null-pointer niche `0 = None` in the `refs` bank — zero heap `EnumObj`
     allocations!), and concrete `RefKind` (`Struct(LayoutId)`, `Enum(LayoutId)`,
     `Array`, `String`, `Interface(TraitId)`, `Closure`, `Future`, `Cell`,
     `Native`, `Host(HostTypeId)`). Delete `SemanticSlots` HashMap and
     `placement::project_scalar_facts`.
   - `BasicBlock { params: Vec<ValueId>, insts: Vec<MirInst>, term: MirTerminator }`
     including `MirTerminator::Switch` (dense jump table),
     `MirTerminator::TailCallSelf`, and single-level `HostGetField` /
     `HostSetField` (retiring the 4 legacy Typed Path Mutation ops `ReadPath`,
     `SetPath`, `ModifyPath`, `MakePathView` and `PathRef`; compound host-field
     assignment `player.hp += 1` lowers to `HostGetField` + checked `Add` +
     `HostSetField`).
   - Compact `verify_mir` checking SSA dominance, block-param arity/types, exact
     `MirTy`, and valid terminators (active in `debug_assertions` and tests).
2. **Lowering & Default-On 9-Pass Optimization Pipeline (`kagari-compiler` +
   `kagari-mir/src/passes/`):**
   - Lower directly from `ConcreteProgramPlan` + `(Body, BodyCheckResult)`
     (retaining thin desugaring for `for`, `?`, compound assign, string
     interpolation).
   - `OptLevel::Release` (default; `OptLevel::Debug` disables inlining, LICM,
     and peephole fusion; `OptLevel::None` runs `mem2reg` + `DCE` only for
     differential testing):
     1. `mem2reg` (scalar & ref uncaptured locals → SSA; captured vars are
        already heap `Cell`s),
     2. **Sealed-foundation & same-module private leaf inlining** (same-module
        `private` leaf `<= 10` insts + small non-recursive non-async functions
        `<= 12` insts / `#[inline]` in sealed non-reloadable engine foundation
        packages `core`/`alloc`/`std`; **never** inline reloadable user `pub`
        or user cross-module calls) + Tier-0 stdlib intrinsic recognition,
     3. Local devirtualization (`MakeInterface(Concrete)` → `CallDirect`),
     4. SCCP (global sparse constant & dead-branch propagation; overflowing
        constant ops fold only to explicit `Trap`),
     5. CFG simplification (unreachable block removal, jump threading, block
        merging, dense enum/int `match` → `Switch`),
     6. Dominator-tree local CSE, redundant `GetField`/`ArrayLen` forwarding &
        **local constructor-projection forwarding** (`MakeEnum`/unmutated
        `MakeStruct` dominating `GetEnumTag`/`GetField` forwards tag/payload so
        DCE eliminates non-escaping `Option`/`Result`/iterator allocations;
        conservative `Call`/`Await`/`WriteCell`/type-compatible write barrier),
     7. Loop rotation + guarded conservative LICM (pure non-trapping hoisted
        unconditionally; trap-capable checked ops hoisted ONLY post-rotation
        when guaranteed ≥ 1 execution with no earlier side effect or trap),
     8. Idiom recognition (`StrConcatN`, counted `0..n` loop, full-type
        `TailCallSelf` for both scalar and ref functions),
     9. Global worklist DCE.
3. **Temporary `legacy_bridge` & Cranelift Update:**
   - Implement `crates/kagari-compiler/src/bytecode/legacy_bridge.rs` (marked
     `REMOVE IN RE04`) emitting existing `BytecodeModule` from Block-Param SSA.
   - Update `crates/kagari-codegen-cranelift` (1,055 lines) to lower directly
     from Block-Parameter SSA (1:1 CLIF block parameters) for source-backed
     sessions and `kg build --aot`, with zero `kagari-mir::codec` rewrite
     overhead because `PortableMir` was retired in `MC01`.

### Local Acceptance (`MC02`)
- **Gate 1 (Differential Semantic Oracle):** Representative language/stdlib/trap/
  async suite run with `OptLevel::None` vs. `OptLevel::Release`, asserting
  identical return values, trap kinds, trap spans, and `Result::error_trace()`.
- **Gate 2 (Hot-Reload Inlining Safety & Zero-Alloc Foundation):** Private
  same-module leaf helpers *are* inlined and update atomically on reload;
  sealed `core`/`std` combinators (`Option`/`Range`/`IteratorExt`) inline and
  eliminate non-escaping `EnumObj` allocations via constructor-projection
  forwarding; reloadable user `pub` / cross-module calls are **never** inlined
  and dynamically select v2.
- **Gate 3 (Trap-Order, Aliasing & Ref-TCO Negative Tests):** Earlier-trap-
  before-invariant-checked-op loop, readonly-view aliased write killing CSE/load
  forwarding, and ref-bearing `TailCallSelf`.
- `cargo test -p kagari-mir --lib`, `cargo test -p kagari-compiler --lib`,
  `cargo test -p kagari-codegen-cranelift --lib`.
- Paired `scripts/benchmark_lua.py --baseline-executable <MC01_bin>` comparison
  (recording dynamic instruction count and timing improvements).
- Required quality gates.

---

## 5. Phase `MC03` — Compile-Time Dual-Bank LSRA + Peephole `.kbc` v2 & Linear `O(N)` Verifier

### Objective
Build the final compact `.kbc` v2 format (Dual-Bank `CompactOp(u32)` ~108
opcodes with inline 2-word `Call*`/`JumpIf*`/`ForLoop*`, `ISA_VERSION`, cold
`[MirTy]` bank headers, `FileId`-indexed `FuncDebugInfo`), compile-time
Two-Pool Dual-Bank LSRA + `O(N)` peephole emitter, and the ~600–800 line
single-pass `O(N)` verifier (with async-only independent `park_liveness`
derivation), validated standalone before runtime cutover.

- **Design reference:**
  [Compiler §6](compiler-mir-architecture-design.md#6-compile-time-kbc-emission--fast-on-verifier-mc03),
  [Runtime §4 ISA Blueprint](runtime-execution-architecture-design.md#prepared-isa-blueprint-108-compactopu32-opcodes-and-specialization--fusion-policy).

### Owned Files & Key Changes
1. **Compact `.kbc` v2 Module (`crates/kagari-bytecode/src/compact/`):**
   - Exact `CompactOp(u32)` opcode numbering (`ABC`/`ABx`/`AsBx` + `Op::Wide`
     escape for >255 per-bank register indices + inline 2-word `Call*`,
     `JumpIf*`, and `ForLoop*` with 24/32-bit targets and `i32` signed branch
     offsets), ~108 opcodes per the ISA blueprint (using `HostGetField`/
     `HostSetField` only — zero `ReadPath`/`SetPath`/`ModifyPath`/`MakePathView`
     or `PathRecord` tables), `Switch` jump-table side table, and compact
     `FileId`-indexed cold `FuncDebugInfo` (relative line/byte offsets, zero
     duplicated file-path `String`s).
   - Compact `CompactFunction` header: Dual-Bank counts (`ref_param_count`,
     `total_refs`, `max_out_refs`, `scalar_param_count`, `total_scalars`,
     `max_out_scalars`), `is_async`, and cold `[MirTy]` bank validation headers
     (discarded after load). **Does NOT serialize `park_liveness`.**
   - Binary encoder/decoder with `ISA_VERSION` header, bounded decode limits,
     and disassembly pretty-printer.
2. **Compile-Time Emitter (`crates/kagari-compiler/src/bytecode/compact_emit/`):**
   - **Two-Pool Dual-Bank Linear Scan Register Allocation (`O(N log N)`):** Fixes
     signature-only prefixes `refs[0..ref_param_count)` and
     `scalars[0..scalar_param_count)`, allocates body-private locals into
     `refs[ref_param_count..total_refs)` and
     `scalars[scalar_param_count..total_scalars)`, reserves top-of-bank outgoing
     call windows (`max_out_refs`, `max_out_scalars`) with dual call-window
     coalescing hints `(r_arg_base, s_arg_base)` (zero hot-path `CallSite`
     side-table indirection!), and resolves SSA block-parameter parallel copies
     (1 scratch slot per bank).
   - **Single-Pass `O(N)` Peephole Fusion:** Fuses
     `Add*Imm`/`Sub*Imm`/`MulI32Imm`, 2-word `JumpIf*`, 2-word
     `ForLoopI32`/`ForLoopI64`, `StrConcatN`, and `TailCallSelf` (disabled in
     `OptLevel::Debug`), remapping jump offsets, `Switch` tables, and
     `FuncDebugInfo` PCs in one pass.
3. **Linear `O(N)` Verifier (`crates/kagari-bytecode/src/compact/verify.rs`):**
   - Single-pass `O(N)` checks for all synchronous functions: Dual-Bank register
     bounds (`refs` vs. `scalars`), exact cold `[MirTy]` operand/result typing
     (incl. `OptionScalar32`/`OptionRef`), primary-instruction jump/`Switch`
     boundaries (forbidding mid-`Op::Wide` or Word-1 jumps into 2-word ops),
     static table index/arity & `(r_arg_base, s_arg_base)` window checks,
     concrete `NativeCallableApplication` callback checks, and valid terminators.
   - For `is_async` functions only: compact (~40-line) backward ref-liveness
     pass independently deriving `Vec<ParkLiveness>` over `0..total_refs` for
     every `Await` PC.
4. **Source-Free `.kbc` v2 → Cranelift JIT Frontend (Route A End-State,
   `crates/kagari-codegen-cranelift/`):**
   - Lift verified `.kbc` v2 functions directly into Cranelift IR using
     `cranelift_frontend::FunctionBuilder` `Variable`s keyed by the cold
     `[MirTy]` bank headers (scanning branch targets for block splits and
     unfolding the fused loop/branch ops).
   - Restores source-free `.kbc` JIT over a single verified artifact format
     with zero `PortableMir` payload duplication and zero `kagari-mir::codec`
     re-lowering comparison cost. (AOT / future LLVM continues to consume
     in-memory `MC02` Block-Parameter SSA MIR directly.)

### Local Acceptance (`MC03`)
- **Gate 4 (Untrusted `.kbc` v2 Verifier & Fuzzing):**
  - Unit + fuzz corpus tests injecting out-of-bank ref/scalar regs,
    mid-`Op::Wide` or Word-1 2-word-op jumps, truncated `Switch` tables, wrong
    `MirTy` operands, forged callback targets, and malformed `Await` CFGs —
    asserting 100% safe `Err(...)` rejection and zero panics.
  - Verify `is_async` verifier-derived `park_liveness` matches ground-truth
    live-ref sets across loops, diamonds, and nested `await`s.
  - Benchmark linear `O(N)` load/verify scaling and measure `.kbc` v2 vs.
    legacy `.kbc` byte size (expecting 3–5× shrinkage).
- `cargo test -p kagari-bytecode --lib -- compact`,
  `cargo test -p kagari-compiler --lib -- compact_emit`,
  `cargo test -p kagari-codegen-cranelift --lib` (including source-free
  `.kbc` v2 → Cranelift JIT parity checks).
- Required quality gates.

---

## 6. Phase `RE01` — New Zero-`RefCell` Runtime Core (`kernel/{heap,vm,code}`)

### Objective
Implement the core zero-`RefCell`/`Rc` runtime kernel (`heap/`, `code/`, `vm/`)
inside `crates/kagari-runtime/src/kernel/` executing `MC03` compact `.kbc` v2
directly, while keeping the legacy runtime compiling until `RE03`–`RE04`.
*(Recommended branch commit split: Commit 1 = `kernel/heap/` + standalone GC
stress & Miri verification; Commit 2 = `kernel/code/` + `kernel/vm/` + `run_loop`
integration tests.)*

- **Design reference:**
  [Runtime §3](runtime-execution-architecture-design.md#3-crate-consolidation-module-layout-and-core-data-structures),
  [Runtime §4](runtime-execution-architecture-design.md#4-target-architecture-four-orthogonal-pillars-and-core-flows),
  [Runtime §5](runtime-execution-architecture-design.md#5-gc-architecture-design-heap-keep-vs-replace-memory-layout-and-evolution).

### Owned Files & Key Changes
1. **`kernel/heap/` (Internal Non-Moving Mark-Sweep GC):**
   - 8B `ObjHeader` (`gc_color` incl. reserved `GC_OLD` bit, `kind`,
     `layout_id`, `aux` carrying inline ref counts / array len / vtable ID /
     variant tag), split `ObjKind` (`ArrayScalar`/`ArrayRef`,
     `CellScalar`/`CellRef`, `InterfaceScalar`/`InterfaceRef`), and inline
     `heap.write_barrier(parent, child)` hook (no-op in Phase-1 STW).
   - Flat `#[repr(C)]` objects: `StructObj`, `EnumObj` (+ zero-alloc unboxed
     `OptionRef` null niche & `OptionScalar32` high-bit tag), `ArrayObj` (8B
     header; explicit `len <= u32::MAX` overflow trap on `MakeArray`),
     `StringObj` (lazy-hashed, `GC_IMMORTAL` support), `CellObj`,
     `ClosureObj` (16B header), `InterfaceObj` (16B).
   - 7-class 4 KB lazy pages (`16..512 B`) with **`4 × u64` bitmap word sweep**
     (`occupied[i] &= marked[i]; marked[i] = 0` — zero dead-cache-line writes)
     and **`tzcnt` bit-scan slot allocation**, plus `large_objects` backed by
     shared `PagePool`; zero pages allocated until first script heap allocation.
   - Single-slice VM stack root scan (`scratch.refs[0..ref_top)`),
     `HandleScope` (`handle_stack: Vec<GcPtr>`, `O(1)` truncate on drop) +
     `RootSlab` (generation-checked persistent `Root<T>`).
   - Strict 3-phase Sweep ordering: **(1)** prune weak `ErrorOriginTable` keys &
     detach `RawTrace`/`spawn_func` for unmarked `retained_funcs` (using
     actor-private `ProgramState::retained_func_marks` — never mutating shared
     `Arc<PreparedFunc>`) → **(2)** `NativeObj` finalizers → **(3)** 4-word
     bitmap sweep & return empty pages to `PagePool`, free `large_objects`,
     drop unmarked `retained_funcs`.
2. **`kernel/code/` (`StringLiteralPool`, `ProgramImage`, `SharedProgram`):**
   - `StringLiteralPool` owned by `SharedProgram` (append-only deduplicated
     `GC_IMMORTAL` `StringObj`s outliving retired `ProgramImage`s).
   - `ProgramImage` (`Send + Sync`, carrying reload-invariant `lineage_id: u64`):
     `PreparedFunc`s, `active_funcs: Box<[*const PreparedFunc]>`, `layouts`,
     `vtables`, `static_meta`; constructed via `O(N)` `.kbc` v2 verification +
     direct index/offset/string linking.
   - `SharedProgram` (`ArcSwap<ProgramImage>` + cold `Mutex<PublishHistory>`
     exact-baseline `stage_reload` / `commit` verifying concrete
     `RetainedDemandSet` coverage) + per-actor `ProgramState` (`active_image`,
     exact-pointer `retained_funcs`, actor-private `retained_func_marks`, lazy
     `statics`/`static_states`).
3. **`kernel/vm/` (Dual-Bank `VmScratch`, 24B `CallFrame`, Single `run_loop`):**
   - `RuntimeConfig::actor()` (lock-free `thread_local!` `Vec<VmScratch>` LIFO
     pool — 0B idle and 100% safe for same-thread cross-actor reentry!) and
     `RuntimeConfig::dedicated()` (embedded `VmScratch`).
   - Signature-fixed Dual-Bank frame ABI (`refs`: `[0..ref_param_count)` |
     `[ref_param_count..total_refs + max_out_refs)` zeroed on entry &
     `TailCallSelf`; `scalars`: `[0..scalar_param_count)` | locals + outgoing
     window), 24-byte `CallFrame { func, pc, s_base, r_base, ret_reg: u16, flags: u16 }`,
     and mandatory `(s_base_ptr, r_base_ptr)` re-derivation after any
     reallocating transfer.
   - Single `run_loop` executing all ~108 `CompactOp(u32)` instructions (with
     inline 2-word `Call*`/`JumpIf*`/`ForLoop*`, register-pinned `(ip,
     s_base_ptr, r_base_ptr, consts_ptr)`, and all slow/allocating helpers
     marked `#[cold] #[inline(never)]` to prevent hot-loop LLVM register
     spills), `safepoint_flag` polled on back-edges/`ForLoop*`/calls/`TailCallSelf`
     (`GC_DUE | INTERRUPTED | TASK_CANCELLED | DEBUG_STEP`), and
     `ErrorOriginTable` (`MakeErr`, `?` + `map_err` origin forwarding,
     read-only `Result::error_trace()`).

### Local Acceptance (`RE01`)
- Standalone `kernel::heap` stress & provenance suite (run under `cargo test`
  and Miri where supported): multi-size-class `4×u64` bitmap `tzcnt`
  alloc/sweep, `PagePool` reuse, `large_objects`, `GC_IMMORTAL`, `MakeArray`
  `u32::MAX` overflow trap, `HandleScope`/`RootSlab`, 3-phase Sweep order,
  multi-actor concurrent GC `retained_func_marks` thread-safety test, and OOM
  threshold handling.
- Focused `kernel` integration tests running compiled `MC03` `.kbc` v2 scripts:
  checked arithmetic & traps, 2-word `ForLoopI32/I64` & `JumpIf*`, `Switch`,
  `StrConcatN`, unboxed `OptionRef`/`OptionScalar32` (asserting 0 GC
  allocations), `TailCallSelf` (scalar + ref), closures/cells,
  interfaces/vtables, `static` lazy init & cycle trap, `ErrorOriginTable`
  traces, `InterruptHandle`, same-thread cross-actor TLS `Vec<VmScratch>`
  reentry, `StringLiteralPool` survival across retired images, and exact-pointer
  `retained_funcs` survival across hot reload.
- Release assembly spot-check on `run_loop` (`AddI32`, `GetField`, `ArrayGet`,
  `CallDirect`) verifying zero hot-loop register spills, plus structural check
  confirming **zero** `RefCell`/`Rc`/`Cell` in
  `crates/kagari-runtime/src/kernel/`.
- Early micro-benchmark check on `kernel` (`arithmetic`, `fibonacci`, `calls`,
  `arrays`, `forms_field`, `forms_capture_cell`, `forms_interface`,
  `forms_string_constants`), `scripts/benchmark_gc.py`, and 50k-actor idle RSS
  probe.
- Required quality gates.

---

## 7. Phase `RE02` — Async `kernel/task/` & Host `kernel/host/`

### Objective
Complete the async execution (`kernel/task/`) and external host object
(`kernel/host/`) subsystems on the new kernel and prove all async parking,
bounded driving, cancellation, 3-generation reload GC, and host-borrow
invariants.

- **Design reference:**
  [Runtime §3 `host/` & `task/`](runtime-execution-architecture-design.md#native-shared-nativeentry--hosttypemeta-actor-local-hoststore-and-ergonomic-nativectx),
  [Runtime §6 `host struct`](runtime-execution-architecture-design.md#62-symmetrical-native-object-models-native-struct-vs-host-struct),
  [Runtime §7 Async & Scheduling](runtime-execution-architecture-design.md#7-async-execution-and-host-scheduling-design-task),
  [Runtime §8.3 Verification Gates](runtime-execution-architecture-design.md#83-falsifiable-engineering-verification-gates).

### Owned Files & Key Changes
1. **`kernel/task/`:**
   - Inline-tail Dual-Bank GC `FutureObj` (`[saved_refs][saved_scalars]`, zero
     `Box<[u64]>`, zero Rust `Drop`, traced over `0..total_refs` via
     `self.func`).
   - Lazy `Option<Box<TaskRuntime>>` on `Runtime` (8B cost for sync actors).
   - 4-step overlapping-window-safe parking protocol using verifier-derived
     `PreparedFunc::park_liveness` (over `0..total_refs`): (1) protect
     awaitable → (2) live-value snapshot (live-wins / non-overlapping resume
     write-back invariant) → (3) validate parkability on live-value graph → (4)
     commit `Waiting`/`Runnable` and release `VmScratch` to TLS pool.
   - `drive_bounded(budget)` decrementing on every taken back-edge (incl.
     `ForLoop*`), `TailCallSelf`, script call, and task switch, plus the 3
     mandatory per-task cancellation checkpoints (Tier-2 Native return, before
     resuming continuation, before publishing `Completed`).
   - `scope.spawn(Future)` following left-to-right arg evaluation before spawn.
2. **`kernel/host/`:**
   - Dense `HostStore` slab (`HostSlot { generation, borrow_state, type_id, flags, payload: HostPayload::{Empty, Owned, Scoped} }`,
     empty until first `insert_host` / `scope_host`), 16B `HostHandleObj` with
     `readonly_flag` preserving alias-mutable readonly-view semantics,
     `rt.scope_host(&mut data, |rt, handle| ...)` RAII generational scoped
     borrows (~40 lines, clearing pointer + bumping `generation` on exit/trap),
     and `HostGetField`/`HostSetField` (`.field` / `.field_mut`).

### Local Acceptance (`RE02`)
- Mandatory falsifiable tests from Runtime §8.3:
  1. **2-GC 3-generation `spawn_func` reload test** (`v1` spawns `FutureObj` →
     reload `v2` reusing `v1` fn → reload `v3` replacing it → GC #1 & GC #2 →
     verify zero UAF on `spawn_func` and `RawTrace`, and `retained_funcs`
     reclaimed once `FutureObj` dies).
  2. **Overlapping-window nested `await` test** (caller & callee share physical
     `refs` window slots; verify live-wins snapshot + non-overlapping resume
     write-back preserves live refs and clears dead refs).
  3. **`drive_bounded(budget)` fairness & 3-checkpoint cancellation tests**
     (tight `ForLoop`, `TailCallSelf`, async suspension, cancel before resume /
     before `Completed`).
  4. **`HostHandleObj` generation/stale-handle, `rt.scope_host` escaped-handle
     invalidation (normal exit & trap unwind), scoped borrow conflict, and
     alias-mutable readonly-view tests.**
- Required quality gates.

---

## 8. Phase `RE03` — Three-Tier `native/`, First-Class Facade, `kagari-derive` & Full Workspace Cutover

### Objective
Implement the Three-Tier Native subsystem (`kernel/native/`), make
`kagari-runtime` directly own the first-class embedding API (`HostPackage` →
`Engine` → `Program`/`SharedProgram` → `Runtime`, `1 Runtime = 1 Program`,
`ReflectionCatalog`, `KagariMsg`, Watchdog/OOM guards), collapse `crates/kagari`
into a razor-thin (~300–600 lines) feature-composed SDK umbrella, migrate
`kagari-derive`, `kagari-stdlib` (967 prod lines), `kagari-cli`, and
`kagari-web`, and regenerate `core.kbc` and `standard.kbc` in compact `.kbc` v2.
*(Recommended branch commit split: Commit 1 = `kernel/native/` + facade +
`kagari-derive` + Native/reentry/GC gates; Commit 2 = `kagari-stdlib` + thin
`kagari` + `cli` + `web` cutover + `.kbc` v2 images.)*

- **Design reference:**
  [Runtime §6](runtime-execution-architecture-design.md#6-native-and-host-binding-api-design-declarationlinking-split).

### Owned Files & Key Changes
1. **`kernel/native/` & First-Class Facade (`kagari-runtime` + `kagari-derive`):**
   - Tier-0 built-in intrinsics wired directly to `CompactOp` (`[T]` ops,
     `String::len`/`eq`/`concat`, `Cell`, checked integer ops).
   - Tier-1 complete-adapter leaf natives (`LeafRead` & `LeafMut`, carrying
     `{ func, ctx: *const () }` so readonly config captures, unboxed
     `OptionScalar32`/`OptionRef` returns, and non-GC/non-reentrant
     `RefMut<'_, NativeData>` & `HostMut<'_, H>` execute inline in ~3–6 ns with
     zero `HandleScope` push and zero post-call cancel check).
   - Tier-2 managed natives (`IntoNativeFn`, `NativeCtx<'a>`, coordinate-based
     `(r_arg_base, s_arg_base)` — never raw slices across reentry realloc!,
     `cx.borrow_mut` for edge-free `NativeData`, and `cx.with_traced_mut`
     enforcing root-before-overwrite for `impl Trace`).
   - `ModuleLinker` with link-time `ParamExpectation` & symmetrical
     `native struct` / `host struct` (`.field` / `.field_mut` / `.derived_fields()`)
     validation.
   - `HostPackage`, `Engine` (shared `PagePool` + host bindings), `Program`,
     `SharedProgram` (exposing `lineage_id`-validated `Copy` `TypedFunc` /
     `AsyncFunc` via `prog.func(...)` / `shared.func(...)` at 0 B/actor across
     50k actors), `Runtime` (`1 Runtime = 1 Program`, incl. `rt.scope_host`),
     `KagariMsg`, shared `ReflectionCatalog`, and per-runtime Watchdog / heap
     OOM blast-radius isolation.
   - Update `kagari-derive` macros (`NativeData` / `HostType` with automatic
     `.field` / `.field_mut` codegen via `#[kagari(readonly)]` &
     `#[kagari(skip)]` / `KagariType`) for `ModuleLinker`.
2. **Thin `kagari` Umbrella & Workspace Cutover:**
   - Collapse `crates/kagari` from 8.4k prod lines to ~300–600 lines: delete
     duplicate `engine/` + `runtime/` + `program/` wrappers, `ValueView`
     conversions, and restricted candidate sessions; compose `kagari-runtime`'s
     first-class types with thin feature-gated extensions (`source`, `stdlib`,
     `native`).
   - Migrate `kagari-stdlib` providers onto Tier-0/1/2 + `NativeCtx` /
     `with_traced_mut`; switch `kagari-cli` and `kagari-web` onto the new API
     and compact `.kbc` v2 loader; regenerate `core.kbc` and `standard.kbc` in
     compact `.kbc` v2.

### Local Acceptance (`RE03`)
- Mandatory falsifiable tests from Runtime §8.3:
  1. **`with_traced_mut` sole-child GC test** (overwrite sole child reference
     while triggering GC inside `with_traced_mut`; zero aliasing UB).
  2. **Synchronous host reentry realloc test** (Tier-2 native reenters script
     deeply enough to grow `VmScratch::{refs, scalars}`, then reads args via
     `(r_arg_base, s_arg_base)`).
  3. **Watchdog & OOM blast-radius test** (one actor hits OOM/Watchdog while
     sibling actors sharing `SharedProgram` & `Engine` continue unaffected),
     plus `Program`/`SharedProgram` `TypedFunc` reuse across multiple actors &
     hot reloads and zero-alloc counting-allocator check on Tier-1 `LeafRead` /
     `LeafMut` (`player.heal`, `world.tick += 1`, `s.find`).
  4. **Link-time `ParamExpectation` mismatch rejection** + `kagari-derive`
     `#[derive(HostType)]` auto-field macro tests.
- Workspace consumer checks:
  - `uv run python scripts/check_features.py --core-only` + `.kbc` v2 image
    `--check`
  - Focused `kagari-stdlib` (`tests::execution::native_boundary`,
    `tests::execution::library_collections`, `tests::execution::standard`),
    `kagari` (facade, hot-reload, host-struct, AOT/source-free),
    `kagari-cli`, and `cargo check -p kagari-web`.
- Paired `scripts/benchmark_lua.py` (`--baseline-executable <RE00_or_MC02_bin>`)
  covering Tier-0/1/2 native and entry workloads.
- Required quality gates.

---

## 9. Phase `RE04` — Legacy Retirement, `kagari-exec` POD Slimming & Final Benchmark Acceptance

### Objective
Delete all three temporary bridges, all 43 legacy runtime modules, the
standalone `kagari-gc` crate, legacy bytecode/placement code, legacy Typed Path
Mutation types, redundant `kagari-exec` shadow verifiers/wire codecs, and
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
2. **Delete legacy bytecode, compiler bridges, Typed Path Mutation &
   `kagari-exec` bloat:**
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
     declaration/update verifiers, and all remaining Typed Path Mutation types
     (`HostPathDeclaration`, `PathRef`, `PathRecord`, `HostPathContext`,
     `PreparedHostPathWrite`, `HostResourceScope`, `examples/atomic_host_path`).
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
     execution charging, retired `Typed Path Mutation` (deleting
     [spec/typed-path-mutation.md](spec/typed-path-mutation.md) in favor of
     `host struct` `.field`/`.field_mut` + host methods), whole-trait object-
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
   per-function parallelism plugs straight into `MC01`'s frozen
   `ConcreteProgramPlan`.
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
   post-`RE04`):** While `MC02`/`RE01` unbox single-layer `Option<Ref>` and
   `Option<Scalar32>` immediately, `Result<T, E>` stays a standard `EnumObj`
   during `RE00`–`RE04` (relying on sealed-foundation inlining + local
   constructor-projection forwarding when inlined). If post-`RE04` profiles show
   significant `Result::Ok` allocation churn on `?`-heavy workloads, evaluate
   (a) Kotlin-style single-slot `Result<Ref, E>` (`Ok(ptr)` unboxed directly as
   `GcPtr`; cold `Err(e)` allocates a `ResultErrObj` carrying the unique
   `ErrorOriginTable` key) and/or (b) Swift/Go-style dual-return ABI for
   `Result<T, E>` functions (`Ok` in normal return bank + nullable `err_ptr`
   channel, materializing `EnumObj` only when stored into heap aggregates).
