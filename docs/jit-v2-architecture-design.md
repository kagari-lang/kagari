# Kagari JIT v2 Architecture Design

> **Status:** Proposed architecture design (not yet activated).
> **Baseline:** `677e0adb2` (pure Rust interpreter at `0.9919×` PUC Lua 5.4.9 on
> Windows x64; `1.0343×` on Apple M1 Max with optional ARM64 assembly segments).
> **Related documents:** [JIT spec](spec/jit.md),
> [Cranelift expansion plan](cranelift-expansion-plan.md),
> [Simplified hot reload](simplified-hot-reload-design.md),
> [Runtime architecture review](runtime-architecture-review.md),
> [Runtime reading guide](architecture/runtime-reading-guide.md).

## 1. Problem Statement: Why JIT v1 Cannot Deliver Native Speed

Kagari's current Cranelift JIT (`crates/kagari-codegen-cranelift/src/jit/compact/`
and `crates/kagari-runtime/src/vm/jit/`) successfully proves a safe, source-free
native compilation pipeline from `VerifiedCompactProgram`, with stack bounds,
GC root isolation, and panic containment. However, as an execution engine, **v1
behaves as a scalar arithmetic wrapper around repeated interpreter callbacks
rather than a true native compiler**:

1. **Every heap, array, enum, string, and reference operation falls back to the
   interpreter via `native_effect`.**
   In [lower/effect.rs](../crates/kagari-codegen-cranelift/src/jit/compact/lower/effect.rs)
   and [vm/jit/effect.rs](../crates/kagari-runtime/src/vm/jit/effect.rs),
   `ScalarBody` erases all references and object layouts into opaque
   `ScalarInstruction::Effect` nodes. Executing a single struct field load or
   array store packs an `EffectScalars` struct on the native stack, makes an
   indirect C-ABI call into `native_effect`, wraps the transition in
   `catch_unwind`, executes `Arc::clone(self.frame_lease(frame))`, copies scalar
   operands back into `scratch.scalars`, invokes the interpreter's
   `dispatch_effect()`, copies the scalar result back to the packet, and returns
   to native code.
2. **Every script-to-script call round-trips through the full VM frame engine.**
   In [lower/call.rs](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs)
   and [vm/jit/call.rs](../crates/kagari-runtime/src/vm/jit/call.rs), even a
   direct call between two compiled pure-scalar functions stages arguments onto
   a native stack buffer, invokes `native_call` through `catch_unwind`,
   `Arc::clone`s the caller lease, copies arguments into `scratch.scalars`,
   runs `admit_script_call`, re-enters `drive_until_boundary` → `try_run_native`,
   probes the OS thread stack via `stacker::remaining_stack()`, `Arc::clone`s
   the callee lease, builds a fresh `JitVmCtx`, invokes the callee, validates
   `symbols.origin(pc)` and `valid_scalar` on return, and copies the result back.
3. **Cranelift optimization passes are disabled and compilation is eager.**
   [kagari-codegen-cranelift/src/lib.rs](../crates/kagari-codegen-cranelift/src/lib.rs)
   creates the host ISA without setting `opt_level = "speed"`, leaving Cranelift
   at its default `none` setting (skipping e-graph simplification, GVN, LICM,
   and strength reduction). Meanwhile, `compile_jit` compiles every supported
   body in the image up front regardless of hotness.
4. **`ScalarBody` strips away the information Cranelift needs to optimize.**
   Because the projection hides object offsets, array element widths, reference
   registers, and callee bodies behind opaque helper indices, Cranelift cannot
   hoist bounds checks, keep `GcSlot` pointers in hardware registers, or inline
   small functions.

### Worked Comparison: Two Hot-Loop Scenarios

#### Scenario A: Packed array write (`flags[k] = false` in `Sieve`) or field walk (`x = x.next` in `List`)

| Layer | JIT v1 (Current) | JIT v2 (Target) |
| --- | --- | --- |
| Argument / value staging | Pack `k` and `0` into stack `EffectScalars` | `arr`, `k` already live in hardware registers |
| Runtime transition | `call_indirect native_effect` + `catch_unwind` + `Arc::clone(lease)` | **None** |
| Execution | Copy scalars to `scratch.scalars` → `dispatch_effect()` → bounds/tag check → store | `cmp k, [arr + 4]; jae cold_oob; mov byte ptr [arr + 8 + k], 0` (3 instructions) |
| Preserved guarantees | Exact bounds trap PC, immutable guard, exact GC | Identical bounds trap PC (via cold stub), identical immutability & GC |

#### Scenario B: Direct script call (`permute(n - 1)` in `Permute` or getter in `DeltaBlue`)

