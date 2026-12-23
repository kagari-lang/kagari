# Unified Native Codegen Optimization & Backend Builder Abstraction (`CG01`–`CG05`)

**Status:** queued design written on 2026-12-23; implementation not yet started.
This document specifies a unified middle/backend codegen abstraction inside
`crates/kagari-codegen` and a thin structured `BackendBuilder` interface for
`crates/kagari-codegen-cranelift`, future `crates/kagari-codegen-llvm`, and a
fast unit-test `MockBuilder`.

See [Native execution architecture](native-execution-architecture-design.md),
[Codegen backend contract](spec/codegen-backend.md),
[LLVM AOT design](llvm-aot-design.md), and
[Host bulk data exchange](host-bulk-data-exchange-design.md).

---

## 1. Motivation & Diagnosis of Current Layering

Kagari's native pipeline already has two strong foundations:
- **Source-level MIR (`crates/kagari-mir`)**: rich SSA optimizations (`constants`,
  `cse`, `licm`, `rotation`, `promotion`, `scalar`, `memory`) that benefit both
  the Compact bytecode interpreter and native backends.
- **Verified native mid-end (`crates/kagari-codegen`)**: compilation-local SSA
  `compact::Graph`, interval `guards`, `inline`, `escape`, `memory/loops`, and a
  clean 220-line scalar `physical::Emit` trait.

However, `crates/kagari-codegen-cranelift/src/jit/compact/lower/` has grown to
**~4,000+ lines** (`lower.rs` 1,111, `direct.rs` 959, `managed.rs` 549, `abi.rs`
439, `roots.rs` 409, `flow.rs` 355) due to two intertwined problems:

1. **Fragmented ad-hoc optimizations in backend lowering**:
   Optimization decisions—constant offset folding in page tables (`direct.rs`),
   root-slot elision (`roots/placement.rs`), fast/slow path splitting, repeated
   header/length loads (`managed.rs`), and future `ExchangeBuffer` hoisting
   (`BX04`)—are hand-coded per operation inside Cranelift lowering instead of
   driven by one shared optimization framework.
2. **High-ceremony raw Cranelift APIs leaking everywhere**:
   Business lowering logic is buried under manual `create_block`,
   `switch_to_block`, `seal_block`, `append_block_param`, `BlockArg::Value`,
   `MemFlagsData`, `offset_of!` + `iadd_imm_u`, and repetitive `Signature` /
   `FuncRef` / `inst_results` boilerplate. This makes backend code error-prone,
   hard to read, costly to upgrade across Cranelift versions, and unshareable
   with LLVM AOT (`LA00`–`LA09`).

### Why this layer lives in `kagari-codegen` (not `kagari-mir`)
Kagari requires **source-free `.kbc` / `.kapp` artifacts** to pass independent
verification and compile directly to JIT or LLVM AOT without original `.kgr`
sources. Therefore:
- **`kagari-mir`** owns *language-semantic optimizations* before `.kbc` emission
  (helping VM + JIT + AOT alike).
- **`kagari-codegen`** owns *runtime-physical & native-target optimizations*
  after independent bytecode verification (shared identically by Cranelift JIT
  and LLVM AOT).

---

## 2. Target Three-Layer Architecture

```mermaid
flowchart TD
    MIR["Layer 1: kagari-mir<br/>Source-level SSA Opts (CSE, LICM, Rotation, SROA)"]
    KBC["Verified Compact Artifact (.kbc / .kapp)"]

    subgraph CG["Layer 2: kagari-codegen (Unified Native Mid-End — ZERO Target APIs)"]
        GRAPH["compact::Graph (Compilation-local SSA)"]
        SPEC["Uniform OpSpec / EffectDesc / GuardFact Contracts"]
        PASS["Unified PassPipeline<br/>1. Guard &amp; Fact Propagation (BCE / NonNull / Type)<br/>2. Effect-Aware Physical LICM (Array Ptr/Len, Pages, BX04)<br/>3. Escape &amp; Value-Struct Scalar Replacement<br/>4. Safepoint &amp; Minimal GC Root Placement<br/>5. Cold/Slow-Path Outlining"]
        LOWER["Shared Physical Lowering<br/>(Scalar + Managed + Roots + Calls + Buffers)"]
        TRAIT["BackendBuilder Trait Protocol"]
        GRAPH --> SPEC --> PASS --> LOWER --> TRAIT
    end

    subgraph BE["Layer 3: Thin Target Backends (Pure Mechanical Translation)"]
        CLIF["ClifBuilder (~700-900 LOC)<br/>kagari-codegen-cranelift"]
        LLVM["LlvmBuilder (~700-900 LOC)<br/>kagari-codegen-llvm (LA00+)"]
        MOCK["MockBuilder (~250 LOC)<br/>Deterministic Text IR Unit Tests"]
    end

    MIR --> KBC --> GRAPH
    TRAIT --> CLIF
    TRAIT --> LLVM
    TRAIT --> MOCK
```

