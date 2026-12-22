# Middle-End & Back-End Architecture Red-Team Audit

- **Baseline revision:** `a81914771` (`main`, 2026-12-21)
- **Scope:** 7 middle-end and back-end crates (~867 `.rs` files):
  `kagari-compiler` (186), `kagari-mir` (77), `kagari-exec` (144),
  `kagari-bytecode` (125), `kagari-codegen` (32),
  `kagari-codegen-cranelift` (31), and `kagari-runtime` (272).
- **Explicitly excluded:** `kagari-codegen-llvm` (12 files; deferred until LLVM
  integration matures) and frontend/LSP crates.
- **Mandate:** Architecture first, performance later. Audit ownership, dataflow
  clarity, Single Source of Truth (SSOT), and accumulated patchwork against
  mature implementations (`rustc` MIR, OpenJDK HotSpot, WebAssembly/Wasmtime,
  V8, CLR, and Erlang BEAM).

---

## 1. Executive Verdict

Kagari's **fundamental design choices are sound**:
- A closed, monomorphized, producer-independent portable bytecode (`KBC2`) with
  fail-soft optional sections;
- Split `refs`/`scalars` execution banks for exact GC without runtime value tags;
- Actor-isolated `HostStore` with generation-checked loans and two-phase setters;
- Epoch-based lock-free hot-reload adoption with Tarjan-SCC `Unit` retention.

However, rapid feature layering has left **four systemic architectural tangles**
that make the middle-end and back-end hard to draw as a clean flowchart and
expensive for new engineers to maintain:

1. **Crate-boundary inversion (`kagari-exec` & `kagari-bytecode` as dumping grounds):**
   Over 60% of `kagari-exec` (~13.4k LOC) is MIR/frontend-only contract and
   generic-ABI machinery never used by `kagari-bytecode` or `kagari-runtime`,
   while ~2.8k LOC of full JIT SSA IR + a 35-field C ABI (`jit.rs`, 1,843 LOC)
   is parked inside `kagari-exec` purely to dodge crate cycles. Meanwhile
   `kagari-bytecode` conflates security verification with ~3.1k LOC of link-time
   optimizations (`verify/{groups,iteration,frame,receiver,tail}`) and ~4.3k LOC
   of JIT SSA lowering + Win64 PE AOT framing (`native/*`).
2. **Dead / half-dead legacy subsystems still executing on hot compile paths:**
   ~1,800+ LOC of pre-Compact `UpdateEvidence`/`CanonicalInstruction` machinery
   runs on every full compilation, leaves a non-executable placeholder
   (`RuntimeHelper::DynamicCall`) inside `kagari-mir`, and blocks DCE — with
   **zero production consumers**. Alongside it sit a self-defeating 442-line
   second HIR-to-MIR lowerer (`reuse.rs`), unconsumed `JitImage::functions` /
   `origins::Maps` tables, ~1,500+ LOC of unused `postcard` wire codecs in
   `kagari-exec`, a dead `repetition.rs` module in `kagari-codegen`, and an
   865-line macOS-ARM64-only partial assembly interpreter.
3. **Dual, mutually incompatible frame & ABI layouts:**
   The interpreter (`body.values` / `vm/frame.rs`) and Cranelift JIT
   (`body.boundary` / `vm/jit/boundary.rs`) maintain **two separate unboxed
   component-frame ABIs** that literally box components onto the GC heap and
   immediately unpack them back into scalar windows at tier boundaries. In
   parallel, `JitBody` is mutated in place across four lifecycle stages
   (projection -> link specialization -> tiered relocation -> codegen
   optimization), and JIT eligibility is split across six inconsistent gates.
4. **Surface sprawl in `kagari-runtime`:**
   `kagari-runtime` has grown to 272 files (~75k LOC) with two public call-trait
   stacks (`Parameter`/`ValueType` vs `CallParameters`/`CallResult`), 12 root
   wrapper types, 12 callable handle types, 6 Rust-to-Kagari callback
   registration paths, 4 DTO codec stacks, 3 namespaces overloaded onto one
   `BodyIndex(u32)`, and cross-module 3-mutex lock nesting during hot-reload
   publication.

---

## 2. Actual vs. Target Architecture Flowcharts

### 2.1 Current Actual Dataflow (Showing Redundant Loops, In-Place Mutations & Bypasses)

