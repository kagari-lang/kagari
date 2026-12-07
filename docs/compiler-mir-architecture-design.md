# Compiler, MIR, and Bytecode Architecture Design (`MC01`–`MC03`)

> **Status:** Architectural design proposal, aligned with
> [Sema Engine Redesign (`SE01`–`SE04`)](sema-engine-redesign-plan.md),
> [Runtime Execution Architecture (`RE00`–`RE04`)](runtime-execution-architecture-design.md),
> and [Parallel Compilation Design](parallel-compilation-design.md). No code
> changes are authorized until phases are explicitly activated.

## 1. Current-State Diagnosis: Why the Middle/Backend Costs ~126k Lines

Measured raw line counts across the middle-end and backend crates (including
in-crate unit tests) on branch `design/hir-native-model`:

| Crate | Files | Raw Lines | Largest Internal Buckets |
| --- | ---: | ---: | --- |
| `kagari-compiler` | 144 | 40,470 | `source/lower` (12.2k / 52 files), `source/program` (1.9k), `source/elaborate` (1.8k), `bytecode` (2.1k), tests (18.7k) |
| `kagari-mir` | 53 | 13,163 | `verify` (3.0k), `program` + `updates` (3.5k), `codec/wire` (1.7k), `passes` (0.9k) |
| `kagari-bytecode` | 98 | 30,064 | `artifact/wire` (4.6k), `verifier` (3.0k), `disassembly` (2.4k), `program` + `updates` (3.0k), `trait_bounds` (1.2k), `access` (1.1k) |
| `kagari-exec` | 191 | 41,614 | `exec_types` + `named` + `proofs` (7.2k), `declarations` (5.7k), `updates` (4.3k), `call_contracts` (2.3k) |
| `kagari-codegen-cranelift` | 5 | 1,055 | Straight-line scalar subset only |

Six structural root causes drive both this codebase footprint and slow
compile/execution paths:

1. **Shared-generic execution & symbolic witness/proof transport (~30–40%
   complexity multiplier across all 4 crates):** Supporting erased/shared
   generic bodies alongside monomorphization forced `SharedCall` (32 files),
   `CallTarget::Shared` (49 files), symbolic `OperationWitness` variants
   (`SharedMethod`, `SharedAdapter`, `Forward`), `ConstructionWitness` (32
   files), `ConstructionTarget::Bound` (10 files), `TypeNormalization`
   (`instances/shared.rs`, retired in `RE00`),
   shared-bound proofs in `kagari-bytecode/src/trait_bounds/` (1.2k lines) and
   `kagari-exec/src/exec_types/proofs/` (1.9k lines), and
   `kagari-exec/src/call_contracts/` (2.3k lines). Once prerequisite **`RE00`**
   (object-safe non-generic dynamic interfaces + full compile-time
   monomorphization) lands, every function, layout, and vtable reaching MIR and
   `.kbc` is 100% concrete — retiring all symbolic/shared machinery while
   retaining verified concrete `NativeCallableApplication` bindings on
   `NativeImport::callables` (for `[MyType]::eq`, `Sum`/`Product`, etc.).
