# WebAssembly Backend (`WA00`–`WA08`)

**Proposal only (Priority Tier 1).** No Wasm codegen crate, browser Wasm-JIT,
or WASI/Wasmtime AOT deployment artifact is shipped by this document. The
[roadmap](../../implementation-roadmap.md#other-queued-designs) owns activation.
[Architecture](../../architecture.md), [native execution](../../architecture/native.md),
[backend contracts](../../spec/codegen-backend.md), [GC ownership](../../architecture/gc.md),
and [shared codegen](shared-codegen.md) remain authoritative.

## 1. Goals, Non-Goals, and Architectural Choice

Add a **Linear-Memory Core WebAssembly backend (`crates/kagari-codegen-wasm`)**
that compiles independently verified Compact programs into portable `.wasm`
modules executing against the existing `wasm32` build of `kagari-runtime`.

### Two deployment targets, one producer

1. **Browser Wasm-JIT (`kagari-web`):** [kagari-web](../../../crates/kagari-web/src/lib.rs)
   already runs `kagari-runtime` inside `wasm32-unknown-unknown`. Because
   browsers cannot execute native x64/arm64 JIT pages, compiling verified
   Compact into `.wasm` modules and instantiating them against the **same
   linear `WebAssembly.Memory`** provides native-speed execution in the browser
   while preserving exact VM semantics and fallback.
2. **Portable Sandbox AOT (WASI / Wasmtime):** Compile verified Compact offline
   into `.wasm` paired with the `wasm32` `kagari-runtime` (either linked into
   one sandboxed actor module or loaded as reloadable child modules in
   Wasmtime), enabling deterministic cross-platform sandboxing without a host C
   toolchain.

### Why Linear-Memory Core Wasm (and not WasmGC or native-host function sandboxing)

| Alternative | Why rejected for Tier 1 |
| --- | --- |
| **WasmGC (`struct`/`array`/`ref`)** | Conflicts with four core Kagari guarantees: (1) per-actor byte quotas (`max_heap_bytes`) and deterministic `Native` payload `Drop` / `NativeFinalizerPanicked` isolation ([gc.md](../../architecture/gc.md)); (2) zero-copy `FixedNumericArray` / Host borrow views over linear bytes; (3) seamless per-function fallback to the Rust VM sharing one actor heap; (4) live hot-reload code-lease retirement tied to precise tracing. |
| **Native 64-bit Rust host + Wasmtime function JIT** | A Wasm instance cannot dereference 64-bit host `GcHeap` pointers directly. Marshaling every field/array access across the Wasm-host FFI boundary would be slower than the interpreter. Sandboxed server execution should place the **entire actor `Runtime`** inside the Wasm instance and exchange coarse data at the host boundary. |

### Non-goals

- Do not bypass the [Compact verification boundary](../../architecture.md#compact-verification-boundary)
  or consume compiler MIR directly.
- Do not depend on external C/LLVM/Binaryen binaries at runtime (offline
  `wasm-opt` may be an optional build-time post-pass only).
- Do not use Asyncify, JSPI, or experimental Wasm Stack Switching as the primary
  async execution model.
- Do not weaken overflow, bounds, UTF-8, cancellation, or hot-reload semantics.

## 2. Pipeline and Crate Ownership

```text
.kgr -> kagari-compiler -> Verified Compact (.kbc / .kapp)
                                   |
.kbc ------------------------------+
                                   v
                      kagari-bytecode verification
                        /                     \
          interpreter linking        verified projection (&[Option<JitBody>])
                                                |
                                 kagari-codegen (Graph, Guards, Schedule)
                                                |
                                 kagari-codegen-wasm (pure Rust wasm-encoder)
                                                |
                          +---------------------+---------------------+
                          |                                           |
             kagari-web (Browser Wasm-JIT)              Offline WASI / Wasmtime AOT
         shared WebAssembly.Memory + dispatch Table     manifest + .kbc + .wasm bundle
```

| Owner | Responsibility | Explicitly forbidden |
| --- | --- | --- |
| `kagari-exec` | Parameterize target heap layout (`TargetLayout`: `Native64` vs `Wasm32`), keep `NativeBundleManifest` target-neutral, preserve ABI/status encodings. | Host-`usize`-dependent constants for cross-compiled targets; Wasm binary encoding. |
| `kagari-codegen` | Own `Graph::optimized`, `Dominance`, `Guards`, `Schedule::derive`, and incremental `Emit` / `Memory` traits ([shared-codegen.md](shared-codegen.md)). | Reintroducing a universal `BackendBuilder` rewrite (`CG01–05`). |
| `kagari-codegen-wasm` | Lower `Graph` + `Schedule` to Core Wasm bytes via pure Rust `wasm-encoder`: CFG structuring, parallel-copy Phi lowering, `Emit`/`Memory`, import/export/table layout, deterministic metadata. | Dependencies on frontend crates, `kagari-runtime`, or mandatory external CLI tools. |
| `kagari-runtime` | Link wasm32 helpers, expose shared linear memory and `funcref` dispatch slots, enforce admission/depth/cancellation, own VM fallback trampoline and code-lease retirement. | Parsing source or running a Wasm compiler inside core VM dispatch loops. |
| `kagari-web` / `kagari` / `kg` | Orchestrate browser `WebAssembly.Module` instantiation (Worker-confined) or offline AOT bundling and verification. | Trusting unverified `.wasm` bytes without manifest/digest binding. |

Because `kagari-codegen-wasm` uses pure Rust `wasm-encoder`, the compiler crate
itself compiles to `wasm32-unknown-unknown` and can run inside `kagari-web`
without native build tools.

## 3. Core Technical Design

### 3.1 Target Feature Baseline and Module ABI

Target the universally shipped Core Wasm baseline (all modern browsers and
Wasmtime):

- **Required:** Wasm 1.0 MVP + `sign-ext`, `nontrapping-float-to-int-conversions`
  (`trunc_sat`), `multi-value`, `bulk-memory`.
- **Optional (feature-gated):** `tail-call` (`return_call` / `return_call_indirect`)
  for certified scalar self-tail calls; `simd128` deferred to measured kernels.
- **Explicitly excluded from baseline:** `memory64` (browser perf penalty and
  runtime `wasm32` mismatch), `gc`, `exceptions`, `stack-switching`.

Every generated Wasm module imports from the `"kagari"` namespace:

- `(import "kagari" "memory" (memory 1))` — shared actor linear memory (in
  `kagari-web`, the Rust `wasm-bindgen` linear memory).
- `(import "kagari" "dispatch" (table 0 funcref))` — stable-slot dispatch table
  owned by the actor/installation.
- Fixed Runtime helper imports (`kagari_effect`, `kagari_call_slot`,
  `kagari_call_closure`, `kagari_call_interface`, `kagari_remember_parent`,
  `kagari_f32_rem`, `kagari_f64_rem`, etc.).

#### Explicit status/reply return — never Wasm `unreachable` for Kagari traps

Reuse the two-word reply encoding from
[call.rs](../../../crates/kagari-codegen/src/compact/physical/call.rs) via Wasm
`multi-value` return `(result i64 i64)` (or status `i64` + context reply slot):

- **Concrete failure scenario:** Suppose a loop performs two array writes and
  overflows on iteration 3 under checked arithmetic. Emitting Wasm `unreachable`
  or letting `i32.div_s` hardware-trap would unwind directly through all active
  Wasm frames, losing the exact Compact word PC, bypassing admitted-suffix
  cleanup, leaking active Host borrow reservations, and corrupting synchronous
  reentry outer frames.
- **Required behavior:** Every Kagari trap (checked overflow, division/remainder
  by zero, signed `MIN / -1`, negative shift, bounds violation, cancellation)
  branches to an explicit error epilogue returning `failure(status)` after
  recording the exact Compact word PC in the context. Only internal compiler
  bugs or fatal memory corruption may hit `unreachable`.

#### Stack headroom protection

Wasm hides the host JIT's physical stack frame size; static byte bounds like
Windows x64 COFF unwind reports are unavailable. Instead, maintain an explicit
`call_depth: u32` counter in the linear-memory actor context: increment and check
against a bounded limit on entry, decrement on every normal/error exit, and map
any host-caught Wasm `StackOverflow` trap to a fatal/controlled fault without
reusing corrupt state.

### 3.2 CFG Structuring (*Beyond Relooper*) and Phi Lowering

`JitBlock` graphs allow arbitrary edges, whereas Core Wasm permits only
structured `block`, `loop`, `if`, and `br_table`.

1. **Dominator-tree structuring (Norman Ramsey, *Beyond Relooper*, 2022):**
   - Reuse the `Dominance` tree and RPO order already computed in
     [graph.rs](../../../crates/kagari-codegen/src/compact/graph.rs).
   - Identify loop headers (blocks with incoming backedges) and merge nodes
     (blocks with >= 2 forward predecessors), placing `block` wrappers around
     merge nodes and `loop` wrappers around headers in reverse post-order.
   - For reducible CFGs (virtually all source-compiled Kagari bodies), this
     produces zero-overhead nested `block`/`loop`/`br_table` with no synthetic
     state variable.
2. **Irreducible loop fallback (preserving Compact independence):**
   - Because Compact is an independent executable format, an external bytecode
     rewriter can produce an irreducible cycle. Detect irreducible strongly
     connected components (multiple entry headers) and wrap **only that local
     SCC** in a localized `loop { br_table(scc_state) }` dispatcher, keeping
     the rest of the function zero-overhead.
3. **Simultaneous SSA edge arguments (parallel-copy lowering):**
   - Compact/MIR edge arguments assign simultaneously. Before emitting a
     branch (`br` / `br_if` / `br_table`), decompose the edge's copy set into a
     acyclic topological sequence plus cycle-breaking temporary locals (e.g.,
     `(a, b) = (b, a)` lowers to `tmp = a; a = b; b = tmp`).

### 3.3 Scalar Operations, Overflow Policy, and Floats

Implement [Emit](../../../crates/kagari-codegen/src/compact/physical.rs) with
exact Compact semantics ([value-semantics.md](../../spec/value-semantics.md#explicit-integer-arithmetic)):

- **Integer widths:** Map `i8`/`i16`/`i32`/`u8`/`u16`/`u32`/`char`/`bool` to
  Wasm `i32` (explicitly masking/sign-extending narrow widths at boundaries) and
  `i64`/`u64` to Wasm `i64`.
- **Checked arithmetic (`Emit::checked`):** Wasm has no carry/overflow flags:
  - `i32` add/sub/mul: widen to `i64`, compute, compare against `[i32::MIN, i32::MAX]`
    (or `[0, u32::MAX]` for unsigned).
  - `i64` add/sub: standard branchless sign-bit / unsigned-wrap overflow tests.
  - `i64` mul: fast check via `i64.clz` / high-word product decomposition (or
    split 32x32->64 partial products) branching to trap on overflow.
- **Division and remainder:** Guard `rhs == 0` and (for signed) `lhs == MIN && rhs == -1`
  **before** `div_s`/`rem_s`/`div_u`/`rem_u` unless `Guards` proves them
  impossible.
- **Shifts:** Guard negative signed shift counts before masking to `W - 1`,
  because Wasm shifts silently wrap counts modulo bit width.
- **Floating-point:**
  - `Float::Saturate` maps directly to `i32.trunc_sat_f32_s`,
    `i64.trunc_sat_f64_u`, etc. (guaranteed non-trapping, NaN -> 0).
  - `Float::Leaf` (floating remainder) calls imported `kagari_f32_rem` /
    `kagari_f64_rem` (non-collecting).
  - Bit transfers (`read_bits` / `define_bits`) use `i32.reinterpret_f32` /
    `i64.reinterpret_f64` preserving exact IEEE NaN bit patterns.

### 3.4 GC Roots, Managed Memory, and `TargetLayout` Separation

Wasm locals cannot be scanned by a conservative or stack-map GC. Follow the
proven fixed-frame bank protocol from
[llvm-aot.md](../../plans/llvm-aot.md#roots-and-managed-objects):

- **Root publication:** Live managed references are mirrored into the linear
  memory Runtime Reference Bank before any collecting effect, call, or reentry.
  After any transfer, reload bank base pointers and live references from the
  actor context (linear memory growth via `memory.grow` or bank reallocation
  invalidates cached base addresses).
- **Two-phase heap access rollout:**
  1. **Phase A (`Memory::direct_heap() == false`):** Reuse the existing fallback
     hook in [memory.rs](../../../crates/kagari-codegen/src/compact/physical/memory.rs)
     so all managed field/array reads, writes, allocations, and write barriers
     route through Runtime effect imports. Zero changes to `kagari-exec::heap`
     are required to reach full functional correctness on scalar + mixed paths.
  2. **Phase B (`TargetLayout` abstraction + `direct_heap() == true`):**
     Currently [kagari-exec/src/heap.rs](../../../crates/kagari-exec/src/heap.rs)
     and [kagari-codegen-llvm](../../../crates/kagari-codegen-llvm/src/lib.rs#L37)
     hardcode 64-bit little-endian assumptions (`size_of::<usize>()`, 8-byte
     ref slots, 64-bit card-table stride, 33-bit inline enum shift). Introduce an
     explicit `TargetLayout { ptr_bytes: 4 | 8, ... }` in `kagari-exec`—never
     reading the build host's `usize::BITS`—so a 64-bit build machine can
     cross-compile exact `wasm32` direct heap loads, `Guards`-elided bounds
     checks, card-table marks, and `kagari_remember_parent` barrier calls.

### 3.5 Hot Reload and Mixed VM Fallback

Wasm's `funcref` table matches Kagari's [call selection model](../../spec/module-activation.md#live-installations-and-call-selection)
directly:

- **Shared table layout:** One actor installation owns a growable `dispatch`
  table (`table 0 funcref`):
  - **Ordinary stable slots `[0..N)`:** Updated atomically when an actor adopts
    a compatible successor. Every ordinary call compiles to
    `call_indirect (type $sig) (table $dispatch) (i32.const $slot)`.
  - **Pinned body slots `[N..)`:** Allocated per published module generation for
    closures, Futures, and retained bodies. Never overwritten by later updates;
    reclaimed only after the owning generation's code lease drops to zero.
- **Concrete reload scenario:** Module `M1` (v1) defines a closure capturing
  multiplier `2` and calling ordinary `damage(x)` (v1 returns `x + 1`; v2 in
  `M2` returns `x + 3`). Both `M1` and `M2` import the same `memory` and
  `dispatch` table. Upon adopting v2, Runtime writes `M2.damage` into
  `dispatch[slot_damage]`. Calling the retained v1 closure invokes its pinned
  `M1` slot (keeping capture `2`), whose inner `call_indirect $slot_damage`
  resolves to `M2.damage(10) == 13`, yielding `26`. An actor still inside a v1
  turn sees `22` until its next outer boundary.
- **Mixed VM fallback:** Any uncompiled body (unsupported operation, debug
  observation active, or bytecode-only patch) populates its `dispatch` slot with
  a lightweight `wasm_to_vm_trampoline` wrapper that hands the evaluated window
  and slot ID to `kagari-runtime`'s interpreter.
- **Retirement:** Once the last `code lease` for `M1` is dropped by GC, Runtime
  clears `M1`'s pinned table slots (`ref.null func`) and drops the
  `WebAssembly.Instance` handle so the Wasm engine reclaims compiled machine
  code safely without native DLL unload hazards.

### 3.6 Cooperative Cancellation and Async Execution

- **Cancellation:** At every `Poll::Call`, `Poll::Jump`, and `Poll::Taken` site
  retained by `Graph`, emit `i32.load` on the actor context's `cancel_flag`
  offset; if non-zero, branch to the explicit cancellation epilogue. In browser
  Web Workers this complements [kagari-web](../../../crates/kagari-web/src/lib.rs)
  (and when paired with SharedArrayBuffer / Worker interrupts, stops tight
  script loops cleanly).
- **Async:** Never suspend across a live Wasm stack frame. Initial phases keep
  `Await` and resume scheduling in the interpreter (matching Cranelift/LLVM
  today). Once [NA08](../../plans/native-execution.md#async-native-lowering)
  lands the shared verified state-machine contract, `kagari-codegen-wasm` lowers
  the explicit `entry` and `resume` functions directly as ordinary Wasm
  functions—preserving GC-traced parked state, zero-overhead resumption, and
  cross-reload inner call selection.

## 4. Phased Implementation Plan and Acceptance Gates

| Phase | Scope | Acceptance evidence before advancing |
| --- | --- | --- |
| **WA00** | Crate skeleton (`kagari-codegen-wasm` + `wasm-encoder`), *Beyond Relooper* + irreducible SCC fallback + parallel-copy unit tests. | Structural verifier (`wasmparser::Validator`) passes on synthetic reducible, diamond, switch, loop-swap, and irreducible Compact CFGs; zero frontend/runtime crate dependencies. |
| **WA01** | Full scalar `Emit` lowering, checked/wrapping overflow, div/rem/shift guards, float ops, `Poll` cancellation, explicit two-word error epilogue, `direct_heap() = false`. | Differential test suite in Wasmtime vs VM on stripped `.kbc`: exact results, exact failing word PC, actual Return PC, NaN bits, signed zero, cancellation, and depth exhaustion. |
| **WA02** | Runtime wasm32 integration: Reference Bank publication, `kagari_effect` + mixed Wasm<->VM call trampolines, synchronous reentry, forced GC stress. | Forced GC at argument handoff, result return, bank growth, and nested reentry; Miri/GC-oracle reachability checks pass; Host borrow/loan cleanup verified on traps. |
| **WA03** | Browser Wasm-JIT in `kagari-web` (shared `WebAssembly.Memory` dynamic module instantiation inside Web Worker). | Real Chromium + Worker tests: cold compile/instantiate, warm repeat speedup vs VM, cancellation, Stop/Reset, panic/fault isolation, and memory reclamation. |
| **WA04** | `kagari-exec::TargetLayout` (`Wasm32` vs `Native64`) + `direct_heap() = true`: direct fields, arrays, `Guards` bounds-check elimination, card-table write barriers. | Cross-compiled from 64-bit host; differential + GC-stress tests covering 63/64-element card boundaries, aliasing, readonly views, and committed prefixes on trap. |
| **WA05** | Hot reload via shared `dispatch` `funcref` table + multi-module instantiation (`M1`/`M2`) + code-lease retirement. | v1/v2 closure scenario, staggered multi-actor adoption, bytecode-only fallback patch, stale-update rejection, and sustained 100-generation soak without instance/table leaks. |
| **WA06** | Portable WASI / Wasmtime AOT bundle format (`NativeBundleManifest` wasm32 target + optional `wasm-opt` pass). | Compiler-free Wasmtime host loads verified `.kbc` + `.wasm` + manifest; rejects tampered digest, policy, target, or ABI; measures build size/time and warm throughput. |
| **WA07** | Optional `tail-call` lowering for certified self-tail calls and async NA08 entry/resume lowering. | Differential tests on deep tail recursion (100k+ steps without stack growth) and compiled async suspension/wake/GC/reload on stripped input. |
| **WA08** | Benchmarks and CI matrix (`kagari-web` browser suite + Wasmtime Linux/Windows/macOS). | Separate compile/instantiate from warm execution; report Wasm vs VM ratio across AWFY and game-logic kernels with exact engine versions and feature flags. |