| Layer | JIT v1 (Current) | JIT v2 (Target) |
| --- | --- | --- |
| Call entry | Stage stack snapshot → `native_call` → `catch_unwind` → `Arc::clone` → `admit_script_call` → `drive_until_boundary` → `stacker::remaining_stack()` → `Arc::clone` → `JitVmCtx` → `invoke` | **Small callee:** inlined (0 call overhead). **Outlined callee:** register args + `call [dispatch_table + id*8]` + single `sp < stack_limit` check |
| Return path | Write `return_pc` → `symbols.origin(pc)` lookup → opcode check → `valid_scalar` → `return_to_caller` → stack load | Callee sets `status = 0` in register + `ret`; caller tests register (`test/cbnz cold_unwind`) |
| Preserved guarantees | Stack/depth limits, hot-reload dispatch, exact trap location | Identical stack/depth limits (`stack_limit` + `depth_remaining`), reload invalidation, exact cold trap reporting |

---

## 2. Why Kagari Can Use a Dramatically Simpler JIT Than V8 or HotSpot

A common trap when upgrading from a toy JIT is importing the complexity of
dynamic-language VMs (inline caches, hidden classes, speculative type guards,
on-stack replacement). Kagari's semantics eliminate most of that machinery:

1. **Static typing everywhere:** Struct field offsets, packed array element
   widths, enum representations, and function signatures are statically known at
   link time. JIT v2 needs **zero speculative type guards and zero type-feedback
   deoptimization**.
2. **Non-moving mark-sweep GC:** [heap/storage.rs](../crates/kagari-runtime/src/heap/storage.rs)
   and [heap/page.rs](../crates/kagari-runtime/src/heap/page.rs) allocate objects
   in fixed 4 KiB bitmap pages and large `Block`s that **never relocate live
   objects**. A `GcPtr` kept in a hardware register remains valid at the exact
   same address across a GC safepoint, eliminating derived-pointer relocation.
3. **Single-threaded actor + idle-boundary hot reload:** Under
   [simplified-hot-reload-design.md](simplified-hot-reload-design.md), code
   publication occurs only when the actor's synchronous call stack is empty.
   Therefore, **JIT v2 can freely inline calls within the current `CodeLease`
   with zero on-stack deoptimization (OSR)**: on a rare reload, `v1` JIT code is
   simply retired and any retained `v1` closures/futures fall back to the Tier 0
   interpreter.
4. **Fast portable Tier 0 already exists:** With the pure Rust interpreter at
   `0.9919×` Lua on Windows x64, cold code already runs fast without needing a
   baseline assembly compiler or per-architecture hand-written assembly loops.

### Industry Reference Mechanisms and Intentional Differences

| Reference System | Mechanism Adopted | Key Assumption Difference in Kagari |
| --- | --- | --- |
| **Wasmtime / Cranelift** (`cranelift-codegen` 0.137) | Pinned `VMContext` pointer register, `opt_level = "speed"`, cold trap blocks, `Fast` calling convention | Kagari adds managed GC roots (`ref_sp` shadow slots) and hot-reloadable dispatch entries rather than linear Wasm memory. |
| **OpenJDK HotSpot (C1/C2)** | Fast inline stack-limit check (`sp < stack_limit`), cold trap stubs for uncommon errors, tiered hotness compilation | Kagari is statically typed and single-threaded per actor, so it skips Stop-The-World safepoint polling pages, lock-biasing, and OSR frame reconstruction. |
| **LuaJIT / V8** | Fast-path inline object allocation, flat dispatch table, loop-carried register values | Kagari avoids hand-written multi-arch assembly interpreters and polymorphic inline caches; one portable Rust→Cranelift backend targets both x86-64 and ARM64. |
| **Go / Dart (non-moving / precise roots)** | Explicit root discipline with non-relocating objects | Instead of building a custom DWARF/StackMap unwinder in Phase 1, Kagari exploits non-moving GC + shadow ref-slots (spill before safepoint, **no reload after safepoint**). |

---

## 3. Target Architecture (Five Core Pillars)

The guiding invariant of JIT v2 is: **hot execution stays entirely in
Cranelift-generated machine code; Rust runtime helpers are called only for
genuinely slow or boundary operations (GC slow allocation, Native/Host calls,
traps, `Await`, and cross-tier trampolines).**

```mermaid
flowchart TD
    Tier0["Tier 0: Portable Rust Interpreter (~1.0x Lua)\nCounts calls & loop back-edges"]
    Compiler["Tier 1 Compiler (JitBody IR -> Cranelift opt_level=speed)\nBounded inlining + HeapLayoutContract"]
    Dispatch["CodeLease Flat Dispatch Table\n[*const u8; N] (JIT ptr or Interp Trampoline)"]
    Native["Tier 1 Native Code (x86-64 & ARM64)\n• Direct struct/array/enum load & store\n• Fast ABI JIT->JIT register calls\n• Single-instruction sp < stack_limit\n• Shadow ref_sp spills at safepoints"]
    Slow["Rust Runtime Slow Paths\n• alloc_slow (GC / page refill)\n• call_native / host (catch_unwind)\n• interp_trampoline (cold/async/excluded)\n• cold_trap (location & fault reporting)"]

    Tier0 -->|"hotness >= threshold (or --jit-eager)"| Compiler
    Compiler -->|"atomic publish slot"| Dispatch
    Tier0 <-->|"entry stub / trampoline"| Dispatch
    Dispatch --> Native
    Native -->|"cold path only"| Slow
    Slow -->|"return (non-moving GC: no ptr reload)"| Native
```