### Design Principles
1. **No extra materialized LIR**: `Shared Physical Lowering` streams directly
   through monomorphized `BackendBuilder` calls (just like today's
   `physical::Emit`), adding **zero** extra heap-allocated IR layer and zero
   JIT compile-time regression.
2. **Effect-driven, not special-cased**: Adding a new operation (e.g.,
   `ExchangeBuffer::get` or a new collection fast path) only requires declaring
   its `EffectDesc` and `GuardReq`; BCE, physical LICM, GC root minimization,
   and cold outlining apply automatically.
3. **Structured control flow by construction**: The builder API makes missing
   `seal_block()`, post-terminator instructions, and mismatched `BlockParam`
   types **unrepresentable** in lowering code.

---

## 3. API Part 1: Unified Optimization Contracts (`kagari-codegen::opt`)

Instead of hand-coding optimization logic per instruction, every Graph operation
exposes a compact declarative contract consumed by all passes.

### 3.1 Memory Domains, Effects & Guard Facts

```rust
/// Disjoint memory regions modeled by physical alias & LICM passes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemRegion {
    /// Immutable runtime header/tables (VmCtx header words, constant page tables).
    ImmutableHeader,
    /// Array/Buffer length & backing data pointer (immutable for fixed `[T]`, mutated on `Buffer` grow).
    ArrayMeta,
    /// Script heap object fields and array elements.
    HeapElements,
    /// GC-external `ScopedSlice<T>` / `ExchangeBuffer<T>` metadata (generation, ptr, len).
    ExternalBufferMeta,
    /// GC-external buffer element payload (`BX02`).
    ExternalBufferData,
    /// Actor-local GC root spill slots.
    RootSlots,
}

/// Bitmask of read/write memory regions plus control effects.
#[derive(Clone, Copy, Debug, Default)]
pub struct EffectDesc {
    pub reads: RegionSet,
    pub writes: RegionSet,
    /// True if execution may reach a GC safepoint (requires live managed roots in RootSlots).
    pub may_gc: bool,
    /// True if operation may trap or bail out to interpreter replay.
    pub may_trap: bool,
    /// True if operation may observe/mutate external host state.
    pub host_visible: bool,
}

impl EffectDesc {
    pub const PURE: Self = Self {
        reads: RegionSet::EMPTY,
        writes: RegionSet::EMPTY,
        may_gc: false,
        may_trap: false,
        host_visible: false,
    };

    pub fn is_hoistable_over(&self, loop_writes: RegionSet, loop_has_host: bool) -> bool {
        !self.may_gc
            && !self.host_visible
            && self.writes.is_empty()
            && self.reads.is_disjoint(loop_writes)
            && !(loop_has_host && self.reads.contains(MemRegion::ExternalBufferMeta))
    }
}

/// Machine-checkable preconditions that GuardElimination / LICM can prove or hoist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GuardFact {
    /// `0 <= idx < len` (eliminates array / ExchangeBuffer bounds checks).
    InBounds { idx: ValId, len: ValId },
    /// `val != 0` (eliminates div-by-zero and null-slot checks).
    NonZero(ValId),
    /// `handle` matches live slot generation & writability (`BX02` / `HostType`).
    LiveExternalSlot { handle: ValId, writable: bool },
    /// Arithmetic `op(a, b)` cannot overflow under `OverflowPolicy::Checked`.
    NoOverflow { op: Math, signed: bool, lhs: ValId, rhs: ValId },
}
```