```mermaid
flowchart TD
    Sema["CheckedProgram (kagari-sema)"]
    Admit["Admission (kagari-compiler)<br/>Full vs Baseline Fork + Re-lex Statics"]
    Elab["elaborate::Builder (per-instance, uncached)"]
    Reuse["[BYPASS] reuse.rs (442 LOC)<br/>Walks HIR, hashes postcard, never deserializes"]
    MIR["kagari-mir<br/>4x Slot Typing + DynamicCall placeholder"]
    DeadUpd["[VESTIGIAL] updates::canonical (~1800 LOC)<br/>Blocks DCE; 0 prod consumers (skipped in patch)"]
    VerifyMIR["verify_mir (runs TWICE)<br/>Computes dead roots/logical_offset"]
    Emit["compact_emit + Fusions (~813 LOC)<br/>Reconstructs Switch/Loop/Concat from MIR"]
    KBC["CompactProgram (KBC2 Wire)<br/>(Clean portable contract)"]
    VerifyKBC["kagari-bytecode::verify<br/>Security proof + MUTATING prepare_for_link<br/>(SROA groups, iteration, VM frame, receiver)"]
    Proj["kagari-bytecode::native::jit<br/>Lowers to JitBody (owned by kagari-exec!)"]
    Link["kagari-runtime::code<br/>install() vs patch::link_change() DUPLICATED<br/>Mutates JitBody in-place"]
    Tier["Tiered Worker + tier/retained.rs<br/>Relocates JitBody + 2nd sampling graph"]
    Codegen["kagari-codegen::Graph<br/>Rollback-clone loop + deep-clones Ops in Values<br/>Drops Guards in AOT & JIT general"]
    CL["kagari-codegen-cranelift<br/>Emits Core + Adapter + General + unused origins::Maps"]
    VM["VM Dispatch + arm64 asm + body.values"]
    JIT["JIT Runtime + body.boundary + direct::publish<br/>(Vec<CallFrame> spare-cap punning)"]

    Sema --> Admit
    Admit --> Elab
    Admit -.->|"trivial scalar tail"| Reuse
    Elab --> MIR
    Reuse --> MIR
    MIR -.->|"full build only"| DeadUpd
    MIR --> VerifyMIR --> Emit --> KBC
    KBC --> VerifyKBC
    VerifyKBC -->|"mutated flow"| Link
    VerifyKBC -->|"shadow native_inputs"| Proj
    Proj --> Link
    Link --> Tier --> Codegen --> CL
    Link --> VM
    CL --> JIT
    VM <-->|"box to GC heap -> immediately unpack!"| JIT
```

### 2.2 Target Clean Architecture (Unidirectional, Single-Owner Layers)

```mermaid
flowchart LR
    subgraph Frontend["1. Source & MIR (Compiler-Owned)"]
        S["CheckedProgram<br/>(kagari-sema)"] --> E["Cached CheckedBody<br/>(per BodyOwner)"]
        E --> M["Canonical MIR<br/>(1 LocalDecl table, Switch,<br/>no update placeholders)"]
        M --> O["MIR Passes &<br/>Single Final Verify"]
    end

    subgraph Portable["2. Portable Contract (Pure, Backend-Free)"]
        O -->|"Unified Full + Patch Emit"| K["KBC2 Wire / Patch<br/>(kagari-bytecode)"]
        K --> V["Immutable Verifier<br/>(Safety proof + CFG +<br/>Root/Park Maps only)"]
    end

    subgraph Native["3. Native Optimization & Codegen"]
        V --> IR["Compiler-Owned Native IR<br/>(kagari-codegen)"]
        IR --> Opt["Guards + Escape/SROA +<br/>Inline (preserves Guards<br/>for JIT & AOT)"]
        Opt --> BE["Cranelift / Future LLVM<br/>(1 shared ABI contract)"]
    end

    subgraph Runtime["4. Runtime (Single Frame & Link Model)"]
        V --> L["Unified Linker<br/>(base: Option<&StagedProgram>)"]
        BE --> L
        L --> Exec["Single Interpreter +<br/>JIT Active/General<br/>(1 unboxed frame model)"]
        L --> Pub["Single Publication Lock<br/>+ Epoch Snapshot"]
        Exec <--> Mem["GC Heap + HandleScope +<br/>HostStore + Unified Root<T>"]
    end
```

---

## 3. Single Source of Truth (SSOT) Duplication Matrix