### 3.1 Pillar 1: Shared `HeapLayoutContract` & Direct Memory Operations

`crates/kagari-runtime/src/heap/storage.rs` already defines a compact, stable
`#[repr(C)]` layout and asserts its offsets for `storage::arm64`. JIT v2
generalizes those exact constants into a platform-independent
`HeapLayoutContract` owned by `kagari-exec` and compile-time asserted in
`kagari-runtime/src/heap/storage.rs`:

| Constant / Field | Physical Layout (from `heap/storage.rs`) | Compile-Time Guarantee |
| --- | --- | --- |
| `ObjHeader` size | `8` bytes (`#[repr(C)]`) | `size_of::<ObjHeader>() == 8` |
| `ObjHeader::gc_color` | offset `+0` (`u8`): `GC_MARKED=1`, `GC_LARGE=4`, `GC_IMMORTAL=8`, `TUPLE_VALUE=16` | `offset_of!(ObjHeader, gc_color) == 0` |
| `ObjHeader::kind` | offset `+1` (`u8`): `Fields=0`, `Array=1`, `WithTailHeader=2`, `Future=3`, `String=4`, `Interface=5`, `HostHandle=6`, `Native=7` | `offset_of!(ObjHeader, kind) == 1` |
| `ObjHeader::layout_tag` | offset `+2` (`u16`): struct/enum layout tag or `ArrayKind` | `offset_of!(ObjHeader, layout_tag) == 2` |
| `ObjHeader::aux` | offset `+4` (`u32`): array element count, or packed `FieldCounts(refs \| (scalars << 16))` | `offset_of!(ObjHeader, aux) == 4` |
| `DIRECT_REFS` | offset `+8`: reference fields start immediately after `ObjHeader` | `DIRECT_REFS == 8` |
| Compact struct scalar offset | `8 + ref_field_count * 8 + scalar_index * 8` (known constant at link time) | Matches `FieldCounts::scalar_offset()` |
| Packed array elements | offset `+8`, stride `ArrayKind::width()` (`0, 1, 2, 4, 8` bytes) | Matches `ArrayLayout::new()` (`offset == HEADER_SIZE`) |
| `GcSlot` inline enum bits | `INLINE = 1`, `HAS_PAYLOAD = 2`, `TAG_SHIFT = 2`, `PAYLOAD_SHIFT = 31` | Odd word = inline small scalar enum; even nonzero = `*mut ObjHeader` |

#### Direct CLIF Lowering vs. Slow-Path Delegation

| Operation | JIT v2 Fast Path (Inline CLIF) | Slow Path / Fallback |
| --- | --- | --- |
| Compact struct / tuple field get | Direct `load` from `[obj + field_byte_offset]` (offset resolved at link time for known concrete `Fields` layout) | Wide `WithTailHeader` objects (`refs > u16::MAX` or `scalars > u16::MAX`) fall back to helper |
| Compact struct field set | Check `(gc_color & (GC_IMMORTAL \| TUPLE_VALUE)) == 0` when mutability isn't statically guaranteed (or omit when verifier proves mutable struct), then direct `store` | Readonly / immutable violation jumps to cold trap |
| Packed array len / get / set | `len = load.u32 [arr + 4]`; `u_cmp idx, len -> jae cold_oob`; `load/store [arr + 8 + idx * stride]` with exact width/sign-extension | Readonly array trap or OOB jumps to cold trap |
| Inline small enum test / unwrap / make | Bitwise ops on `i64` `GcSlot`: `(slot & 1) != 0`, tag = `(slot >> 2) & mask`, payload = `slot >> 31` | None (100% inline!) |
| Heap enum test / payload read | Test `(slot & 1) == 0`, load `layout_tag` from `[slot + 2]`, compare variant tag, load payload field at fixed offset | Wrong variant jumps to cold trap |
| `LoadString` / string literal | Load `GcSlot` from `[vmctx.literal_table + idx * 8]` (1 instruction) | None |
| `MoveRef` | Pure SSA `Variable` copy (0 instructions after Cranelift regalloc) | None |
| Object / Array / String allocation | Phase 1–3: direct typed `helper_alloc_*` (no `EffectScalars`, no `Arc::clone`, no `dispatch_effect`); Phase 4: inline page-bitmap fast path | Page full or `live_bytes >= gc_threshold` calls `helper_alloc_slow` |
| `CallNative`, `CallInterface`, `CallClosure`, `LoadStatic*`, `Await` | Direct specialized runtime helper (no generic `EffectScalars` packing); monomorphic `CallClosure` / `CallInterface` can be specialized later if measured | Full runtime semantics preserved |