### 3.2 Unified Pass Pipeline

```rust
pub trait NativePass {
    fn name(&self) -> &'static str;
    fn run(
        &mut self,
        ctx: &mut OptContext<'_>,
        cancel: &CancellationToken,
    ) -> Result<PassChanged, BackendCompileError>;
}

pub struct OptContext<'a> {
    pub graph: &'a mut Graph,
    pub dom: &'a Dominance,
    pub loops: &'a LoopForest,
    pub facts: &'a mut FactTable,       // Dominator-scoped proven GuardFacts
    pub root_plan: &'a mut RootPlan,    // Minimal GC root spill/reload points
    pub cold_sites: &'a mut ColdSites,  // Outlined cold fallback blocks
    pub budget: &'a mut OptBudget,      // Enforces OptConfig limits per body
}

/// Standard shared pipeline — run identically before Cranelift JIT or LLVM AOT!
pub fn default_native_pipeline() -> PassPipeline {
    PassPipeline::new()
        .add(InlineSmallCallees)        // Existing graph::inline
        .add(EscapeAndSroaPass)         // Existing graph::escape + value-struct scalar replacement
        .add(GuardAndFactPropPass)      // Existing guards::interval + unified GuardFact propagation
        .add(PhysicalLicmPass)          // Unified hoisting using EffectDesc::is_hoistable_over()
        .add(MinimalRootPlacementPass)  // Unified GC root placement (replaces cranelift roots/placement.rs)
        .add(ColdPathOutlinePass)       // Moves slow replay / trap blocks to function tail
}
```

> **What this buys immediately:**
> - When `BX04` (`ExchangeBuffer<T>`) is added later, marking its slot-validation
>   node with `reads: ExternalBufferMeta, writes: EMPTY` lets `PhysicalLicmPass`
>   and `GuardAndFactPropPass` hoist `(base_ptr, len, generation_check)` out of
>   every inner loop **automatically**, with zero Cranelift-specific loop code!
> - `MinimalRootPlacementPass` computes exact root-slot liveness once from
>   `EffectDesc::may_gc` so **neither Cranelift nor LLVM** ever reimplements GC
>   root spilling rules.

---

## 4. API Part 2: Structured `BackendBuilder` Protocol (`kagari-codegen::backend`)

This replaces raw Cranelift `FunctionBuilder` calls in lowering code while
keeping zero overhead (static dispatch via generics).

### 4.1 Core Value, Type & Memory Primitives

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrType {
    I8, I16, I32, I64,
    F32, F64,
    Ptr, // Target pointer width (I64 on x64/arm64)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemHint {
    /// Trusted aligned VM/runtime struct load/store (cannot fault).
    Trusted,
    /// Immutable runtime table/header (enables alias/readonly hints in CLIF & LLVM).
    Immutable,
    /// Bounds-checked heap or external buffer payload access.
    CheckedPayload,
}

/// Centralized catalog of all VM / Runtime helper entrypoints.
/// Replaces scattered `abi::import_callback(...)` signature construction!
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RtHelper {
    AllocObject,
    AllocArray,
    WriteBarrier,
    ThrowTrap,
    ReplayCall,
    ResolveClosure,
    FloatRemF64,
    CheckCancel,
    ExternalBufferCommit,
    // ...
}
```

### 4.2 `BackendBuilder` Trait (Structured Control Flow + Typed Memory + Helpers)

```rust
pub trait BackendBuilder: Sized {
    type Val: Copy + Eq;
    type Block: Copy + Eq;

