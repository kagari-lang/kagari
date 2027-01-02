# WebAssembly Backend (`WA00`–`WA08`)

**Tier 1 deployment proposal (WA02–WA08).** WA00–WA01 provide a
[static scalar producer](../../spec/codegen-backend.md#core-webassembly-scalar-producer)
and [differential harness](../../architecture/native.md#wasm-scalar-lowering).
Browser Wasm-JIT and WASI deployment remain queued on the
[roadmap](../../implementation-roadmap.md#other-queued-designs).
[Architecture](../../architecture.md), [native execution](../../architecture/native.md),
[backend contracts](../../spec/codegen-backend.md), [GC ownership](../../architecture/gc.md),
and [shared codegen](shared-codegen.md) remain authoritative.

## 1. Goals, Non-Goals, and Architectural Choice

Extend the **Linear-Memory Core WebAssembly backend** to execute its
portable `.wasm` modules against the existing `wasm32` build of `kagari-runtime`
(which already uses 4-byte `GcPtr` / `GcSlot`, 8-byte `ObjHeader`, 4-byte ref
array elements, 8-byte `ScalarBank` words, and boxed enums via
`GcSlot::inline_enum` returning `None` on non-64-bit targets).

### Two deployment targets, one producer

1. **Browser Wasm-JIT (`kagari-web`):** [kagari-web](../../../crates/kagari-web/src/lib.rs)
   already runs `kagari-runtime` inside `wasm32-unknown-unknown`. Because
   browsers cannot execute native x64/arm64 JIT pages, compiling verified
   Compact into `.wasm` modules and instantiating them against the **same
   linear `WebAssembly.Memory`** provides native-speed execution in the browser
   while preserving exact VM semantics and fallback.
2. **Portable Sandbox AOT (WASI / Wasmtime):** Compile verified Compact offline
   into `.wasm` paired with the `wasm32` `kagari-runtime` (first targeting
   `UpdateMode::Static` due to Wasmtime `Store` instance lifetime semantics;
   see §3.5).

### Why Linear-Memory Core Wasm (and not WasmGC or native-host function sandboxing)

| Alternative | Why rejected for Tier 1 |
| --- | --- |
| **WasmGC (`struct`/`array`/`ref`)** | Conflicts with four core Kagari guarantees: (1) per-actor byte quotas (`max_heap_bytes`) and deterministic `Native` payload `Drop` / `NativeFinalizerPanicked` isolation ([gc.md](../../architecture/gc.md)); (2) zero-copy `FixedNumericArray` / Host borrow views over linear bytes; (3) seamless per-function fallback to the Rust VM sharing one actor heap; (4) live hot-reload code-lease retirement tied to precise tracing. |
| **Native 64-bit Rust host + Wasmtime function JIT** | A Wasm instance cannot dereference 64-bit host `GcHeap` pointers directly. Marshaling every field/array access across the Wasm-host FFI boundary would be slower than the interpreter. Sandboxed server execution should place the **entire actor `Runtime`** inside the Wasm instance and exchange coarse data at the host boundary. |

### Zero platform pollution guardrails

Three non-negotiable engineering boundaries keep Wasm support strictly isolated
from native execution:

1. **Physical isolation and opt-in feature gating (`kagari-runtime`):** Wasm
   admission, invocation, and helper bridging live in a **dedicated module
   behind a default-off opt-in Cargo feature** (e.g. `wasm-backend`) inside
   `kagari-runtime`. Never retrofit or pollute native `vm/jit.rs`, `JitImage`,
   or `JitEntryFn`. Default non-Wasm builds (`kg`, native servers, foreign SDKs)
   pull **zero** `wasm-encoder`, `wasmtime`, or `wasm-bindgen` dependencies and
   pay **zero** extra branches on native hot paths.
2. **Data-driven abstraction — no `if is_wasm` sprawl:** Never scatter
   `if is_wasm { ... } else { ... }` checks across `kagari-exec`,
   `kagari-bytecode`, or `kagari-codegen`. Parameterize pointer/slot widths,
   field/card offsets, and `inline_enum` capability via one read-only
   **`TargetLayout`** table (`TargetLayout::NATIVE64` vs `TargetLayout::WASM32`).
   Replace host-dependent `offset_of!(JitVmCtx, ...)` leaf IDs in
   `physical/numeric.rs` with a strongly-typed **`LeafHelper`** enum mapped by
   each backend independently (to `JitVmCtx` offsets on native backends, or Wasm
   import indices in `kagari-codegen-wasm`).
3. **Zero compromise on 64-bit native optimizations:** 64-bit native targets
   (Cranelift and LLVM) retain their existing compact object layouts and
   64-bit `inline_enum` fast paths unchanged; `wasm32` reuses `kagari-runtime`'s
   existing 32-bit boxed enum layout. Neither target weakens the other.

### Non-goals

- Do not bypass the [Compact verification boundary](../../architecture.md#compact-verification-boundary)
  or consume compiler MIR directly.
- Do not depend on external C/LLVM/Binaryen binaries at runtime (offline
  `wasm-opt` may be an optional build-time post-pass only, run strictly before
  final validation and digest binding).
- Do not use Asyncify, JSPI, or experimental Wasm Stack Switching as the primary
  async execution model.
- Do not treat Wasm bytecode validation as a sandbox isolating generated code
  from the shared-memory Kagari Runtime; generated modules remain **trusted
  producer output** ([bundle trust contract](../../spec/aot.md#bundle-and-trust-contract)).

## 2. Pipeline, Target-Aware Projection, and Crate Ownership

```text
.kgr -> kagari-compiler -> Verified Compact (.kbc / .kapp)
                                   |
.kbc ------------------------------+
                                   v
           kagari-bytecode verification (target-independent wire/type proof)
                        /                     \
          interpreter linking       target-parameterized projection (Wasm32)
                                                |
                                 kagari-codegen (Graph, Guards, Schedule)
                                                |
                                 kagari-codegen-wasm (pure Rust wasm-encoder)
                                                |
                          +---------------------+---------------------+
                          |                                           |
             kagari-web (Browser Wasm-JIT)              Offline WASI / Wasmtime AOT
      shared Memory + actor-owned dispatch Table       Wasm manifest + .kbc + .wasm bundle
```

### Critical architectural boundary: target awareness begins before codegen

Keep the [target-aware projection boundary](../../architecture/native.md#wasm-scalar-lowering)
when adding managed operations. `physical::enumeration::emit` and
`physical::access::{product, buffer}` do not all fall back automatically
when `Memory::direct_heap() == false`. A guard may prove a direct load
local even when a helper requires a published frame. Use a conservative
fixed-frame `Binding::Rebindable` schedule for Runtime transfers and
retain each original word PC.

| Owner | Responsibility | Explicitly forbidden |
| --- | --- | --- |
| `kagari-exec` | Define one read-only `TargetLayout` (`NATIVE64` vs `WASM32`), host-width-independent Poll IDs and a strongly-typed `LeafHelper` enum, and split portable manifest identity from target-specific deployment metadata. | Scattering `if is_wasm` branches, or using build-host `usize::BITS` / `offset_of!(JitVmCtx, ...)` to describe cross-compiled `wasm32` layouts. |
| `kagari-bytecode` | Keep Compact verification target-independent; parameterize storage/enum/projection binding via `TargetLayout` rather than host `usize::BITS`. | Requiring Wasm metadata inside `.kbc` wire format or weakening 64-bit `inline_enum` layouts. |
| `kagari-codegen` | Share `Graph`, `Dominance`, `Guards`, `Schedule`, and incremental `Emit`/`Memory` traits parameterized by `TargetLayout` and `LeafHelper` ([shared-codegen.md](shared-codegen.md)). | Reintroducing a universal `BackendBuilder` rewrite (`CG01–05`) or branching on `is_wasm` in shared passes. |
| `kagari-codegen-wasm` | Pure-Rust Core Wasm emitter (`wasm-encoder`): CFG structuring, parallel-copy Phi lowering, `Emit`/`Memory`, deterministic module assembly. | Dependencies on frontend crates, `kagari-runtime`, or mandatory external CLI tools; never enabled in default non-Wasm builds. |
| `kagari-runtime` | Isolate Wasm admission/invocation & helper bridge in a **dedicated module gated by a default-off opt-in feature** (`wasm-backend`), reusing upper-layer GC roots/leases/fallback. | Modifying or polluting native `vm/jit.rs`, `JitImage`, or `JitEntryFn`; adding branches to native hot paths; forging `stack_bytes`. |
| `kagari-web` / `kagari` / `kg` | Orchestrate browser `WebAssembly.Module` instantiation (Worker-confined, actor-owned `WebAssembly.Table`) or offline Wasm AOT bundling. | Reusing Rust's internal indirect function table or executing unverified bundles. |

## 3. Core Technical Design

### 3.1 Target Feature Baseline, Module ABI, and Runtime Admission

Target the universally shipped Core Wasm baseline:

- **Required:** Wasm 1.0 MVP + `sign-ext`, `nontrapping-float-to-int-conversions`
  (`trunc_sat`), `multi-value`, `bulk-memory`.
- **Optional (explicitly gated):** `reference-types` (only if generated Wasm
  code itself executes `table.set`/`ref.null func`; otherwise host/JS manages
  table writes), `tail-call` (optional; see WA07), `simd128` (deferred).
- **Explicitly excluded from baseline:** `memory64`, `gc`, `exceptions`,
  `stack-switching`.

Every generated child Wasm module imports from `"kagari"`:

- `(import "kagari" "memory" (memory 1))` — shared actor linear memory (matching
  sharedness, address type, and limits of the Runtime instance).
- `(import "kagari" "dispatch" (table 0 funcref))` — **actor-owned** dispatch
  table (in `kagari-web`, created via `new WebAssembly.Table({ element: "anyfunc", initial })`,
  **never** reusing Rust/LLVM's own indirect function table).
- Controlled Runtime helper exports bridging to `vm/jit` (`native_effect`,
  `call_from_jit`, `native_poll`, `remember`, `f32_rem`, `f64_rem`, etc.) with
  explicit wasm32 C/Wasm ABI signatures.
- **Child module hygiene:** forbid arbitrary active data/element segments,
  side-effectful `start` functions, and assumptions about Rust's
  `__stack_pointer`. Use Wasm locals and Runtime-allocated scratch exclusively.

#### Dedicated Wasm admission & two-layer return ABI

Existing native admission (`vm/jit.rs::remaining_stack` returning `None` on
`wasm`, `exit.rs` naked FP capture, `JitCode` storing `JitEntryFn`) cannot be
reused verbatim. Introduce a dedicated Wasm admission/invocation path reusing
the same upper-layer execution semantics (`return_from_jit`,
`finish_native_return`, `RootSite::{Inputs, Suspended}`):

- **Internal Wasm-to-Wasm private calls:** use Wasm `multi-value` `(result i64 i64)`
  carrying the `call.rs` two-word protocol (`success(pc, home)` / `failure(status)`
  + payload or `JitTrapOrigin`).
- **Runtime public entry adapter:** expose an explicit `ctx / args / out -> i32`
  adapter (never relying on Rust tuple ABI layout), preserving
  `GroupResult::marker()`, 24-bit PC `JitTrap::status`, positive helper
  failures, `JIT_STATUS_TAIL = 7`, actual terminal Return word PC, and
  per-reentry fault/reply/guard-floor isolation.
- **Never use Wasm `unreachable` for Kagari traps:** Every Kagari trap
  (checked overflow, div/rem by zero, signed `MIN / -1` and `MIN % -1`,
  negative shift, bounds failure, cancellation) branches to an explicit error
  epilogue so admitted-suffix cleanup, Host borrow release, and outer
  synchronous reentry frames remain intact.
- **Logical depth vs physical stack:** `call_depth` in actor context provides a
  **logical** limit only (counted uniformly across Wasm<->VM transitions and
  synchronous Host reentry, distinguishing pre-admission rejection from
  admitted frames so errors never double-decrement). Route deep/unbounded
  recursion through VM or explicit trampolines, and treat any engine-raised
  `StackOverflow` trap as a fatal instance fault (never reusing state).

### 3.2 GC Roots, Linear Memory Semantics, and 32-Bit `TargetLayout`

- **Memory growth vs bank relocation (precise distinction):**
  - Kagari's GC is **nonmoving**; Wasm `memory.grow` preserves existing linear
    address offsets inside Wasm code.
  - What *does* invalidate addresses: (1) Rust `Scratch.refs` / `ScalarBank`
    `Vec` reallocation on growth (requiring `refresh_jit_banks` reload after any
    transfer/reentry); (2) non-shared `memory.grow` detaching old **JS**
    `ArrayBuffer`/`TypedArray` views in `kagari-web` (must re-view after calls).
- **Full frame publication (`WA02`):** Mirror live references in the Reference
  Bank via `RootSite::{Inputs, Suspended}` and `CallFrame::publish`/`retire`,
  protecting continuing caller uses across collecting calls and reentry (e.g.,
  `update(p); read(p)` where `p` is the caller's sole alias).
- **32-bit `TargetLayout` (`WA04`, `direct_heap() == true`):**
  Parameterize pointer/root width (`4` vs `8`), header offsets, field offsets,
  array element strides, card-table addressing, and context offsets:
  - **Field offsets:** `FieldLayout::word * 8` is **invalid** on `wasm32`.
    Example: an object with 2 refs + 1 `i64` places Ref 0 at `8`, Ref 1 at `12`,
    and Scalar 0 at `16` (not `8`, `16`, `24`). Compute checked target byte
    offsets using `FieldCounts::scalar_offset` rules.
  - **Reference array card table:** On `wasm32`, card byte address is
    `base + 8 + 4 * physical_extent + (index >> 6)` (not `<< 3`). Check bounds
    on full index carrier before narrowing to `i32` address; test **63/64,
    125/126, and 127/128/129** element boundaries (matching
    `crates/kagari-runtime/src/heap/arrays/tests.rs` 32-bit size-class cuts).
  - **Boxed enums on `wasm32`:** Keep `GcSlot::inline_enum` disabled on 32-bit
    targets; disable 64-bit immediate/33-bit payload fast paths in WA04 rather
    than inventing a second GC encoding.

### 3.3 Hot Reload (`WA05`) and Mixed VM Fallback

- **Unified banked ABI for dispatch slots:** Because `call_indirect` enforces
  exact function signatures (trapping on mismatch, null, or OOB), a single
  `wasm_to_vm_trampoline` cannot stand in for heterogeneous Wasm signatures.
  Start with one uniform banked slot ABI `(ctx: i32, window: i32, out: i32) -> i32`
  so compiled wrappers and VM trampolines are freely interchangeable in the
  same table; add proven private typed fast paths only after stability.
- **Collision-free slot allocation:** Do **not** pack ordinary slots in `[0..N)`
  immediately before pinned closure/Future slots in `[N..)`—adding a new
  ordinary function in v2 collides with slot `N`. Maintain an explicit logical
  slot -> physical table index allocator (or separate ordinary and pinned
  tables), handle `Table.grow` `RangeError` before publication, and commit
  updates atomically at each actor's outer boundary.
- **Per-actor adoption & assumptions:** Actors sharing an installation can sit
  on different adopted generations and therefore must **not** share one
  in-place-mutated ordinary dispatch table. Start with `Binding::Rebindable` so
  v1 closures never inline v1 `damage(x)` across reload boundaries.

### 3.4 Cooperative Cancellation in Browser Workers and Async Execution

- **Cancellation (`WA03`):**
  - `JitVmCtx::cancel_flag` is a pointer (`*const AtomicBool`), **not** an
    inline boolean—generated Wasm must load the pointer and then read the
    target flag (or use an explicit wasm32 context field), and must follow
    `EXECUTION_CANCELLATION` / `Poll::enabled` without duplicating checks on
    Runtime calls or turning Return/GC/allocation into polls.
  - Explicitly separate two browser cancellation modes:
    1. **Default mode:** Worker termination (Stop/Reset, matching current
       `BrowserSession::cancel` limitations—no cleanup/output guarantee).
    2. **Cooperative cross-thread mode:** Shared cancellation signal (via
       `SharedArrayBuffer` under cross-origin isolation or a host-polled shared
       flag) shared identically by VM and Wasm code.
- **Async (`WA07`):** Keep `Await` and resume scheduling in the interpreter
  until [NA08](../../plans/native-execution.md#async-native-lowering) lands the
  verified state-machine contract, then lower explicit `entry`/`resume`
  functions directly without suspending across a live Wasm stack frame.
- **Certified self-tail calls (`WA07`):** Prefer lowering certified self-tail
  restarts into an ordinary Wasm `loop` with parallel-copy parameter updates so
  `tail-call` remains an optional optimization rather than a hard requirement.

### 3.5 Portable WASI / Wasmtime AOT (`WA06`)

- **Target-neutral manifest split:** `kagari-exec::native_bundle` is currently
  Windows PE/COFF specific (`program.dll`, `MAX_PE_IMAGE_BYTES`, `stack_bytes`).
  Split common verified identity (bytecode digest, build contract, Runtime/helper
  ABI, update/cancellation policy, body table) from a Wasm deployment record
  (Runtime Wasm digest, required Wasm features, memory/table/context ABI,
  import/export layout).
- **Distinguish `.wasm` vs `.cwasm`:** Portable `.wasm` eliminates the Kagari
  compiler at deploy time (Wasmtime still compiles Wasm to native); Wasmtime
  precompiled `.cwasm` eliminates Wasm compilation too, at the cost of
  engine/CPU/version coupling. State explicitly which compiler is excluded in
  each acceptance test.
- **Wasmtime `Store` instance lifetime:** In Wasmtime, instances created in a
  `Store` are reclaimed only when the entire `Store` is dropped. Therefore
  **WA06 initially scopes Wasmtime AOT to `UpdateMode::Static`** (single actor,
  bounded WASI capabilities, explicit `Store` lifetime). Long-lived reloadable
  Wasmtime deployment requires a separate store-recycling/instance-reclamation
  design rather than a naive 100-generation soak in one `Store`.
- **Browser CSP & memory:** Document `'wasm-unsafe-eval'` CSP requirements,
  side-effect-free instantiation checks, and separate measurement of bundle
  size, compile peak memory, compile time, instantiation time, and warm
  throughput.

## 4. Phased Implementation Plan and Acceptance Gates

| Phase | Scope | Acceptance evidence before advancing |
| --- | --- | --- |
| **WA02** | Dedicated Wasm Runtime admission/invocation & controlled helper exports (`native_effect`, `call_from_jit`, `native_poll`, `remember`), fixed-frame `RootSite::{Inputs, Suspended}` publication, `refresh_jit_banks`, mixed Wasm<->VM calls, synchronous reentry, forced GC stress. | Forced GC on sole surviving caller alias (`update(p); read(p)`), bank reallocation/growth, nested reentry, Host borrow cleanup on traps, and GC-oracle reachability checks; no forged `stack_bytes` or `JitEntryFn` casts. |
| **WA03** | Browser Wasm-JIT in `kagari-web`: shared `WebAssembly.Memory`, actor-owned `WebAssembly.Table` (separate from Rust indirect table), JS TypedArray view refresh, CSP check, default Worker termination vs opt-in shared-signal cooperative cancellation. | Real Chromium + Worker tests: cold compile/instantiate, warm repeat vs VM, JS view validity across `memory.grow`, `Table.grow` failure handling, Stop/Reset, fatal trap isolation, and stale installation refusal. |
| **WA04** | Target-parameterized `TargetLayout` (`Wasm32` vs `Native64`) across `kagari-exec`/`kagari-bytecode`/`kagari-codegen` + `direct_heap() = true`: checked target byte field offsets, 32-bit ref array card table (`base + 8 + 4 * extent + (index >> 6)`), `Guards` bounds-check elimination, boxed enum preservation. | Cross-compiled from 64-bit host; differential + GC-stress tests covering 2-ref+1-scalar field offsets, **63/64, 125/126, and 127/128/129** array/card boundaries, aliasing, readonly views, and committed prefixes on trap. |
| **WA05** | Hot reload in browser/actor runtime via uniform banked slot ABI `(ctx, window, out) -> i32`, collision-free physical slot allocator (or split tables), per-actor adopted tables, `Binding::Rebindable`, and lease cleanup. | v1/v2 closure scenario, v2 newly-added ordinary functions (no pinned-slot collision), staggered multi-actor adoption, bytecode-only fallback patch, stale-update rejection, and verified strong-reference release. |
| **WA06** | Target-neutral manifest split + WASI / Wasmtime **`UpdateMode::Static`** bundle (distinguishing portable `.wasm` vs precompiled `.cwasm`, optional pre-digest `wasm-opt`, trusted-producer validation). | Independent Wasmtime host verifies `.kbc` + `.wasm` + manifest; rejects tampered digest, policy, features, imports/exports, or active segments; enforces explicit `Store` teardown. |
| **WA07** | Certified self-tail restart lowered to Wasm `loop` (with optional `tail-call` evaluation) + NA08 async `entry`/`resume` lowering. | 100k+ deep self-tail recursion with constant stack, and compiled async suspension/wake/GC/reload differential tests on stripped input. |
| **WA08** | Benchmarks and CI matrix (`kagari-web` Chromium suite + Wasmtime Linux/Windows/macOS). | Separate reporting of artifact size, compile peak memory, compile time, instantiate time, and warm throughput vs VM across AWFY and game-logic kernels. |