### 3.2 Pillar 2: Unified `JitVmCtxV2`, Native Calling Convention & Stack Guard

#### Invocation Context (`#[repr(C)]`)

A single `JitVmCtxV2` pointer (`vmctx`) is passed as the first parameter to
every Tier 1 function and pinned in a callee-saved/dedicated register:

```rust
#[repr(C)]
pub struct JitVmCtxV2 {
    /// Opaque pointer to active `Execution` (used only by slow-path helpers).
    pub execution: *mut c_void,
    /// Lowest safe machine SP before `Fault::NativeStackOverflow`.
    pub stack_limit: usize,
    /// Remaining Kagari logical call depth (`Limits::max_depth`).
    pub depth_remaining: u32,
    /// Active actor-local flags (e.g. debugger active / cancellation bit mirror).
    pub exec_flags: u32,
    /// Current top of the unified GC reference shadow stack (`scratch.refs`).
    pub ref_sp: *mut GcSlot,
    /// End of allocated capacity of `scratch.refs` (trigger slow grow when exceeded).
    pub ref_limit: *mut GcSlot,
    /// Flat current-image dispatch table: `dispatch_table[body_id]` -> native entry or trampoline.
    pub dispatch_table: *const *const u8,
    /// Pointer to the active `CodeLease`'s mounted string literal table.
    pub literal_table: *const GcSlot,
    /// Pointer to actor cancellation flag (read only under `#[cfg(feature = "cancellation")]`).
    pub cancel_flag: *const AtomicBool,
    /// Pointer to static runtime slow-path function table (`JitHelpers`).
    pub helpers: *const JitHelpers,
    /// Cold-only trap record written exclusively on fault/cancel before returning error status.
    pub trap_body: u32,
    pub trap_pc: u32,
    pub trap_kind: u32,
    pub _pad: u32,
}
```

#### Native `Fast` Calling Convention & Zero-Cost Error Propagation

All Tier 1 functions share Cranelift's `CallConv::Fast` (or `Tail` where
supported for guaranteed self/mutual tail calls):

- **Parameters:** `(vmctx: ptr, p0, p1, ..., pK)` passed directly in CPU
  registers (`i8/i16/i32/i64/f32/f64` for scalars, `i64` for `GcSlot` refs;
  `Unit` parameters are omitted).
- **Return values:** Cranelift `Fast` natively supports **multi-value register
  returns**:
  - Value-returning function: returns `(value_reg, status_i32_reg)`.
  - `Unit`-returning function: returns `(status_i32_reg)`.
  - **`status == 0` (`JIT_STATUS_OK`)**: Happy path. Caller checks
    `status != 0` (`brif` predicted not-taken to a cold unwind block). Zero
    memory writes, zero `return_pc` symbol lookups, zero `valid_scalar` checks!
  - **`status != 0` (`JIT_STATUS_FAULT`)**: The failing frame already recorded
    `(trap_body, trap_pc, trap_kind)` (or set `execution.stopped` inside a slow
    helper). Every enclosing JIT caller jumps to its cold unwind block, restores
    `vmctx.ref_sp` and `vmctx.depth_remaining`, and returns `status` up to the
    top-level Rust entry.
- **No `catch_unwind` inside script calls:** Rust panic containment lives
  strictly at (1) the top-level Rust→JIT entry trampoline and (2) the
  `call_native` wrapper that invokes user Rust host providers.

#### Dual Stack & Depth Admission (Zero OS Syscalls on Hot Calls)

To preserve both memory safety and Kagari's `Limits` contract without calling
`stacker::remaining_stack()` per call:

1. **Once at top-level Rust→JIT entry**, Runtime computes:
   `vmctx.stack_limit = current_sp - (remaining_stack() - RUST_HELPER_MARGIN)`
   (if `remaining_stack()` is unavailable, Tier 1 is not entered).
2. **In every non-leaf Tier 1 prologue** (3–4 instructions total):
   - Check machine stack: `if current_sp - frame_bytes < vmctx.stack_limit { jump cold_native_overflow }`
   - Check logical depth: `if vmctx.depth_remaining == 0 { jump cold_depth_overflow }`; `vmctx.depth_remaining -= 1`.
   - Restore `vmctx.depth_remaining += 1` in epilogue and cold unwind block.
3. **Leaf functions** (no outgoing calls, no slow helpers): checked once by the
   entry margin or a single `sp < stack_limit` check without touching
   `depth_remaining` unless `depth_remaining == 0` (preserving exact
   `Limits::max_depth` parity on leaf calls as well).

#### Cross-Tier Bridges (Dispatch Table + Trampolines)

Every entry in `CodeLease::dispatch_table` is a callable native pointer using
the `Fast` ABI for that function's signature:

- **Compiled Tier 1 body:** points directly to the Cranelift machine code.
- **Uncompiled / async / debugger-excluded body:** points to a tiny generated
  **JIT-to-Interpreter Trampoline** (one per unique signature shape, cached on
  the backend) that marshals the register args into `scratch`, runs Tier 0
  `drive_until_boundary(..., ReturnBoundary::Internal, ...)`, and returns
  `(val, status)` in registers.
- **Tier 0 → Tier 1 entry:** When the interpreter executes `CallDirect` and
  sees a Tier 1 entry (and `allow_jit` is true), it invokes a lightweight
  **Interpreter-to-JIT Entry Adapter** (generated alongside the Tier 1 body:
  `extern "C" fn(*mut JitVmCtxV2, *const u64, *const GcSlot, *mut u64) -> i32`)
  which loads args from `scratch`, calls the internal `Fast` body, and writes
  the result back. Because Tier 1 → Tier 1 calls go directly to the `Fast`
  symbol, this adapter is only crossed at the outermost Tier 0 → Tier 1 edge!

### 3.3 Pillar 3: Non-Moving GC Shadow Ref-Frame Protocol

Handling GC roots across native registers is the single most error-prone part of
a managed JIT. Two standard designs exist:

| Option | Mechanism | Trade-off |
| --- | --- | --- |
| **Option A: Shadow Ref-Frame (`vmctx.ref_sp`)** *(Recommended for JV01–JV03)* | Push/pop a slice of `scratch.refs` via `vmctx.ref_sp`; keep `GcSlot` in registers between safepoints; spill live refs to `ref_sp[0..k]` immediately before any safepoint. | **5× simpler implementation**, zero custom native frame unwinder, zero Cranelift `UserStackMap` plumbing, unified GC root scanner (`&scratch.refs`). Because GC is **non-moving**, registers do **not** need reloading after safepoints! |
| **Option B: Cranelift `UserStackMap`** *(Optional future upgrade)* | Keep refs on native stack slots; emit `(return_pc -> offsets)` metadata; unwind native FP chain during GC. | Eliminates pre-safepoint spill stores, but requires platform-specific native frame unwinding and stackmap parsing across x86-64/ARM64. |

#### Exact Shadow Ref-Frame Protocol (Option A)

1. **Unified backing storage:** `vmctx.ref_sp` points directly into the active
   actor's `scratch.refs` buffer (with `scratch.refs.len()` synchronized on slow
   helper entry via `(vmctx.ref_sp - base_ptr)`). GC continues to scan
   `&scratch.refs` unchanged!
2. **Prologue (only for functions with ≥ 1 live ref across any safepoint):**
   - Check `vmctx.ref_sp + local_ref_slots > vmctx.ref_limit` → if exceeded,
     call `helper_grow_ref_stack(vmctx, local_ref_slots)` (which checks
     `Limits::bytes` and reallocates `scratch.refs`, updating `ref_sp`/`ref_limit`).
   - Zero-initialize the newly claimed slots (`GcSlot::NULL`) and advance
     `vmctx.ref_sp`.
3. **Between safepoints:** All `GcSlot` values live in SSA registers (`i64`).
   Reading a struct field or array element touches **zero** shadow-stack memory.
4. **At a safepoint (slow allocation, `Call`, `CallNative`, `CallInterface`):**
   - Spill only the **liveness-computed** set of `GcSlot` SSA variables that
     are live across that safepoint into `frame_ref_base[slot_i]`.
   - Overwrite dead ref slots with `GcSlot::NULL` (or restrict the active window
     count) so unreachable objects are not retained.
   - Invoke the callee or helper.
   - **After return: NO reload required** — Kagari's GC never moves objects, so
     the `GcSlot` bits already sitting in callee-saved registers remain exact,
     valid object pointers. (Note: `frame_ref_base` itself *must* be re-derived
     from `vmctx.ref_sp - local_ref_slots` after a call that might have grown
     `scratch.refs`.)
5. **Epilogue & Cold Unwind:** Decrement `vmctx.ref_sp -= local_ref_slots`. If
   returning a `GcSlot`, return it in the return register; the caller either
   uses it before its next safepoint or spills it into its own shadow slot, and
   the top-level Rust adapter writes it into `Returned::Ref` before any GC can
   run.

### 3.4 Pillar 4: Tiered Compilation, Bounded Inlining & Reload Coexistence

#### Structured `JitBody` IR (Replacing `ScalarBody`)

Instead of projecting `VerifiedCompactProgram` down to `ScalarBody` (which
destroys reference and heap semantics), Tier 1 consumes a typed **`JitBody`**
built directly from `PreparedFunc` + linked layout tables:

- Typed local slots for both **scalars** (`ValueType`) and **references**
  (`GcSlot` with known static layout tag where applicable).
- Explicit memory instructions: `GetFieldScalar`/`GetFieldRef`,
  `SetFieldScalar`/`SetFieldRef`, `ArrayLen`, `ArrayGet`/`ArraySet` (carrying
  exact `ArrayKind`), `EnumTag`, `EnumPayload`, `LoadString`.
- Explicit call instructions: `CallDirect(BodyIndex)`, `CallHelper(BodyIndex)`,
  `CallNative(NativeIndex)`, `CallClosure`, `CallInterface`.
- Precomputed per-safepoint live-reference bitsets for minimal Shadow Ref-Frame
  spills.

#### Two-Tier Execution Policy

| Tier | Engine | Role |
| --- | --- | --- |
| **Tier 0** | Portable Rust interpreter (`crates/kagari-runtime/src/vm/dispatch.rs`) | Instant startup, cold code, async suspension, debugger stepping, retained old-generation closures after reload. Increments a lightweight per-body `hotness: u32` counter on entry / loop back-edge. |
| **Tier 1** | Cranelift (`opt_level = "speed"`) | Triggered when `hotness >= JIT_THRESHOLD` (e.g., `256`; or eagerly at link time under `--jit-eager` / AOT). Compiles the hot body (with bounded inlining of small callees) and publishes its pointer into `CodeLease::dispatch_table`. |

#### Bounded Compile-Time Inlining

Inlining is the single biggest multiplier for Kagari's Script-implemented
collections (`Vec`, `HashMap`, `VecDeque`) and object-heavy workloads
(`DeltaBlue`, `Towers`, `Richards`, `Havlak`, `List`):

- **Scope:** Inline only `CallDirect` / `CallHelper` targets within the **same
  `CodeLease`** that are synchronous, non-async, and within a strict instruction
  budget (e.g., callee ≤ 40 instructions, total caller growth ≤ 4×, max inline
  depth = 3, no self-recursion except optional 1-level unroll).
- **Zero-cost diagnostics:** Each inlined instruction keeps a compact
  `InlineSiteId` referencing an off-line table `(inline_site -> (callee_body, callee_pc, parent_site))`
  stored on the `JitImage`. The table is **never touched on the happy path**; on
  a cold trap, Runtime decodes the exact innermost `(body, pc)` (and optional
  logical stack frames) matching interpreter behavior.
- **Logical depth preservation:** An inlined call still respects
  `Limits::max_depth` because any non-recursive inline chain has a static
  compile-time depth `D`; the caller checks `depth_remaining >= D` once in its
  prologue!

#### Zero-OSR Hot Reload & Debugger Coexistence

- **Hot reload (`v1` → `v2`):** Because reload happens only at an idle
  synchronous boundary ([simplified-hot-reload-design.md](simplified-hot-reload-design.md)),
  there are zero active Tier 1 frames on the call stack at publication time.
  - `v2` publishes a fresh `CodeLease` with a fresh `dispatch_table` starting in
    Tier 0 (instant reload latency, no blocking recompile of cold functions).
  - Any `v1` closure or `Future` retained on the heap holds `v1`'s exact
    `CodeLease`; its Tier 1 entries are marked invalidated upon supersession so
    retained `v1` code executes cleanly in Tier 0 (selecting `v1` helpers and
    `v2` ordinary calls per [spec/module-activation.md](spec/module-activation.md#live-installations-and-call-selection)).
  - **No on-stack deoptimization, no code patching of running loops, no
    dependency graph tracking which caller inlined which callee across versions.**
- **Debugger coexistence:** Debugger breakpoints are actor-local. When an actor
  attaches a debugger or sets exclusions, it passes a Tier-0-only dispatch table
  (or clears `allow_jit` for excluded bodies) without mutating any shared
  `CodeLease`.
- **Cooperative cancellation:** Under `#[cfg(not(feature = "cancellation"))]`
  (default), Tier 1 emits **zero cancellation instructions**. Under
  `#[cfg(feature = "cancellation")]`, loop back-edges emit a 3-instruction
  inline check: `load.u8 [vmctx.cancel_flag]; brnz cold_cancel` — eliminating
  `call_indirect native_poll`.