    // ---- 1. Constants & Arithmetic (absorbs existing `physical::Emit`) ----
    fn iconst(&mut self, ty: IrType, bits: i64) -> Self::Val;
    fn fconst64(&mut self, v: f64) -> Self::Val;
    fn bin(&mut self, op: Bin, x: Self::Val, y: Self::Val) -> Self::Val;
    fn checked(&mut self, op: Math, signed: bool, x: Self::Val, y: Self::Val)
        -> (Self::Val, Self::Val);
    fn icmp(&mut self, cond: Comparison, signed: bool, x: Self::Val, y: Self::Val) -> Self::Val;
    fn fcmp(&mut self, cond: Comparison, x: Self::Val, y: Self::Val) -> Self::Val;
    fn select(&mut self, cond: Self::Val, if_true: Self::Val, if_false: Self::Val) -> Self::Val;
    fn resize(&mut self, v: Self::Val, to: IrType, signed: bool) -> Self::Val;
    fn bitcast(&mut self, v: Self::Val, to: IrType) -> Self::Val;

    // ---- 2. Low-Level Memory & Typed Field Helpers (auto-folds constant offsets!) ----
    fn load(&mut self, ty: IrType, base: Self::Val, offset: i32, hint: MemHint) -> Self::Val;
    fn store(&mut self, val: Self::Val, base: Self::Val, offset: i32, hint: MemHint);
    fn ptr_add(&mut self, base: Self::Val, byte_offset: Self::Val) -> Self::Val;
    fn ptr_add_imm(&mut self, base: Self::Val, byte_offset: i64) -> Self::Val;

    /// Ergonomic default helper: load a typed field from a Rust runtime struct!
    fn load_field<T, F>(&mut self, base: Self::Val, byte_offset: usize, hint: MemHint) -> Self::Val
    where
        F: ScalarIrType,
    {
        self.load(F::IR_TYPE, base, byte_offset as i32, hint)
    }

    /// Ergonomic default helper: compute `&slice[idx]` with automatic `size_of::<Elem>()` stride!
    fn elem_ptr<Elem>(&mut self, base: Self::Val, idx: Self::Val) -> Self::Val {
        let stride = size_of::<Elem>() as i64;
        if stride == 1 {
            self.ptr_add(base, idx)
        } else if stride.is_power_of_two() {
            let shift = self.iconst(IrType::Ptr, stride.trailing_zeros() as i64);
            let off = self.bin(Bin::Shl, idx, shift);
            self.ptr_add(base, off)
        } else {
            let s = self.iconst(IrType::Ptr, stride);
            let off = self.bin(Bin::Arithmetic(Math::Mul), idx, s);
            self.ptr_add(base, off)
        }
    }

    // ---- 3. Structured Control Flow (ZERO manual `seal_block` / `BlockArg`!) ----

    /// Execute `then_fn` when `cond != 0`, then automatically merge and seal.
    fn if_then(&mut self, cond: Self::Val, then_fn: impl FnOnce(&mut Self));

    /// Structured SSA `if/else` returning a merged SSA value (automatically wires BlockParam / LLVM phi!).
    fn if_else_val(
        &mut self,
        cond: Self::Val,
        result_ty: IrType,
        then_fn: impl FnOnce(&mut Self) -> Self::Val,
        else_fn: impl FnOnce(&mut Self) -> Self::Val,
    ) -> Self::Val;

    /// Fast-path guard: if `cond == 0`, jump to a cold trap block (marked cold/unlikely!).
    fn guard_trap(&mut self, cond: Self::Val, trap: JitTrap);

    /// Fast-path guard: if `cond == 0`, jump to an outlined cold block deferred to function tail!
    /// Hot fallthrough continues cleanly in the current block with zero I-cache pollution.
    fn guard_or_cold(
        &mut self,
        cond: Self::Val,
        cold_fn: impl FnOnce(&mut Self) + 'static,
    );

    /// Dense switch / jump-table dispatch.
    fn switch_dense(
        &mut self,
        scrutinee: Self::Val,
        cases: &[(i64, Self::Block)],
        default: Self::Block,
    );