| Concept | Authoritative Owner | Redundant / Parallel Copies Found in Audit | Risk |
| --- | --- | --- | --- |
| **Nominal Declarations (`FnDecl`, `TypeDef`, `TraitDef`)** | [`kagari-types/src/declaration.rs`](../../crates/kagari-types/src/declaration.rs#L61-L177) | Mirrored field-for-field in [`kagari-exec/src/declarations.rs`](../../crates/kagari-exec/src/declarations.rs#L38-L225) with deep-cloning `.semantic()` converters; 3rd concrete form in `kagari-bytecode/src/program/contract.rs`. | Every type-system addition requires synchronized edits + deep clones. |
| **MIR Function Slot Types** | [`MirFunction`](../../crates/kagari-mir/src/function.rs#L57-L125) | Split across **4** parallel stores: `params`/`locals`/`temps` (`ValueType`), `MirValue.ty` (per operand), `semantic: SemanticSlots` (`BTreeMap<usize, Ty>`), and `carriers: MirCarriers` (`BTreeMap<usize, MirCarrier>`). | Manual IR builders & verifiers must keep 4 copies consistent; O(log N) lookups per access. |
| **Unboxed Aggregate Frame Layout** | Should be 1 canonical frame descriptor | **2** incompatible runtime engines: VM `body.values` ([`vm/frame.rs`](../../crates/kagari-runtime/src/vm/frame.rs)) vs JIT `body.boundary` ([`vm/jit/boundary.rs`](../../crates/kagari-runtime/src/vm/jit/boundary.rs#L1-L76)), plus storage encodings in `heap/storage.rs` & `vm/aggregate.rs`. | Double box-then-unpack at VM<->JIT crossings; dual root-retirement logic in `vm/roots.rs`. |
| **Body / Function Index (`BodyIndex`)** | [`kagari-runtime/src/code.rs`](../../crates/kagari-runtime/src/code.rs#L218-L237) | Single `u32` newtype overloaded for **3** namespaces: local wire index, stable `FunctionRef` slot, and ABA-recycled native address (`code/machine.rs:82-109`). | Requires `frame.image == 0` checks and ABA collision guards (`View::entry`, `u32::MAX` sentinels). |
| **JIT Eligibility / Fallback** | Should be 1 authoritative gate | Split across **6** layers: `bytecode/native/jit.rs`, `runtime/code/compiled.rs`, `runtime/compact/jit/tier/selection.rs`, `codegen/compact/graph.rs` (`Budget` overloaded as `Unsupported`), `cranelift/{jit,object,lower}`, and `runtime/vm/jit.rs`. | Silent fallback cliffs; `CraneliftPreparation` flattens unsupported vs compile bug into one `Compile(String)`. |
| **GC Root / Liveness Maps** | [`kagari-bytecode/src/verify/roots.rs`](../../crates/kagari-bytecode/src/verify/roots.rs#L71-L155) | Computed **twice** per SROA body (`native/jit.rs:111-130`); separate `ParkLiveness` in `verify/liveness.rs`; unused `PointAnalysis::roots` in `kagari-mir`; unused `Analysis::live_roots` in `kagari-codegen/src/compact/graph/flow.rs:314-386`. | Redundant fixpoint passes and risk of divergent liveness rules. |
| **Wire Type & Contract Serialization** | [`kagari-bytecode/src/wire/types.rs`](../../crates/kagari-bytecode/src/wire/types.rs) (KBC2 DAG) | Parallel `postcard` wire codec in `kagari-exec/src/{type_wire,declarations/wire,exec_types/wire,layout/wire,statics/wire}` (~3.4k prod LOC, half unused or hash-only). | Two independent type encoders/decoders to audit for limits and drift. |
| **Public API Handles & Call Traits** | [`kagari-runtime/src/api/`](../../crates/kagari-runtime/src/api) | 2 call trait stacks (`Parameter`/`ValueType` vs `CallParameters`/`CallResult`), 12 `*Root` handles (`Root<T>` == `DtoRoot<T>` == `StringRoot`), 12 callable handle types, 6 callback registration paths, 4 DTO codec stacks. | Severe cognitive load for embedders and maintainers. |
| **Linker & Patch Pipeline** | [`kagari-runtime/src/code.rs`](../../crates/kagari-runtime/src/code.rs#L476-L663) | Initial `code.rs::install()` (188 LOC) and hot-reload `code/patch.rs::link_change()` (276 LOC) duplicate the same ~15-step linking sequence. | New metadata tables can drift between cold load and hot reload. |

---

## 4. Prioritized Red-Team Findings

### P0 — Structural Defects (Fix Architecture Before Further Features/Tuning)

#### P0-1. Crate Inversion: `kagari-exec` and `kagari-bytecode` Violate Layer Boundaries
- **Evidence:**
  - `kagari-exec` (~21.9k prod LOC): >60% (`exec_types` 5,499 LOC, `declarations` 3,872 LOC, `updates` 1,158 LOC, `exports` 1,048 LOC, `call_contracts` 716 LOC, `slots` 269 LOC, `contracts` 197 LOC) is MIR/frontend-only; `kagari-bytecode` and `kagari-runtime` use only `ConcreteFunctionIdentity` (~150 LOC) from `exec_types`.
  - Meanwhile [`crates/kagari-exec/src/jit.rs`](../../crates/kagari-exec/src/jit.rs) (**1,843 lines**, exceeding the 1,200 LOC rule) + `jit/*` (~2.7k LOC) parks the entire JIT SSA IR and 35-field C ABI (`JitVmCtx`/`JitBanks`) inside the lowest shared contract crate to avoid crate cycles.
  - [`crates/kagari-bytecode/src/verify.rs`](../../crates/kagari-bytecode/src/verify.rs#L626-L665) (`prepare_for_link`) mutates verified safety proofs in place to run ~3.1k LOC of link-time optimizations (`verify/{groups,iteration,frame,receiver,tail}`), while `kagari-bytecode/src/native/*` (~4.3k LOC) hosts JIT SSA lowering and a Windows-x64-hardcoded PE AOT manifest codec ([`native/bundle.rs`](../../crates/kagari-bytecode/src/native/bundle.rs#L34)).
- **Mainstream comparison:** In JVM, WebAssembly/Wasmtime, and CLR, bytecode verification is a pure, immutable safety proof; SROA/devirtualization/native IR belong to the compiler/codegen layer, never inside the portable bytecode verifier or lowest shared ABI crate.

#### P0-2. ~1,800+ LOC Vestigial `UpdateEvidence` / `CanonicalInstruction` Subsystem Poisoning `kagari-mir`
- **Evidence:** [`kagari-mir/src/program/updates.rs`](../../crates/kagari-mir/src/program/updates.rs), `updates/canonical*.rs` (696 LOC), [`kagari-mir/src/instruction.rs`](../../crates/kagari-mir/src/instruction.rs#L306-L315) & [`L454-L457`](../../crates/kagari-mir/src/instruction.rs#L454-L457).
- **Defect:** `compile_program` builds full canonicalized MIR `InitializerCode` (`BodyRecord`, `CurrentTarget`, `EditableEvidence`) and re-walks the whole program after optimization (`updates::refresh_borrowed`). Workspace-wide audit confirms **zero production consumers** read `initializer_code`, `BodyRecord.classification`, `UpdateEvidence.targets`, or `SourceRecord.bodies`. Production `compact_emit` only needs `source_manifest`, `initializers`, `preserved_calls()` (which patch mode already captures in 27 lines via `updates::edges::patch_selections`), and static token hashes. Yet this dead subsystem forces a non-executable placeholder `RuntimeHelper::DynamicCall` into `kagari-mir` and disables DCE of unused calls/closures/futures in `Instruction::legality()`.

#### P0-3. Dual Incompatible Unboxed Component-Frame ABIs (`body.values` vs `body.boundary`)
- **Evidence:** [`crates/kagari-runtime/src/vm/jit/boundary.rs`](../../crates/kagari-runtime/src/vm/jit/boundary.rs#L1-L76), [`vm/frame/boundary.rs`](../../crates/kagari-runtime/src/vm/frame/boundary.rs#L193-L217), [`vm/roots.rs`](../../crates/kagari-runtime/src/vm/roots.rs#L49-L94).
- **Defect:** Interpreter frames (`body.values`) and JIT frames (`body.boundary`) assign independent slot layouts and eligibility rules. Crossing from VM admission into JIT (`enter_native_window`) calls `export_entry` to **heap-allocate** VM components onto the GC heap, then immediately unpacks those freshly boxed objects back into JIT scalar windows. Every call, return, closure capture, GC root retirement, and async park branches on `values` vs `NATIVE_WINDOW` vs `boundary`.
- **Mainstream comparison:** HotSpot and V8 maintain one canonical frame/deopt layout descriptor (`OopMap`+`ScopeDesc` / `TranslationArray`), never two separate unboxed runtime frame ABIs that round-trip through the GC heap on tier transitions.

#### P0-4. Unsafe Spare-Capacity Type Punning for Unpublished JIT Frames & Roots
- **Evidence:** [`crates/kagari-runtime/src/vm/jit.rs`](../../crates/kagari-runtime/src/vm/jit.rs#L719-L743) (`refresh_jit_banks`), [`crates/kagari-runtime/src/vm/jit/direct.rs`](../../crates/kagari-runtime/src/vm/jit/direct.rs#L35-L139) (`publish`).
- **Defect:** `refresh_jit_banks` puns the uninitialized tail of `Vec<CallFrame>` as a backwards `*mut u32` PC stack (`banks.sites`) while JIT writes live child `GcSlot` roots past `scratch.refs.len()`. `direct::publish` later reconstructs ancestor `CallFrame`s by re-decoding bytecode, overwrites the low end of the same buffer while reading the high end, nulls skipped root slots via raw pointers, and calls `set_len`. Any future `extern "C"` helper that polls GC outside `Invocation::helper` will silently drop unpublished child roots, and the aliasing pattern is inherently hostile to Miri and maintenance.

#### P0-5. Self-Defeating Second HIR-to-MIR Lowerer (`reuse.rs`)
- **Evidence:** [`crates/kagari-compiler/src/source/lower/function/reuse.rs`](https://github.com/kagari-lang/kagari/blob/a81914771fef3993689cf7e491c2d8bd35fb6c8d/crates/kagari-compiler/src/source/lower/function/reuse.rs#L145-L270).
- **Defect:** `MirQuery` (442 LOC) walks HIR from scratch to build `sites` + `expected`, hashes them with `blake3`, serializes `expected` via `postcard::to_io` purely to byte-compare against `session.candidate(&key)`, and on a "hit" **never deserializes the cached bytes** — it lowers the just-computed `self.sites`/`self.expected` directly into `MirFunction`, bypassing `elaborate::Builder`. This maintains a second forked lowering path (even carrying a stale comment referencing removed `"charging"`) and drags `postcard` into `kagari-compiler`.

#### P0-6. Quadrupled Slot Typing in `MirFunction` + Shared Mutable `JitBody` Across 4 Stages
- **Evidence:** [`kagari-mir/src/function.rs`](../../crates/kagari-mir/src/function.rs#L57-L125); [`kagari-codegen/src/compact/graph.rs`](../../crates/kagari-codegen/src/compact/graph.rs#L319-L330); [`kagari-codegen/src/compact/graph/values.rs`](../../crates/kagari-codegen/src/compact/graph/values.rs#L73-L117).
- **Defect:**
  - `MirFunction` splits each slot's type across 4 tables (unlike `rustc` MIR's single `LocalDecls` indexed by `Local`), and `BasicBlock` splits instructions/spans/scopes across 3 parallel `Vec`s.
  - `JitBody` is mutated in place across projection, runtime link specialization, tiered relocation, and codegen optimization, forcing 470 LOC of reverse-origin verification (`check/origins.rs`) and causing `Values::instruction`/`terminator` to **deep-clone every `JitInstruction`/`ScalarTerminator`** just to enumerate operands via `&mut Rename`.

#### P0-7. Three-Way Overloaded `BodyIndex(u32)` & Cross-Module 3-Mutex Lock Nesting
- **Evidence:** [`crates/kagari-runtime/src/code.rs`](../../crates/kagari-runtime/src/code.rs#L218-L237), [`code/machine.rs`](../../crates/kagari-runtime/src/code/machine.rs#L82-L109), [`vm/publication.rs`](../../crates/kagari-runtime/src/vm/publication.rs#L73-L121), [`compact/jit/tier.rs`](../../crates/kagari-runtime/src/compact/jit/tier.rs#L689-L713).
- **Defect:**
  - `BodyIndex` overloads wire indices, stable slots, and ABA-recycled native addresses, forcing runtime `frame.image == 0` checks and ABA collision guards.
  - `SharedProgram::publish_checked` obtains `Commit<'_>` holding two `Tiered` `MutexGuard`s (`cursor.current`, `pending`) and then acquires `SharedProgram::publication` inside `commit()`. This leaks internal `Tiered` lock guards across subsystems and creates an implicit 3-lock order (`cursor.current -> pending -> publication`) prone to deadlock.

#### P0-8. Unconsumed `JitImage::functions` / `origins::Maps` & Discarded `Guards` in AOT / JIT `general`
- **Evidence:** [`kagari-exec/src/jit/origins.rs`](../../crates/kagari-exec/src/jit/origins.rs#L89-L122), [`kagari-codegen/src/compact/graph.rs`](../../crates/kagari-codegen/src/compact/graph.rs#L405-L417), [`kagari-codegen-cranelift/src/object.rs`](../../crates/kagari-codegen-cranelift/src/object.rs#L62-L85), [`kagari-codegen-cranelift/src/jit/compact.rs`](../../crates/kagari-codegen-cranelift/src/jit/compact.rs#L117-L123), [`lower/managed/numeric.rs`](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/numeric.rs#L40).
- **Defect:**
  - `origins::Maps` builds return-site and fault-range tables for every JIT function and charges them to `TABLE_LIMIT`, yet `instruction_owner()`, `fault_path()`, and `return_site()` have **zero production callers** (tests only). Worse, `lower/managed/numeric.rs:40` sniffs `self.maps.is_none()` as a proxy for "offline AOT mode".
  - `Graph::object_bodies` computes `Guards` and then throws `graph.facts` away; both AOT and JIT `general` entries lower with empty `Guards`, forfeiting local bounds/overflow/div proofs that require zero cross-body assumptions.

#### P0-9. Coupled Dual-Stack Guards, `ParkedChain` Duplication, Missing Watch Poll & `api/` Layer Violation
- **Evidence:**
  - Stack guards disagree on Wasm/Miri: [`vm/jit.rs`](../../crates/kagari-runtime/src/vm/jit.rs#L685-L703) rejects `remaining_stack() == None` while [`vm/reentry.rs`](../../crates/kagari-runtime/src/vm/reentry.rs#L230-L236) accepts `None` (`is_none_or`).
  - [`vm/parking.rs`](../../crates/kagari-runtime/src/vm/parking.rs#L24-L44) duplicates parked `GcSlot`s in both a Rust `Vec` and a synthetic GC heap bag pinned by a `RootSlab` `Arc<Lease>`, permanently blocking any future moving GC.
  - [`vm/debug.rs`](../../crates/kagari-runtime/src/vm/debug.rs#L155) and [`vm/parking.rs`](../../crates/kagari-runtime/src/vm/parking.rs#L190) call `Snapshot::pack` without `charge()` + `poll_heap()`.
  - [`api/runtime/entry.rs`](../../crates/kagari-runtime/src/api/runtime/entry.rs#L55-L109) reaches directly into `self.vm.heap` with `unsafe` and hardcodes `Result` variant ordinals `0`/`1`, bypassing `vm/aggregate.rs`.

---

### P1 — Redundant Layers, Dead Code & Patchwork Hotspots

1. **Pure dead code ready for immediate deletion (~2,000+ LOC across crates):**
   - [`kagari-exec/src/layout/wire.rs`](https://github.com/kagari-lang/kagari/blob/a81914771fef3993689cf7e491c2d8bd35fb6c8d/crates/kagari-exec/src/layout/wire.rs) (230 LOC, 0 callers) and `StaticDescriptorRecord` in [`kagari-exec/src/statics/wire.rs`](../../crates/kagari-exec/src/statics/wire.rs#L59-L86) (0 callers).
   - Unused `decode`/`Deserialize` paths in `kagari-exec/src/exec_types/wire/*` (~700+ LOC; only `.encode` is called in 3 places solely for `blake3` hashing!).
   - [`kagari-codegen/src/compact/repetition.rs`](https://github.com/kagari-lang/kagari/blob/a81914771fef3993689cf7e491c2d8bd35fb6c8d/crates/kagari-codegen/src/compact/repetition.rs) (129 LOC, 0 callers).
   - Dead `PointAnalysis::{roots, logical_offset}` and `MirFunction::root_slots()` in [`kagari-mir/src/analysis.rs`](../../crates/kagari-mir/src/analysis.rs#L171-L225), plus pre-optimization `FunctionAnalysis` built and immediately discarded before MIR passes.
   - Dead/sentinel MIR variants: `CallTarget::Value`, 1-variant `ConstructionTarget`, and sentinel `RuntimePrimitive::{ValuePartialCmp, ValueCmp}`.
2. **Speculative "Retained-Loop Rebinding" Tier ([`kagari-runtime/src/compact/jit/tier/retained.rs`](../../crates/kagari-runtime/src/compact/jit/tier/retained.rs), 362 LOC):**
   - Adds a second sampling counter (`Hot`), second reverse-dependency graph (`Retained.users`), deferred drop reclamation (`Expired`), and a third JIT dispatch branch solely to re-inline newly reloaded callees into *obsolete* retained loops. Neither HotSpot (`RedefineClasses` / EMCP) nor Erlang BEAM re-optimizes obsolete methods; `body.initial` + leaf radix-tree lookup already serves retained loops cleanly.
3. **macOS-ARM64-Only Partial Assembly Interpreter ([`vm/dispatch/arm64/`](../../crates/kagari-runtime/src/vm/dispatch/arm64.rs), 865 prod LOC + 466 test LOC):**
   - Duplicates 48 opcodes and raw heap layout constants on one OS/arch only, and disables itself on any mapped frame (`body.values.is_some()`). Unlike LuaJIT (where asm *is* the single interpreter), Kagari already has a Cranelift JIT and full Rust interpreter.
4. **Duplicated Full vs. Patch Pipelines:**
   - Compiler/MIR: divergent ABI projection (`initialize` vs `extend_abi` + `complete_abi`), MIR verification (`compile_program` vs `MirChanges::compile`), and in-place `Links` re-indexing (`metadata/changes.rs`).
   - Bytecode: `Option<&Operands>` patch exceptions scattered across `catalog/*` and `verify/product.rs`, plus duplicated source-text validation in `wire/patch.rs:42-75` vs `source_package.rs:35-72`.
   - Runtime linker: `code.rs::install()` (188 LOC) vs `code/patch.rs::link_change()` (276 LOC) duplicate the same ~15 linking steps.
5. **Runtime API, Callback, DTO & Temporary-Rooting Sprawl:**
   - 2 public call trait stacks (`Parameter`/`ValueType` vs `CallParameters`/`CallResult`), identical `Root<T>` and `DtoRoot<T>`, duplicated `Program`/`SharedProgram` binding methods.
   - 6 overlapping Rust-to-Kagari callback registration paths (`NativeFn`, `NativeLoanFn`, `HostFn`, `HostFieldBinding`, `IntoCallback` with 11 marker enums, 12-variant `NativeInvoker`).
   - 4 overlapping DTO codec stacks (`Codec`, `NamedDto`, `DtoDefinition`+`Resolve`, `SerdeDto`) with duplicated struct/enum schema walkers (`named::Members` vs `serde::Shape`).
   - `HandleScope` (`heap.scoped`) is mostly `#[cfg(test)]`-only while `vm/dto.rs:289-325` and `vm/native/host.rs:236` allocate heavyweight `RootSlab` (`Arc<Lease>` + `Mutex` drop) entries for every temporary child; `HandleScope::root_traced` takes `&mut HandleScope` and ignores it.
   - Copy-pasted 4096-byte chunked UTF-8 string copy helper across `vm/dto/types.rs:595`, `vm/host.rs:167,256`, and `api/runtime.rs:338`.
6. **Codegen & MIR Irregularities:**
   - `kagari-mir` lacks a canonical `Switch` terminator (forcing ~400 LOC of pattern-matching reconstruction in `compact_emit/fusion/*`) and splits arithmetic across `Numeric`, `Unary`, and `Binary(BinaryOp::Numeric)`.
   - `FoundationNative::RangeBound` travels through 4 layers disguised as `CallTarget::Native` before `compact_emit/function/native.rs:19` intercepts it.
   - `InterfaceBridges` generates double wrappers (`ProtocolHelper` + forwarding `BridgeWrapper`) with tail-relative `InstanceId` patching in `finish.rs:45-57`.
   - Generic bodies are re-elaborated from HIR on every monomorphization (`lower/function.rs:242,290`).
   - `kagari-codegen` uses `BackendDiagnosticKind::UnsupportedFunction` for internal `Budget::spend` exhaustion, reads env vars (`KAGARI_JIT_NO_INLINE`, `KAGARI_JIT_INLINE_BUDGET`) directly inside `Graph::expand`, hardcodes raw host function pointers for `NumericMethod::Math`, and types `CallConv::Fast` leaves as `unsafe extern "C" fn()` (`JitLeafFn`).
   - O(N²) linear scan inside `kagari-exec/src/layout.rs:302-313` (`validate_enum_layouts`).

---

### P2 — Readability & Cognitive Load Hotspots

1. **Scattered `CallFrame.destination: u32` bit-packing:** Bits are defined across three unrelated files (`vm.rs:648-656`, `vm/roots.rs:17-23`, `vm/backtrace.rs:114-119`) with no central bitfield struct.
2. **Overloaded `ObjHeader` + 3 weak side tables:** `gc_color: u8` mixes GC mark bits with semantic flags (`STRUCT`, `TUPLE_VALUE`, `SHARED_CLOSURE`); `layout_tag: u16` has 6 unrelated meanings; `ObjKind::Fields` is reused for structs, enums, tuples, closures, parked bags, `TaskScope`, and `ScriptTask`.
3. **God structs & oversized/over-nested files:**
   - `kagari-exec/src/jit.rs` (1,843 LOC), `PreparedFunc` (36 fields in `code.rs:744-786`), `VerifiedCompactProgram` (21 fields), `InstancePlanner` (23 fields + 20 micro-submodules), `Fault` (40 variants mixing hot traps with DTO/Link/Host errors).
   - `kagari-runtime/src/vm/dto/` (12 files, ~3.8k LOC) lives inside `vm/`; `kagari-runtime/src/compact.rs` flattens 5 abstraction levels into one 107-line `pub use` wall.
   - `kagari-mir/src/passes/*.rs` take `&mut [MirFunction]` wrapped with `slice::from_mut` from removed whole-module pass signatures.
   - Deeply nested `kagari-exec/src/exec_types/named/correspondence/normalization/type_records.rs` (6 levels deep).

---

## 5. Reasonable Complexity (Do Not Oversimplify)

These mechanisms are **architecturally sound** and directly required by Kagari's language/runtime contracts:

- **Closed `KBC2` postorder type DAG (`kagari-bytecode/src/wire/types.rs`) + fail-soft optional sections:** Clean, bounded, producer-independent executable contract.
- **Demand-driven monomorphization worklist (`Scheduler` + `Discovery`) + `elaborate::CheckedBody` THIR layer:** Sound separation for platform isolation and clean HIR-to-MIR translation (just cache `CheckedBody` per `BodyOwner`).
- **Explicit `MakeFuture` / `Await` in MIR + actor-local cooperative scheduler (`task.rs`, `vm/driver.rs`):** Matches Kagari's single-actor GC heap + thread-safe host completion/cancellation contract cleanly.
- **Split `refs`/`scalars` banks + lazy dead-root clearing (`vm/scratch.rs`, `vm/roots.rs`) + shadow root bank with Cranelift register promotion (`lower/roots.rs`):** Gives exact GC without per-slot tags or complex native stackmaps.
- **Epoch-based lock-free actor adoption + Tarjan-SCC `Unit` retention DAG + COW radix tree leaf bindings (`vm/publication.rs`, `code/units.rs`, `compact/jit/bindings.rs`):** Strong hot-reload foundation once the 3-mutex nesting and `tier/retained.rs` are cleaned up.
- **`HostStore` generation handles, `ScopedHost`, two-phase field setters, `ObjKind::RetiredNative` quarantine, and pre-reserved off-thread `RootSlab` release queue:** Rock-solid Rust/GC boundary safety.

---

## 6. Recommended "Subtraction First, Then Consolidation" Convergence Plan

Execute in strict architectural order — **no micro-optimizations** until the flowchart is clean:

### Wave 0 — Zero-Risk Deletions (~3,500–4,000 LOC removed, zero semantic change)
1. Delete dead code: `kagari-exec/src/layout/wire.rs`, `StaticDescriptorRecord`, unused `exec_types/wire` decoders (replace hash-only postcard uses with direct `blake3`), `kagari-codegen/src/compact/repetition.rs`, dead MIR `PointAnalysis::{roots, logical_offset}`, `CallTarget::Value`, 1-variant `ConstructionTarget`, and sentinel `RuntimePrimitive` variants.
2. Delete vestigial `kagari-mir/src/program/updates/canonical*` + `RuntimeHelper::DynamicCall` + `BodyRecord`/`CurrentTarget` plumbing; unify full and patch evidence on `updates::edges::patch_selections` (27 LOC) and re-enable DCE in `Instruction::legality()`.
3. Delete `kagari-compiler/src/source/lower/function/reuse.rs` (remove `postcard` from `kagari-compiler`); cache `CheckedBody` per `BodyOwner` inside `ModuleLowering` if needed.
4. Delete `kagari-runtime/src/compact/jit/tier/retained.rs` (obsolete retained loops use `body.initial` + leaf radix tree) and `kagari-runtime/src/vm/dispatch/arm64/` (single Rust interpreter + Cranelift JIT).
5. Delete or feature-gate unconsumed `origins::Maps` / `JitImage::functions` (replace `self.maps.is_none()` AOT sniff with an explicit `Plan` flag).

### Wave 1 — Restore Crate Boundaries & Single Sources of Truth
1. **Split `kagari-exec` cleanly into 3 owners:**
   - Keep pure shared executable primitives (~3.5k LOC + `ConcreteFunctionIdentity`) in `kagari-exec`; compose `declarations` around `kagari-types` instead of cloning.
   - Move MIR/frontend-only contracts (`exec_types`, `updates`, `exports`, `call_contracts`, `contracts`, `slots`, `source`) up to the compiler/MIR layer.
   - Move JIT SSA IR (`kagari-exec/src/jit*`, split out of the 1,843-line `jit.rs`) and `kagari-bytecode/src/native/*` (including Win64 `bundle.rs`) into the native/codegen layer (`kagari-codegen` or a dedicated `kagari-native-ir`).
2. **Make `kagari-bytecode::verify` pure & immutable:** Move link-time optimizations (`verify/{groups,iteration,frame,receiver,tail}`) out of `VerifiedCompactProgram::prepare_for_link` into an explicit post-verification lowering step; replace `Option<&Operands>` patch conditionals with a read-only catalog overlay trait and unify patch/artifact source validation.
3. **Simplify `MirFunction` & `kagari-codegen` IR:**
   - Replace 4x slot typing in `MirFunction` with single indexed `LocalDecl`/`TempDecl` tables, bundle `BasicBlock` stmt+span+scope, add canonical `Terminator::Switch`, and lower `RangeBound` directly instead of disguising it as `CallTarget::Native`.
   - Add read-only `Visit` in `kagari-codegen` (`values.rs`) to stop deep-cloning instructions; separate budget fallback from `BackendDiagnosticKind::UnsupportedFunction`; preserve `Guards` in AOT and JIT `general` entries; unify JIT eligibility into one explicit gate.

### Wave 2 — Unify Runtime Execution, Publication & Public API
1. **One unboxed aggregate frame model:** Unify `body.values` and `body.boundary` (or confine unboxed component windows to JIT while keeping the interpreter on canonical Compact slots), eliminating box-then-unpack tier crossings and dual `CallFrame::retire` logic.
2. **Eliminate `Vec<CallFrame>` spare-capacity punning & fix publication locking:** Give pending JIT return sites a dedicated typed `Vec<u32>` (removing unsafe buffer punning in `direct::publish`), unify `code.rs::install` and `code/patch.rs::link_change`, split `BodyIndex` into distinct newtypes, and hold one installation-writer mutex across `StagedProgram` + `Tiered` publication.
3. **Fix memory/API boundaries:** Use `heap.scoped` (`HandleScope`) for temporary DTO/tuple roots instead of `RootSlab`; route `DebugPoint`/`ParkedChain` watch packing through `charge()`+`poll_heap()`; move `Result::Err` inspection out of `api/runtime/entry.rs` into `vm/aggregate.rs`; collapse `DtoRoot<T>`/`StringRoot` into `Root<T>`, unify `Parameter`/`ValueType` into `CallParameters`/`CallResult`, consolidate the 6 callback and 4 DTO registration paths, and extract `vm/dto/` to top-level `src/dto/`.