### 3.5 Pillar 5: Cold-Path Isolation & Inline Fast-Path Allocation (Phase 4)

Once Phases 1–3 remove `native_effect` and `native_call`, allocation-heavy
programs (`Towers`, `Storage`, `Json`) become bounded by small-object
allocation:

1. **Bitmap Page Fast-Path Allocation (matches `heap/page.rs` directly):**
   `heap/page.rs` uses 7 fixed size classes (`[16, 32, 48, 64, 128, 256, 512]`
   bytes) where each 4 KiB page stores `occupied: [u64; 4]` at offset `+0`.
   For a known constant size class `C`, `JitVmCtxV2` can cache
   `(active_page_ptr, active_word_idx, live_bytes, gc_threshold)`:
   - Fast path (~8–10 CLIF instructions): check `live_bytes + stride < gc_threshold`;
     load `free = !occupied[word]`; if `free == 0` jump `alloc_slow`; compute
     `bit = tzcnt(free)`; set bit in `occupied[word]`; `ptr = page + 128 + slot * stride`;
     write `ObjHeader` (`u64` store); bump `live_bytes += stride`.
   - Slow path (`alloc_slow`): advances to next word/page or runs GC and retries.
   - **Zero change to the GC collector or page format!**
2. **Optional Escape Elimination / Scalar Replacement (Phase 4):**
   After small-function inlining, short-lived `Option<Ref>` values (like `Towers`
   or `List` iterator steps) and non-escaping local structs become visible inside
   a single `JitBody`. Scalar-replacing non-escaping `MakeEnum` / `MakeStruct`
   into SSA `(tag, payload)` variables eliminates millions of heap allocations
   **without** contaminating Kagari's global `GcSlot` representation with tagged
   pointers (which previously regressed general pointer operations in IE06–IE13).