    // ---- 4. Calls & Runtime Helpers (auto-cached signatures & FuncRefs!) ----
    fn call_helper(&mut self, helper: RtHelper, args: &[Self::Val]) -> Option<Self::Val>;
    fn call_direct(&mut self, callee: DirectCalleeId, args: &[Self::Val]) -> Option<Self::Val>;
    fn call_indirect(&mut self, sig: CallSigId, ptr: Self::Val, args: &[Self::Val]) -> Option<Self::Val>;
    fn ret(&mut self, val: Option<Self::Val>);
}
```

### 4.3 Concrete Before vs. After Comparison

Compare binding-table lookup + cold miss fallback (from today's `direct.rs`):

**Before (Raw Cranelift API — manual blocks, `MemFlags`, `seal_block`, pointer math):**
```rust
let miss = self.miss_block();
let raw_table = self.builder.ins().load(
    types::I64,
    MemFlags::trusted(),
    self.vmctx,
    offset_of!(JitVmCtx, bindings) as i32,
);
let is_null = self.builder.ins().icmp_imm(IntCC::Equal, raw_table, 0);
let ok_blk = self.builder.create_block();
self.builder.ins().brif(is_null, miss, &[], ok_blk, &[]);
self.builder.switch_to_block(ok_blk);
self.builder.seal_block(ok_blk);
let page_off = (index * size_of::<usize>()) as i64;
let page_addr = self.builder.ins().iadd_imm_u(raw_table, page_off);
let page = self.builder.ins().load(types::I64, MemFlags::trusted(), page_addr, 0);
let slot_off = ((slot.index() % PAGE_SIZE) * size_of::<JitLeafBinding>()) as i64;
let binding = self.builder.ins().iadd_imm_u(page, slot_off);
let callee = self.builder.ins().load(types::I64, MemFlags::trusted(), binding, 0);
let sig = abi::import_callback(self.module, &mut self.builder, [types::I64; 2], types::I64);
let call = self.builder.ins().call_indirect(sig, callee, &[a, b]);
let res = self.builder.inst_results(call)[0];
```

**After (`BackendBuilder` — 100% backend-agnostic, zero manual block sealing, auto-outlined cold path):**
```rust
let table = b.load_field::<JitVmCtx, usize>(vmctx, offset_of!(JitVmCtx, bindings), MemHint::Immutable);
let non_null = b.icmp(Comparison::NotEq, false, table, b.iconst(IrType::Ptr, 0));
b.guard_or_cold(non_null, move |cold| {
    cold.call_helper(RtHelper::ReplayCall, &[vmctx, pc_val]);
});
let page = b.load(IrType::Ptr, table, (index * size_of::<usize>()) as i32, MemHint::Immutable);
let binding = b.ptr_add_imm(page, ((slot.index() % PAGE_SIZE) * size_of::<JitLeafBinding>()) as i64);
let callee = b.load(IrType::Ptr, binding, 0, MemHint::Immutable);
let res = b.call_indirect(sig, callee, &[a, b]).unwrap();
```

Notice:
- **Zero** `cranelift_codegen::ir` imports in the lowering logic.
- **Zero** chance of forgetting `seal_block` or miswiring `BlockArg`.
- The exact same function compiles straight to **Cranelift JIT**, **LLVM AOT**, and **`MockBuilder` unit tests**!

---

## 5. API Part 3: Deterministic `MockBuilder` for Fast Unit Tests

```rust
let mut mock = MockBuilder::new();
lower_array_get(&mut mock, &plan, node);
let ir = mock.finish_text();

// Assert optimizations & GC invariants in <1 ms without invoking Cranelift or LLVM!
assert!(!ir.contains("guard_trap IndexOutOfBounds"), "BCE should eliminate check");
assert!(ir.count("load ImmutableHeader") == 1, "LICM should hoist array header");
assert!(ir.has_cold_section("ReplayCall"), "slow path must be outlined to cold tail");
```

This directly addresses the highest-leverage quality gap in backend work:
verifying **GC root placement**, **BCE**, **LICM hoisting**, and **calling
convention invariants** deterministically in milliseconds per test.

---

## 6. Cranelift Backend Slimming (`ClifBuilder`)

Inside `crates/kagari-codegen-cranelift`, `ClifBuilder<'a, M: Module>` owns:
- `builder: FunctionBuilder<'a>`
- `module: &'a mut M`
- `helper_cache: EnumMap<RtHelper, (ir::SigRef, ir::FuncRef)>`
- `deferred_cold: Vec<(ir::Block, Box<dyn FnOnce(&mut Self)>)>` (emitted at the
  very end of the function via `finish_cold_blocks()`, keeping all hot loops
  contiguous in machine code!)