2. **1:1 MIR ↔ Bytecode mirroring, transitional `PortableMir` wire codec, and
   redundant candidate/pass verification:**
   [kagari-mir/src/instruction.rs](../crates/kagari-mir/src/instruction.rs) and
   [kagari-bytecode/src/instruction.rs](../crates/kagari-bytecode/src/instruction.rs)
   mirror nearly identical enum variants, two full wire codecs
   (`kagari-mir/src/codec/wire` is 1.7k lines serving `NativeInputExport::PortableMir`
   so source-free `.kbc` artifacts can re-decode MIR, re-lower to bytecode, and
   byte-compare before Cranelift JIT), two ~3k-line dataflow verifiers, and
   two `program/updates` engines. Worse, a single compilation in
   [candidate.rs](../crates/kagari-compiler/src/source/program/candidate.rs#L51-L115)
   and [passes.rs](../crates/kagari-mir/src/passes.rs#L70-L79) runs `verify_mir`
   in `prepare_modules` (immediately discarding the seal via
   `into_unverified()` before `update_records::optimize` calls `verify_mir`
   again), runs analysis refreshes inside `optimize()` for `dead::find`, runs
   `verify_program` (producing `FunctionAnalysis` consumed by `bytecode.rs`),
   and repeats the entire candidate cycle whenever `candidate::expand` emits a
   new batch.
3. **Flat non-SSA `locals + temps` MIR with coarse physical types:**
   `MirFunction` stores flat `locals` and `temps` where every local access emits
   `LoadLocal` / `StoreLocal`. Every optimization pass must reconstruct
   `definitions` / `uses` maps from scratch
   ([transfers.rs](../crates/kagari-compiler/src/bytecode/placement/transfers.rs#L18-L32)
   runs `collect_roles` **four times** per function) and stays trapped inside
   single basic blocks. Because `MirValue` carries only coarse physical
   `ValueType` (`I32`/`I64`/`HeapObject`), functions attach a separate
   `SemanticSlots` `HashMap<usize, Ty>` and run a dedicated
   [`project_scalar_facts`](../crates/kagari-compiler/src/bytecode/placement.rs#L27-L74)
   workaround to recover narrow widths (`i8`/`i16`/`u32`). Meanwhile,
   [constants.rs](../crates/kagari-mir/src/passes/constants.rs#L35-L40) wipes
   the entire basic block's constant map on every `Call`, even for immutable
   local temporaries.
4. **Optimization off by default and split awkwardly across MIR vs. scalar-only
   bytecode placement:**
   [`MirLoweringOptions::default()`](../crates/kagari-compiler/src/source/lower/instances.rs#L94)
   sets `optimization: None`. Historical `BO01–BO19` passes in
   [placement.rs](../crates/kagari-compiler/src/bytecode/placement.rs),
   [selection.rs](../crates/kagari-compiler/src/bytecode/placement/selection.rs),
   and [tail.rs](../crates/kagari-compiler/src/bytecode/tail.rs) are gated to
   `scalar(ty)` only: any function containing even a single reference local or
   temp disables self-tail-call optimization and retains uncoalesced
   `LoadLocal`/`Move` transfers. Slot counts grow linearly (`locals + temps`)
   with zero slot reuse, inflating frame sizes and `FutureObj::saved_slots`.
   [dead.rs](../crates/kagari-mir/src/passes/dead.rs#L10) deliberately refuses
   to remove dead basic blocks to preserve retired execution charge points,
   while `selection.rs` bakes interpreter micro-fusions (`BinaryOperands`,
   `PredicateBranch`) into legacy `.kbc` — overlapping directly with runtime
   `PreparedFunc`.
5. **Fixed-point candidate rebuild loop obstructing parallel compilation:**
   [program.rs](../crates/kagari-compiler/src/source/program.rs#L142-L160) runs
   `loop { scheduler.close(); candidate::build(); candidate::expand(); }` —
   building, optimizing, and verifying an entire `VerifiedMirProgram` only to
   discover missing retained update demands and rebuild from scratch. This
   fights the per-function Stage 7 fork-join model in
   [parallel-compilation-design.md](parallel-compilation-design.md).
6. **Over-coupled hot-reload evidence and intermediate `CheckedBody` layer:**
   `kagari-exec/src/updates` (4.3k lines), `kagari-mir/src/program/updates`
   (1.0k), and `kagari-bytecode/src/program/updates` (1.2k) carry canonical
   pre-/post-optimization evidence and non-executable placeholders
   (`RuntimeHelper::DynamicCall`), while
   [elaborate](../crates/kagari-compiler/src/source/elaborate.rs) (1.8k) expands
   an intermediate tree carrying uninstantiated generic binders that `lower/`
   (12.2k) immediately re-traverses with `TypeSubstitution` and `CatalogView`.

---

## 2. Design Principles, Primary References, and End-to-End Scenario

### Core Principles

1. **Concrete-only IR & bytecode post-`RE00`:** Zero generic binders, zero
   runtime witness/proof tables, zero `SharedCall` / `ConstructionTarget::Bound`
   below `kagari-compiler`'s monomorphization collector.
2. **Eliminate 1:1 IR mirroring:** `kagari-mir` is an **in-memory** compiler
   SSA IR (zero wire codec); `.kbc` (`kagari-bytecode`) is the **sole**
   portable serialized artifact.
3. **Compile-time register allocation & fusion, load-time O(N) validate & link:**
   Run Two-Pool Linear Scan Register Allocation (LSRA), call-window coalescing,
   and `O(N)` peephole fusion **once at compile time** when emitting `.kbc`
   (versioned with an explicit `ISA_VERSION` header; Debug builds may disable
   peephole fusion for single-step & local inspection).
   `ProgramImage` loading performs single-pass `O(N)` validation + direct
   index/offset/native/string linking for all synchronous functions, and
   independently derives `PreparedFunc::park_liveness` **only** for `is_async`
   functions containing `Await` — zero duplicate LSRA/fusion at load time,
   100% GC safety on untrusted `.kbc`, sub-millisecond reload latency, and
   3–5× smaller `.kbc` blobs.
4. **Interpreter-first, Cranelift-aligned SSA:** In a pure bytecode interpreter,
   every eliminated dynamic instruction saves a full ~3–8 ns dispatch cycle and
   every eliminated call saves ~15–30 ns. Block-Parameter SSA unlocks the
   function-local interpreter passes (`mem2reg`, SCCP, CFG cleanup/`Switch`,
   sound CSE & non-escaping constructor forwarding, pure non-trapping LICM,
   counted `while` loops, scalar TCO in `MC02` → full-type TCO in `MC03`/`RE01`)
   while remaining aligned with Cranelift CLIF for future JIT/AOT compilation.
   `StrConcatN` fusion belongs to `MC03`; call rewrites are a separate
   [`MC03`/`RE03` design](#65-deferred-call-rewrites-mc03re03).
5. **Once-only incremental demand closure for zero-lock Stage B parallelism:**
   Lower each discovered concrete body once, close current and cumulative
   retained demands, and freeze the linked products before candidate assembly
   so optimization and emission can fan out cleanly per function.

### Primary References and Differing Assumptions

| Reference | Mechanism Adopted | Kagari Assumptions That Differ |
| --- | --- | --- |
| [rustc `rustc_monomorphize::collector`](https://github.com/rust-lang/rust/blob/5f4effd57950/compiler/rustc_monomorphize/src/collector.rs) | Rooted worklist discovering concrete uses from `instance_mir` before code generation. | Kagari owns specialization and reachability in body lowering itself. MC01 closes over each newly lowered body's edges before linked assembly rather than introducing a second pre-MIR representation. Reload also seeds cumulative published demands and checks dynamic slots against the current implementations, including newly added receivers. |
| Cranelift CLIF / MLIR / Swift SIL | **Block-Parameter SSA** (`Jump(bb, [args])`, typed block params, no fragile `Phi` nodes) and `mem2reg` promotion of non-captured locals. | Kagari's captured mutable locals are already boxed into heap `Cell`s by HIR/sema, so `mem2reg` needs no escape analysis. Kagari checked integer arithmetic (`+`, `-`, `*`, `/`, `%`) can **trap**, constraining LICM and DCE order. |
| Poletto & Sarkar / Wimmer & Franz LSRA | Single backward liveness pass + `O(N log N)` Linear Scan register allocation with interval coalescing hints. | Kagari's VM enforces a **signature-fixed Dual-Bank frame ABI** (`refs`: `[0..ref_param_count) \| [ref_param_count..total_refs)` and `scalars`: `[0..scalar_param_count) \| [scalar_param_count..total_scalars)`), so LSRA runs two strictly disjoint pools (`ref` vs. `scalar`) with independent top-of-bank outgoing call windows — enabling simultaneous zero-copy overlapping call windows for both reference and scalar arguments while keeping GC root scanning a single `[0..ref_top)` slice with zero stack maps. |
| Lua 5.4 / Luau & WebAssembly validation | Compile-time register allocation, compact 4-byte bytecode instructions (with inline 2-word branch/call extensions), and single-pass `O(N)` linear load-time validation without iterative dataflow solvers. | Kagari bytecode carries exact cold `FuncDebugInfo` for traps/lazy `ErrorOriginTable` traces plus hot-reloadable logical call slots relocated at link time; `PreparedFunc::park_liveness` is never trusted from untrusted `.kbc` and is instead derived independently by the verifier only for `is_async` functions. |

### Concrete Scenario: Old Pipeline vs. New Pipeline

Consider a typical game-server hot loop in module `game::combat`:

```text
pub fn total_damage(targets: [Unit], level: i32, tag: String) -> i32 {
    var acc: i32 = 0;
    var i: u64 = 0u64;
    while i < targets.len() {
        val u = targets[i];
        val label = tag + ":" + u.name; // suppose logged conditionally or used
        val bonus = u.bonus_opt.unwrap_or(level); // ordinary call in MC02
        acc += u.base_atk + bonus;
        i += 1u64;
    }
    acc
}
```

- **Old pipeline (`kagari-compiler` + non-SSA MIR + scalar `placement`):**
  1. `MirLoweringOptions::default()` skips MIR optimization (`optimization: None`);
     even if enabled, `Option::unwrap_or` pays a call frame and its receiver
     uses the boxed `Option` ABI.
  2. `targets.len()` is re-called every iteration (not hoisted even when
     `targets` is not mutated in the loop).
  3. `u` and `label` are `HeapObject` references, so scalar-only `placement.rs`
     skips them: `LoadLocal` / `StoreLocal` / `Move` remain uncoalesced, and
     temp slots grow linearly without reuse.
  4. `tag + ":" + u.name` emits two binary string-concat calls (2 heap
     `StringObj` allocations per iteration).
  5. Counted `while` loops emit separate `LoadConst(1)`, `Add`, `CmpLt`,
     `Branch`, and `Jump` instructions; `prepare_modules` + `optimize` +
     `verify_program` + `verify_module` ran 4–6 verification passes prior to
     `MC01`.
- **New pipeline (`MC01`–`MC03` → `RE01`–`RE04`):**
  1. **Incremental demand closure (`MC01`):** Lowers each body once and
     freezes before single-pass candidate assembly.
  2. **Block-Param SSA MIR (`MC02`, target design):**
     - SSA carries the loop/join values that do not require a debugger home.
       Named bindings retain their homes unless equivalent debug locations and
       GC liveness are available.
     - `u.bonus_opt.unwrap_or(level)` remains an ordinary call on a boxed
       `Option`; `MC02` neither inlines it nor forwards projections through it.
       In contrast, a `MakeEnum` whose only uses are proven variant tests and
       payload reads in that same function can become allocation-free under the
       narrow elision rule. Even a freshly constructed receiver passed to
       `unwrap_or` is outside that rule. Sealed inlining belongs to
       [`MC03`/`RE03`](#65-deferred-call-rewrites-mc03re03); reloadable user
       named calls continue to select the current body.
     - Loop rotation and LICM do not move a trap ahead of a side effect. The
       initial LICM implementation does not hoist strings or method calls.
     - Legacy `while` rotation keeps its existing lowering. Dedicated counted
       loop recognition belongs with the compact emitter that consumes it.
  3. **Compile-time `.kbc` emitter (`MC03`):**
     - **Two-Pool Dual-Bank LSRA** packs all ref locals into `refs[ref_param_count .. total_refs)`
       and all scalar locals into `scalars[scalar_param_count .. total_scalars)`
       with slot reuse and disjoint outgoing call windows (shrinking the frame
       from ~25+ uncoalesced slots to ~3 ref + ~5 scalar slots, well below 256).
     - **O(N) Peephole Fusion** collapses immediate arithmetic and the loop
       tail into one two-word `ForLoopI32`/`ForLoopI64` instruction. Planned
       `StrConcatN(3)` can fuse `tag + ":" + u.name` without changing legacy
       bytecode.
  4. **Runtime load time (`RE03`):** Single-pass `O(N)` `.kbc` validation +
     direct `FieldId`→offset / `String`→`StringLiteralPool` relocation — zero
     register reallocation, zero re-optimization, sub-millisecond load.

---

## 3. Three-Layer Orthogonal Pipeline and Responsibility Matrix

```text
Frozen Sema (CheckedProgram / SE01-SE04)
  │
  ▼  [Stage A: Incremental Concrete Monomorphization — Serial, Deterministic]
  │  Lower each discovered body once; close current and cumulative retained demands
  │  Output = frozen lowered products (per-module IDs in MC01; global IDs in MC03)
  │
  ▼  [Stage B: One Linked Candidate & Optimization — kagari-mir (In-Memory Only)]
  │  1. Assemble, optimize and independently verify the frozen products
  │  2. MC02: Block-Parameter SSA, mem2reg, SCCP, CFG cleanup, path-safe load forwarding
  │  3. MC02: Local constructor projections, loop rotation / pure LICM, global DCE
  │  4. MC03/RE03 only: Call rewrites after verified publication and admission contracts
  │
  ├──▶ [Backend A: .kbc Emitter (Primary Path) — kagari-compiler → kagari-bytecode]
  │      Two-Pool Dual-Bank LSRA (refs + scalars ABI + dual call-window coalescing)
  │      + Single-Pass O(N) Peephole Fusion → Compact .kbc (~108 CompactOp(u32) + inline 2-word Call/Branch)
  │      │
  │      ▼  [Runtime Load Time — kagari-bytecode + kagari-runtime]
  │      Single-Pass O(N) Verifier (+ async-only park_liveness derivation) + Direct Linking
  │      → Immutable Send+Sync ProgramImage (ready to execute)
  │
  └──▶ [Backend B: Native JIT/AOT (Future Hot Functions) — kagari-codegen-cranelift]
         Consumes Block-Param SSA MIR directly (1:1 isomorphic with CLIF),
         or lifts compact .kbc via cranelift_frontend::Variable for source-free JIT
```

### Single-Owner Responsibility Matrix (Zero Overlap)

| Layer | Owning Crate(s) | Sole Responsibility | Explicitly Excluded |
| --- | --- | --- | --- |
| **Frontend & Sema** | `kagari-syntax`, `kagari-hir`, `kagari-sema` (`SE01–SE04`) | Parsing, name resolution, type inference, trait solving, diagnostics. | Monomorphization, IR lowering, runtime layouts. |
| **Concrete Lowering & Demand Closure** | `kagari-compiler` (Stage A) | Once-only incremental body lowering and executable-demand closure from existing roots and cumulative published reload history. Freeze after lowering and before candidate assembly; retain per-module numbering in MC01 and promote global IDs in MC03. | Duplicate pre-MIR recipes, candidate rebuild loops, shared-generic witnesses, and open executable layout slots (cold verified declaration schemas remain for checked Host/Native application). |
| **Compiler IR & Passes** | `kagari-mir` (in-memory only) | Concrete semantic-typed Block-Parameter SSA (`MirTy` on every `ValueId`, separated from `MC03`/`RE01` physical ABI niches) and function-local optimizations (`mem2reg`, SCCP, CFG/`Switch`, path-safe CSE/load & non-escaping constructor forwarding, loop rotation + pure non-trapping LICM, DCE). Deferred call rewrites consume verified publication/admission facts on the `MC03`/`RE03` path, not local MIR authority. | Wire codec (`PortableMir` and `kagari-mir::codec` explicitly retired in `MC01`), reloadable user named-call inlining, shared generics, register allocation, throwaway redundant verification. |
| **Bytecode Emission** | `kagari-compiler` (Stage B emitter) | Two-Pool Dual-Bank LSRA (`refs` + `scalars` signature-fixed prefixes & outgoing windows), SSA parallel-copy resolution, dual call-window coalescing, single-pass `O(N)` peephole fusion → compact `.kbc` (versioned by `ISA_VERSION`). | Cross-block semantic analysis, scalar-only legacy `placement.rs` / `transfers.rs` / `selection.rs`, serializing untrusted `park_liveness` masks. |
| **Portable Artifact & Validation** | `kagari-bytecode` | Compact `.kbc` wire format (and post-`RE04` modular `.kbc` archive), disassembly, **single-pass `O(N)` structural & segment-type verifier**, and independent load-time `park_liveness` derivation for `is_async` functions only. | Iterative fixpoint dataflow solver on sync functions, `trait_bounds` proof verifier, `SharedCall` / `OperationWitness`. |
| **Runtime Load & Execute** | `kagari-runtime` (`RE01–RE04`) | `O(N)` relocation/linking (`FuncId`, field offsets, `VTable`, `NativeEntry`, `StringLiteralPool`) into `ProgramImage` + `CompactOp(u32)` interpreter loop. | Redoing LSRA, liveness analysis, or peephole fusion at load time. |
| **Native Codegen** | `kagari-codegen-cranelift` | Heavy machine-code passes (SSA GVN, array BCE, native regalloc, SIMD) for hot functions / AOT. | Intruding on interpreter hot paths or `.kbc` design. |

---

## 4. Stage A — Incremental Concrete Monomorphization and Freeze (`MC01`)

[Source program lowering](../crates/kagari-compiler/src/source/program.rs)
reaches a worklist fixed point over newly lowered products before building a
linked candidate. Body emission owns specialization reachability: in
`finish(callback(), late(Payload { value: 7 }))`, a specialization where
`callback()` returns `!` does not lower `late` or `Payload`. Planning consumes the
reachable executable edges rather than rediscovering them from unlowered facts.

1. **Deterministic seed set (preserving existing compilation roots):**
   - Existing module/program compilation roots (including exported `pub` items,
     entrypoints, private/test roots preserved by the current scheduler, and
     concrete types appearing in exported and `NativeImport` signatures) —
     `MC01` does **not** narrow existing private roots.
   - Preserve existing static-initializer roots (all admitted module statics
     reserved by the current planner — `MC01` does not shrink static roots).
   - On hot reload: the installation's **cumulative published `RetainedDemands`
     history** (accumulated across prior successful publications in
     `crates/kagari-runtime/src/reload/updates.rs`, independent of whether
     historical closures/objects are still live on heap) plus dynamic interface
     slot coverage across surviving v1 and newly added v2 implementations.
2. **Demand closure over lowered products:**
   - Drain requests through the existing module scheduler and keep emitted bodies.
     The delta scanner discovers calls, concrete bridges, layouts/vtables and
     native uses; newly lowered bodies also supply small update-edge summaries,
     without canonical instruction encoding. The bounded demand walker examines
     those summaries alongside publication history and can queue missing current
     products. It does not ask for historical code to be generated again.
   - **Closed executable layouts (preserving cold Host/Native declaration
     schemas):** Frame slots and executable enum instructions reference **only**
     concrete closed layouts. Verified cold declaration-owned generic
     `EnumLayout` blueprints (e.g., `Option<T>`, `Result<T, E>`, `Choice<T>`)
     remain strictly as cold metadata for checked source-free Host/Native
     `prepare_enum_layout` requests (which a static collector cannot predict)
     until/unless the public Host construction contract is explicitly narrowed.
   - Enforce existing root sets, deterministic compile budgets
     (`max_generic_instances`, `max_instructions`, `max_type_nodes`,
     `max_type_depth`), and `CancellationToken` checks in canonical order.
   - On hot reload, distinguish **current targets & layout requirements**
     (`Direct`, `Interface`, `Native`, `Operation`, `Construction`, `Layout`)
     from **historical bodies (`CallRequirement::RetainedBody`)**: fail fast
     before candidate assembly when any required current target or layout cannot
     be satisfied by v2. Follow `RetainedBody` using exact body evidence, including
     preserved v1 closure/resume edges when no v2 body replaces them. Provisional
     summaries never become publication evidence.
3. **Freeze after body lowering, before linked assembly:**
   - In `MC01`, consume the scheduler and move its products, preserving ordinary
     module-local IDs and appending bridge IDs at the end. Assemble and optimize
     once, independently verify the linked executable, and check retained
     coverage on the actual verified products. There is no rebuild fallback.
   - In `MC03` (alongside `.kbc` v2), promote to final global dense `FuncId`,
     `LayoutId`, `VTableId`, `StaticId` and `NativeImportId` indices. Later
     [parallel compilation](parallel-compilation-design.md) must preserve
     deterministic output; it does not prescribe a pre-MIR recipe for MC01.
4. **Deferred convergence in `MC02`/`RE04` (NOT part of `MC01`):**
   - **In `MC02`:** Re-evaluate `kagari-compiler/src/source/elaborate`
     (`CheckedBody`, 1.8k lines) when lowering directly into Block-Param SSA
     (retaining only thin desugaring for `for`, `?`, compound assignment, and
     string interpolation).
   - **In `RE04`:** Once `.kbc` v2 and the zero-`RefCell` kernel replace legacy
     runtime/update machinery, slim `kagari-exec` (30.3k → ~3–5k pure concrete
     POD contracts, retaining verified concrete `NativeCallableApplication`
     bindings) and collapse hot-reload compilation input to
     `BaselineAnchor`, `RetainedDemandSet`, and `PublicAbiFingerprint` +
     `StaticContract`.

---

## 5. `kagari-mir` — In-Memory Concrete Block-Parameter SSA & Optimization Suite (`MC02`)

### 5.1 IR Representation (In-Memory Only — Semantic Types Separated from Physical ABI)

Because `MC01` explicitly retires the transitional `PortableMir` artifact
contract and `crates/kagari-mir/src/codec/` (1,658 lines — Route A, Rhythm 1),
`MC02` redesigns `kagari-mir` as a lean, strictly in-memory Block-Parameter SSA
IR with zero wire-codec rewrite burden (and `MC03` restores source-free `.kbc`
JIT by lifting `.kbc` v2 directly into Cranelift).

**Key separation in `MC02`:**
- **Exact concrete semantic types on every SSA value:** `MirTy` preserves full
  applied type identity (exact scalar widths `I8..U64`/`F32`/`F64`, plus
  interned/applied `Struct`, `Enum`, and `Interface` types carrying all type
  arguments and associated outputs — never collapsing distinct interface
  applications such as `Iterator<Item = i32>` vs. `Iterator<Item = String>` to
  a bare `TraitId`).
- **Physical layouts belong to the backend emitter (`MC03`/`RE01`), NOT `MC02`
  SSA:** Unboxed `OptionScalar32` / null-pointer `OptionRef` niches and
  Dual-Bank ref-slot clearing take effect in `MC03` `.kbc` v2 + `RE01` new VM.
  While targeting the existing runtime through `legacy_bridge` in `MC02`,
  escaping `Option` values continue using normal boxed `Option` ABI, Typed Path
  Mutation ops (`ReadPath`, `SetPath`, `ModifyPath`, `MakePathView`, `PathRef`)
  remain intact, and self-tail-call keeps existing scalar semantics.

[`MirFunction`](../crates/kagari-mir/src/function.rs) keeps the concrete `Ty`
facts by slot and a sparse carrier tag for cells. `MirTy<'a>` is the exact
borrowed view: `Value(&'a Ty)` or `Cell(&'a Ty)`. Source lowering provides the
facts at value creation, including generated adapters. For example, an `i8`
and an `i32` both have the legacy `I32` representation but cannot feed the
same typed block parameter; a `Cell<i8>` carries a heap handle while its
payload remains an `i8`. A Host path view has its ordinary Host type and
separate provenance for retention checks. The `.kbc` v1 frame projection does
not serialize a new MIR type table or carrier tag.

`BasicBlock::parameters` define SSA values; `edge_arguments` are indexed by
successor ordinal, not destination ID. Thus even two arms to the same block
can carry different values. `Return`, `Jump`, `Branch`, and `Unreachable` are
unchanged terminator kinds; no `Switch` is needed for the legacy emitter.
Function parameters still enter their ABI/debug homes, not CFG block
parameters. The compact type/slot encoding in §6 is a separate `MC03` concern.

**Verification, debug-variable & evidence discipline:**
- **Mandatory debug local-variable fidelity:** Named debug locals must remain
  invisible before assignment, readable by name after assignment, rooted in
  debug snapshots, and live across `await` when debug-active — spans alone are
  insufficient. `MC02` retains those named slots, including for observers
  attached after an execution was parked; it does not change their locations.
- Gate only redundant **internal pass-to-pass** structural checks behind
  `#[cfg(debug_assertions)]` / tests / strict audit mode. The final
  `VerifiedMirProgram` handed to `legacy_bridge` (bytecode) and Cranelift is
  **always verified unconditionally** (dominance, block-param arity/types,
  exact semantic types, terminators).
- Preserve exact update-evidence separation: installation history
  (`RetainedDemands`) is imported during demand planning; `updates::build`
  captures the **current candidate's pre-optimization evidence** (bodies,
  static initializer recipes, classifications), and `updates::refresh` refreshes
  post-optimization actual evidence over the **unchanged** lowered-body
  inventory (optimizations never delete lowered bodies, change their
  `ConcreteFunctionIdentity`, delete the last `MakeClosure`/`MakeFuture`
  construction site of a lowered body or relocate its lexical owner, or
  re-enter the scheduler).

### 5.2 Pure-Interpreter High-ROI Optimization Pipeline (`MC02` Slice 2)

See the [backend plan](backend-implementation-plan.md#mc02-implementation-and-local-evidence)
for the measured results and local scope. Each pass must run in `O(N)` or
`O(N log N)` per function and respect `CancellationToken`, bounded work limits,
and the **frozen-inventory invariant** (no deleted function bodies, no changed
identities, no new targets/layouts outside the frozen candidate).

1. **`mem2reg` (SSA normalization, also at `None`):**
   - Promote eligible scalar and reference scratch homes with proven definite
     assignment, pruned dominance-frontier placement, and dominator-tree
     renaming. For a scratch home written differently in two arms and read at
     their join, each edge passes its last value; the join's parameter replaces
     the read. Direct SSA lowering already constructs ordinary joins without
     scratch homes.
   - Keep named/debug and ABI parameter homes, cell carriers, and Host handle
     homes. A local slot's address is not exposed by MIR; transferring a
     reference does not promote the referenced object or bypass alias rules.
     Debug metadata and GC liveness remain authoritative across `await`.
2. **SCCP (Sparse Conditional Constant Propagation):**
   - Global Wegman-Zadeck sparse worklist over SSA def-use edges and reachable
     CFG edges.
   - Folds constants across basic blocks and loops, eliminates dead conditional
     branches, and **never** loses immutable SSA constants across `Call`s.
   - **Checked-arithmetic trap rule (legacy ISA safe):** On the legacy bytecode
     target (which has no typed-reason `Trap` terminator), retain the original
     checked op for reachable overflowing/div-by-zero constant expressions so
     runtime traps occur with the identical error kind and span (never silently
     wrap, delete, or fold a reachable trap into `Unreachable`).
3. **CFG Simplification (& Optional MIR `Switch`):**
   - Prune unreachable blocks (now safe after retiring execution charge points).
   - Thread synthetic `Jump → Jump` chains by composing arguments; merge
     synthetic jumps to single-incoming blocks where source observations and
     loop boundaries are preserved. SCCP simplifies constant branches.
   - Jump-table dispatch is part of `MC03` `.kbc` v2, not the legacy bridge.
4. **Sound CSE, Path-Safe Load Forwarding & Non-Escaping Constructor-Projection
   Forwarding:**
   - **Dominator-tree scoped CSE applies strictly to pure, immutable SSA
     values:** bit-exact scalar literals and selected non-trapping scalar
     comparisons and float operations. Heap reads use a separate proof.
   - **Mutable load forwarding (`GetField` on mutable fields / `ArrayGet`)**
     MUST NOT use naive dominator-tree scoping across CFG joins: in a diamond
     CFG where `bb0` reads `obj.f`, only `bb1` writes `alias.f`, and `bb2` does
     not write, `bb3`'s immediate dominator is still `bb0` even though `obj.f`
     changed on the `bb1 → bb3` path. Restrict mutable load forwarding to
     **basic-block-local** regions (invalidated by any `Call`, `Await`,
     `WriteCell`, `ReadPath`/`SetPath`/`ModifyPath`, or type-compatible
     `SetField` / `ArraySet`) or a proven cross-path availability/kill
     analysis.
   - **Function-local non-escaping constructor projection:** General heap
     allocations stay effectful (`allocates` / `may_trap`). The dedicated
     elision rule applies only when a `MakeEnum` feeds proven enum variant
     tests/payload reads or an unmutated `MakeStruct` feeds proven field reads
     in the same function, with no barrier invalidating the proof and no uses
     remaining after forwarding. Constructor and projection checks must be
     proven redundant or preserved. Removing that allocation may avoid resource
     exhaustion, but all other effects and traps remain intact and escaping
     `Option` values still use the boxed ABI. No proof crosses a call or
     substitutes a call, including `Option::unwrap_or`. The initial proof can
     follow single-incoming variant edges, but stops at joins and memory
     barriers. It declines failure-origin constructors and payload checks it
     cannot discharge. Direct `Some`, `Ok`, and struct field witnesses each
     eliminate one managed allocation.
5. **Loop Rotation & Pure Non-Trapping LICM (First Batch):**
   - Rotate natural loops so the loop test sits at the back-edge.
   - The first batch hoists nonallocating scalar literals from synthetic
     source points to an existing, unique preheader in the same lexical scope.
     String loads, statics, fields, and length operations are not hoisted.
   - Hoisting trap-capable checked arithmetic is excluded from the first batch
     and requires dedicated trap-order gating if added later.
6. **Legacy Selection & Self-Tail-Call Semantics:**
   - Retain existing loop rotation for counted `while` programs. Match counted
     induction at the `MC03` `ForLoopI32`/`ForLoopI64` emitter, its first
     dedicated consumer; no legacy placeholder opcode is needed.
   - Defer `StrConcatN` string-concat fusion to `MC03` (when `.kbc` v2 can
     directly validate and execute `StrConcatN`, avoiding temporary legacy
     `.kbc` v1 ISA extensions).
   - In `MC02`, preserve existing scalar self-tail-call semantics (reusing the
     frame only when ordinary call selection resolves to the currently
     executing body, falling back otherwise). Full reference-bearing
     `TailCallSelf` lands with `MC03`/`RE01`'s Dual-Bank frame ref-slot
     clearing.
7. **Global Worklist DCE:**
   - Mark all side-effecting / trap-capable / terminator roots live and propagate
     backwards through SSA def-use edges and block-parameter arguments; compact
     dead instructions and unused block parameters in `O(N)` (never deleting
     already-lowered function bodies or changing their identity).

### 5.3 Explicit Non-Goals for the Pure Interpreter Pipeline

`MC02` does not inline sealed calls, devirtualize interface calls, or substitute
native calls with Tier-0 operations. All three move to
[`MC03`/`RE03`](#65-deferred-call-rewrites-mc03re03), not to the legacy bridge.

Do **not** add these to `kagari-mir` for interpreter execution — their compile
cost and complexity outweigh interpreter dispatch gains and belong strictly to
`kagari-codegen-cranelift`:

- Full Global Value Numbering (GVN) / Partial Redundancy Elimination (PRE)
- Interprocedural alias or escape analysis
- Loop unrolling (bloats bytecode, hurts L1 I-cache; `ForLoop*` already solves
  loop-tail overhead)
- Range-analysis array Bounds-Check Elimination (BCE; `ArrayGet` already checks
  `idx < len` in ~1 CPU cycle inside a ~5 ns interpreter dispatch)

---

## 6. Compile-Time `.kbc` Emission & Fast `O(N)` Verifier (`MC03`)

### 6.1 Why Compile-Time LSRA + Fusion Beats Load-Time Preparation

Moving Two-Pool LSRA, call-window coalescing, and `O(N)` peephole fusion from
runtime load time up into **compile-time `.kbc` emission** eliminates an entire
redundant layer:

1. **Zero duplicated logic:** Retires legacy `kagari-compiler/src/bytecode/{placement,transfers,selection,tail}.rs`
   without building a second register allocator/peephole engine inside
   `kagari-runtime`.
2. **3–5× smaller `.kbc` artifacts:** Register reuse + fused instructions encode
   directly into compact 4-byte `CompactOp(u32)` words (with modular symbol
   indices for `FuncId`, `LayoutId`/`FieldIdx`, `VTableId`, `NativeImportId`,
   and constant-pool strings).
3. **Sub-millisecond load & hot-reload latency:** Creating a `ProgramImage` runs
   only a single-pass `O(N)` verifier + direct relocation/linking (patching
   field byte offsets, `active_funcs` slots, `NativeEntry` handles, and
   `StringLiteralPool` pointers — **zero** register reassignment, **zero**
   jump-offset remapping, **zero** liveness recomputation).

### 6.2 Compile-Time Emission Pipeline (`MirFunction` → Compact `.kbc` Function)

1. **Two-Pool Dual-Bank Backward Liveness & Linear Scan Register Allocation (`O(N log N)`):**
   - **Why Dual-Bank (`refs` + `scalars`) instead of a single 4-segment array:**
     Packing `[ref_params | scalar_params | ref_locals | scalar_locals]` into a
     single `Vec<u64>` makes zero-copy overlapping call windows mathematically
     impossible whenever a callee takes mixed `(Ref, Scalar)` arguments or the
     caller holds live scalar locals across the call (placing a `GcPtr` in or
     above the scalar region leaves it unscanned across argument-evaluation
     safepoints, while placing a scalar in the ref region crashes GC Mark).
     Splitting `VmScratch` into `refs: Vec<GcPtr>` and `scalars: Vec<u64>`
     gives **both** banks independent signature-fixed parameter prefixes and
     independent top-of-bank outgoing call windows.
   - **Signature-fixed parameter prefixes (hot-reload invariant):** Fix
     `refs[0 .. ref_param_count)` for reference-bank parameters (`Ref` and
     `OptionRef`) and `scalars[0 .. scalar_param_count)` for scalar-bank
     parameters (including `OptionScalar32`). Body-only hot reloads never
     perturb parameter slots in either bank.
   - **Disjoint local pools & outgoing call windows:** Run two independent LSRA
     instances over body-private SSA live intervals (extended across back-edge
     loop spans):
     - **Ref bank** → locals `refs[ref_param_count .. total_refs)` + outgoing
       call window `refs[total_refs .. total_refs + max_out_refs)` (zeroed once
       on frame entry so outgoing ref args stay safely inside `refs[0..ref_top)`
       across multi-arg evaluation safepoints!).
     - **Scalar bank** → locals `scalars[scalar_param_count .. total_scalars)` +
       outgoing call window `scalars[total_scalars .. total_scalars + max_out_scalars)`.
     GC root scanning reduces to a **single contiguous slice `refs[0..ref_top)`**
     with zero per-PC stack maps, while interval reuse keeps virtually every
     function under 256 registers per bank (avoiding `Op::Wide` and shrinking
     `FutureObj` inline tails).
   - **Dual call-window coalescing hints & inline 2-word `Call*`:** Each `Call*`
     site targets `(r_arg_base, s_arg_base)` at the caller's top-of-bank windows
     (hinting LSRA to materialize argument SSA values directly into those slots
     when intervals do not conflict, falling back to `Move` on conflict) and
     encodes `(r_arg_base, s_arg_base, ret_reg)` + full 24/32-bit target ID in
     an **inline 2-word `CompactOp`** (`pc` and `pc + 1` in the same L1 cache
     line — zero heap `CallSite` side-table indirection on ordinary calls and no
     65,535 `FuncId` monomorphization ceiling).
   - **SSA deconstruction (block-parameter edge copies):** Lower block-parameter
     arguments on CFG edges into parallel-copy moves (breaking swap cycles via
     one reserved scratch register in the respective ref/scalar bank; skipping
     self-moves `r == r`).
   - **Why `park_liveness` is NOT serialized in `.kbc`:** Trusting a
     compiler-emitted `park_liveness` bitmask from an external `.kbc` file would
     be unsound — a tampered or corrupt `.kbc` could omit a live ref bit at an
     `Await`, causing
     [runtime §7](runtime-execution-architecture-design.md#7-async-execution-and-host-scheduling-design-task)'s
     4-step parking protocol to clear a still-live reference. Instead, `.kbc`
     omits `park_liveness` completely, and the load-time verifier derives it
     independently **only** for `is_async` functions containing `Await`.
2. **Single-Pass `O(N)` Peephole Fusion & Inline 2-Word Branch/Loop Encoding (`CompactOp(u32)`):**
   - Linear window pass matching the high-ROI patterns from the
     [~108-opcode ISA blueprint](runtime-execution-architecture-design.md#prepared-isa-blueprint-108-compactopu32-opcodes-and-specialization--fusion-policy):
     - `LoadImmI` + `Add`/`Sub`/`Mul` → `AddI32Imm` / `SubI32Imm` / `MulI32Imm` / `AddI64Imm` / `SubI64Imm`
     - `Cmp*` + `JumpIfTrue`/`False` → **2-word** fused `JumpIfLtI32` / `LeI32` / `EqI32` / `LtI64` / `LeI64` / `EqI64` / `LtF64` / `EqPtr` (+ immediate variants: Word 0 holds `[op | lhs | rhs_or_imm8 | flags]`, Word 1 holds signed `i32` branch offset read inline via `*ip` with zero second dispatch, avoiding 8-bit `±127` branch-offset overflow)
     - `AddImm` + `Cmp` + `JumpBack` → **2-word** `ForLoopI32` / `ForLoopI64` (Word 0 `[op | idx | limit | step_imm8]`, Word 1 signed `i32` back-edge offset)
     - `StrConcatN` & `TailCallSelf` direct emission
   - Guarded by single-use intermediate check and no interior jump target
     splitting the window. (Disabled in Debug builds when single-step statement
     granularity is requested.)
   - Remaps relative jump offsets, `Switch` jump-table targets, and cold
     `FileId`-indexed `FuncDebugInfo` PC → relative source-span entries (zero
     duplicated file-path `String`s per instruction or function) in the same
     `O(N)` pass.

### 6.3 Fast `O(N)` Single-Pass `.kbc` Verifier (~600–800 Lines)

Replacing the current 3,006-line iterative bytecode verifier + 1,244-line
`trait_bounds` verifier with a WebAssembly-style linear validator:

| Check | How It Verifies in `O(1)` per Instruction / `O(N)` per Function |
| --- | --- |
| **Register bounds & GC safety** | Every ref-bank operand/destination MUST lie in `0 .. total_refs + max_out_refs`; every scalar-bank operand/destination MUST lie in `0 .. total_scalars + max_out_scalars`. Because `refs[ref_param_count .. total_refs + max_out_refs)` is zeroed on frame entry (and on `TailCallSelf`), **no uninitialized pointer or integer can ever reach the GC**, eliminating iterative uninitialized-slot dataflow analysis! |
| **Exact type safety** | Compact per-slot concrete type headers `[MirTy; total_refs + max_out_refs]` and `[MirTy; total_scalars + max_out_scalars]` (1–2 bytes/slot, cold metadata discarded after load) let every instruction validate exact operand/result types (`i8` vs `i32`, `OptionScalar32`, `OptionRef`, `Struct(LayoutId)`, `Interface(TraitId)`, `Host(HostTypeId)`) in `O(1)` lookup — zero fixpoint iteration! |
| **Control flow & multi-word boundaries** | Every jump target and `Switch` table target lands on a valid primary instruction boundary (never mid-`Op::Wide` and never on Word 1 of a 2-word `Call*`/`JumpIf*`/`ForLoop*` instruction), within `ops.len()`; last instruction is a terminator (`Return`/`TailCallSelf`/`Jump`/`Trap`). |
| **Calls, fields, layouts, natives** | Static index bounds against module/program tables (`FuncId`, `LayoutId`/`field_idx`, `VTableId`/`method_idx`, `StaticId`, `NativeImportId`, `ConstId`), matching parameter counts and `(r_arg_base, s_arg_base)` window bounds. |
| **`park_liveness` soundness (async only)** | Synchronous functions (zero `Await` ops) do **zero** liveness analysis. For `is_async` functions only, the verifier runs a compact (~40-line) backward ref-liveness pass over the verified `CompactOp` stream to **independently derive** `PreparedFunc::park_liveness` over `0..total_refs` — never trusting serialized masks from untrusted `.kbc` files. |
| **Reload retained-demand coverage** | `SharedProgram::reload` verifies exact concrete coverage of `RetainedDemandSet` across `active_funcs`, `layouts`, constructors, and `vtables` before atomic publication. |

### 6.4 Future Native Backends: Cranelift JIT and LLVM AOT Readiness

Both Cranelift and a future **LLVM AOT** backend (`kagari-codegen-llvm`) plug
directly into Phase 2's concrete Block-Parameter SSA `MirFunction` without
routing through `.kbc` (avoiding LSRA slot reuse and interpreter peephole
fusions):

- **Direct MIR lowering (AOT & source-backed sessions) vs. `.kbc` v2 lifting
  (source-free JIT — Route A):**
  - **Cranelift:** Uses 1:1 Block-Parameter SSA MIR lowering for source-backed
    sessions and `kg build --aot` in `MC02`, and in **`MC03`** adds direct
    source-free lifting from verified `.kbc` v2 via
    `cranelift_frontend::FunctionBuilder` `Variable`s using the cold `[MirTy]`
    bank headers (unfolding the ~4 fused loop/branch opcodes). This makes
    `.kbc` v2 the single verified source of truth for both interpretation and
    source-free JIT, permanently eliminating `PortableMir` and
    `kagari-mir::codec`.
  - **LLVM AOT:** Mechanical Block-Parameter → block-head `phi` translation;
    exact `MirTy` widths (`i8`..`f64`, `bool`, `Ref`) and `Switch` terminators
    directly feed LLVM's checked-overflow intrinsics (`llvm.sadd.with.overflow.*`),
    SROA, GVN, loop vectorization, BCE, and ThinLTO.
- **Four runtime/compiler ABI contracts to keep LLVM AOT clean from day one:**
  1. **Precise GC rooting (non-moving GC advantage):** Because Kagari's GC is
     non-moving (`GcPtr`s never relocate), LLVM AOT can start cleanly with a
     **Shadow Root Stack** inside `VmScratch` (spilling only `Ref` values live
     across GC safepoints — zero overhead on scalar/leaf loops, 100% portable
     across Windows MSVC / Linux / macOS / ARM64 / WASM without `gc.statepoint`
     fragility), while leaving `addrspace(1)` + `gc.statepoint` stackmaps as a
     pure backend-internal upgrade later because `MirTy::uses_ref_bank()` and
     safepoints are already explicit in MIR.
  2. **Trap & error-trace ABI (no C++ exceptions):** Pass `*mut Runtime` as
     implicit arg 0 and propagate traps (`Overflow`, `DivByZero`, OOB,
     `INTERRUPTED`) via return-status / cold `rt.trap_pending` check + cold
     `SiteId -> (func, span)` table, preserving identical `HandleScope` cleanup
     and `ErrorOriginTable` traces across AOT and interpreter frames without
     DWARF/SEH unwinding.
  3. **`async fn` suspension via MIR stackless state machines:** Native AOT
     frames cannot freeze CPU registers directly. A future `kagari-mir`
     stackless coroutine lowering pass transforms `async fn` into
     `fn poll(rt: *mut Runtime, future: *mut FutureObj) -> PollStatus`, storing
     across-`await` live fields in the **exact same inline-tail `FutureObj`
     layout** as the interpreter (and early LLVM AOT milestones can execute
     `async fn` via bytecode fallback before that pass lands).
  4. **Dual call-dispatch mode (`StaticAot` vs. `HotReloadableAot`):**
     - `StaticAot` (final shipped binary, no reload): lowers `CallDirect` to
       direct native `call symbol`, unlocking cross-module LLVM inlining & LTO.
     - `HotReloadableAot` (dev / live-patch servers): lowers `pub`/cross-module
       calls through `ProgramImage::active_funcs[slot]` function pointers (each
       pointing to either an AOT native entry or an interpreter trampoline), so
       a v2 hot-fix compiled to `.kbc` in <1 ms can atomically patch a running
       v1 AOT binary without re-running LLVM.
  - Shared `#[repr(C)]` layouts (`ObjHeader`, `Struct`, `Array`, `VTable`,
    `FutureObj`, `safepoint_flag`) and Tier-1 C-ABI leaf natives remain the
    single ABI contract shared by interpreter, Cranelift, and LLVM AOT.

### 6.5 Deferred Call Rewrites (`MC03`/`RE03`)

These are planned, not enabled in `MC02`. The compact compiler/artifact path in
`MC03` consumes verified facts; `RE03` owns publication and call admission. The
rewrites may be enabled only after both the immutable publication and method
admission contracts are established, including for source-free loading. No
legacy bytecode or old-runtime bridge. See the
[implementation plan](backend-implementation-plan.md#deferred-call-rewrites-mc03re03)
for ownership and acceptance.

- **Sealed-foundation leaf inlining:** Small non-recursive, non-async routines
  (candidate heuristic: `<= 12` MIR instructions or `#[inline]`) such as
  `Option`/`Result` combinators or `Iterator`/`IteratorExt` helpers in
  `core`/`alloc`/`std` are candidates only with a verified immutable body and
  preserved admission and call/observer behavior. Keep the non-inlined path
  for debug builds where needed for single-step and local inspection. Names
  and annotations do not establish immutable publication authority. Reloadable user named calls, including same-module
  `private` calls, are out of scope; guarded inlining or `StaticAot` would need
  a separate contract.
- **Local devirtualization:** `CallInterface` of a known `MakeInterface` may
  avoid a vtable lookup only if the replacement preserves method computation
  and resource admission and selects the current implementation of the checked
  target after reload. Retaining the `MakeInterface` allocation alone does not
  preserve method admission, and proving the target does not authorize deleting
  that allocation.
- **Tier-0 call substitution:** Candidates include `Array::len`/`get`/`set`,
  `String::len`, `Cell::get`/`set`, and checked primitive methods. Substitute
  verified primitive ops only for an authenticated immutable provider and only
  when receiver/argument checks, required call states, cancellation, traps,
  and effects are preserved. Otherwise retain the ordinary call.

---

## 7. Semantic Preservation Contracts and Falsifiable Verification Gates

All optimizations MUST preserve Kagari's observable semantics:
- **Left-to-right once-only evaluation** and exact mutation commit order.
- **Exact checked-arithmetic trap order** (`Overflow`, `DivByZero`, bounds
  traps) and exact `ErrorOriginTable` / `FuncDebugInfo` source attribution.
- **Hot-reload call selection**
  ([module-activation.md](spec/module-activation.md#live-installations-and-call-selection)):
  ordinary reloadable user calls (including same-module `private` helpers that
  may be invoked from retained v1 closures, parked `Future`s, or in-flight
  frames) always select the current implementation. Sealed inlining is a
  deferred compact-path optimization and requires verified immutable
  publication and preserved call admission; package identity is insufficient.
- **Deterministic output:** Identical `.kbc` bytes (SHA-256) and diagnostics
  regardless of `threads = 1` vs. `threads = N`
  ([parallel-compilation-design.md](parallel-compilation-design.md)).

### Falsifiable Gates

1. **Gate 1 — Dual-Layer Differential Semantic Oracle:**
   - **Layer A (`MC01` `f5743e022` vs. `MC02` Slice 1 `OptLevel::None`):** Run
     representative language, stdlib, Host typed-path, trap, async, and reload
     suites on the existing VM (plus native Cranelift verification) to catch
     lowering/`legacy_bridge` discrepancies directly.
   - **Layer B (`MC02 OptLevel::None` vs. `MC02 OptLevel::Release`):** Assert
     bit-identical return values, trap kinds/spans, diagnostic origins,
     completed Host writes, post-suspend/reload call selection, and (when
     scalar TCO elides frames) existing elision markers and origin contracts.
2. **Gate 2 (`MC02`) — Call Selection, Frozen Inventory & Local Allocation Elision:**
   Verify that retained v1 closures or parked `Future`s still select v2 for
   ordinary same-module `private` calls after reload, and that optimization
   preserves the frozen body inventory and capture evidence. Separately measure
   zero allocations for selected function-local, non-escaping
   `MakeEnum`/`MakeStruct` projection witnesses in `Release` against allocating
   `None` controls with the same successful results. Passing enum evidence
   does not prove struct elision, and `Option::unwrap_or` is not an allocation
   witness for this gate. The deferred rewrites have separate
   [`MC03`/`RE03` acceptance](backend-implementation-plan.md#deferred-call-rewrites-mc03re03).
3. **Gate 3 — Trap-Order & Diamond-Alias Negative Tests:** Targeted tests for
   (a) diamond CFG where `bb0` reads `obj.f`, only `bb1` mutates `alias.f`
   (including via readonly-view alias), `bb2` does not write, and join `bb3`
   reads `obj.f` (must observe mutated value, never stale `bb0` cache),
   (b) pure non-trapping LICM never hoisting a trap-capable checked op ahead of
   an earlier side effect or trap, and
   (c) (in `MC03`/`RE01`) ref-bearing `TailCallSelf` re-zeroing ref locals so
   stale refs from previous iterations are never kept alive across GC.
4. **Gate 4 — Untrusted `.kbc` Verifier Fuzzing & Load-Time Benchmark:** Fuzz
   corrupted `.kbc` streams (out-of-segment ref/scalar indices, mid-`Op::Wide`
   jumps, truncated `Switch` tables, malformed `Await` control flow) and verify
   100% safe rejection with zero UB/panics and sound verifier-derived
   `park_liveness` masks; measure `O(N)` linear load-time scaling on sync code.
5. **Gate 5 — Measured Compile-Time & Execution Regression Gates:** Paired
   before/after measurements on cold multi-module compile time (expecting major
   wins from removing 4–6× redundant verification and rebuild loops), `.kbc`
   byte size, and `scripts/benchmark_lua.py` dynamic instruction counts & wall
   time.

---

## 8. Phased Roadmap Integration (`RE00` + `MC01`–`MC03` ↔ `RE01`–`RE04`)

This sequence avoids any throwaway bridge between compiler and runtime:

| Stage | Scope | Retires / Replaces | Primary Unlock |
| --- | --- | --- | --- |
| **`RE00` (Master Prerequisite)** | Whole-trait object-safe dynamic interfaces (`IteratorExt` blanket trait), complete compile-time monomorphization (incl. concrete deduplicated tuple bridges & baseline retained-demand coverage on reload), and retirement of symbolic shared-generic execution. | `SharedCall`, `CallTarget::Shared`, `GenericBody`, `ConstructionTarget::Bound`, `SharedTuple` templates, symbolic `OperationWitness::{SharedMethod, SharedAdapter, Forward}`, symbolic `ConstructionWitness` paths, and shared-only proofs (retaining closed `Iterable` views until `MC01`, plus concrete `NativeCallableApplication` callback bindings and concrete `TypeNormalization` verification until `MC03`/`RE04`). | Cuts ~30–40% complexity across 4 crates; unlocks concrete frames (`RE01`) and concrete MIR (`MC01`). |
| **`MC01` — Object-Safe `Iterable` Migration, `PortableMir`/`codec` Retirement & Freeze-Plan Collector** | Full `Protocol::Iterable` migration dropping `type Iter` (`fn iter(self) -> Iterator<Item = Self::Item>`, incl. language-item contract, identity impl, and `Sum`/`Product` callbacks); explicit retirement of `PortableMir` & `kagari-mir::codec` (Route A, Rhythm 1); pre-freeze concrete collector eliminating `program.rs` candidate rebuild loops (keeping per-module IDs, cumulative published reload `RetainedDemands`, and cold Host/Native enum schemas) + removing throwaway `candidate.rs` `verify_mir`. | `program.rs` candidate rebuild loop, `Iterable::Iter` + `InterfaceViewRecord` / `InterfaceResultAdapter` / `instances/views.rs`, `PortableMir` + `kagari-mir/src/codec` (1.7k lines), throwaway `candidate.rs` `verify_mir`. | Single-candidate compilation with zero `codec` rewrite tax in `MC02`; pure 1D `VTable`s; zero collection-hierarchy special cases. |
| **`MC02` — Concrete Block-Param SSA MIR, `legacy_bridge`, Cranelift & Sound Opt Suite (2 Slices)** | **Slice 1:** Replace flat non-SSA `MirFunction` with semantic-typed Block-Param SSA + `mem2reg` + `legacy_bridge` (edge parallel copies, boxed `Option` ABI, intact typed-path ops, scalar TCO) + Cranelift + `MC01` (`f5743e022`) parity oracle. **Slice 2:** SCCP, CFG/`Switch`, path-safe CSE/load & function-local non-escaping constructor projection, loop rotation + pure non-trapping LICM, global DCE + `None` vs. `Release` differential oracle. No call rewrites. | Flat `locals + temps`, block-local `constants.rs`/`copies.rs`, charge-point-blocked `dead.rs`, and allocations for eligible local constructor projections. | Target: semantic-typed Block-Param SSA, measured dynamic instruction/allocation gains and Cranelift subset parity, with no MIR codec or Host/reload regressions. |
| **`MC03` — Compile-Time Dual-Bank LSRA + Peephole `.kbc` v2, `O(N)` Verifier & `.kbc` v2 → Cranelift JIT** | Emit Dual-Bank `CompactOp(u32)` `.kbc` v2 (with global dense IDs, inline 2-word `Call*`/`JumpIf*`/`ForLoop*`, and cold `[MirTy]` bank headers) directly from MIR; replace iterative bytecode verifier with ~600–800 line linear validator (+ async-only independent `park_liveness` derivation); switch Cranelift JIT to lift `.kbc` v2 directly (Route A end-state, restoring source-free `.kbc` JIT with zero `PortableMir`). | Scalar-only `placement.rs`, `transfers.rs`, `selection.rs`, `tail.rs`; 3k-line iterative bytecode verifier; duplicate runtime load-time LSRA; hot-path `CallSite` side-table indirection. | Sub-millisecond `ProgramImage` load (`O(N)` validate + link only); 3–5× smaller `.kbc`; single-artifact interpreter + JIT; seamless handoff into `RE03`/`RE04`. |

### Coordination with `RE01`–`RE04`

- **`RE00`** lands first (unblocking both `MC01` and `RE01`).
- **`MC01`–`MC02`** can progress independently of `RE01`–`RE02` (stack/heap
  redesign).
- **`MC03`** lands jointly with (or immediately before) **`RE03`** (compact
  `CompactOp(u32)` + `ProgramImage`), so `kagari-runtime` never builds or throws
  away a duplicate load-time LSRA / peephole engine. The
  [three deferred call rewrites](#65-deferred-call-rewrites-mc03re03) are
  compact-path work shared by these phases, gated on immutable publication
  and method admission.