---

## 4. Semantic Guarantees & Dependency Boundary Matrix

JIT v2 must preserve every observable Kagari contract:

| Contract | How JIT v2 Preserves It |
| --- | --- |
| **Checked numerics** | Overflow (`sadd_overflow`/`uadd_overflow` etc.), div/rem by zero, shift bounds, float-to-int saturation and NaN→0 lower directly to exact CLIF ops with cold traps (reusing existing `lower/numeric.rs` semantics). |
| **Trap order & completed effects** | Instructions execute in left-to-right program order; memory writes commit before subsequent operations; cold traps report the exact failing `(body, pc)` without replaying prior writes. |
| **GC precision & non-escaping handles** | Every live `GcSlot` across any safepoint is rooted in `vmctx.ref_sp` (`scratch.refs`). Host handles never cross into raw Rust references; `check_parkable` remains on external host/parking boundaries. |
| **`Limits` parity** | `vmctx.stack_limit` enforces native stack safety (`NativeStackOverflow`), `vmctx.depth_remaining` enforces `Limits::max_depth`, and `ref_sp` / `alloc_slow` enforce `Limits::bytes` and heap quota. |
| **Host panic & reentry safety** | `catch_unwind` wraps top-level Rust→JIT entry and `call_native` host provider calls; sticky reentry faults/cancellations cannot be masked by a provider returning `Ok`. |
| **Reload semantics** | Ordinary calls use current `CodeLease`; reload occurs at idle boundary; `v1` JIT is invalidated so retained `v1` closures run safely in Tier 0. |
| **Async & task scheduling** | Async bodies and suspended tasks execute in Tier 0; synchronous calls invoked from task contexts respect `allow_jit` eligibility without breaking suspension boundaries. |
| **Crate & feature isolation** | Pure-interpreter and AOT-loader-only builds keep **zero** dependency on `kagari-codegen-cranelift`; `HeapLayoutContract` lives in `kagari-exec` with `const _` assertions in `kagari-runtime`. |