- `trap_blocks: BTreeMap<JitTrap, ir::Block>` (deduplicated per function!)

All Cranelift version-sensitive types (`BlockArg`, `MemFlagsData`, `IntCC`,
`FloatCC`, `Signature`, `CallConv`) are **strictly confined** to this single
module (`~700–900` LOC total instead of scattered across 15 files).

---

## 7. Phased Migration Roadmap (`CG01`–`CG05`)

No big-bang rewrite—every step ships incrementally with full existing test parity:

| Phase | Deliverable | Scope | Acceptance Gate |
| --- | --- | --- | --- |
| **`CG01`** | Define `BackendBuilder`, `IrType`, `MemHint`, `RtHelper` in `kagari-codegen`; implement `ClifBuilder` + `MockBuilder` | `kagari-codegen`, `kagari-codegen-cranelift` | Migrate `lower/emit.rs`, `lower/flow.rs`, `lower/abi.rs` onto `ClifBuilder`; all existing Cranelift JIT/AOT tests pass bit-identically with zero perf regression. |
| **`CG02`** | Introduce `EffectDesc`, `GuardFact`, `OptContext`, `PassPipeline`; port existing `guards`/`escape`/`inline`/`memory` passes to uniform trait | `kagari-codegen` | All existing guard/interval/escape tests pass; `MockBuilder` verifies BCE + `PhysicalLicmPass` on array & loop benchmarks. |
| **`CG03`** | Lift GC `MinimalRootPlacementPass` and `roots` lowering from `kagari-codegen-cranelift` into `kagari-codegen` | `kagari-codegen`, `kagari-codegen-cranelift` | Delete `cranelift/lower/roots/placement.rs`; `MockBuilder` asserts every live managed ref is rooted before any `may_gc` op; zero GC stress failures. |
| **`CG04`** | Lift `managed` (arrays/strings/objects/buffers) and `direct` (calls/closures/page-table fallback) lowering onto `BackendBuilder` | `kagari-codegen`, `kagari-codegen-cranelift` | `kagari-codegen-cranelift` shrinks from ~4,000+ LOC to `<1,000` LOC thin translation; full `kagari-demos` (`retro-gb`, `retro-nes`, `factory-sim`, `voxel-craft`) VM == JIT smoke benchmarks pass with equal or higher throughput. |
| **`CG05`** | Wire `LlvmBuilder` (`LA00`+) & `BX04` `ExchangeBuffer` LICM directly onto the shared pipeline | `kagari-codegen-llvm`, `kagari-codegen` | Single `EffectDesc` registration gives `ExchangeBuffer<T>` loop-hoisted direct access on both Cranelift JIT and LLVM AOT. |

---

## 8. Open Design Questions for Review

1. **Cold closure capture ergonomics in `guard_or_cold`**: Using
   `FnOnce(&mut Self)` without `'static` works cleanly if `guard_or_cold` emits
   into a pre-created cold block immediately (marking it `set_cold_block` for
   Cranelift/LLVM block layout) instead of deferring closures—avoiding any
   `'static` / `Box` allocation overhead! Should `ClifBuilder` rely on
   Cranelift's native `set_cold_block` (zero boxing, allows borrowing local
   state in the closure) rather than a `Vec<Box<dyn FnOnce>>`? *(Recommended:
   yes—zero allocation and much nicer Rust ergonomics!)*
2. **Scope of `kagari-mir` vs. `kagari-codegen` sharing**: Should common pure
   analyses (e.g. `Dominance` / `LoopForest` / interval math) share a tiny
   algorithm helper module between `kagari-mir` and `kagari-codegen`, or stay
   independent to keep crate dependencies minimal?
3. **Priority order with `BX01` / `PL01`**: Should `CG01` (`ClifBuilder` +
   `BackendBuilder` skeleton) land *before* `BX04` (JIT hoisting for
   `ExchangeBuffer`) and `LA01` (LLVM AOT) so both new features are written only
   once on the clean abstraction?