---

## 5. Phased Implementation Plan (`JV01`–`JV04`)

Each phase is independently shippable, testable, and benchmarkable on both
Windows x64 and macOS ARM64 from a single portable Rust codebase:

### Phase `JV01`: Direct Heap Memory Access + `opt_level = "speed"`
- **Deliverables:**
  1. Enable `opt_level = "speed"` in `CraneliftBackend::host_isa()`.
  2. Define `HeapLayoutContract` in `kagari-exec` and add compile-time `const _`
     layout assertions in `kagari-runtime/src/heap/storage.rs`.
  3. Introduce `JitBody` (replacing `ScalarBody` for Tier 1) carrying typed ref
     slots and resolved struct/tuple/array/enum/literal operations.
  4. Lower compact struct field get/set, packed array len/get/set, inline & heap
     enum test/payload, `LoadString`, and `MoveRef` directly in CLIF.
  5. Keep calls and allocations on direct typed helpers (removing `EffectScalars`
     packing and `Arc::clone` on hot heap ops).
- **Acceptance Gates:**
  - Differential parity tests (Tier 0 vs Tier 1) covering all array widths,
    OOB traps, readonly guards, inline & heap enums, wide objects, and GC.
  - Probe confirms **0 `native_effect` calls** in the hot loops of `Sieve`,
    `Mandelbrot`, `NBody`, and `List`.
  - Measurable multi-× speedup over pure interpreter on `Sieve`, `Mandelbrot`,
    `NBody`, and `List` on Windows x64 and macOS ARM64.

### Phase `JV02`: Native JIT-to-JIT Calls, Shadow Ref-Frames & Stack Guard
- **Deliverables:**
  1. Implement `JitVmCtxV2`, flat `CodeLease::dispatch_table`, `Fast` ABI
     multi-return `(val, status)`, and Interpreter↔JIT trampolines.
  2. Replace `native_call` + `stacker::remaining_stack()` per call with direct
     `Fast` calls, `sp < stack_limit`, and `depth_remaining` checks.
  3. Implement the Option A Shadow Ref-Frame protocol (`vmctx.ref_sp` /
     `ref_limit`) with per-safepoint liveness spilling and zero post-safepoint
     reloading.
  4. Restrict `catch_unwind` to top-level JIT entry and `call_native` host
     boundaries.
- **Acceptance Gates:**
  - GC stress tests forcing collection inside deeply nested JIT→JIT→Interp→JIT
    call chains with live references in registers and return values.
  - Exact parity tests for `Limits::max_depth`, `Limits::bytes`,
    `NativeStackOverflow`, host panics, and sticky reentry faults.
  - Measurable multi-× speedup on `Permute`, `Queens`, `Towers`, and `Richards`.

### Phase `JV03`: Tier 0/1 Hotness Compilation, Bounded Inlining & Reload Invalidation
- **Deliverables:**
  1. Add lightweight per-body hotness counters in Tier 0 and lazy Tier 1
     compilation publishing atomically into `dispatch_table` (retaining
     `--jit-eager` for full-native benchmarks and AOT).
  2. Implement bounded synchronous inlining on `JitBody` prior to CLIF lowering,
     plus cold-only `InlineSiteId` trap attribution.
  3. Implement reload invalidation: publishing `v2` retires `v1` Tier 1 entries
     so retained `v1` closures fall back cleanly to Tier 0 while `v2` warms up.
  4. Inline `#[cfg(feature = "cancellation")]` back-edge flag check (0
     instructions when feature is off).
- **Acceptance Gates:**
  - Hot-reload witness: run `v1` in Tier 1 → publish `v2` → retained `v1`
    closure runs in Tier 0 and calls `v2` (which warms into Tier 1) → verify
    call routing, trap locations, and zero stale inlined calls.
  - Cold-startup benchmark confirms no whole-image compile stall when lazy
    tiering is active.
  - Measurable speedup on collection/abstraction-heavy benchmarks (`DeltaBlue`,
    `Havlak`, `CD`, `Json`).

### Phase `JV04`: Inline Fast-Path Allocation, Escape Elimination & Unified AOT
- **Deliverables:**
  1. Implement inline bitmap page fast-path allocation for small fixed size
     classes (`heap/page.rs` `SLOT_SIZES`) with slow-path fallback on full page
     or GC threshold.
  2. Evaluate and implement intra-body scalar replacement for non-escaping
     `MakeEnum` (`Option<Ref>`) and `MakeStruct` after inlining.
  3. Rebase AOT object emission onto `JitBody` + `HeapLayoutContract` so JIT and
     AOT share one lowering pipeline.
  4. Evaluate retiring `crates/kagari-runtime/src/vm/dispatch/arm64/segment.s`
     once Tier 1 covers hot loops on both ARM64 and x86-64, returning Tier 0 to
     a single portable Rust implementation.
- **Acceptance Gates:**
  - Full 14-case AWFY 3-way report (Tier 0, Tier 1 JIT, Lua 5.4.9) on both
    Windows x64 and macOS ARM64, separating compile time, code memory, and
    steady-state runtime.
  - Independent compiler-free AOT deployment witness passing cross-body native
    execution and metadata tampering rejection.

---

## 6. Explicit Non-Goals

To keep the runtime understandable, auditable, and portable:

- **No x86-64 assembly interpreter or cross-architecture assembly generator.**
  Pure Rust Tier 0 (`0.9919×` Lua on Windows x64) + portable Cranelift Tier 1
  covers both x86-64 and ARM64 from a single codebase.
- **No on-stack replacement (OSR) or speculative deoptimization.** Idle-boundary
  reload + Tier 0 fallback for retained old-generation bodies makes OSR
  unnecessary.
- **No moving/copying GC rewrite as a prerequisite.** Non-moving bitmap pages
  are a strength for JIT simplicity; if a generational or moving collector is
  ever introduced later, upgrading Pillar 3 from Shadow Ref-Frames to Cranelift
  `UserStackMap` (or post-safepoint reloads) is a cleanly isolated change.
- **No polymorphic inline caches in v2.** Static typing already resolves struct,
  array, and direct calls; interface devirtualization can be considered later
  only if profiling identifies `CallInterface` as a top bottleneck after `JV03`.
