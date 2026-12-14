# Performance-First Runtime, GC, JIT & Host Boundary Review (`6eb7c931d`)

> **OC10.** [Shared optimization and physical work](#16-shared-optimization-and-physical-work)
> updates §15 with production VM and JIT substitution and object layout.

> **IE23.** [Calls and abstraction costs](#15-calls-and-abstraction-costs)
> updates §14 with the retained leaf, array and numeric changes and
> the heap-limit decision subsequently resolved in OC02.

> **M1 Max follow-up.** The [closing review](#14-interpreter-convergence-on-apple-arm64)
> supersedes earlier descriptions of the execution loop, managed layout
> and Native returns. The [measured result](performance-baseline.md#ie13-final-m1-max-comparison)
> applies to the original 14 inputs on macOS ARM64.

> **After SC06:** [§13](#13-string-and-bulk-byte-operations-after-sc06) separates
> the cost of building text from JSON traversal and encoding. The proposed
> bulk operations have not been benchmarked or added to the API.

> **Script collections and closed Native bindings are installed.** The
> [SC06 comparison](performance-baseline.md#sc06-script-collections-windows-x64)
> measured regressions, not a speedup. The Native findings in §3 and §8–11 describe
> earlier revisions. Their API sketches, profiles and measurements are historical,
> not current authoring guidance or evidence of a speedup after migration.
> See [Script storage](architecture/runtime.md#library-owned-collections) and
> [closed registration](native-registration.md#closed-declarations-and-typed-calls).

> **P1 update.** The eager `Err` traces, four weak tables and `result_chain`
> timings below describe earlier revisions. P1 removes `ErrorOrigins`, the
> `reports_failure` bit and Result-specific opcodes and Native helpers. Both
> variants use [ordinary `MakeEnum`](../crates/kagari-runtime/src/vm/dispatch/effects.rs).
> `?` still calls `Try` in P1; a Core intrinsic is planned for P2. Neither
> construction nor propagation captures a stack. Native code can call
> [`NativeCtx::capture_backtrace() -> Result<ErrorTrace, NativeFault>`](../crates/kagari-runtime/src/vm/native.rs)
> to request a [bounded snapshot](../crates/kagari-runtime/src/vm/backtrace.rs)
> independently of the payload. This is not yet a script API.

> **Native providers (2026-12-12).** [§11](#11-native-provider-boundaries-at-d93f69a0f)
> reviews the safe and trusted API proposal against `d93f69a0f`, including
> removal candidates and a separate four-way length experiment.

> **Collection costs (2026-12-12).** [§10](#10-collection-execution-costs-after-the-native-migration)
> compares equivalent logical operations, nested VM drives and storage access
> at `15d8fb28c`. See the [implementation and new measurements](stdlib-expansion-plan.md#collection-execution-work)
> for the four changes since that baseline.

> **Sixth pass (2026-12-12).** [§9](#9-native-api-and-collection-storage-after-the-pilot)
> reviews the completed pilot, the open declaration matcher, scoped calls
> and storage. It supersedes the ordering in §8.4.

> **Fifth pass (2026-12-12).** [§8](#8-native-runtime-and-std-after-ip19)
> covers Native entry, generic storage, callbacks and Std after IP19. It
> includes a reproduced frame-free entry fault and new collection profiles.

> [Shared program publication](architecture/runtime/reload.md) supersedes the
> two-generation sketch. The evidence model now separates frame records and
> persistent recipes from concrete coverage. See [§7.1](#71-new-findings).
>
> [§7.5](#75-never-and-normal-completion-in-mir) follows the cold-loop regression
> through MIR and records the original compilation and Native linking failures.
> [IP17](interpreter-performance-plan.md#ip17-normal-completion-in-concrete-mir)
> covers their resolution and measurements.

> **Fourth pass (2026-12-12):** [§7](#7-fourth-pass-after-ip16) records the
> compiler size boundary, cold-branch regressions, remaining suspension analysis
> and cross-layer costs. [§7.4](#74-recommended-order) gives the revised order.

> **Post-IP16 priorities (2026-12-12):** See [§6.5](#65-post-ip16-interpreter-and-native-priorities)
> for the current register-window, execution-PC and Native validation questions.
> IP16 removed the `resolved` table described in §§1.4 and 5.6, not the repeated
> instruction records or the checked scalar indexing.

> **Implementation status (2026-12-11):** This is a historical architectural
> review, not the current driving contract. [IP14 await-only driving](interpreter-performance-plan.md#ip14--await-only-driving-in-progress)
> has removed transfer slicing and budgeted drive APIs, with selected native,
> Node and actual Chrome Worker/UI validation passing. `Runtime::drive_ready()`
> and `drive_observed(observer)` drain ready work, parking only on unfinished
> awaits; no automatic CPU fairness is promised. Separately authorized
> [J07](cranelift-expansion-plan.md#j07--synchronous-jit-in-scheduled-execution-in-progress)
> admits synchronous JIT calls during unobserved JIT scheduling, while async
> resumes, observed drives and AOT scheduling stay interpreted. Playground
> Stop/Reset replace the Worker; no `yield_now` or `SharedArrayBuffer` cancellation
> is added. Proposals and timings below retain their historical context, not a
> claim that all proposed work or full site/CI acceptance has passed.

**Status:** This review spans six passes. The first three were the original
performance-first snapshot at commit `6eb7c931d` (post-`IP13`, `NC01`–`NC06`, `J01`–`J06`, and
`SL01`–`SL03`), a second pass at `68c48f666` focused on architecture,
execution flows and core data structures (§5), and an independent source-first
review at `c22ba3a6a` (§6). The fourth pass at `0ec9a0e3d` (§7) follows IP14–16
and J07. The fifth pass at `97353144a` (§8) follows IP17–19. The sixth pass
at `e9c2e80c9` (§9) follows the provider pilot. Earlier sections
describe the costs at their respective revisions.
This document records structural
findings, measured baselines already captured in
[performance-baseline.md](performance-baseline.md), cross-cutting language-feature
trade-offs, and a recommended convergence roadmap. It does not activate an
implementation phase on its own; adopted work moves into the
[implementation roadmap](implementation-roadmap.md) and owning plans.
Factual errors are corrected in place where they would mislead implementation;
§5.1 records the second-pass corrections and §6.2 records the third-pass
corrections, including limitations of the proposed simplified reload design.
§7.4 updates the prerequisite ordering in §6.4, which superseded §4.3 and §5.9.

**Methodology & Limits:** Static code audit across `kagari-runtime`,
`kagari-codegen-cranelift`, `kagari-exec`, `kagari-bytecode`, `kagari-stdlib`,
and `kagari-mir` combined with existing measured baselines in
[performance-baseline.md](performance-baseline.md). The second pass read the
interpreter core, heap/GC, linking, the verifier, the native call paths, the
stdlib collections and the async scheduler first-hand, and covered the
contracts/reload pipeline, Host boundary, task system and JIT backend with
parallel full-file deep reads whose claims were re-verified against source
before acceptance. The first two passes ran no new benchmarks;
all speedups or targets mentioned in §4 are engineering
estimates that must be validated by paired measurements. Quantities in §5 were
counted from source, not measured. The third pass read the core implementations
before comparing the two review documents, modified no source, and ran no builds,
tests or benchmarks. §6 labels recorded measurements separately from static
inferences and proposed semantic changes. §7 distinguishes new CLI probes from
prior Release measurements, disassembly and unmeasured hypotheses.

---

## Executive Summary

Kagari's core foundation is sound and does **not** need a ground-up rewrite:
static typing, split untagged scalar / exact reference banks (`Scratch`), a
compact 8-byte non-moving object header with bitmap-page sweep, and isolated
single-driver actors are all aligned with mature high-performance VMs.

The performance gap and high code complexity come from **three systemic layers
built on top of that foundation**:

1. **Static execution facts are not consistently separated from dynamic checks.**
   The runtime-side footprint includes substantial contract encoding and
   verification, while execution still reconstructs some fixed layout/type facts.
   This does not make every check redundant: dynamic indices, actual enum variants,
   Host borrowing and provider-submitted ownership require separate evidence (§6.2).
2. **Some internal operations use unnecessarily general Native boundaries.**
   Collections, reference-returning adapters and JSON expose repeated validation,
   temporary external roots and graph walks. Plain scalar Math already uses a
   lighter Bound path; not all stdlib calls incur all of these costs. The recorded
   `arrays` 15.24× and `maps` 36.53× Lua ratios establish a performance gap, not
   an isolated causal attribution to any single check.
3. **Cranelift JIT/AOT computes scalars natively but bridges many other operations.**
   Calls, managed effects and polls use C-ABI helpers; the Cranelift optimization
   setting remains `none`. In J06, **41 of 47 workloads are slower than the
   interpreter; 24 reach at least twice its time**, including one above 5×.
   Source inspection identifies candidate costs, not their measured CPU shares.

The third pass adds a separate concern: lifetime and preparation choices retain
historical data/code, hide memory pressure, and scale compilation with more than
the executable work actually demanded (§6.1).

### Runtime-Side Production Footprint (`6eb7c931d`)

Across the five runtime-side crates (`src/` + `tests/`), there are 143,382 raw
lines (**88,496 production lines** + 54,886 test lines):

| Subsystem | Prod LOC | Share | Key Crates / Directories |
| :--- | ---: | ---: | :--- |
| Contracts, wire codecs, verification & reload proofs | **47,274** | **53.4%** | `kagari-exec` (25,629), `kagari-bytecode` (16,208), `runtime/code` (5,437) |
| VM dispatch, calls, scheduler, parking, JIT/Native bridges | 17,320 | 19.6% | `kagari-runtime/src/vm` |
| Native bindings, generic storage & standard library | 10,697 | 12.1% | `runtime/native` (6,904), `kagari-stdlib` (3,793) |
| GC & heap storage | 5,561 | 6.3% | `kagari-runtime/src/heap` |
| Public API, Host store & Task queue | 5,541 | 6.3% | `runtime/api` (3,632), `runtime/host` (1,225), `runtime/task` (684) |
| Cranelift code generation | **1,693** | **1.9%** | `kagari-codegen-cranelift` |

This path-classified footprint is larger than the VM and native backend, but it
also includes ordinary identities, declarations, layouts and executable safety
validation. It is not a count of removable reload-only code. The raw-line totals
above and the differently scoped effective-LOC estimates in §5.5 are historical
observations, not interchangeable measurements or code-removal targets.

---

## 1. Runtime Execution Engine: Interpreter & Cranelift JIT/AOT

### 1.1 Measured Baseline Summary

From [performance-baseline.md](performance-baseline.md):

- **Pure interpreter vs. PUC Lua 5.4.9 (`IP13` closure on Apple M1 Max,
  `f7c6e746`, plus `NC05` Windows collections):**
  - 39 of 45 rows remain >1.5× Lua. Only short-lived allocation beats Lua:
    `alloc_short_lived_struct` (**0.79×**) and `alloc_short_lived_enum`
    (**0.89×**).
  - Representative ratios: `arithmetic` 1.38×, `branches` 1.58×, `calls` 1.83×,
    `fibonacci` 2.90×, `switch_dispatch` 3.00×, `struct_field_rw` 3.14×,
    `enum_match` 3.31×, `interface_poly` 3.56×, `array_ref_rw` 4.50×,
    `closure_captured_cell` 5.11×, `option_chain` 7.32×, `forms_byte_state`
    10.36×, `arrays` **15.24×**, `result_chain` **19.48×**, `maps` **36.53×**.
- **Compact Interpreter vs. Cranelift JIT vs. Windows AOT (`J06`, Windows
  i9-12900K, Cranelift 0.137.1, 46/47 full-native):**
  - JIT/AOT beat the interpreter on **only 6 pure scalar/control workloads**:
    `arithmetic` (2.6× faster than interp / 2.25× faster than Lua), `branches`
    (3.4× / 2.3×), `forms_direct` (3.2×), `switch_dispatch` (5.7× / 2.1×),
    `float_f64_loop` (4.0× / 3.0×), and `nested_loop` (3.1×).
  - On the remaining **41 of 47 workloads**, JIT/AOT take longer than the
    interpreter: 17 are below 2×, 23 are between 2× and 5×, and one is above
    5×. These counts apply to both native routes. Selected examples follow;
    the final column is a static candidate explanation, not isolated timing.

| Workload | Interpreter | Cranelift JIT | JIT / Interp | Candidate cost path (static) |
| :--- | ---: | ---: | ---: | :--- |
| `calls` | 349.4 µs | 992.4 µs | **2.84× slower** | `native_call` FFI + `catch_unwind` + 2× stack-limit checks |
| `fibonacci` | 795.4 µs | 2,311.4 µs | **2.91× slower** | Same per-call FFI round-trip on recursion |
| `call_one_arg_scalar` | 1,262.4 µs | 4,835.7 µs | **3.83× slower** | Per-call FFI around a 1-op body |
| `call_multi_arg_ref` | 2,115.3 µs | 10,747.3 µs | **5.08× slower** | 5× `MoveToOutRef` `native_effect` FFI + `native_call` |
| `struct_field_flat_rw` | 1,881.4 µs | 5,267.0 µs | **2.80× slower** | Every field read/write exits to `native_effect` |
| `enum_match` | 4,435.0 µs | 13,320.8 µs | **3.00× slower** | `EnumTag` + payload reads exit to `native_effect` |
| `option_chain` | 12,661.0 µs | 44,029.7 µs | **3.48× slower** | Boxed `Option` alloc + tag/payload FFI + `native_call` |
| `alloc_short_lived_struct` | 3,326.1 µs | 10,236.2 µs | **3.08× slower** | Every allocation exits to `native_effect` |
| `interface_poly` | 4,294.8 µs | 11,250.4 µs | **2.62× slower** | `CallInterface` exits to `native_call` |

### 1.2 What Is Fundamentally Sound

- **Split scalar/reference banks**
  ([`Scratch`](../crates/kagari-runtime/src/vm/scratch.rs#L8-L23)): eliminates
  numeric boxing, avoids 48-bit NaN-boxing fragility, and gives exact root
  scanning (`&scratch.refs`) with zero metadata decoding.
- **Overlapping outgoing-argument / callee-local windows**
  ([`CallHandoff`](../crates/kagari-runtime/src/vm/dispatch.rs#L394-L407)):
  matches Lua 5.4's sliding register window for zero-copy ordinary calls.
- **Compact 24-byte `CallFrame` and TLS `Scratch` pooling**
  ([`vm.rs`](../crates/kagari-runtime/src/vm.rs#L530-L539),
  [`scratch.rs`](../crates/kagari-runtime/src/vm/scratch.rs#L291-L342)): keeps
  idle actor memory near ~720 B.
- **Epoch-based active-image calls** (`frame.image == 0`): keeps lock-free
  dispatch during execution while retaining exact `Arc<CodeLease>` for older
  computations.

### 1.3 Cranelift JIT/AOT Structural Flaws

**Status after [JV07](jit-v2-architecture-design.md#jv07-final-evidence).**
The diagnoses below describe the review revision. In the current JIT,
bounded calls can be substituted or [linked](architecture/runtime/calls.md#same-image-machine-calls).
Machine calls can defer publication, and fixed allocations may reserve a
GC-owned slot. The ordinary adapter remains significant for dynamic
interfaces, short Native callbacks and growing collections. Returns
carry their exact PC without a poll. Automatic cancellation controls
taken loop back edges. The [optimization-level screen](jit-v2-architecture-design.md#jv00-cranelift-settings)
found no uniform benefit from enabling the e-graph pass. Use the
[execution contract](spec/execution.md) for current obligations.

1. **No JIT-to-JIT direct calling convention**
   ([`lower/call.rs`](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs#L92-L164),
   [`vm/jit.rs`](../crates/kagari-runtime/src/vm/jit.rs#L123-L218),
   [`vm/jit/call.rs`](https://github.com/kagari-lang/kagari/blob/6eb7c931dbf5859ce892c98bc16f0243be6fc0cf/crates/kagari-runtime/src/vm/jit/call.rs#L25-L219)):
   Calls enter the indirect `extern "C"` `native_call` helper and its panic
   boundary. An ordinary nested script call then selects and admits its target,
   pushes a `Scratch` frame and recursively drives it; a native callee adds
   `try_run_native` entry preparation. This is not one identical path for all
   calls: a successful certified self-tail restart avoids the child-frame
   drive, while `CallNative` invokes its adapter instead of a script body.
   The ordinary native-to-native path includes repeated lease, stack and
   return preparation. The stack checks are
   TLS-cached limit compares (§5.1), not OS calls; the cost is the FFI
   round-trip, panic scope and spill, not the probe itself.
   - *Mature VMs (Wasmtime, LuaJIT, V8, HotSpot):* JIT-to-JIT calls stay on the
     native CPU stack and register ABI (`call rel32` or a single indirect load
     through a hot-reload code-pointer table), using a single inline
     `sp < vmctx.stack_limit` compare instead of OS probes or `catch_unwind`.
2. **Managed operations at the original revision**. Each root move and
   object access previously required a helper packet. [JV02](jit-v2-architecture-design.md#jv02-rooted-transfers-and-compact-tails)
   replaced that path with direct bank operations, guarded loads and stores,
   and [current lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs).
   Allocation, uncertain layouts and operations needing Host traversal
   still use [Runtime dispatch](../crates/kagari-runtime/src/vm/jit/effect.rs).
3. **Unconditional C-ABI `native_poll` on every loop back-edge and return**
   ([`lower.rs`](../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs#L402-L413),
   [`vm/jit.rs`](../crates/kagari-runtime/src/vm/jit.rs#L293-L313)):
   Every `ForLoop`, `JumpBack`, `Poll`, and `Return` emits `call_indirect` into
   `native_poll` + `catch_unwind`, forcing caller-saved register spills across
   every loop iteration.
   - *Mature VMs (Wasmtime epoch interruption, V8 StackGuard, HotSpot safepoint
     poll):* emit a single `load + test + jnz slow_poll` on a combined
     `vmctx.poll_flag` word.
4. **Cranelift `opt_level` is never enabled**
   ([`kagari-codegen-cranelift/src/lib.rs`](../crates/kagari-codegen-cranelift/src/lib.rs#L111-L135)):
   `host_isa` sets only `use_colocated_libcalls` and `is_pic`; Cranelift
   defaults to `opt_level = "none"`, disabling mid-end egraph passes (GVN,
   LICM, constant folding, strength reduction).

### 1.4 Interpreter Structural Bottlenecks

1. **Bloated 12 B × `span` expanded instructions + serial `pc` + single `match`
   branch** ([`code.rs`](../crates/kagari-runtime/src/code.rs#L1161-L1180),
   [`dispatch.rs`](../crates/kagari-runtime/src/vm/dispatch.rs#L135-L610)):
   Each wire word expands to 12 B `PreparedInstruction` (repeated 1–3× per
   instruction = 12–36 B) plus 4 B `resolved` (vs. fixed 4 B in Lua 5.4).
   `pc += record.len` creates a serial load-use dependency; a single Rust
   `match op` funnels ~90 opcodes through one indirect jump (BTB thrashing);
   `drive_until_boundary` has a 736 B stack frame and checks `debug.is_some()`
   on every opcode.
2. **Heavyweight `CallClosure` (4.7–5.1× Lua)**
   ([`closures.rs`](../crates/kagari-runtime/src/vm/closures.rs#L211-L245),
   [`callables.rs`](../crates/kagari-runtime/src/heap/callables.rs#L41-L61)):
   Every closure invocation runs a `CallableTable` `HashMap` lookup, a lineage
   check, a **full structural `Vec<Ty>` signature comparison**
   (`signature.params == *params && signature.result == **result`), capture
   count re-verification, and `copy_within` shifting all arguments right to
   prepend captures.
3. **Untrusted verified field and array access**
   ([`aggregate.rs`](../crates/kagari-runtime/src/vm/aggregate.rs#L308-L511),
   [`arrays.rs`](../crates/kagari-runtime/src/vm/arrays.rs#L236-L302),
   [`storage.rs`](../crates/kagari-runtime/src/heap/storage.rs#L349-L460)):
   Every struct/enum/array access bounces through `#[inline(never)]` wrappers
   and re-runs null checks, `layout_tag` checks, `ObjKind` switches, mixed
   `TailHeader` alignment math, `GC_IMMORTAL | TUPLE_VALUE` checks, and slice
   bounds checks—despite static bytecode verification.
4. **Heavy `CallDirect` + `Return` protocol**
   ([`dispatch.rs`](../crates/kagari-runtime/src/vm/dispatch.rs#L352-L563),
   [`scratch.rs`](../crates/kagari-runtime/src/vm/scratch.rs#L122-L162)):
   3 polls per call (caller, callee entry, return), 10-field `Scratch::admits`
   check, per-call scalar zero-fill loop, and double ref `NULL`-fill (entry +
   return). The original actor-entry path also called `Subscription::advance`
   ([`publication.rs`](../crates/kagari-runtime/src/vm/publication.rs#L162-L192))
   under a shared publication `Mutex` on every entry. CP-F1 moved unchanged
   actors to an [atomic epoch check](architecture/runtime/reload.md#actor-entry-and-the-published-epoch).
5. **Historical eager stack trace on every `MakeResultErr` (`result_chain` 19.5×
   Lua at `6eb7c931d`):** Every `Err` construction walked up to 128 frames,
   binary-searched debug origins, cloned `Arc<ConcreteFunctionIdentity>`, copied
   source URIs of up to 4 KiB into `Box<str>`, and inserted into `ErrorOrigins`
   even when `?` or `match` handled the value immediately.
6. **Secondary dispatch traps**: `Switch` always runs `binary_search_by_key`
   ([`code/control.rs`](../crates/kagari-runtime/src/code/control.rs#L28-L34));
   numeric escapes previously left the loop to reselect operations
   (superseded by [typed execution](interpreter-performance-plan.md#typed-numeric-execution)).
   `CallInterface` has no fast path or inline cache.
   `Fault`'s 37-variant (38 with `serde`) recursive `Box` drop glue forces
   awkward `Option` workarounds across `dispatch.rs`.

---

## 2. GC, Heap & Object Representation

### 2.1 Current Object & Allocator Model

- **`GcSlot` (`8 B`)**: `Option<NonNull<ObjHeader>>` — direct raw heap pointer,
  no handle indirection.
- **`ObjHeader` (`8 B`)**: `gc_color: u8`, `kind: ObjKind`, `layout_tag: u16`,
  `aux: u32`. Mixed objects (`WithTailHeader` / `Future`) add a 4 B
  `TailHeader` + 4 B padding (`16 B` header).
- **Allocator**: 4 KiB aligned pages across 7 size classes
  `[16, 32, 48, 64, 128, 256, 512]` with 128 B `PageHeader` bitmaps
  (`occupied`, `marked`), plus direct `std::alloc::alloc` (`heap.individual`)
  for larger/over-aligned/string-builder allocations.
- **Collector**: Stop-the-world, exact, non-moving, single-generation
  mark-sweep (`2×` growth factor, `256 KiB` floor, zero write barriers).

### 2.2 What Is Fundamentally Sound

- **Exact tracing with split ref/scalar tails**: scalar-only objects never
  enter the gray stack; mixed objects trace one contiguous `&[GcSlot]` slice.
- **8-byte header + out-of-line page bitmaps**: sweeping a page is 4 `u64`
  ANDs + 4 `popcnt`s without touching dead object cache lines—already beating
  Lua 5.4 on short-lived struct/enum allocation (`0.79×` / `0.89×`).
- **Non-moving collector**: avoids relocation fixups and write-barrier overhead
  while the runtime and JIT are still maturing.
- **Packed primitive widths in `Lane`s** (`1/2/4/8 B`): `Vec<u8>` stores 1 B
  per element.

### 2.3 Five Structural GC & Layout Bottlenecks

1. **No bump-pointer nursery / generational separation**
   ([`heap.rs`](../crates/kagari-runtime/src/heap.rs#L429-L451),
   [`page.rs`](../crates/kagari-runtime/src/heap/page.rs#L153-L265)):
   Every small allocation runs size-class search, layout computation, bitmap
   `trailing_zeros`, multiply, and window zeroing instead of a 2-instruction
   bump pointer. Worse, short-lived temporaries (`Option`, `Result`, strings,
   iterators) trigger full-heap STW marks + eager full-heap sweeps + linear
   scans of all `finalizers` and weak `HashMap`s (four at this baseline),
   scaling pause time with total live actor state.
2. **Dynamic division in page-slot lookup**
   ([`page.rs`](../crates/kagari-runtime/src/heap/page.rs#L65-L74)):
   `PageHeader::slot_bit` computes `data / usize::from(self.slot_size)` when
   looking up a page-backed object's mark bit. The divisor is loaded from the
   header; changing the size table alone does not establish a shift-based
   implementation. No instruction latency is established by this source
   expression. Preserve the 48 B density option until a constant-divisor or
   explicit-shift experiment justifies its removal (§6.2). `MarkCycle` also
   allocates a brand-new `gray: Vec<GcPtr>` every cycle
   ([`heap.rs`](../crates/kagari-runtime/src/heap.rs#L844)) and `PagePool`
   caches only 7 pages (28 KiB) behind a global `Mutex`.
3. **Most dynamic `String`s bypass pages and double-copy**
   ([`heap/strings.rs`](../crates/kagari-runtime/src/heap/strings.rs#L15-L58),
   [`vm/strings.rs`](../crates/kagari-runtime/src/vm/strings.rs#L45-L70),
   [`bundled/string.rs`](https://github.com/kagari-lang/kagari/blob/6eb7c931dbf5859ce892c98bc16f0243be6fc0cf/crates/kagari-runtime/src/native/bundled/string.rs#L216-L270)):
   `format_builtin`, `native_string`, `StringBuilder::to_string`, and
   `trim`/`slice`/`replace` allocate individual `malloc` blocks into
   `heap.individual` even for tiny strings; `trim`/`slice`/`replace` copy first
   into a Rust `String` and then copy a second time into GC memory; `StrConcatN`
   allocates a temporary GC ref array; and `String` has no cached hash field.
4. **Unpacked 8-byte scalars in built-in arrays and structs**
   ([`storage.rs`](../crates/kagari-runtime/src/heap/storage.rs#L684),
   [`arrays.rs`](../crates/kagari-runtime/src/vm/arrays.rs#L179-L193)):
   Every element of `[u8]`, `[bool]`, `[i32]`, `[f32]` and every scalar struct
   field widens to `u64` (8× bloat for `[u8]`/`[bool]`, 2× for `[i32]`/`[f32]`),
   cutting cache density and inflating `live_bytes`.
5. **Side `HashMap` proliferation & `RootSlab` misuse**:
   - Every generated closure inserts/looks up `CallableTable` (`HashMap`);
     every `Future` inserts into `FutureTable`; before P1, every `Result::Err`
     also inserted into `ErrorOrigins`. **After the very first hot reload (`epoch > 0`),
     every struct allocation inserts into `StructureOrigins` (`HashMap`)**
     ([`structure_origins.rs`](../crates/kagari-runtime/src/heap/structure_origins.rs#L50-L78)).
   - `RootSlab` ([`roots.rs`](../crates/kagari-runtime/src/heap/roots.rs#L64-L112))
     allocates an `Arc<Lease>` and acquires a `Mutex` **3–4 times** (including
     the deferred release drain) per create+drop lifecycle. It is built for
     cross-thread persistent host handles, yet call-local Native paths
     (`NativeCtx::borrow`, `construct_enum`, `scalar_pair`, `alloc_payload_root`,
     `dto`) misuse it instead of the zero-lock `GcHeap::scoped` stack.

---

## 3. Host Interop & Standard Library Boundary

### 3.1 The Architectural Mismatch (Comparison with Mature Runtimes)

The following conceptual tiers distinguish compiler intrinsics, restricted
Native leaves and general reentry. Kagari has partial leaf/Bound paths already;
its collections and reference-producing adapters expose the larger mismatch.
First-party ownership alone does not prove that an operation cannot allocate,
reenter, panic or observe mutable Host borrowing (§6.2):

| Tier | V8 | HotSpot JVM + Panama | Lua / LuaJIT | Kagari (`6eb7c931d`) |
| :--- | :--- | :--- | :--- | :--- |
| **Tier 1: Trusted stdlib / intrinsics** | Torque/CSA + TurboFan intrinsics (`Array.push`, `Map.get`, `Math.sin`) | Pure Java collections inlined by C2 + `@IntrinsicCandidate` | Trace-compiled table/math/string builtins | Missing (only 2 leaf interpreter arms: `str.len` & scalar `[T]::index`; still FFI in JIT) |
| **Tier 2: Restricted leaf native FFI** | `v8::CFunction` Fast API restricts JS allocation/reentry | Panama critical downcalls have restricted use | Stack-based C API; allocation/reentry depends on the operation | Partial: scalar Bound Math and selected Runtime leaves; not generally inlined by JIT |
| **Tier 3: General / reentrant Host FFI** | `FunctionCallbackInfo` and local handle scopes | JNI / general foreign calls | Protected calls and general C callbacks | Generic collections, JSON callbacks, reference-producing adapters and external Host paths, with different costs on each route |

### 3.2 Concrete Hot-Call Cost Traces

1. **Steady-state fluent `vec.push(x)` (no growth)**
   ([`vec.rs`](https://github.com/kagari-lang/kagari/blob/6eb7c931dbf5859ce892c98bc16f0243be6fc0cf/crates/kagari-stdlib/src/collections/vec.rs#L214-L221),
   [`generic.rs`](https://github.com/kagari-lang/kagari/blob/6eb7c931dbf5859ce892c98bc16f0243be6fc0cf/crates/kagari-runtime/src/vm/native/generic.rs#L465-L468),
   [`generic/lanes.rs`](https://github.com/kagari-lang/kagari/blob/6eb7c931dbf5859ce892c98bc16f0243be6fc0cf/crates/kagari-runtime/src/vm/native/generic/lanes.rs#L102-L194)):
   - Performs **3 separate full `checked_native_slot`** trips (`len`,
     `capacity`, `push_row`) on the same `Vec` (quarantine + `ObjKind` +
     `layout_tag` + `TypeId` + access guard each time), **3** `valid_scalar`
     checks, **1 global `AtomicU64` CAS** (`Scope::new`,
     [`generic.rs`](https://github.com/kagari-lang/kagari/blob/6eb7c931dbf5859ce892c98bc16f0243be6fc0cf/crates/kagari-runtime/src/vm/native/generic.rs#L115-L118)),
     and 2–4 `Arc` refcount ops.
   - **Critical `O(N^2)` trap when a Host schema is installed**:
     [`generic.rs:465-468`](https://github.com/kagari-lang/kagari/blob/6eb7c931dbf5859ce892c98bc16f0243be6fc0cf/crates/kagari-runtime/src/vm/native/generic.rs#L465-L468)
     runs `check_parkable` on every `Ref` returned by a generic native function.
     Because fluent `Vec::push` returns `Self`, whenever `self.host.is_some()`,
     [`check_parkable`](../crates/kagari-runtime/src/vm/host.rs#L266-L310)
     allocates a Rust `Vec` + `HashSet` and traverses **every element reachable
     from the `Vec`** on every single `push`, turning $N$ pushes on `Vec<Ref>`
     into `O(N^2)`.
2. **Zero-collision `map.get(k)` hit**
   ([`hash/table.rs`](https://github.com/kagari-lang/kagari/blob/6eb7c931dbf5859ce892c98bc16f0243be6fc0cf/crates/kagari-stdlib/src/collections/hash/table.rs#L30-L152)):
   - Pays **3 global `AtomicU64` CAS**, **6 `checked_native_slot` trips**,
     **4–6 runtime `HashMap<Ty, _>` lookups** (to fetch static builtin
     `TypeToken`s like `u32`/`i64`/`bool` and lane storage metadata!), **2 full
     VM reentries** with **2 TLS-cached stack-limit checks** (even
     for `i32` or `String` keys), and **1 GC allocation for `Option::Some`**
     (even `Option::None` is freshly GC-allocated on every miss).
   - Physically, one populated `HashMap` is fragmented across **8 separate heap
     allocations** (1 GC `LanePayload` + 1 528 B `Lanes` directory malloc + 6
     lane backing blocks) and registered in `heap.finalizers`
     ([`lanes.rs`](https://github.com/kagari-lang/kagari/blob/6eb7c931dbf5859ce892c98bc16f0243be6fc0cf/crates/kagari-runtime/src/heap/storage/native/lanes.rs#L143-L152)).
3. **`str.cmp()` returning a fieldless `Ordering` enum**
   ([`bundled/string.rs`](../crates/kagari-runtime/src/native/bundled/string.rs#L94-L116),
   [`enumeration.rs`](../crates/kagari-runtime/src/vm/native/enumeration.rs#L84-L196)):
   - Constructs `DefinitionId` + `Ty` **twice** per call, hashes `aggregates`,
     linearly scans variant names, builds a `DtoLayout`, allocates an
     `Arc<Lease>` `Root` (**3 `Mutex` locks**), and immediately drops it on
     return.
4. **`HostFn`, `HostGetField`, scalar math & `Json`**:
   - `HostLoans::new` ([`loans.rs`](../crates/kagari-runtime/src/host/store/loans.rs#L18-L22))
     heap-allocates a Rust `Vec` on every call with a borrowed handle and
     re-runs link-time-verified `Ty` and `Any::downcast_ref` checks;
     `host_field` ([`vm/host.rs`](../crates/kagari-runtime/src/vm/host.rs#L188))
     clones `Arc<CodeLease>` on every field read.
   - Scalar math (`f64::sin`, `i32::checked_add`) runs through `dyn Fn`
     (`NativeInvoker::Bound`) with no JIT intrinsics; `overflowing_add` mints a
     3-`Mutex` `RootSlab` lease for `(i32, bool)`.
   - `Json` parse/stringify builds a full duplicate Rust `serde_json::Value`
     tree and invokes 2–4 script closures per JSON node/entry.

### 3.3 Inherent Safe-Host Costs vs. Avoidable Stdlib Overhead

Important safe-Host obligations include owner/generation validity, dynamic
borrowing, permitted retention, rooting, reentrant stack protection and panic
containment. Some can move to a narrower admission boundary; others depend on
mutable state and cannot follow from bytecode verification alone.

A static **HostFree** proof can avoid graph traversal. A mere `MAY_CONTAIN_HOST`
bit does not encode current borrowing or stay transitively accurate after writes
through aliases; §6.2 explains the required semantic restrictions. Likewise,
inline stack checks do not replace the panic boundary required by the current
non-unwinding C ABI. Remove repeated preparation and overly broad carriers,
not these obligations without a replacement ownership model.

---

## 4. Cross-Cutting Dimensions: Language Trade-Offs, Compiler Ceiling & Roadmap

### 4.1 Language-Feature Cost vs. Complexity Matrix

When optimizing for performance and architectural clarity, language features
fall into clear cost tiers:

| Feature | Hot-Path Tax | Codebase Complexity Tax | Architectural Assessment |
| :--- | :--- | :--- | :--- |
| Static typing & monomorphization | **Negative (big win)** | Medium | **Keep**, and actually trust the verifier by removing redundant runtime re-checks. |
| Checked `i32`/`i64` arithmetic | **Low** (1–2 instrs) | Low | **Keep**; cheap in both interpreter and optimized Cranelift. |
| Runtime graph-BFS Host isolation (`check_parkable` / `reject_host_storage`) | **Extreme** (`O(N)`–`O(N^2)`) | High | **Redesign:** use a maintained static HostFree proof or explicitly prohibit persistent Host capture/storage. A header bit alone does not replace transitive alias and dynamic borrow checks (§6.2). |
| Always-boxed `Option`/`Result` + eager 128-frame `Err` trace (pre-P1) | **Historical** (7×–19.5× Lua, not current) | Medium | P1 removed automatic capture, P2 lowered standard `?` directly and P4/P5 inlined eligible enums in managed slots. [§12](#12-scalar-enum-transport-after-managed-slot-inlining) separates those gains from the unmeasured scalar ABI. |
| 32-transfer hard async slicing + total JIT exclusion of async/scheduled tasks | **High** (6 hot branches in `dispatch.rs`; 31 parks per 1,000-iter loop; 0% JIT on async code) | High | **Decided — Remove VM transfer-slicing `budget`:** delete `budget`, `yield_after_transfer`, `MAX_TRANSFERS_PER_SLICE = 32`, and `drive_bounded` from the core VM. Async tasks yield only at explicit `.await` (including `yield_now().await`); infinite-loop interruption uses `CancellationToken` when enabled (terminating cleanly via `Fault::Cancelled`, not mid-loop stack parking); stack/heap ceilings use `Limits`; sync callees inside async tasks become JIT-eligible. Browser Playground (`kagari-web`) handles interruption in its host adapter (`worker.terminate()` + restart, or `SharedArrayBuffer`-backed `CancellationToken`). *(Compile/verify/decode resource `Budget`s are unrelated and retained.)* |
| Per-call/loop `poll_pending()` (`CancellationToken` + non-alloc GC check + `Opcode::Poll`) | **High** (3 polls per call: `CallDirect`, entry `Opcode::Poll`, `Return*`, plus every loop back-edge; touches both `Arc<Cancellation>` and `GcHeap`; C-ABI FFI in current JIT) | Moderate | **Decided — Allocation-only GC checks + `#[cfg(feature = "cancellation")]`:** (1) Since each actor heap is single-threaded, remove `heap.collection_due_for(0)` from all non-allocating paths and check GC **only at heap allocation sites**; (2) retire `Opcode::Poll` and `Return*` polling; (3) gate execution-time `CancellationToken` polling behind an opt-in Cargo `#[cfg(feature = "cancellation")]` feature so normal trusted scripts pay **zero** cancellation instructions on loops/calls, while sandbox/timeout hosts and `kagari-web` opt in (checking only loop back-edges and calls via a standalone flag, never mixed with GC checks). |
| Full cross-generation hot reload (retained old closures/frames, correspondence proofs, `StructureOrigins`) | Low in interp; **High in JIT & post-reload struct alloc** | High; the ~47k mixed contract footprint is not reload-only | [Cumulative concrete coverage](simplified-hot-reload-design.md#concrete-obligations). Preserve allocation generation for bound fields, exact code leases and the actor-retirement and ABI constraints in §6.2. |

The table describes the reviewed baseline, not the current implementation.
[IP14](interpreter-performance-plan.md#ip14--await-only-driving-in-progress)
tracks transfer-slicing removal; [J07](cranelift-expansion-plan.md#j07--synchronous-jit-in-scheduled-execution-in-progress)
tracks scheduled synchronous JIT. A ready `.await` need not yield, and cancellation
is termination rather than fairness.

[IP15](interpreter-performance-plan.md#ip15--allocation-driven-gc-and-opt-in-cancellation-in-progress)
tracks the GC/cancellation change. The allocation check takes no token and still
queries pressure when the unlimited-quota estimate is zero. The native Return
stores its actual word PC directly; AOT checks one cancellation-mode bit before
loading the DLL. See the [execution contract](spec/execution.md#opt-in-execution-cancellation)
for the boundary between active execution, explicit tokens and task lifecycle.
The table's pre-change operation counts are not measured speedups.

### 4.2 Compiler / MIR Optimization & Benchmarking Ceiling

Even after fixing VM, GC, and FFI overhead, two upstream limits cap peak
performance:

1. **No inter-procedural MIR optimization**
   ([`kagari-mir/src/passes.rs`](../crates/kagari-mir/src/passes.rs#L94-L109)):
   MIR runs intra-procedural passes without general function inlining or
   cross-procedural escape analysis/SROA. Limited constructor/projection
   elimination already exists (`kagari-mir/src/passes/memory/constructors.rs:66-101`).
   Inlining ordinary calls also needs a reload-selection policy (§6.2).
   In addition, the bytecode slot allocator
   ([`slots.rs`](../crates/kagari-compiler/src/bytecode/compact_emit/slots.rs#L63-L120))
   reuses `TempId` slots only and pins every `LocalId` permanently, inflating
   frame sizes, zeroing cost, and `ParkedFrame` copies. Startup also decodes,
   verifies, and **canonically re-encodes** embedded Core+Std `.kbc` bytes.
   The recorded ~42 ms is bundled installation, not canonical encoding alone:
   the separate embedded-image probe measured ~7.05 ms decode, ~27.77 ms
   verification and ~5.85 ms re-encode
   ([recorded stage breakdown](compact-performance-review.md#6-windows-follow-up-instruction-counts-samples-and-cold-startup)).
2. **Benchmark coverage gaps**: existing automated gates focus heavily on
   pure-interpreter microbenchmarks vs. PUC Lua 5.4.9. Missing gates include
   JIT/AOT vs. LuaJIT/native Rust, GC pause & allocation throughput on large
   live heaps, async throughput under parking, Host-attached regression tests
   (which would have caught the `O(N^2)` `check_parkable` bug), and memory RSS.

### 4.3 Recommended Architectural Convergence Roadmap

This is the earlier proposed sequence, retained for context rather than an
active implementation phase. **§6.4 supersedes its prerequisite order**: local
wins need not wait for global interning, a new object header or two-generation
reload. The existing transfer-slicing removal decision remains intact.

0. **Step 0 — Earlier representation proposals (see §5.2)**
   - Intern `Ty` per image (or globally) and cache each carrier's `T::ty()`;
     make builtin type tokens an array indexed by `BuiltinType`.
   - Expose positive facts to internal consumers; classify §5.3 checks before
     deletion. Dynamic bounds, enum variants, Host state and provider ownership
     do not follow from the same static proof (§6.2).
   - Evaluate a sub-kind and an inline code pointer against the remaining
     weak side tables (§5.2 R2); P1 already removed `ErrorOrigins`.
   - Experiment with explicit shift/constant-divisor slot lookup before changing
     the size classes; deleting the 48 B class trades density for unmeasured speed.
   These are not universal prerequisites. Type interning also needs a shared
   identity/lifetime domain across retained code, not independent per-image
   pointer equality.
1. **Step 1 — Trust the verifier & split Tier 1 stdlib from Tier 3 Host FFI**
   - Narrow retention checks to actual boundaries using a sound HostFree proof
     or a deliberately reduced persistent-Host contract, not an unmaintained bit.
   - Replace the global scope counter only with a noncolliding owner-plus-local
     identity model that retains the required scope/lane checks (§6.2);
     replace `HashMap<Ty, _>` token/storage lookups with `O(1)` static/indexed
     arrays, and route call-local Native roots through `GcHeap::scoped` instead
     of `RootSlab`.
   - Give bundled `Vec`, `VecDeque`, `HashMap`, `HashSet`, `String`, and `Math`
     a **Tier 1 trusted internal path** (validate owner once per call, inline
     primitive `Hash`/`Eq` for `i32`/`i64`/`u64`/`String`, single-copy
     page-backed small strings, zero-alloc `Ordering`/cached `Option::None`).
   - Inline closure code pointers into the closure header (removing `CallableTable` `HashMap`
     and per-call `Vec<Ty>` comparison).
   - Remove VM execution transfer-slicing (`budget`, `yield_after_transfer`,
     `MAX_TRANSFERS_PER_SLICE = 32`, `drive_bounded`) so async tasks suspend
     only at explicit `.await`, `dispatch.rs` drops 6 hot-path branches, and
     sync callees inside scheduled tasks can run on Cranelift JIT; keep
     `CancellationToken` for loop interruption and `Limits` for stack/heap
     ceilings, moving browser interruption policy to `kagari-web`.
   - *Primary references:* Lua 5.4 `lapi.c`/`ltable.c`, V8 Fast API.
2. **Step 2 — Build a real native Cranelift JIT core**
   - Enable Cranelift `opt_level = "speed"`.
   - Implement the 4 core JIT primitives: (a) 1-load inline `vmctx.poll_flag`
     safepoint check; (b) direct JIT-to-JIT native calling convention with
     inline `stack_limit` compare and reload-safe code-pointer table; (c)
     inline native struct/array/enum/ref loads & stores over a pinned ref bank
     (or stack maps); (d) inline/intrinsic lowering for scalar math and leaf
     queries (`str.len`, `vec.len`).
   - *Primary reference:* Wasmtime (`VMContext`, epoch interruption,
     `stack_limit`, Cranelift calling convention).
3. **Step 3 — Tighten GC & object layouts**
   - Replace hardware division in `PageHeader::slot_bit` with power-of-2 shifts
     or reciprocal multiplication; reuse a persistent `gray` buffer; pack
     scalar arrays/structs (`1/2/4/8 B`). Preserve the [allocation generation contract](simplified-hot-reload-design.md#keep-the-observable-boundaries)
     if changing the representation of `StructureOrigins`.
   - Evaluate adding a small bump-pointer young generation (or Immix-style
     bump-in-line nursery) with a lightweight card-table barrier so short-lived
     allocations become 2-instruction bumps and stop triggering full-heap STW
     sweeps.
   - *Primary references:* *The Garbage Collection Handbook*, Go runtime
     `mspan`, V8 Scavenger.
4. **Step 4 — Reduce cold-path complexity, add MIR inlining/unboxing, and layer
   opt-in safety APIs**
   - Audit and simplify the 47k-LOC `exec`/`bytecode`/reload contract layers
     once the hot-reload contract is narrowed to concrete product needs.
   - Add MIR function inlining, `Option`/`Result` & small-aggregate unboxing
     (SROA), and `LocalId` slot reuse.
   - Expose safe, ergonomic external Host APIs as a clean outer layer over the
     fast core so embedders can choose between zero-overhead built-in execution
     and checked Host capabilities.

---

## 5. Second-Pass Findings (`68c48f666`): Root Causes, Repeated Validation, Over-Defense

The first pass described symptoms and hot-path costs. This section records what
a full structural re-read found underneath them: three representation-level
root causes (§5.2), an explicit producer→consumer map of facts that are
verified once and then re-verified at runtime (§5.3), over-defensive code whose
conditions cannot occur (§5.4), high-complexity designs beyond §1–§3 (§5.5),
and the data-structure comparison that explains them (§5.6).

Path prefix for this section: `RT/` = `crates/kagari-runtime/src`,
`BC/` = `crates/kagari-bytecode/src`, `EX/` = `crates/kagari-exec/src`,
`ST/` = `crates/kagari-stdlib/src`.

### 5.1 Corrections applied to the first pass

Applied in place above (§1.1, §1.3, §1.4, §2.3, §3.2, §3.3); recorded here
because external notes may quote the old wording:

| First-pass claim | Correction (verified against vendored sources) |
| :--- | :--- |
| "OS stack probe" per `stacker::remaining_stack()` | TLS `Cell` limit read once via `VirtualQuery`, then an SP subtract (stacker 0.1.25 `lib.rs:92-128`). Cost is a TLS load + subtract. |
| JIT transitions "re-decode the bytecode" | No re-decode: `PreparedInstruction` is a per-word pre-expanded table (`RT/code.rs:1161-1176`). |
| JIT effects "bypass `try_struct_field` for the slowest path" | `try_struct_field` forwards to `read_aggregate`; the extra cost is one PC publish plus a second opcode match. |
| `Fault` has 35 variants | 37 (38 with `serde`), `RT/vm.rs:87-211`. |
| `RootSlab` takes 3 locks per lifecycle | 3–4, counting the deferred release drain. |

### 5.2 Three representation-level root causes

**R1 — Fixed execution facts and dynamic obligations need clearer separation.**
`VerifiedCompactProgram` seals its results behind `Option` accessors
([`verify.rs`](../crates/kagari-bytecode/src/verify.rs)), the linker asserts
them away (≈70 `expect("verified …")` / `unreachable!("verified …")` sites
across `RT/code.rs`, `RT/code/**` and `RT/vm/**`), and the hot paths then
re-derive the same facts dynamically:

- The verifier proves exact receiver layout, field range and mutability
  (`BC/verify/structure/aggregates.rs:200-308`) and definite assignment of
  both banks (`BC/verify/flow.rs:106-111`), yet every field/array access
  still pays null + `layout_tag` + kind/shape + bounds inside `unsafe`
  functions whose SAFETY comments state the facts are already proven
  (`RT/vm/aggregate.rs:462-511`).
- `BC/verify/liveness.rs:117-151` computes ref-liveness masks at entry,
  back-edge targets and every call site, but only park consumes them; normal
  safepoints NULL-fill and scan whole banks instead.

The historical counts (460 `unsafe {}` blocks, 133 `unsafe fn`, 433 SAFETY
comments and 723 `Result<_, Fault|GcError>` signatures in the surveyed scope)
identify review surface, not redundant work by themselves. Static receiver
layout, actual enum variant, dynamic index and Host ownership must be classified
separately. `Option` accessors accepting arbitrary IDs are valid public lookup
APIs; internal verified-ID views can be narrower (§6.2).

**R2 — No runtime identity for types and objects.**

- `Ty` is an un-interned `Arc<TyData>` with a cached hash
  ([`ty.rs`](../crates/kagari-types/src/ty.rs)): `T::ty()` rebuilds a fresh
  tree (~5–7 heap allocations, counted from constructors) on every borrow,
  payload allocation, ingress check and `ManagedOutput::new`, and equality
  degrades to structural comparison whenever pointers differ. `Ord` compares
  `kind` only (`ty.rs:384-392`), so derived orderings on identity types are
  not strict weak orders — harmless while identities are hash-keyed, a trap
  for any future sort/dedup consumer.
- At `68c48f666`, object metadata lived in four weak `HashMap<GcSlot, _>` side tables
  (`callables`, `error_origins`, `futures`, `structure_origins`) instead of
  the 8-byte header: closure calls paid a hash lookup plus a structural
  signature compare (`RT/vm/closures.rs:211-290`), `await_value` probed four
  awaitable kinds sequentially (`RT/vm/futures.rs:174-199`), and every GC paid
  four `retain` walks whose `is_marked` performed the `slot_bit` division.
- *Mature comparison:* rustc interns all types (equality is pointer identity);
  Lua closures inline their `proto` pointer; V8 `JSFunction` inlines its code
  object; Wasm references types by index into the type section.

**R3 — Trust tiers are missing, and inverted where they exist.**

- First-party stdlib runs the protocol designed for untrusted third-party
  providers: a process-global `AtomicU64` scope id per generic call and per
  `with_temp_scope` (`RT/vm/native/generic.rs:111-127`), 3–5
  `checked_native_slot` trips and ~14 ancestor-chain walks per steady-state
  `vec.push`, `HashMap<Ty, _>` token lookups for builtins like `i32`
  (`RT/native/binding/storage.rs:214-216`), and script-callback reentry for
  `Hash`/`Eq` even on `i32` keys
  (`ST/src/collections/hash/table.rs:89-125`).
- The contract layer re-runs authoring rules at load: parameter-name
  uniqueness and similar rules execute per module per load
  (`BC/catalog/declarations.rs:153-186`), the whole artifact is re-encoded for
  a byte compare (`BC/artifact.rs:129-133`), and impl identity is recovered by
  bincode-serializing headers to serve as `HashMap` keys
  (`EX/exec_types/named/correspondence.rs:188-217`).
- Host containment uses a runtime graph walk (`check_parkable`, fresh `Vec` +
  `HashSet` per call, `RT/vm/host.rs:266-310`). A maintained HostFree fact or
  narrower capture/storage semantics could avoid it; one `MAY_CONTAIN_HOST`
  bit is not an equivalent replacement under mutable aliases (§6.2).

### 5.3 Repeated-validation map (producer → consumer)

Every row names an earlier candidate guarantee, the check, and its frequency.
This is a review inventory, **not a deletion checklist**. §6.2 distinguishes
static redundancy from dynamic obligations; in particular, definite assignment
does not make dead physical ref slots safe for the current whole-bank collector.

| # | Established fact (producer) | Runtime re-derivation (consumer) | Frequency |
| :--- | :--- | :--- | :--- |
| 1 | Exact receiver layout, field range, mutability (`BC/verify/structure/aggregates.rs:200-308`) | Null + `layout_tag` + kind/shape + bounds in `read_field`→`heap.refs()/scalars()` (`RT/vm/aggregate.rs:462-511`, `RT/heap/storage.rs:349-460`), all under `unsafe` contracts | Every field/array access |
| 2 | Definite assignment of both banks (`BC/verify/flow.rs:106-111`) | Scalar zero-fill at frame entry; ref NULL-fill at entry and return (`RT/vm.rs:711-712`, `RT/vm/dispatch.rs:427-430,525-527`) | Twice per call |
| 3 | Ref-liveness masks at entry/back-edge/call sites (`BC/verify/liveness.rs:117-151`) | Consumed only by park; ordinary safepoints scan whole banks | Every poll |
| 4 | `AggregateSite::Construct { counts }` is a link-time constant (`RT/code/aggregate.rs:336-375`) | Every allocation re-runs `ObjectLayout::new` plus the 7-way linear size-class search (`RT/heap.rs:403-451`, `RT/heap/page.rs:286-291`) | Every allocation |
| 5 | Call targets relocated into instruction words at link (`RT/code.rs:1014-1052`) | `call_from_jit` re-resolves the entry three times and returns `InvalidEntry` (`RT/vm/jit/call.rs:47-61`) | Every JIT call |
| 6 | `HostLoans::admit` validates ingress and records the borrow (`RT/host/store/loans.rs:24-40`) | `read`/`write`/`release` each take `store.entry` again (≥4 per call, `loans.rs:41-91`) | Every HostFn call |
| 7 | `CallNative` arguments verified exactly typed (`BC/verify/structure/ops.rs:353-379`) | Generic path re-validates 3–4× (`validate_arguments`, `capture`, `checked_value`; `RT/vm/native/generic.rs:549-625,369-391`); the closed path checks once | Every generic call |
| 8 | `wire::decode` bounds already reject noncanonical tables (`BC/wire/bounds.rs`) | Whole-artifact re-encode byte compare (`BC/artifact.rs:129-133`); catalog/structure/inventory re-check constants, origins and duplicates (12 fact groups); `within_wire_limits` has 37 non-test call sites | Every artifact load |
| 9 | Candidate and base each verified at their own link | Publication re-normalizes both sides (~33 `normalize` call sites); `AggregateContracts::check_reload` normalizes keys then normalizes again inside `equivalent` (`RT/code/aggregate.rs:314-316`) | Every publication |
| 10 | `fits_chain` under the same immutable `Limits` | `reserve_chain` re-proves it (`RT/vm/scratch.rs:187-215`) | Every pool take |
| 11 | Estimate/poll already admitted a generic allocation | Commit re-runs the same `checked_native_slot` + `check_access` (`RT/vm/native/generic/lanes.rs:321-341` and four more sites; the single-pass pattern `StringBuilder::new_with_poll` already exists) | Every generic allocation |
| 12 | `bind_*` validated the signature at bind time | `write_arguments` re-checks arity and structural `Ty` equality per argument (`RT/vm.rs:736-783`) | Every top-level call |

Row 12 is not removable as-is: it guards retained handles across a
publication that renames declarations. The correct fix is R2 (pool `Ty` so the
compare is a pointer compare), not deletion.

### 5.4 Over-defensive code

Ordered by removability:

1. **`ManagedOutput::new`** (`RT/native/binding.rs:396-402`) rebuilds `T::ty()`
   a second time and compares it structurally, always truly; all six callers
   `.expect(...)` the result away. `alloc_payload`, `return_reference`,
   `construct_enum` and `encode_dto` each evaluate `T::ty()` twice.
2. **The global scope counter** (`RT/vm/native/generic.rs:115-118`) creates
   shared atomic traffic on generic calls and temporary scopes. It is a candidate
   for owner-plus-local identity, **not a redundant lifetime proof**: `reborrow`
   accepts an independently branded input, and same-lifetime lanes can belong
   to different owners. Preserve scope/owner validation and nonwrapping identity
   unless the API establishes equivalent guarantees (§6.2).
3. **`RootSlab` generation and `Retired` state** (`RT/heap/roots.rs:120-130`):
   ids are enqueued only by the last `Arc` drop and recycled only by
   `drain_releases`, so a drained id always names a live entry of its own
   generation; the states exist for a `Weak`-pruning model the implementation
   does not use.
4. **JIT bridge `InvalidEntry` arms** (§5.5): verifier- and projection-proven
   facts translated into faults aimed at a trusted backend, where the
   interpreter asserts.
5. **Release-mode `assert!`** re-proving that static initializers cannot park
   (`RT/vm/parking.rs:49-56`), already enforced at both yield sites.
6. **Twelve budget/limit systems** (wire bounds, update limits, verify
   `Budget`, catalog `Work`, proofs `Budget`, …) with ~30 limit constants, 25
   `Cancelled` remaps and 14 error-mapping helpers; `evidence_guard` builds a
   fresh `Budget` and re-walks the evidence on every visit.
7. **`Fault::DtoMember { Box<Fault> }` recursive drop glue**: the code works
   around its own error type (the `poll!` macro at `RT/vm/dispatch.rs:185-197`,
   the "plain options" comment at `RT/vm/scratch.rs:93`); three pure wrapper
   variants add peeling logic and `Location` clones instead of value.
8. **Internal verified-ID access could be narrower**: the public `Option`
   accessors (`BC/verify.rs:288-427`) accept arbitrary IDs and are not inherently
   wrong. Avoid repeating validated lookups inside execution, without treating
   assertion counts as a performance measurement (R1, §6.2).

### 5.5 Additional high-complexity findings beyond §1–§3

- **The loader is a second front-end.** `BC/catalog.rs:48-98` builds a trait
  solver and re-runs authoring rules per module per load (R3). By
  path-classified count the contracts pipeline is ≈45k prod eLOC
  (`exec_types` 8.1k, `declarations` 4.5k, `updates` 3.0k, `catalog` 3.0k,
  `verify` 3.5k, `evidence` 1.9k), consistent with the executive summary's
  47k footprint. Impl identity via
  bincode-serialized headers runs three `correspondence.import` passes per
  publication (`RT/code/reload.rs:126,199,228`). `BodyRecord` ships two
  canonical instruction listings (`instructions` + `actual_instructions`,
  `EX/updates.rs:129-142`). The second listing is compared against independently
  extracted instructions, not just charged to a budget (see §7.2).
  `DemandEnvelope` is a monotone union that grows with reload history
  (`EX/updates.rs:234-246`), unlike Erlang's two-generation bound.
- **JIT bridge structure.** Every general vmctx helper wraps `catch_unwind`
  (`RT/vm/jit.rs:274-290`). Moving it outside the generated entry is **not safe
  under the current non-unwinding C ABI**; classify non-panicking leaves instead
  (§6.2). `try_run_native`
  duplicates admission's stack check and resolves entry/body twice
  (`RT/vm/jit.rs:123-218`). Three fault channels coexist (`Stopped`, negative
  status, `InvalidEntry`); `JIT_STATUS_CANCELLED` is dead outside unit tests.
  Two call protocols (`Call` vs `CallWithBanks`, branched on `args.is_null()`
  at four sites in `RT/vm/jit/call.rs`). JV02 projects `HashValue`,
  `MakeRange` and `RangeBound` as effects. `FormatBuiltin` still requires
  interpretation. The whole image is recompiled on every
  publication (`crates/kagari/src/engine/jit.rs:20-25`) although `JitBody`
  derives `PartialEq`. Inline alternatives exist unused: a vmctx poll word is
  sound today (generated code never holds heap references), and Cranelift
  0.137's `FunctionParameters::stack_limit` provides the inline stack check.
- **Backend-linked executions tax interpreted frames.** With a JIT engine
  linked, every image is `CompiledCode::Jit` even with zero compiled bodies
  (`RT/code/compiled.rs:91-107`), so `dispatch_enabled()` holds: the in-loop
  closure fast path is disabled entirely (`RT/vm/dispatch.rs:465-467`,
  `try_call_active_closure` documents itself "interpreter-only activations"),
  and every `CallDirect` gains a `select_native_entry` probe. Scheduler
  executions are exempt (`native: None`, `RT/vm/driver.rs:790`), so async code
  never runs JIT at all.
- **Budget yields reuse the full suspension path.** `MAX_TRANSFERS_PER_SLICE
  = 32` (`RT/vm/driver.rs:56`); on expiry a lone runnable task still takes
  `ParkedChain::capture` (`driver.rs:839-840`): per frame a `Vec<ParkedRef>`
  + `Vec<u64>` + an `Arc<CodeLease>` clone, a `check_parkable` walk, a GC
  aggregate sized by live refs, a `RootSlab` lease, a `HashMap` remove+insert
  and ≥5 lock pairs — where a tokio-style budget would simply return `Pending`
  in place. A parked-task resume re-runs admission, zero-fill and lease
  re-cloning (`RT/vm/parking.rs:145-172`). **Decision (§4.1):** remove VM
  execution transfer-slicing (`budget`, `yield_after_transfer`,
  `MAX_TRANSFERS_PER_SLICE`, `drive_bounded`) outright rather than tuning slice
  size; async tasks yield only at explicit `.await`, interruption uses
  `CancellationToken`, and `kagari-web` handles browser stop in its host layer.
- **Task state is fragmented.** One lifecycle spans four state machines
  (`Ticket::State`, `Phase`, `TaskOwner`, `WaitKind`) and five mutexes
  (`RT/task.rs:31,95`, `RT/task/ready.rs:15,37`, `RT/vm/driver.rs:237`,
  `RT/vm/driver/join.rs:70`); an external wake plus resume costs ≈11 lock pairs
  (counted by reading). `FutureWait` keeps a `HashMap<usize, Weak<Ticket>>`
  for what is usually one waiter. The watchdog allocates ~5 `Arc`s and takes
  two subscription locks per armed slice (`RT/vm/watchdog.rs:46-57`) to save
  one relaxed load when unarmed.
- **The generic provider API is a menu of separately re-validated primitives**
  (§5.3 row 7). The crate-private `LaneViews` loan object already validates
  owner/lane/guard once; the public API does not expose it. Producing a String
  requires a `with_string_builder` scope (token lookup, `RefCell` scratch,
  reserved root, second copy; `RT/vm/native/generic/strings.rs:37-76`).
- **Call-local references are cross-thread leases.** `TypedRoot { ty, root:
  Arc<Lease> }` is the carrier inside `Value`, `NativeValue`, `DtoValue` and
  `ManagedOutput`, so `arr[i]`, `cx.borrow`, every DTO reference child and
  reflection pay an `Arc` allocation plus 3–4 lock acquisitions where the
  zero-lock `GcHeap::scoped` stack (already used by `GenericCtx`) would do.
  *Compare:* V8 `Local`/`HandleScope`, JNI local-reference frames.
- **Dual storage regimes, first party on the heavy one.** `StorageBinding`
  offers only the generic constructor and requires a non-empty lane schema
  (`RT/native/bundled.rs:336-356`, `RT/native/binding/storage.rs:410-418`), so
  the non-generic `Rng` carries a permanently empty `Unit` lane
  (`ST/src/random.rs:86-91`); every stateful first-party provider pays the
  full generic protocol. The `Lane` descriptor is 88 B with `ring_head` and
  `staged` resident on all lanes; an empty `Vec` is two allocations plus a
  finalizer entry.
- **DTO front-ends re-derive link-time layout.** Three front-ends
  (`types`/`named`/`serde`, ≈2.7k LOC, 17 exported traits) converge on
  `DtoLayout::new`, each cloning names/types per node and minting one lease
  per reference child; decode carries an `Arc<DtoAncestor>` chain that makes
  deep values O(depth²) (`RT/vm/dto/types.rs:193-215`).
- **Mirrored program surfaces.** `Program` vs `SharedProgram` duplicate 17
  `bind_*`/metadata methods; eleven handle types wrap the same `TypedRoot`;
  `Vm::run_scoped_host` re-implements entry admission (`RT/vm/host.rs:66-124`
  vs `RT/vm.rs:510-525`).

### 5.6 Core data structures vs mature runtimes

| Kagari (`68c48f666`) | Consequence | Mature comparison |
| :--- | :--- | :--- |
| `Ty(Arc<TyData>)`, un-interned; `T::ty()` rebuilds per call; structural equality | Every identity check degrades to tree compare or hash | rustc `TyCtxt` interning (pointer equality); Wasm type indices; JVM constant pool |
| 8 B `ObjHeader`; closure/Future/error/origin metadata in four weak `HashMap<GcSlot,_>` side tables (pre-P1) | Hash lookup + signature compare per closure call; four `retain` walks per GC, each with the `slot_bit` division | Lua closure inlines `proto`; V8 `JSFunction` inlines code; one header sub-tag byte |
| Five `ObjKind` tail layouts; mixed objects pay `TailHeader` + padding | Per-access kind/shape decoding | One `[refs][scalars]` dual tail with two header length fields |
| `PageHeader::slot_bit` divides by a header-loaded stride | Dynamic division expression; instruction cost not established here | Explicit shift or constant-divisor lookup, evaluated against size-class density |
| `PreparedInstruction` 12 B per word + 4 B `resolved` | 3–5× memory expansion, cache dilution | Lua 5.4 fixed 4 B instructions; or sparse per-instruction tables |
| `TypedRoot { Ty, Arc<Lease> }` carries every reference | Call-local refs pay cross-thread lease cost | V8 `Local`/`HandleScope`; JNI local frames |
| 24 B `CallFrame`, TLS `Scratch` pool, cached `Admission`, overlapping outgoing windows, packed destinations | — | These are correct; keep |
| `Lane` 88 B descriptor per lane | Empty `Vec` = two allocations + finalizer entry | rustc `Vec` is 24 inline bytes |

### 5.7 Documentation and code drift

- `docs/architecture.md:2066-2135` ("Owned interpreter activation") names
  `ExecutionStack::try_park_ready`, `GcHeap::with_async_values`,
  `collector::Visited` and `execution::owned`, none of which exist in
  `kagari-runtime` (grep across `crates/` finds no counterpart; `DriveResult`
  appears only in the dead file below). The section describes a design that
  is not implemented and should be rewritten or removed.
- `ST/src/tests/support.rs` is an orphan: it is not declared by any `mod`
  (verified across the crate) yet imports
  `kagari_runtime::execution::owned::DriveResult`. It never compiles, which is
  why the missing import goes unnoticed. Delete it or restore the test
  infrastructure it assumes.

### 5.8 Additional designs that are sound and should be kept

Beyond §1.2 and §2.2:

- The verifier itself is real: exact types, definite assignment, liveness and
  park masks, budgeted and cancellation-aware. Improve fact consumption and
  analysis scaling rather than treating verification as inherently wasted (R1).
- Link-time relocation into instruction words and dense per-body tables
  (function targets, static slots, host fields, numeric sites, aggregate
  sites, interface calls); calls dispatch by stable slot in O(1).
- Atomic publication: all-or-nothing link, base-image check, single-lock swap,
  introduction batches pinning history.
- Generic-lane mechanics: exact-width packed lanes, the single-word
  reader-writer guard, staged all-or-nothing multi-lane resize, revisions
  separate from capacity, chunked cancellation with rollback.
- Single-driver discipline: cross-thread handles only publish; wakers enqueue,
  producers call out of their locks; `Ticket::Notified` coalesces mid-slice
  wakes.
- Panic containment must prevent Rust unwinding through the current C/JIT
  boundary. Removing a boundary needs a non-panicking leaf proof or a complete
  unwind/cleanup protocol, not merely moving `catch_unwind` outside the entry.

### 5.9 Sequencing

The third pass supersedes the earlier claim that global interning, a new header
and a positive-fact seal must precede all local work. §6.4 starts with bounded
experiments and explicit semantic decisions. A closure sub-kind does not itself
remove page-slot division; type interning does not establish dynamic ownership;
and removing transfer slicing does not itself enable scheduled JIT execution.

---

## 6. Third-Pass Review (`c22ba3a6a`): Lifetimes, Scaling and Safe Subtraction

This pass independently read the execution, heap, Native, backend and compiler
paths before comparing §1–§5 and
the earlier reload sketch, now replaced by the [publication architecture](simplified-hot-reload-design.md). Its priority is
a small, fast, understandable core; changing existing language or embedding
semantics is an option, but must be distinguished from an equivalent optimization.

**Evidence boundary:** “Recorded measurement” means an existing result at its
stated revision, machine and scope, not a rerun at `c22ba3a6a`. “Static inference”
means a source-proven mechanism with an unmeasured performance impact. All proposed
experiments below remain unrun. This review does not activate an implementation
phase or supersede executable contracts on its own.

### 6.1 New or materially underestimated findings

#### N1 — Historical data and lazy state outlive the code that introduced them

**Static inference; high priority for long-running installations.** Three owners
must be distinguished:

- **Literal data:** [`StringLiteralPool`](../crates/kagari-runtime/src/heap/strings.rs#L135-L155)
  inherits every historical literal. The actual successor path clones it in
  [`code.rs:660–667`](../crates/kagari-runtime/src/code.rs#L660-L667). Each version
  adding a unique literal can copy the growing set through `Arc::make_mut`;
  cumulative copying can be quadratic in the number of such versions.
- **Cold static recipes:** [`Recipe` / `Cell::Cold`](../crates/kagari-runtime/src/vm/statics.rs#L25-L36)
  owns an `Arc<CodeLease>`; [`append`](../crates/kagari-runtime/src/vm/statics.rs#L105-L118)
  captures the introducing version. A never-read static can retain all bodies,
  documents and compiled code in that
  [`CodeLease`](../crates/kagari-runtime/src/code.rs#L285-L294), without any old
  closure or task remaining.
- **Lagging actors and introduction history:** each
  [`Vm`](../crates/kagari-runtime/src/vm.rs#L358-L385) owns its current image and
  adopts only on [entry](../crates/kagari-runtime/src/vm.rs#L469-L476).
  [`Introduction`](../crates/kagari-runtime/src/vm/publication.rs#L108-L138)
  batches own introducing leases, and their
  [retirement](../crates/kagari-runtime/src/vm/publication.rs#L255-L272) depends
  on the oldest subscriber. An idle actor can retain several introduction
  versions, not just its own image.

**Scenario:** publish versions that each add a unique string and an unread static,
then release all old callable handles. Code-generation limits alone do not bound
the retained strings, static state or introduction history.

Do not replace the literal pool with weak references alone:
[`Literal::slot`](../crates/kagari-runtime/src/heap/strings.rs#L99-L106) returns a
non-owning pointer which can escape into ordinary heap fields. Separate literal
data ownership from code ownership, define Cold initializer selection explicitly,
and define actor adoption/retirement before relying on a two-generation bound.

**Minimum experiment:** repeated publications with unique literals/statics;
separately keep statics Cold, initialize them, and leave one actor idle. Measure
retained data/code and pool-copy work after old handles are released.

#### N2 — Managed live bytes omit important pressure sources

**Static inference; high priority.**
[`allocation accounting`](../crates/kagari-runtime/src/heap.rs#L429-L477) and
[`post-GC accounting`](../crates/kagari-runtime/src/heap.rs#L770-L796) primarily
cover object slots, individual blocks, registered Native backing and scoped
scratch. Explicit backtraces, weak/root container capacities, static metadata and shared
literal/code allocations are not one unified pressure signal.

**Historical upper bound at `c22ba3a6a`.** `capture_error_trace` and
`capture_source` copied up to 4,096 URI bytes per frame across 128 frames:
roughly **512 KiB of URI bytes for one small Err**, before frame overhead.
This was not a typical-size measurement and does not apply to P1. Explicit
snapshots retain versioned symbols and word PCs, resolving frames on demand
without rooting script values or retaining an execution image.

This does not violate the documented
[`Limits::max_heap_bytes`](../crates/kagari-runtime/src/vm.rs#L65-L74), which is
not a process-RSS limit. It means the field is insufficient as the only service
memory-pressure model. Recorded JSON formatter measurements already distinguish
these quantities: record formatting uses about 1.29 MB more peak requested memory
with the Serde adapter while running faster
([baseline](performance-baseline.md#sl03-default-serde-codec-replacement-windows-x64)).

Track managed occupancy, committed pages, Runtime metadata and shared installation
resources separately. Charge shared resources at their owner; avoid responding to
unreclaimable metadata by repeatedly collecting the script heap.

**Minimum experiment:** compare the same workload without capture, with explicit
Native capture and with subsequent frame resolution. Vary stack depth and URI
length; separate managed live bytes, snapshot allocations and peak requested
memory before the first collection.

#### N3 — Dense MIR facts constrain scale before optimization can remove work

**Static inference; high priority.**
[`program.rs:197–221`](../crates/kagari-mir/src/program.rs#L197-L221) performs
input verification before optimization. For non-`None` optimization,
[`passes.rs:90–110`](../crates/kagari-mir/src/passes.rs#L90-L110) consumes the
seal, discards its analysis, optimizes and verifies again. This is two analyses,
not a claim that both full matrices necessarily coexist at peak.

[`verify/analysis.rs:51–72`](../crates/kagari-mir/src/verify/analysis.rs#L51-L72)
accounts for three full-width bitsets per point, approximately:

```text
points × ceil((temps + locals) / 64) × 24 bytes
```

With roughly 20,000 points and 20,000 slots, the bitsets alone are about 143 MiB,
above the [64 MiB request-wide budget](../crates/kagari-mir/src/verify/analysis.rs#L15-L20).
This arithmetic example is not a measured rejection threshold. Low simultaneous
liveness does not reduce matrix width; dead code can hit the limit before DCE.

Separate pre-optimization legality/suspension evidence from final emission facts;
use boundary liveness, debug intervals and root information according to their
actual consumers. Do not delete the first analysis wholesale: suspension safety
also consumes liveness.

**Minimum experiment:** grow low-live-width straight-line functions and removable
code, counting input analysis, passes, final analysis and retained bytes separately.

#### N4 — Executable preparation is broader than demand, with repeated lookup and elaboration

**Static inference; medium-high priority.**
[`Scheduler::process_pending`](../crates/kagari-compiler/src/source/program/scheduler.rs#L138-L158)
initializes each checked module.
[`seed`](../crates/kagari-compiler/src/source/lower/lifecycle.rs#L303-L349)
enqueues non-generic User functions and eligible methods regardless of entry
reachability or private visibility. This is not eager creation of every generic
instance; the oversized initial root set is the problem.

Two smaller mechanisms amplify it:

- [`seed`](../crates/kagari-compiler/src/source/lower/lifecycle.rs#L321-L327) and
  [`lower_function`](../crates/kagari-compiler/src/source/lower/function.rs#L266-L272)
  linearly search signatures even though
  [`BodySignatures::function`](../crates/kagari-sema/src/semantic/signatures.rs#L125-L130)
  already indexes them. Repeated lookups across F functions can become O(F²).
- [`lower_function:277–286`](../crates/kagari-compiler/src/source/lower/function.rs#L277-L286)
  repeats `Builder::finish` for different instances of the same checked body.
  [`Builder`](../crates/kagari-compiler/src/source/elaborate/build.rs#L29-L35)
  operates on the checked body/catalog before concrete instance lowering.
  Share that immutable preparation within one compilation and matching environment;
  retain per-instance MIR/layout selection rather than adding a global cache.

Use executable demand from entry, bindable exports, initialization/interface
obligations and retained calls. Removing unused executable bodies does not remove
the need to check declarations or preserve an existing installation's live slots.

**Minimum experiment:** fixed entry plus 32/256 uncalled private functions;
separately instantiate one large generic body at increasing distinct types.
Count seeded/final bodies, lookup work, elaborations and stage times.

#### N5 — An unrelated reference slot changes scalar call lowering for the whole body

**Static inference; medium-high priority.**
[`native/jit.rs:87–98`](../crates/kagari-bytecode/src/native/jit.rs#L87-L98)
sets `managed_staging` from the entire function's ref slots/outgoing capacity,
before [reachable-CFG projection](../crates/kagari-bytecode/src/native/jit.rs#L209-L241).
[`376–390`](../crates/kagari-bytecode/src/native/jit.rs#L376-L390) then changes
scalar outgoing moves to bank writes and calls to the banked protocol.
JV02 eliminated the original packet and helper for these moves
([lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs)).

A cold String branch can therefore change the hot scalar-call loop even when that
branch is never taken. An unreachable Compact block can have the same effect if
its ref slot remains declared. This does **not** mean a call-free arithmetic loop
gets an effect on every arithmetic operation.

**Minimum experiment:** paired verified Compact bodies with identical scalar-call
loops, differing only by a cold/unreachable ref slot. Count `Stage`, `Effect` and
banked calls before timing. Source-only examples may lose the unused slot earlier.

#### N6 — Historical root capacity and sparse pages set a GC cost floor

**Static inference; medium priority.**
[`RootSlab::drain_releases`](../crates/kagari-runtime/src/heap/roots.rs#L114-L130)
recycles entries without shortening the slab;
[`slots`](../crates/kagari-runtime/src/heap/roots.rs#L152-L156) scans its entire
historical length. After a root spike, scanning can remain large with one live
root. `shrink_to_fit` alone cannot fix a large logical length.

[`Page::sweep`](../crates/kagari-runtime/src/heap/page.rs#L192-L208) counts live
slot bytes, while [`Class::sweep`](../crates/kagari-runtime/src/heap/page.rs#L243-L264)
only releases fully empty pages. One 16 B survivor can retain a 4096 B page:
a 256× page-byte/live-slot ratio, **not** a claim of a 256× process quota overrun.
The allocator already reuses partial pages; it cannot evacuate their last survivor.

Keep stable root IDs with a dense live index; measure committed page bytes and
occupancy before choosing relocation. Native/raw-address borrowing makes a moving
collector a separate design, not the first repair for accounting.

**Minimum experiment:** create a root peak then drop to one; fill pages then keep
one object per page. Count scanned entries, retained pages and collection phases.

#### N7 — UTF-8 success validation is duplicated across two adapter regimes

**Historical finding at `c22ba3a6a`.** See [§13](#13-string-and-bulk-byte-operations-after-sc06)
for the packed array path and current cancellation boundary.
[`String::from_utf8`](https://github.com/kagari-lang/kagari/blob/c22ba3a6a8a8bb75b67698eb8110bd5bf0d03833/library/core/alloc/string.kgr#L122-L126) first calls
`utf8_error`, then `copy_utf8`. Both scan through `read_chunk` and UTF-8 validation:
[`Validate`](https://github.com/kagari-lang/kagari/blob/c22ba3a6a8a8bb75b67698eb8110bd5bf0d03833/crates/kagari-runtime/src/native/bundled/string/stateless/utf8.rs#L60-L74),
[`CopyUtf8` / `read_chunk`](https://github.com/kagari-lang/kagari/blob/c22ba3a6a8a8bb75b67698eb8110bd5bf0d03833/crates/kagari-runtime/src/native/bundled/string/stateless/utf8.rs#L99-L147).
The second pass also uses element-wise generic array/scalar access.

Combine validation and final String construction through a short-lived bulk byte
view. Preserve first-error offset, incomplete-sequence behavior and cancellation.

A smaller JSON candidate is the in-memory text routed through
[`BufReader<CancellableRead>`](https://github.com/kagari-lang/kagari/blob/c22ba3a6a8a8bb75b67698eb8110bd5bf0d03833/crates/kagari-stdlib/src/json/parse.rs#L80-L104).
[Serde JSON 1.0.154](https://docs.rs/serde_json/1.0.154/serde_json/fn.from_reader.html)
notes that reader decoding is usually slower than slice/string decoding. That is
an experiment rationale, not a Kagari speedup measurement: the current reader
also supplies bounded cancellation polling, which `from_str` would not preserve.

**Minimum experiment:** count bytes read/validated and allocations for ASCII,
multibyte UTF-8 and a late invalid sequence; measure JSON scan separately from DOM
projection before changing the parser entry.

### 6.2 Corrections and constraints on the proposed replacements

#### Measurements must not become causal or universal claims

The [J06 table](performance-baseline.md#j06-compact-interpreter-jit-and-windows-aot)
has six native wins and 41 slower workloads: 17 below 2×, 23 at 2–5× and one above
5× for both JIT and AOT. “41 are all 2–5× slower” is incorrect. Full-native counts
script frames, not the absence of Rust helpers, providers or GC. The original
measurement explicitly does not isolate their costs.

The earlier reload sketch attributed ~42 ms to canonical re-encoding.
That attribution overstated the cost. The
[recorded breakdown](compact-performance-review.md#6-windows-follow-up-instruction-counts-samples-and-cold-startup)
measures ~42.29 ms bundled installation, with a separate embedded-image probe of
~7.05 ms decode, ~27.77 ms verification and ~5.85 ms re-encode. These are historical
stage observations, not additive end-to-end HEAD timings.

Conversely, the unchanged-actor publication lock is already fixed at `c22ba3a6a`.
[CP-F1](performance-baseline.md#cp-f1-shared-actor-publication-windows-x64)
records 3.27 → 46.57 M calls/s for the 4096-actor short-tick case. Its steady
routes use neither publication lock, and its reload waves do not establish a
universal `RwLock` advantage. Do not schedule this implemented fast path again.

#### Panic containment cannot simply move outside generated code

[`JitCallFn`, `JitEffectFn`, `JitVmCtx`](../crates/kagari-exec/src/jit.rs#L203-L233)
and [`JitEntryFn`](../crates/kagari-exec/src/jit.rs#L263-L268) use non-unwinding
`extern "C"`. Runtime
[catches inside the helper](../crates/kagari-runtime/src/vm/jit.rs#L274-L289)
and only [resumes unwinding after native return](../crates/kagari-runtime/src/vm/jit.rs#L181-L188).

Moving the catch to the outer entry gives `catch → JIT → C helper → panic`:
the panic aborts at the non-unwinding boundary rather than reaching that catch.
See the [Rustonomicon FFI rule](https://doc.rust-lang.org/nomicon/ffi.html#ffi-and-unwinding).
Changing to `C-unwind` would additionally require platform unwind metadata and
root/frame cleanup through generated code; it is not a local substitution.

Remove catches only from proven non-panicking leaves, or deliberately choose a
process-abort failure contract. Neither choice justifies deleting general helper
containment mechanically.

#### Static type facts are not dynamic index, variant, root or owner facts

The §5.3 inventory mixes different obligations:

- [`aggregate verification`](https://github.com/kagari-lang/kagari/blob/c22ba3a6a8a8bb75b67698eb8110bd5bf0d03833/crates/kagari-bytecode/src/verify/structure/aggregates.rs#L286-L307)
  proves nominal type/layout; it does not prove the current enum variant checked
  in [`read_field`](../crates/kagari-runtime/src/vm/aggregate.rs#L492-L510).
- [`array_access`](../crates/kagari-runtime/src/vm/arrays.rs#L265-L297) reads a
  runtime index. Removing bounds checks needs a range proof or explicitly
  unchecked semantics, not merely a verified element type.
- [`poll`](../crates/kagari-runtime/src/vm.rs#L854-L857) passes the entire ref
  bank to [marking](../crates/kagari-runtime/src/heap.rs#L847-L855). Definite
  assignment of program reads does not make uninitialized/dead physical slots
  safe to scan. Ref NULL initialization can change only with a matching root map
  or equivalent valid-slot invariant.
- Public [`function` / `instructions`](../crates/kagari-bytecode/src/verify.rs#L297-L305)
  lookups accept arbitrary IDs. Their `Option` result is not evidence of a broken
  seal. Introduce narrower internal verified-ID access where it removes work.

#### HostFree and scope identity require a complete owner model

A header bit is not a replacement for retention validation. If A points to B,
then B acquires a Host-capturing closure through another alias, A's old “free” bit
becomes false evidence. Moreover,
[`check_retention`](../crates/kagari-runtime/src/host/store.rs#L252-L262) depends
on current borrowing; the graph can stay identical while its retention permission
changes. Hidden edges include closure/Future captures, cells, interface receivers
and Native traced children, not only declared struct fields.

A sound alternative is a maintained static HostFree proof, conservatively handling
unknown implementations, or a semantic prohibition on persistent Host storage and
capture. The latter is a substantial but potentially useful simplification.

Likewise, the current scope brand is not a complete dynamic owner proof.
[`reborrow`](https://github.com/kagari-lang/kagari/blob/c22ba3a6a8a8bb75b67698eb8110bd5bf0d03833/crates/kagari-runtime/src/vm/native/generic.rs#L213-L218) accepts
an independently branded value; [`carrier`](https://github.com/kagari-lang/kagari/blob/c22ba3a6a8a8bb75b67698eb8110bd5bf0d03833/crates/kagari-runtime/src/vm/native/generic.rs#L351-L358)
rejects unrelated scopes before reading it. Same-lifetime lanes can name different
objects; [`checked_lane_kind`](https://github.com/kagari-lang/kagari/blob/c22ba3a6a8a8bb75b67698eb8110bd5bf0d03833/crates/kagari-runtime/src/vm/native/generic/lanes.rs#L512-L523)
also checks the concrete owner. Replace global atomic traffic with a stable heap
nonce plus nonwrapping local sequence if useful, but preserve these distinctions
across actor moves, reentry and pooled Scratch reuse.

#### Two generations need a retirement protocol, not a relative role bit

The earlier two-generation proposal, superseded by [lease-based retirement](simplified-hot-reload-design.md#retirement),
omitted N1's Cold recipes, lagging actors and escaped literal data from its owner
model. A publisher does not own every actor heap mutably; “one GC” cannot
synchronously prove all old owners absent without an actor acknowledgement policy.

A closure bit meaning “current” before publication cannot continue to mean
“current” afterward: its old code has become `old`. Use stable physical slots and
flip the active-slot selector, or store an absolute epoch. Reusing a physical slot
still needs a complete retirement proof to prevent ABA.

Also, the proposal's statement that closures/Futures created after publication
belong to current code is too broad:
[`make_closure`](../crates/kagari-runtime/src/vm/closures.rs#L24-L35) selects the
creating frame's lease. An old resumed body can create another old-body closure
after publication. Inline code pointers eliminate a lookup, not code ownership.

Define Cold initializer behavior, actor adoption, cancellation/draining and exact
code pins before implementing the bound. “At most two published executable
generations plus bounded staging” is a defensible target; “at most two code images
ever” and “99% of reloads drain” are unsupported. The proposed ~75% code reduction
is also unmeasured. [Erlang/OTP 27](https://www.erlang.org/docs/27/system/code_loading.html)
bounds code per module with explicit process switching/purge behavior, not per
Kagari installation with shared script objects and lazy statics.

#### A direct entry table is not a complete ABI; private is not exact

[`JitEntryFn`](../crates/kagari-exec/src/jit.rs#L263-L298) does not take a callee
ID. Current helpers interpret PCs using the
[active Scratch frame](../crates/kagari-runtime/src/vm/jit.rs#L123-L143).
A flat pointer table therefore still needs an equivalent callee activation,
root window, code owner, stack/depth admission and fault body/PC protocol. A
universal interpreter trampoline also needs to know its target. The proposed
“3–5 cycle call” is not an established total-call cost.

The proposal also conflates private functions with `CallHelper`.
[`emission`](../crates/kagari-compiler/src/bytecode/compact_emit/function.rs#L677-L683)
and [`verification`](../crates/kagari-bytecode/src/catalog.rs#L134-L160) restrict
exact helpers to generated Hash/equality bodies; other source calls, including
private functions, use ordinary current dispatch
([Runtime selection](../crates/kagari-runtime/src/vm/call.rs#L45-L95)).

**Scenario:** v1 `helper()` returns 1; an old closure calls it, and an old async
body resumes to compute `helper() + 100`. In v2, helper returns 2 and the new async
tail adds 200. Current semantics require old results 2 and 102. Inlining v1 helper
would yield 1 and 101; replacing the old resume with v2 would yield 202. Recompiling
only new callers does not repair still-executable old callers.

General inlining and cross-call escape analysis need current-target guards,
optimized-old-caller invalidation, or explicitly frozen calls/changed reload
semantics. Limited intra-procedural constructor elimination already exists in
[`memory/constructors.rs:66–101`](../crates/kagari-mir/src/passes/memory/constructors.rs#L66-L101);
“no SROA at all” was inaccurate.

#### Slicing removal and lighter Native paths have distinct prerequisites

The existing decision to remove transfer slicing is retained. Its consequences
must be explicit: [`await_value`](../crates/kagari-runtime/src/vm/futures.rs#L169-L202)
can return Ready without yielding, and
[`CancellationToken::check`](../crates/kagari-base/src/cancellation.rs#L54-L60)
terminates cancelled work rather than scheduling its peers. CPU-bound code needs
an actual explicit yield for actor-local fairness. Same-thread host code cannot
send cancellation until it gets execution time.

Removing the budget does not change
[`Task::run`'s `native: None`](../crates/kagari-runtime/src/vm/driver.rs#L783-L790).
Scheduled synchronous native callees need separate capability/admission work;
resume bodies and debugger-driven execution still need their own eligibility.

Scalar Math already had a separate route through unary and binary wrappers.
[Current Math registration](../crates/kagari-stdlib/src/math.rs) infers the
[scalar adapter](../crates/kagari-runtime/src/native/binding/scalar.rs)
from ordinary Rust functions and shares the typed Native argument decoder.
The Arc is prepared once at registration. This route avoids
generic scope IDs, type-token maps, HostLoans and external roots. `checked_add`
returns an Option and `overflowing_add` a tuple, so their carrier costs differ.
Separate paths by allocation, borrowing, reentry and result lifetime, not merely
“first-party trusted” versus “third-party untrusted”.

Finally, deleting the 48 B size class is not proven to remove dynamic division:
[`slot_bit`](../crates/kagari-runtime/src/heap/page.rs#L65-L69) reads a runtime
stride. Explicit shift/constant-divisor representation is the experiment; moving
48 B objects to 64 B immediately increases that class's slot cost by one third.

### 6.3 Foundation assessment: preserve mechanisms, reduce misplaced ownership

| Preserve | Why / evidence | Subtract or narrow |
| --- | --- | --- |
| Split scalar/ref banks and 24 B frames | [`Scratch`](../crates/kagari-runtime/src/vm/scratch.rs#L7-L23), [`CallFrame`](../crates/kagari-runtime/src/vm.rs#L530-L541) give explicit roots and compact execution state | Repeated transport/zeroing where a replacement root and initialization invariant permits it |
| Sliding outgoing/callee windows | [`CallHandoff`](../crates/kagari-runtime/src/vm/call.rs#L223-L264) avoids repacking ordinary arguments | Native-stack → Scratch → native-stack transport on every nested native call |
| Verified ownership transfer | [`VerifiedCompactParts` consumption](../crates/kagari-runtime/src/code.rs#L633-L643) avoids a wire round trip | Duplicate preparation before that boundary, not independent external-input safety |
| Current dispatch separate from exact body ownership | [`ProgramImage` / `CodeLease`](../crates/kagari-runtime/src/code.rs#L285-L346) express two different lifetimes | Relative generation-role bits and whole-code pins used to own unrelated data |
| Actor snapshots and atomic epoch gate | [`publication.rs:140–180`](../crates/kagari-runtime/src/vm/publication.rs#L140-L180), CP-F1 evidence | Reimplementing a solved steady-state lock problem |
| Simple precise GC and scoped roots | [`collection`](../crates/kagari-runtime/src/heap.rs#L741-L787), [`scoped root boundary`](../crates/kagari-runtime/src/heap.rs#L902-L905) are a useful baseline | Persistent external leases for call-local values; historical scan floors |

The relevant mature mechanisms are specific, not a promise of matching their
performance:

- [JNI 25 local/global references](https://docs.oracle.com/en/java/javase/25/docs/specs/jni/design.html#global-and-local-references)
  separate invocation-local references from explicit long-lived ownership; its
  array access design also avoids per-element API overhead. Kagari can reuse the
  lifetime distinction without adopting JNI's unsafe caller contract.
- [V8 Fast API](https://raw.githubusercontent.com/v8/v8/main/include/v8-fast-api-calls.h)
  (main branch inspected for this review) restricts JS-heap allocation and JS
  reentry. It is evidence for capability-based paths, not a universal replacement
  for allocating collections or JSON callbacks.
- [rustc MIR optimization](https://rustc-dev-guide.rust-lang.org/mir/optimizations.html)
  shares generic preparation before monomorphization. Kagari still needs concrete
  trait/layout selection and its own reload semantics.
- [OTP 27 code loading](https://www.erlang.org/docs/27/system/code_loading.html)
  couples two code generations with explicit switching and purge behavior.
  Its per-module/process assumptions differ from Kagari's installation/heap model.

### 6.4 Shortest convergence path and minimum evidence

This sequence supersedes §4.3/§5.9's universal representation prerequisites.
It is a recommendation, not a second implementation queue. Adopted scope belongs
in the existing roadmap/active plan, with its actual validation obligations.

1. **Set the few semantic choices that remove entire mechanisms.** Preserve the
   decisions to remove transfer slicing, restrict GC checks to allocation sites,
   retire `Opcode::Poll` / `Return*` polling, and gate execution-time
   `CancellationToken` checks behind `#[cfg(feature = "cancellation")]`; define
   actual explicit yields and loss of automatic fairness. Decide persistent
   Host capture, Cold initializer selection and whether any
   source calls are explicitly frozen.
   Keep ordinary-current semantics unless deliberately changed. Minimum evidence:
   old closure/resume results, a Cold static and a Host-retention scenario.
2. **Take independent low-coupling wins.** Compare Cranelift `none`/`speed`, add
   a no-pending poll fast path before changing the ABI, isolate N5 staging,
   use existing signature indexes, and combine UTF-8 validation/construction.
   Minimum evidence: arithmetic, short calls, cold-ref scalar calls and UTF-8
   byte/allocation counts; include compile time and emitted text, not only runtime.
3. **Narrow internal Native lifetimes, then build a real native call ABI.** Use
   local roots and short bulk loans; prepare fixed descriptors once. Fix the
   image owner at outer entry, retain compact per-callee activation/root/fault
   state and avoid recursively driving the whole VM for native-to-native calls.
   Reload Scratch bases after helpers that can grow it. Minimum evidence: scalar
   calls, ref returns, mixed-backend fallback, forced GC and callback trap cleanup.
   This does not require moving GC or global type interning first.
4. **Separate data/code retention before enforcing two generations.** Address N1's
   literals, Cold recipes and actor acknowledgements, then define a bound on
   published executable generations plus staging. Add committed-page accounting,
   dense root scanning and per-phase GC measurements. Minimum evidence: repeated
   reload with one lagging actor, escaped literal, Cold static, sparse pages and
   a root-count spike followed by near-empty steady state.
5. **Run the compiler/loader scaling track in parallel.** Share matching checked
   body elaboration, separate pre/post optimization facts, and restrict executable
   demand without dropping declaration checks. Reuse verified fixed embedded
   products per process where ownership permits. Separate canonical encoding
   from reload evidence and from executable safety. Minimum evidence: fixed entry
   with increasing unused functions, generic instances and low-live-width points;
   measure decode, verification, encoding, provider installation and linking.
6. **Only then add the larger optimizations justified by remaining workloads.**
   General inlining/SROA needs reload guards or frozen semantics. Packed heap
   layouts need one verified access descriptor. Moving GC needs relocation/pin
   rules for Native/raw-address loans; incremental marking needs write barriers.
   Minimum evidence: long-lived heaps with transient allocation, equal-byte chain
   versus wide graphs, and cross-call aggregates that may escape in a new callee.

Trusted loading is not “header check and no other work”: the linker currently
consumes [decoded, owner, closure, park and tail-call facts](../crates/kagari-bytecode/src/verify.rs#L274-L283).
A trusted input can change the safety-check obligation, but still needs those
facts reconstructed or supplied by a new prepared-product representation.
Likewise, per-image interning cannot make structurally equal types in different
live images pointer-equal without a shared identity/lifetime domain.

**Priority rule:** remove repeated transport, incorrect lifetime coupling and
unnecessary full preparation first. Do not make all useful work wait for a new
type system, object header, reload model or collector; do not trade the retained
correctness model for an unmeasured instruction-count promise.

### 6.5 Post-IP16 interpreter and Native priorities

**Measured at `0ec9a0e3d` vs. `52cc9cf69`:** Direct checked remainder and
pre-resolved fixed branch targets together reduced `arithmetic` time by 12.6%
and `branches` by 6.4% (7/7 faster pairs each, Windows x64 interpreter).
Scalar indexing and instruction fetch remain checked. The [IP16 experiments](interpreter-performance-plan.md#ip16--scalar-loop-attribution-and-verified-operands-2026-12-12)
separate these results from the rejected unchecked-local trial. The priorities
below are review recommendations, not measured gains or an implementation plan.

#### P0 — Redesign access to the active register window

The [verifier](../crates/kagari-bytecode/src/verify/structure.rs#L189-L213)
proves that a local belongs to the body. [Frame entry](../crates/kagari-runtime/src/vm.rs#L702-L715)
establishes where that body lives in `Scratch` **now**. These are different
proofs. Removing integer-local checks alone saved only 1.34% on `arithmetic`
against direct remainder, missing the 2% gate. `fibonacci` slowed 2.70% (7/7).
Disassembly showed a scalar-base stack reload and address calculation in all
three loop handlers; it did not establish a cycle cost for either.

Test a frame-relative scalar window for straight-line execution, not another
blanket `get_unchecked` substitution. Reacquire it on [frame switches](../crates/kagari-runtime/src/vm/dispatch.rs#L88-L124),
[resume](../crates/kagari-runtime/src/vm/parking.rs#L128-L155) and after any
callback or bank growth that can invalidate it. Keep outgoing slots and GC roots
separate. Compare addressing, spills and checks in Release assembly alongside
`arithmetic`, `calls` and `fibonacci`; exercise reentry and wider caller restore.

#### P0 — Use a dense logical instruction PC inside the interpreter

[Linking](../crates/kagari-runtime/src/code.rs#L1154-L1161) still repeats each
record for every word it spans. For `RemI32Imm; AddI32; ForLoopI32`, five word
positions hold only three distinct records. Test three execution records with
`ip += 1` instead of [loading `len` on fallthrough](../crates/kagari-runtime/src/vm/dispatch.rs#L572).
Translate fixed branches and `Switch` targets at link time. Keep the original
word PC for faults, `Wide` and fused-edge origins, watches, call continuations,
[parking](../crates/kagari-runtime/src/code.rs#L1265-L1267) and native return PCs.
Measure link time and total retained bytes **including mappings**, especially
on mostly single-word bodies. Isolate this from the register-window trial.

#### P1 — Revisit PC fetch bounds only after choosing the PC model

Keep [checked fetch](../crates/kagari-runtime/src/code.rs#L1207-L1209) as the
control. [Branch verification](../crates/kagari-bytecode/src/verify/structure/control.rs#L37-L45)
alone does not cover every way to enter the loop. Account for entry, fallthrough,
`Switch`, returns, restored frames and the selected body's retained image. Only
then isolate the fetch check in a paired trial. A sample at `record()` is not a
measurement of the bounds check. Keep arbitrary external PC lookups checked.

#### P1 — Separate static Native argument facts from live value checks

Start with generic collection calls. [`GenericCtx::arg`](https://github.com/kagari-lang/kagari/blob/c22ba3a6a8a8bb75b67698eb8110bd5bf0d03833/crates/kagari-runtime/src/vm/native/generic.rs#L158-L180)
recomputes the bank and counts preceding same-bank parameters for each lookup.
Prepare `(bank, offset)` once per linked signature. Separately audit which
[argument checks](https://github.com/kagari-lang/kagari/blob/c22ba3a6a8a8bb75b67698eb8110bd5bf0d03833/crates/kagari-runtime/src/vm/native/generic.rs#L542-L564)
are already guaranteed by **every** producer. A known parameter type alone does
not establish a non-null reference or valid scalar bits. Compare mixed-bank
argument access and `Vec`/`HashMap` workloads with and without the descriptor;
separate lookup, growth, callback and result costs before attributing a gain.

#### Retain — Dynamic array bounds, object liveness and Host borrows

A verified array element type does not bound today's index. A matching type or
lane layout cannot prove a live object, the [current scope and owner](https://github.com/kagari-lang/kagari/blob/c22ba3a6a8a8bb75b67698eb8110bd5bf0d03833/crates/kagari-runtime/src/vm/native/generic/lanes.rs#L519-L545),
or a valid Host borrow after reentry. Keep these checks. Study range proofs,
root lifetimes and scoped borrowing independently, with out-of-bounds, forced
GC, wrong-owner and conflicting-borrow witnesses as described in §6.2.

---

## 7. Fourth pass after IP16

**Scope: `0ec9a0e3d`, 2026-12-12.** Source-first review, then comparison with
§§1–6 and the earlier reload proposal (see the [revised design](simplified-hot-reload-design.md)). A recurring
problem is that the cost of a local operation depends on unrelated state: a
cold error path changes a hot loop, a wide constructor changes every small one,
and a temporary buffer can repeatedly trigger a whole-heap collection. P0/P1/P2
rank investigation priority, not measured shares of CPU time.

**New probe method.** Windows 11 build 26300, i9-12900K (24 logical CPUs),
Rust/Cargo 1.100.0 MSVC. `cargo build --locked -p kagari-cli --bin kg`, default
parallelism and features (no JIT or automatic cancellation), reused build cache,
[workspace dev profile](../Cargo.toml#L76-L77), `opt-level=1`. Generate standalone
sources under `target/`, use `kg build probe.kgr -o case.kbc` and `kg inspect
case.kbc`. Time `kg run --no-jit case.kbc` in fresh sequential processes, one
warmup per case then seven pairs alternating order. Source compilation is
excluded; process startup, KBC loading, verification, linking and execution are
included. No OS cache flush. Report process medians and the median of within-pair
ratios, not a ratio of medians. These are diagnostic comparisons, **not** warmed
Release VM timings, isolated mechanism costs or measured gains from proposed fixes.
No new JIT/AOT timings, GC counters or full CI run.

### 7.1 New findings

#### Resolved — A reload operand limited ordinary function size

At `790e55fbb`, 338 additions or 85 consecutive conditional diamonds in
one function could exceed the 4,096-byte nested operand limit before any
reload. The old MIR header packed a whole frame into one byte string.
[Ordered frame records](../crates/kagari-mir/src/program/updates/canonical/frame.rs)
now separate the entry and return contract, parameters, locals and temporaries.
They preserve checked types, positions, carriers and representations under
the aggregate admission budgets. The nested operand bound remains in force.
The [source-free regression](../crates/kagari-compiler/src/tests/source_programs/update_demands.rs)
includes a large initializer and a replaceable function in one installation.
The original 338-addition and 85-diamond inputs now compile and run with
results 380 and 83 for input 42. A stripped program with 700 arithmetic
expressions in a static initializer and 700 additions in the callee returns
742. These probes exercise the former limits without establishing a new
general statement limit.

#### P0 — A cold Never call disables slot reuse and fusion for the whole body

**Measured and disassembled.** Wrap the [arithmetic loop](../benchmarks/suites/matched/arithmetic.kgr#L1-L9)
in `if n < 0 { fail() } else { ... }`. Keep `fail`'s body identical
(`val z = 0; 1 / z; loop {}`); change only its result type from `i32` to `!`.
Run with `n = 3,000,000`, trapping on a sum other than 143,999,352. Neither run
enters the cold branch.

| `fail` result | `run` instructions / words | Scalar locals | Taken loop iteration | Process median |
| --- | ---: | ---: | ---: | ---: |
| `i32` | 17 / 22 | 7 | 3 instructions | 245.41 ms |
| `!` | 34 / 36 | 24 | 13 instructions | 318.00 ms |

Paired time ratio **1.2911**, slower 7/7. `RemI32Imm; AddI32; ForLoopI32`
becomes moves, constant loads, `NumericBinary` remainder, two adds, comparison
and separate branches. This is not the intrinsic cost of a diverging call.
[Erasure](https://github.com/kagari-lang/kagari/blob/0ec9a0e3d9605776d649a11881ee854eecf8c4ca/crates/kagari-compiler/src/bytecode/compact_emit/function/result.rs#L74-L116)
clones the function even without an enum projection cut. It can merely [drop a
phantom call destination](https://github.com/kagari-lang/kagari/blob/0ec9a0e3d9605776d649a11881ee854eecf8c4ca/crates/kagari-compiler/src/bytecode/compact_emit/function/result.rs#L157-L185),
yet [emission](../crates/kagari-compiler/src/bytecode/compact_emit/function.rs#L96-L117)
selects `Optimization::None` for every rewritten body, losing fusion and
[interval-based reuse](../crates/kagari-compiler/src/bytecode/compact_emit/slots.rs#L73-L130).

Distinguish destination-only erasure from an actual CFG cut. Preserve analysis
only with a proven point/slot correspondence; otherwise normalize before final
analysis or recompute it. Do not just delete the fallback. Compare the above
pair with an uninhabited enum projection and a diverging await; check cold-path
effects, trap locations, hot opcodes, frame widths and warmed execution.

#### Resolved — Suspension records belong to Await

[IP18](interpreter-performance-plan.md#ip18-suspension-at-await) removed the
65 unused continuation records in the bundled `fn main() -> i32 { 42 }` probe.
[Verification](../crates/kagari-bytecode/src/verify/structure.rs) collects only
`Await` sites. [Backward analysis](../crates/kagari-bytecode/src/verify/liveness.rs)
still follows every call's effects in bodies with awaits. The
[parked chain](../crates/kagari-runtime/src/vm/parking.rs) now stores locals
across frames in two shared banks. The measured reduction is in verification
work and derived storage. Load timing was inconclusive.

#### Resolved — A cold wide constructor affected every small construction

[IP19](interpreter-performance-plan.md#ip19-outgoing-window-consumption)
removed the scalar fill from [constructor publication](../crates/kagari-runtime/src/vm/aggregate.rs).
Changing a cold array from one to 240 elements previously added 239 scalar
stores per one-element construction in a hot loop. The verifier still
invalidates the entire outgoing window. A [forced collection](../crates/kagari-runtime/src/vm/tests/aggregates.rs)
checks that even a zero-input constructor retires extra staged roots.

#### P1 — Temporary scratch can repeatedly trigger unproductive full collections

**Static inference.** A [long pattern](https://github.com/kagari-lang/kagari/blob/0ec9a0e3d9605776d649a11881ee854eecf8c4ca/crates/kagari-runtime/src/native/bundled/string/text.rs#L81-L87)
uses [one index per byte](https://github.com/kagari-lang/kagari/blob/0ec9a0e3d9605776d649a11881ee854eecf8c4ca/crates/kagari-runtime/src/native/bundled/string/stateless/search.rs#L61-L78).
[`with_index_scratch`](https://github.com/kagari-lang/kagari/blob/0ec9a0e3d9605776d649a11881ee854eecf8c4ca/crates/kagari-runtime/src/vm/native/generic/scratch.rs#L22-L35)
polls with the full temporary size. [Collection pressure](../crates/kagari-runtime/src/heap.rs#L726-L735)
combines soft pacing and hard quota; [sweep](../crates/kagari-runtime/src/heap.rs#L802-L813)
resets the threshold and [scope exit](../crates/kagari-runtime/src/heap.rs#L487-L494)
refunds the bytes. With 128 KiB stable live, 256 KiB threshold and a 64 KiB
pattern requiring 512 KiB on x64, each search can start another full collection
even with unlimited quota and no new persistent garbage.

Separate transient peak admission from persistent allocation pressure. Keep
scratch charged across nested callbacks and collections, and still collect for
existing pressure or recoverable quota shortage. Repeat identical scopes with a
fixed live set; count collections, reclaimed bytes, peak charge and refunds.
[Go's GC guide](https://go.dev/doc/gc-guide) motivates measuring live-set work
and memory targets separately, not adopting its concurrent collector.

#### P1 — Native self-tail restart still materializes arguments twice in Scratch

**Static inference.** [Cranelift staging](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs#L78-L89)
writes a native stack snapshot. The [Runtime helper](../crates/kagari-runtime/src/vm/jit/call.rs#L63-L87)
[copies it to outgoing slots](../crates/kagari-runtime/src/vm/jit/call.rs#L159-L181)
before [tail restart](../crates/kagari-runtime/src/vm/call.rs#L140-L168) copies
those slots to the parameter prefix. Generated code then [rebinds SSA from the
original snapshot](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs#L166-L190).
One native entry does not imply zero callbacks. Compare certified scalar tail
recursion with `while` at 1/4/8 arguments. Count helpers and copied words; test
eligibility before copying. Preserve parallel moves, current-target selection,
frame metadata, cancellation, later effects and fault observability.

#### P1 — A Script callback can check the same returned graph twice

**Static inference, Host store present.** [`drive_scoped`](../crates/kagari-runtime/src/vm/reentry.rs#L143-L159)
uses an [external return boundary](../crates/kagari-runtime/src/vm/dispatch.rs#L577-L585).
After scoped handoff, [Generic callback capture](https://github.com/kagari-lang/kagari/blob/0ec9a0e3d9605776d649a11881ee854eecf8c4ca/crates/kagari-runtime/src/vm/native/generic/callbacks.rs#L102-L119)
checks the reference again. Each [retention walk](../crates/kagari-runtime/src/vm/host.rs#L279-L322)
builds a fresh worklist and set, enqueuing entire edge slices before deduplication.
Count walks, edges and peak queue length for repeated aliases vs. distinct nodes.
Give one boundary responsibility for each result route, including Native callbacks.
Reuse proof only across an unchanged handoff, never across user code, mutation or
[borrow changes](../crates/kagari-runtime/src/host/store.rs#L253-L264).

#### P1 — Incremental Vec reserve defeats geometric growth

**Measured; complexity from source.** From an empty `Vec<i32>`, run
`a.reserve(k); a.push(i);` for successive `i` from zero. Both cases pay a reserve
call. Check length, first and last values. No claim about isolated resize time.

| N | `reserve(0)` median | `reserve(1)` median | Paired time ratio |
| ---: | ---: | ---: | ---: |
| 8,000 | 246.94 ms | 258.77 ms | 1.0457 |
| 16,000 | 239.07 ms | 260.11 ms | 1.0770 |
| 32,000 | 243.56 ms | 293.06 ms | 1.2114 (7/7 slower) |

[Push doubles capacity](https://github.com/kagari-lang/kagari/blob/0ec9a0e3d9605776d649a11881ee854eecf8c4ca/crates/kagari-stdlib/src/collections/vec.rs#L101-L114);
[reserve requests exactly `len + additional`](https://github.com/kagari-lang/kagari/blob/0ec9a0e3d9605776d649a11881ee854eecf8c4ca/crates/kagari-stdlib/src/collections/vec.rs#L338-L353).
[Exact resize](https://github.com/kagari-lang/kagari/blob/0ec9a0e3d9605776d649a11881ee854eecf8c4ca/crates/kagari-runtime/src/vm/native/generic/lanes.rs#L302-L342)
[replaces and copies the live prefix](https://github.com/kagari-lang/kagari/blob/0ec9a0e3d9605776d649a11881ee854eecf8c4ca/crates/kagari-runtime/src/heap/storage/native/lanes/resize.rs#L127-L155).
At 32,000 elements, `N(N−1)/2` [four-byte elements](https://github.com/kagari-lang/kagari/blob/0ec9a0e3d9605776d649a11881ee854eecf8c4ca/crates/kagari-runtime/src/heap/storage/native/lanes.rs#L50-L58)
mean about 2.048 GB of logical copying for 128 KB of final data. Share growth
policy in Std, not in the exact Runtime primitive. As with [Rust Vec reserve](https://doc.rust-lang.org/std/vec/struct.Vec.html#method.reserve),
spare capacity need not equal the minimum request. Preserve cursor revision,
atomic failure and cases where only the exact replacement fits the heap quota.

#### P1 — AOT admission constructs a compiler projection and discards it

**Static inference.** Before DLL loading, [deployment verification](../crates/kagari/src/aot/compact.rs#L128-L144)
invokes [`verify_bodies`](../crates/kagari-bytecode/src/native/bundle.rs#L183-L220).
Every listed body calls `project` and discards `Ok(Some(_))`, after constructing
[slots](../crates/kagari-bytecode/src/native/jit.rs#L60-L107), [block starts,
targets and reachable blocks](../crates/kagari-bytecode/src/native/jit.rs#L151-L241).
Measure projection separately from digests, KBC verification, DLL load and symbol
resolution at 100/1,000/10,000 functions. Share eligibility rules with projection
without materializing unused output IR; keep independent owner, ABI, entry and
eligibility checks. This is not deployment-time Cranelift machine-code generation.

#### P1 — Rotation may repeatedly search an acyclic CFG

**Static inference.** [Candidate filtering](../crates/kagari-mir/src/passes/rotation.rs#L28-L57)
does not require a loop. [Each closed candidate](../crates/kagari-mir/src/passes/rotation.rs#L78-L130)
rebuilds a visited set and searches from entry excluding that header, before the
duplication limit applies. Worst case `O(H × (B + E))` for H candidates, B blocks
and E edges, against a [one-million-unit default budget](../crates/kagari-mir/src/passes.rs#L42-L47).
The source probes above failed **earlier**, not in this pass. Try [LICM's DFS
prefilter](../crates/kagari-mir/src/passes/licm.rs#L107-L128); a DFS back edge
alone does not prove dominance. Compare searches and work on diamonds, real
loops and irreducible CFGs, accounting for graph changes during rotation.

#### P1 — JSON object encoding throws away values and looks them up again

**Static inference.** [`object_keys`](../library/std/std/json.kgr#L350-L359)
discards the value from each cursor pair and builds a key Vec. The [writer](https://github.com/kagari-lang/kagari/blob/0ec9a0e3d9605776d649a11881ee854eecf8c4ca/crates/kagari-stdlib/src/json/write.rs#L250-L269)
calls `key_at` and [script lookup](../library/std/std/json.kgr#L287-L313) per
member, redoing [Hash/Eq dispatch](https://github.com/kagari-lang/kagari/blob/0ec9a0e3d9605776d649a11881ee854eecf8c4ca/crates/kagari-stdlib/src/collections/hash/table.rs#L101-L144).
Try one traversal delivering complete entries before changing Serde. Count
callbacks, options, pairs and peak bytes on wide objects; preserve ordering,
cycle detection, error precedence and limits. [Historical codec timings](performance-baseline.md#sl03-default-serde-codec-replacement-windows-x64)
compare whole codecs, not this change, and did not install Host schemas.

#### P2 — Task completion repeats retirement in Drop

**Static inference.** [Normal finish and Drop](../crates/kagari-runtime/src/vm/driver.rs#L910-L944)
both retire the ticket. [Retirement](../crates/kagari-runtime/src/task/ready.rs#L141-L155)
takes the queue and ticket locks before detecting `Retired`. Host tasks also
attempt cancellation publication after success; [the publication lock](../crates/kagari-runtime/src/vm/driver.rs#L316-L336)
prevents a second outcome, not a second attempt. [Scope close](../crates/kagari-runtime/src/vm/driver.rs#L423-L445)
can repeatedly filter the ready queue for queued members, bounded by the
[256-task cap](../crates/kagari-runtime/src/vm/driver.rs#L56). Measure terminal
lock acquisitions and bulk close. Disarm only completed cleanup responsibilities;
keep unwind, shutdown, join retirement and cancellation arbitration intact.

#### P2 — Slice and trim copy through a temporary Rust String

**Static inference.** [Typed providers](https://github.com/kagari-lang/kagari/blob/0ec9a0e3d9605776d649a11881ee854eecf8c4ca/crates/kagari-runtime/src/native/bundled/string.rs#L217-L245)
copy into Rust `String`; [return conversion](https://github.com/kagari-lang/kagari/blob/0ec9a0e3d9605776d649a11881ee854eecf8c4ca/crates/kagari-runtime/src/vm/native.rs#L840-L844)
[copies into a GC builder](https://github.com/kagari-lang/kagari/blob/0ec9a0e3d9605776d649a11881ee854eecf8c4ca/crates/kagari-runtime/src/vm/native.rs#L923-L940).
Compare unchanged 1 MiB text and short slices against the existing [direct range
construction](https://github.com/kagari-lang/kagari/blob/0ec9a0e3d9605776d649a11881ee854eecf8c4ca/crates/kagari-runtime/src/vm/native/generic/strings.rs#L97-L132).
Measure copied bytes and peak allocations; preserve UTF-8 boundaries, cancellation
and reborrowing after allocation. Returning the same object is a separate decision.

### 7.2 Corrections and constraints

- **Evidence has consumers.** Contrary to the earlier §5.5 wording,
  [MIR](../crates/kagari-mir/src/program/updates.rs#L195-L201) and
  [Bytecode](../crates/kagari-bytecode/src/evidence.rs#L138-L153) both call
  [`validate_executable_edges`](../crates/kagari-exec/src/updates/admission.rs#L104-L145),
  comparing `actual_instructions` and call references. However, [initial extraction](../crates/kagari-mir/src/program/updates/canonical.rs#L208-L214)
  duplicates the listing, and [refresh](../crates/kagari-mir/src/program/updates.rs#L146-L158)
  clones prior evidence before replacing the actual listing. Dropping executable
  equality is a contract change, not dead-field cleanup. It need not wait for a
  generation cap. The observed operand limit precedes N3's dense MIR budget.
- **Samples are not instruction costs.** Rechecking the [IP16 profiling run](interpreter-performance-plan.md#ip16--scalar-loop-attribution-and-verified-operands-2026-12-12)
  with `llvm-objdump -d` on the matching optimized profiling image found 1,337 of
  4,189 arithmetic samples (31.9%) at `movslq %edx, %rax`, immediately after
  `idivl %r9d` at the [remainder site](../crates/kagari-runtime/src/vm/dispatch.rs#L242-L248).
  This is the first dependent use, not a cycle breakdown for sign extension or
  division. The 36.62% source-line share includes multiple instructions.
- **Dense PC has a storage break-even.** The same image loads `len`, adds it
  to PC, checks the index, forms `3 × PC` with a scale of four and loads the
  opcode. Fixed stride can shorten that dependency. With today's 12-byte record
  and a hypothetical 4-byte reverse map per logical instruction, retained bytes
  improve only above 4/3 words per instruction, before other tables. Prefer
  translating sparse metadata where possible. The [native return](../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs#L445-L457)
  no longer polls, but [success validation](../crates/kagari-runtime/src/vm/jit.rs#L205-L239)
  uses [origin binary search](../crates/kagari-runtime/src/code.rs#L1302-L1307)
  to distinguish starts from repeated records. Replace that proof only with an
  equally precise executable identity; preserve the terminal PC for arbitration.
- **Publication is not adoption.** The [publication protocol](simplified-hot-reload-design.md#publication-and-adoption)
  distinguishes [shared publication](../crates/kagari-runtime/src/vm/publication.rs#L108-L148)
  from [actor adoption](../crates/kagari-runtime/src/vm.rs#L470-L478). A publisher
  can advance while another actor executes its snapshot. Bind native entry tables
  to immutable actor-selected images, not a global table patched mid-execution.
- **Closure dispatch need not wait for two generations.** [Named callables](../crates/kagari-runtime/src/heap.rs#L353-L357)
  already have inline payloads. In an eligible interpreter activation the [fast
  path](../crates/kagari-runtime/src/vm/closures.rs#L75-L102) can resolve a generated
  closure before discovering a retained lease or admission miss. [Fallback](../crates/kagari-runtime/src/vm/closures.rs#L112-L133)
  resolves it again. Count lookups for current vs. old closures and bank growth;
  try one plan for both paths without retaining heap borrows across a safepoint.

### 7.3 Foundation assessment

Keep the [split banks](../crates/kagari-runtime/src/vm/scratch.rs#L8-L23),
[24-byte frames](../crates/kagari-runtime/src/vm.rs#L533-L542), overlapping
windows and [image/lease separation](../crates/kagari-runtime/src/code.rs#L281-L343).
Keep [small object headers](../crates/kagari-runtime/src/heap/storage.rs#L86-L140),
[bitmap pages](../crates/kagari-runtime/src/heap/page.rs#L153-L207), [explicit
root sources](../crates/kagari-runtime/src/heap.rs#L859-L889) and [weak pruning
before finalization and address reuse](../crates/kagari-runtime/src/heap.rs#L759-L783).
First reduce allocation, repeated graph walks and inappropriate collection
pressure; no evidence here requires a moving or generational collector.

Use actual capabilities rather than provider ownership to choose a Native path:
scalar leaves, short bounded loans, rooted allocations, reentrant callbacks,
external Host access and real suspension have different obligations. Extend
[existing leaf selection](../crates/kagari-runtime/src/vm/native.rs#L629-L668)
where justified, not a second trusted Std framework. The Lua stack-window,
JNI local-root, V8 Fast API and OTP retirement comparisons in §§1 and 6.3 are
mechanism references, not performance predictions or permission to omit checks.

### 7.4 Recommended order

This is a review recommendation, **not an activated phase**. Keep independent
experiments separate and move accepted scope into the owning plan.

1. **Remove demonstrated regressions first.** With `Never` emission,
   frame evidence, suspension records and scalar staging addressed, the
   remaining GC pressure, Vec growth, callback handoff and task cleanup
   investigations can proceed independently.
2. **Stabilize interpreter execution state.** If serialized, test dense PC before
   the active scalar window, since both affect register allocation. Keep checked
   fetch as control; revisit bounds only after proving all entries and restores
   in §6.5. Compare assembly, retained bytes, linking and paired Release workloads.
3. **Separate execution safety, publication compatibility and retirement.**
   Preserve independent executable validation. Measure phase costs and retained
   owners across edits with old closures, resumed Futures, Cold statics and
   lagging actors before considering any further lifetime changes.
4. **Reduce Native and GC work at its owner.** Separate transient admission,
   prepare fixed argument positions, use scoped results and short bulk loans,
   then measure String, JSON and non-escaping result materialization separately.
5. **Narrow the native bridge incrementally.** Start with certified tail restart,
   then [call-site staging](#n5--an-unrelated-reference-slot-changes-scalar-call-lowering-for-the-whole-body).
   Define activation, roots, stack bounds, exact code ownership, fallback and
   fault PCs before direct native calls or inline heap access. Never keep a
   Scratch pointer across a helper that can grow the bank.

### 7.5 Never and normal completion in MIR

**Baseline at `0ec9a0e3d`, 2026-12-12.** The following observations
describe that revision. [IP17](interpreter-performance-plan.md#ip17-normal-completion-in-concrete-mir)
records the implementation, regression coverage and paired measurements. See
[architecture](architecture.md) for the current ownership contract.

The [language rule](spec/syntax.md#never-type)
distinguishes a normal `()` result from the absence of normal completion.
The current pipeline sometimes fabricates a value for the latter and later
tries to recover control flow from the register types. This can prevent a
valid program from compiling even before considering performance.

#### One extra instruction changes acceptance

Use the [bare source setup](../crates/kagari-compiler/src/tests/common.rs)
and vary the level in `MirLoweringOptions` separately from
[`emit_with_level`](../crates/kagari-compiler/src/bytecode/compact_emit.rs).
Inspect the returned verified MIR and independently verify each emitted product.

```text
fn fail() -> ! { val z = 0; 1 / z; loop {} }
fn run(n: bool) -> i32 {
    if n { 42 } else { fail(); }
}
```

| Else arm | MIR level | End of the verified else block | Compact None / Release |
| --- | --- | --- | --- |
| `fail()` | None | Call with a `!` destination, Unreachable | both pass |
| `fail();` | None | Call with a `!` destination, LoadConst Unit, Unreachable | both fail |
| `fail();` | Debug or Release | Call with a `!` destination, Unreachable | both pass |

The error is `Never call requires an unreachable continuation`. The semicolon
is valid. [Block lowering](../crates/kagari-compiler/src/source/lower/stmt.rs)
uses `None` for both a terminated block and a normal block without a tail.
[Block expression lowering](../crates/kagari-compiler/src/source/lower/expr.rs)
fills either with [Unit](../crates/kagari-compiler/src/source/lower/support.rs).
[Emission](../crates/kagari-compiler/src/source/lower/state.rs)
can append it even after the terminator has been set. [MIR verification](../crates/kagari-mir/src/verify.rs)
checks the operation and terminator separately. Only the [Compact rewrite](../crates/kagari-compiler/src/bytecode/compact_emit/function/result.rs)
requires the call to be last. Optional optimization happens to remove the extra
instruction. Changing the Compact optimization level alone cannot repair it.

#### A removed call still changes unrelated code

Rebuild the CLI as in §7. Use the §7.1 arithmetic loop and the same `fail`
body. In the short-circuit pair, replace the entire cold arm with
`{ val x = false && fail(); 0 }`. Only change the declared result of `fail`
within each pair. Build with `kg build`, locate `run` with `kg inspect --list-functions`
and disassemble that slot. Counts below describe the whole `run` body.

| Cold arm | Result | Instructions / words | Scalar locals | Call in run | RemI32Imm and ForLoopI32 |
| --- | --- | ---: | ---: | --- | --- |
| Direct call | i32 | 17 / 22 | 7 | yes | both |
| Direct call | ! | 34 / 36 | 24 | yes | neither |
| Short circuit | bool | 20 / 24 | 10 | no | both |
| Short circuit | ! | 41 / 42 | 29 | no | neither |

A separate bare MIR probe used `n: bool`, `if n` and `while n` to avoid Core
comparison imports. With Debug and Release MIR, the short-circuit `!` case
retained a Never register with **no defining instruction**. The call was gone.
This explains why changing just the handling of surviving calls misses the
regression. [Compaction](../crates/kagari-mir/src/passes/compaction.rs)
can remove operations without renumbering every temporary. That is valid.
[Scanning all registered types](../crates/kagari-compiler/src/bytecode/compact_emit/function/result.rs)
still triggers a whole-function clone. [Every such clone](../crates/kagari-compiler/src/bytecode/compact_emit/function.rs)
loses slot reuse, fusion and fallthrough selection. No new timing claim follows
from these counts.

#### Three different kinds of missing result

**A call or await can execute.** Keep operand effects, the actual operation,
any suspension and the original failure. No result can be read on success.
The [bytecode verifier](../crates/kagari-bytecode/src/verify/structure.rs)
requires a destination-free encoding immediately followed by Trap.

**An impossible projection requires a layout proof.** This source passes MIR
verification but fails Compact with `surviving uninhabited operand` at all
three matching optimization levels.

```text
struct Foo { val x: ! }
fn run(a: Foo) -> ! { a.x }
fn main() -> i32 { 42 }
```

The CLI also rejects the equivalent generic field access on `Foo<!>`. Replacing
the read with `fn run(a: Foo) -> i32 { 3 }` builds. [Field lowering](../crates/kagari-compiler/src/source/lower/expr/aggregates.rs)
creates a result. The backend only cuts [enum payload reads](../crates/kagari-compiler/src/bytecode/compact_emit/function/result.rs).
Preserve receiver evaluation and layout authority. Only a proven impossible
path may end at its source location.

**A reachable operation can fail dynamically.** An empty array exists even
though its element type has no values.

```text
fn run(a: [!]) -> ! { a[0] }
fn main() -> i32 { val a: [!] = []; run(a) }
```

The KBC verifies. `kg run --no-jit` fails to link Core's `index` even if the
body of `main` is replaced by `{ 42 }`. With `i32` replacing `!`, the invoked
empty array reports `KG_RUNTIME_INDEX_OUT_OF_BOUNDS`. Preserve receiver and
index evaluation, bounds failure and origin.

The array case has a distinct owner. This input emits a [method call](../crates/kagari-compiler/src/source/lower/expr/aggregates.rs)
to [Core array indexing](../crates/kagari-runtime/src/native/array.rs).
The [array adapter](../crates/kagari-runtime/src/native/binding.rs)
always reports `Direct`. [Linking](../crates/kagari-runtime/src/code/native.rs)
requires `Never` for a `!` result. The array provider must establish that exact
contract for this specialization and still perform [checked indexing](../crates/kagari-runtime/src/vm/native.rs).
Keep rejecting unrelated adapter mismatches.

#### Where the contract belongs

1. **Elaboration and concrete lowering.** Retain [checked operand prefixes](../crates/kagari-compiler/src/source/elaborate/build/completion.rs).
   A [generic callback](../crates/kagari-compiler/src/tests/never.rs)
   can first become divergent after substitution. Today [calls](../crates/kagari-compiler/src/source/lower/expr/calls.rs)
   and [awaits](../crates/kagari-compiler/src/source/lower/future.rs)
   allocate a destination before the [expression wrapper](../crates/kagari-compiler/src/source/lower/expr.rs)
   terminates the block. Return an explicit completion outcome from lowering.
   Only normal continuation supplies a value to a parent or join. Synthesize
   Unit only on a normal path. Reject appending to a closed block at its owner.
2. **Concrete MIR.** Represent a produced value, discarded Unit and divergence
   distinctly for calls and awaits. [Absent call destinations](../crates/kagari-exec/src/contracts.rs)
   currently admit both Unit and Never. Require a divergent operation to end
   its block with Unreachable and define no SSA value. Check local signatures
   and [imported contracts](../crates/kagari-mir/src/program.rs)
   independently. Keep signatures, effects, origin spans, lexical scopes and
   materializable parameters even for an impossible entry. Resolve impossible
   projections using instantiated layouts before scheduling dependent work.
   Include [pattern reads](../crates/kagari-compiler/src/source/lower/expr/standard.rs)
   and [both exits of propagation](../crates/kagari-compiler/src/source/lower/expr/propagation.rs).
   A nested `!` alone never establishes divergence of its container.
3. **Evidence and optimization.** Establish the shape before [initial evidence](../crates/kagari-compiler/src/source/program/candidate.rs).
   Update [canonical instruction encoding](../crates/kagari-mir/src/program/updates/canonical/instruction.rs)
   and check publication demands and executable edges. A final optional pass
   would miss [direct verification and unoptimized programs](../crates/kagari-mir/src/program.rs).
   Preserve the [existing revalidation](../crates/kagari-mir/src/passes.rs)
   after optimizing edits. No third whole-program analysis is needed for this design.
4. **Compact.** Consume the exact blocks and points that verification analyzed.
   Remove the clone, before/after reachability walks, type deletion, [manual
   point substitution](../crates/kagari-compiler/src/bytecode/compact_emit/function.rs)
   and whole-body optimization fallback. Continue to encode physical result slots
   and defensive traps. Simply enabling reuse today is unsafe for [awaits](../crates/kagari-compiler/src/bytecode/compact_emit/function/futures.rs).
   The rewrite erases the result type but [output enumeration](../crates/kagari-mir/src/instruction/operands.rs)
   still exposes the destination. [Intervals](../crates/kagari-compiler/src/bytecode/compact_emit/liveness.rs)
   can then reach a [required type lookup](../crates/kagari-compiler/src/bytecode/compact_emit/slots.rs)
   with no type. This is a static risk of deleting the fallback in isolation.

**Original acceptance criteria.** Start with the semicolon pair and a
malformed MIR continuation. Preserve the [specialization](../crates/kagari-compiler/src/tests/never.rs),
[real pending await](../crates/kagari-runtime/src/vm/tests/async_execution/never.rs)
and [impossible entry](../crates/kagari-compiler/src/bytecode/compact_emit/tests/result.rs)
oracles. Move the [Result projection assertion](../crates/kagari-compiler/src/bytecode/compact_emit/tests/result.rs)
to the concrete layout decision when that projection leaves executable MIR.
Keep the independent wire, origin, update and malformed-product checks.
Compare both cold-arm pairs for fused operations, frame sizes and warmed Release
time, keeping compilation and loading separate. Exercise the array fix through
source-free linking with valid, mismatched and missing providers.

## 8. Native, Runtime and Std after IP19

**Baseline at `97353144a`, 2026-12-12.** The observations and API sketches
below describe that revision. The [provider pilot](stdlib-expansion-plan.md#native-provider-pilot)
supersedes the direct member failure, guard promotion, comparator and JSON
wrapper findings. See [current APIs](native-registration.md#registering-operations-in-a-bundled-module)
for the implemented surface.

One correctness defect was reproduced.
The first shared performance change worth testing is how a linked Native call
carries its arguments and accesses managed storage. Both expensive collection
workloads exercise it. This refines §§3, 6.5 and 7.1 without activating a phase.

### 8.1 A Native member can run without a script frame

**Reproduced.** A Rust provider can construct `Ordering::Equal` inside
`Player::new(100)` when called by script `make()`. Calling that same retained
member from Rust through `call_native_associated` fails inside `construct_enum`
with `InvalidEntry` and no source location. A subsequent `hit` on the first
player returns 95. A control that discards the enum error lets the direct
constructor succeed. The adapter itself was reached on both routes.

[Native member entry](../crates/kagari-runtime/src/vm/native.rs)
admits a linked call without pushing a script frame.
[Enum lookup](../crates/kagari-runtime/src/vm/native/enumeration.rs)
requires the last frame to select its aggregate layouts. The same helper
serves variant tests and field reads. Only construction was reproduced.
Give Execution one layout selection rule, following
[DTO conversion](../crates/kagari-runtime/src/vm/dto/types.rs).
Use the admitted frame's lease when present and the current image otherwise.
Keep nominal, variant, field and tag checks. A synthetic script frame would
distort depth and diagnostics. Separately, reading one scalar currently
[snapshots every field](../crates/kagari-runtime/src/vm/native/enumeration.rs).
Project just the selected field when no visitor can intervene.

**Existing test failure and reproduction.** On the unchanged checkout,
`cargo test --locked -p kagari --test artifact_features native_results::members::native_inherent_members_support_prepared_calls_and_method_parameters -- --exact`
failed at [linking](../crates/kagari/tests/artifact_features/native_results/members.rs).
The fixture compiles with Core but installs `CompactProviders::default()`.
The artifact requires `kagari-alloc::string::utf8_error` and linking correctly
reported a missing provider. In an isolated copy the full scenario passed with
`CompactProviders::core(cancel)`. Keep missing-provider rejection intact.

To reproduce the separate execution fault, use that Core installation and
the same stripped artifact. In the [constructor](../crates/kagari/tests/artifact_features/native_results/members.rs)
construct and drop the fieldless `Equal` variant using the
[Core Ordering schema](../crates/kagari-runtime/src/native/bundled/string.rs#L87-L113)
before allocating the player. Propagate the error. Bind `make` and `new` on
the same program and invoke both on one actor. The isolated probes used the
workspace profiling dependencies. Neither fix is applied here.

### 8.2 What the Lua comparison measures

The two rows use ordinary Std generic providers. The [arrays workload](../benchmarks/suites/matched/arrays.kgr)
uses `Vec<i32>`, independently of the fixed `[T]` scalar index leaf and the
`reserve(1)` issue in §7.1. The [maps workload](../benchmarks/suites/matched/maps.kgr)
uses `HashMap<i32, i32>`. The [Lua 5.4.9 interpreter](https://github.com/lua/lua/blob/v5.4.9/lvm.c)
has direct table access with a fallback for more general semantics. The Lua
inputs use plain tables. They do not exercise Kagari's selected key protocols,
mutation revisions or materialized Option results.

| Workload | Kagari µs | Lua µs | Paired ratio range and median | Compact instructions | CallNative |
| --- | ---: | ---: | --- | ---: | ---: |
| arrays, 2,000 elements | 1,181.3 | 79.6 | 14.16–15.77, **15.05×** | 54,015 | 8,001 |
| maps, 1,000 keys | 2,879.2 | 90.6 | 30.99–35.40, **33.26×** | 52,016 | 4,001 |

Separate [Windows sampling](../benchmarks/tools/windows.py) of the Kagari
interpreter gave these disjoint groups of physical symbols. Rows omit other
symbols. Inline contexts overlap these samples and are excluded.

| Symbols, abbreviated | arrays (4,217 samples) | maps (4,164 samples) |
| --- | ---: | ---: |
| `GenericCtx::arg`, generic `capture` | 698 (16.6%) | 253 (6.1%) |
| Vec `owner`, `Table::from_owner`, `lane`, `lane_owner`, `lane_index` | 493 (11.7%) | 294 (7.1%) |
| `Ty::builtin`, `ManagedStorage::type_token`, `hash_one<&Ty>` | 270 (6.4%) | 339 (8.1%) |
| `GenericCtx::get`, `take_lane_value` | 273 (6.5%) | 399 (9.6%) |
| `invoke_callback`, `reenter_scoped`, `drive_scoped` | 0 | 409 (9.8%) |
| Generic `validate_arguments` | 122 (2.9%) | 29 (0.7%) |
| `GenericCtx::materialize` | 218 (5.2%) | 58 (1.4%) |

`capture` includes callback results. Type hashing can have several callers.
These are sampled instruction locations, with inlining and shared code,
not inclusive costs or removable percentages. The callback row excludes
execution of the callback bodies. The evidence favors investigating shared
argument and storage traffic before specializing key functions or changing
the table. It cannot predict a speedup or close the IP17 regression gate.

**Method.** Clean revision above, Windows 11 build 26300, i9-12900K, 24 logical
CPUs, Rust/Cargo 1.100.0 x86_64 MSVC, default Cargo parallelism and build
cache reuse. Kagari source, JIT, Std and AOT build support linked, interpreter
execution with JIT and automatic cancellation off, vendored PUC Lua 5.4.9.
The timing run (current command: `uv run python scripts/bench.py run matched
--interpreter-only --runs 7`) used Release defaults, fresh serial processes,
one execution thread, three warmups and eleven samples per process. Times are medians of process medians and
ratios use paired process medians. Checksums passed. The Windows console
failed to encode µ after writing the reports. UTF-8 rendering from the saved
results matched the report. Use `PYTHONUTF8=1` for both commands.
The profile (current command: `uv run python scripts/bench.py profile matched arrays maps`)
used Release with debug info, three warmups and one roughly ten-second run per workload,
jittered 1.5–2.5 ms main-thread samples, zero sampling errors and at most
0.10% unresolved symbols. Instruction counts come from separate observation.
Build, compilation, loading and profiling are excluded from the timings.

### 8.3 Boundaries to keep

[Std installation](../crates/kagari-stdlib/src/portable.rs) binds an optional
image, adapters, storage and host-selected options. [Bundled selectors](../crates/kagari-runtime/src/native/bundled.rs)
and [external registration](../crates/kagari-runtime/src/api/engine/registration.rs)
converge on the same binding machinery. Closed `NativeFn` and loan adapters
already use plain function pointers. Captured configuration, such as
[JSON byte limits](../crates/kagari-stdlib/src/json.rs), has a reason to keep
state. [Random](../crates/kagari-stdlib/src/random.rs) also uses generic managed
access. A trusted Std bypass would split this contract and leave external
providers with the original problem.

* Installation authorizes a declaration and its Rust storage. Linking proves
  the exact application, result layout and callback signatures. Neither
  establishes a live receiver or valid bits at a later invocation.
* Runtime owns scope identity, GC, admission, layout, reentry and publication.
  Std owns indexing, capacity policy, hashing, equality use, collision order
  and iteration. The heap owns traced backing and commit invariants.
* Keep the narrow [scalar array and String length leaves](../crates/kagari-runtime/src/vm/native.rs).
  A general collection call can allocate, trap, return its receiver or reenter.
  Do not add collection opcodes, a second registration API or a VM hash table.

### 8.4 Recommended simplifications in order

**1. Finish argument preparation at link time.** [Prepared signatures](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-runtime/src/native/generic.rs)
already describe concrete types. [Argument access](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-runtime/src/vm/native/generic.rs)
still classifies the bank and counts preceding arguments in the same bank.
Scalar encode and decode use `Ty::builtin` and a type hash lookup. Callback
staging recounts references. A reference value can carry its own cloned
`Arc<PreparedStorage>` and [reading a reference lane](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-runtime/src/vm/native/generic/lanes.rs)
looks up storage again by type.

Give each parameter a bank and offset and each callback its bank counts
and result bank. Have [image storage](../crates/kagari-runtime/src/native/binding/storage.rs#L132-L167)
own one immutable description per type token, with optional storage and
direct lookup for prepared builtins. Keep type interning on the cold path.
A generic value then needs its scope, token and carrier. Remove per-value
ownership of the descriptor. Preserve absence of an unprepared type, the
difference between Unit and scalar zero, and exact scalar validation even
for unused arguments. An image token expires with its image. Only the
concrete storage tag persists across the installation lineage.

[Vec](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-stdlib/src/collections/vec.rs),
[deque](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-stdlib/src/collections/deque.rs),
[hash](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-stdlib/src/collections/hash.rs) and
[random](../crates/kagari-stdlib/src/random.rs) each define the
same two-step scalar argument helper. One exact scalar read against the
prepared parameter can remove all four wrappers and the intermediate
generic value. Keep opaque values for forwarding arbitrary element types.

Do not replace scoped roots with addresses into scratch. Reentry may move
scratch and [handoff restoration](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-runtime/src/vm/native/generic.rs)
retires argument references before result materialization. Reuse a receiver
already held by the provider. For instance, [fluent map insert](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-stdlib/src/collections/hash.rs)
takes argument zero again after `Table::new` has rooted it. Returning the
existing owner removes 2,000 duplicate captures per maps invocation. Keep
fallible Unit preparation before the non-fluent mutation.

**2. Bind the owner once and borrow storage briefly.** Today each [lane operation](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-runtime/src/vm/native/generic/lanes.rs)
receives an owner and a separate credential already tied to that owner. It
reconstructs the association and resolves the layout again. Replace this
pair with access through one checked, scoped owner and lane selection within
its prepared layout. Keep credentials opaque. Bind payload type, shape and
element token there. Check scope, current guard, live storage, bounds,
capacity and incoming values where each operation actually uses them.
Never hold a Rust loan across an allocation, callback or VM entry.

* [Vec](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-stdlib/src/collections/vec.rs) currently needs at
  least **18,000** storage accesses for the 8,000 operations after construction,
  excluding growth. Each push reads length and capacity then appends. Each
  of 4,000 reads and 2,000 writes checks length then accesses the element.
  Return absence or the value from one checked read. Let Std map absence to
  `None` or the index trap. Preserve bounds before retention failures on writes.
  Attempt an in-capacity row append under a short loan. On full capacity,
  release it, let Std choose growth, admit the peak, then commit once.
  Preserve failure order and advance the structural revision only on success.
* [HashMap](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-stdlib/src/collections/hash/table.rs)
  builds six lane IDs per operation, 24,000 per invocation. After binding the
  owner, keep the algorithm in Std. Have [probe](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-stdlib/src/collections/hash/table.rs)
  return a hit or a vacancy with the hash, bucket count, bucket and head when
  present. [Append](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-stdlib/src/collections/hash/table.rs)
  can reuse those facts until growth or another mutation. Discard them on
  rebuild. Prepare scalar link edits together and commit them with the row
  without a fallible or interruptible gap. Retain the initial write check
  even for a missed remove or an equal key. Preserve the stored key on overwrite.

[Rust 1.90 Entry](https://github.com/rust-lang/rust/blob/1.90.0/library/std/src/collections/hash/map.rs#L1716-L1723)
models occupied and vacant outcomes under exclusive access. Kagari can carry
short-lived facts inside one operation. Aliases and callbacks rule out
holding the equivalent mutable Rust borrow or publishing a durable entry.

**3. Separate access guards from escaping values.** The two production
[probe](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-stdlib/src/collections/hash/table.rs) and
[sort](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-stdlib/src/collections/vec/sort.rs) guards
both return `Ok(None)`. A probe writes its actual result through an outer
variable. [Guard entry](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-runtime/src/vm/native/generic/lanes.rs)
forces [promotion](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-runtime/src/vm/native/generic.rs)
and reserves a parent root even for this empty result. Let the child scope
return ordinary `R` independent of the child's lifetime. Keep explicit
`with_temp_value` for [real escaping values](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-runtime/tests/compact_facade/generic_native.rs).
Preserve shared probe reads, exclusive sort access and unwind cleanup.

Maps performs 4,000 hashes and at least 3,000 equality checks, with scalar
results. [Selected Script callbacks](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-runtime/src/vm/native/generic/callbacks.rs)
also reserve a result root regardless of bank. Pass the optional destination
already supported by [scoped return](../crates/kagari-runtime/src/vm/reentry.rs).
This removes 4,000 empty probe reservations plus one per scalar Script callback.
These are temporary root slots. The small argument banks are already inline.
[OpenJDK 21 build 35](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/prims/jni.cpp#L609-L624)
protects a surviving reference while retiring a JNI handle block. Kagari
uses a traced parent slot reserved before reentry and needs it only for
reference results.

**4. Publish each result once.** [Direct and selected calls](../crates/kagari-runtime/src/vm/native.rs)
have different argument windows, but repeat the split between generic and
closed invocation. Share execution after argument admission, with explicit
destinations for frame, scoped callback and external root. Keep the distinct
provider decoders. Share the final Option allocation for already protected
payloads between [closed](../crates/kagari-runtime/src/vm/native.rs)
and [generic](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-runtime/src/vm/native/generic.rs)
results. Preserve string rooting, the intermediate tuple root, quota and
cancellation order, `Err` payload rooting and cursor commit after publication.
Maps materializes 2,000 successful gets. Sharing code alone saves no boxes.

Script and closure returns already write a parent root. [Callback capture](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-runtime/src/vm/native/generic/callbacks.rs)
reads it back and writes it again. Use the existing scoped return for all
three callback routes. Populate the parent slot before child roots retire
and let the caller claim that existing slot.
Assign the retention check to one boundary per route. Closed Native returns
still need coverage. [Parkability and storage exclusion](../crates/kagari-runtime/src/vm/host.rs#L279-L361)
answer different questions. Both short-circuit without a Host store.
Never reuse a check across mutation or reentry.
Preserve sticky callback faults, diagnostic origin, depth and cancellation.
Named targets select current code. Actual closures keep their captured lease.
The [selected exact target](../crates/kagari-runtime/src/vm/reentry.rs)
can avoid constructing a temporary closure lease for the very same image.

**Library-specific follow-ups.** The [JSON writer](../crates/kagari-stdlib/src/json/write.rs)
still collects [only keys](../library/std/std/json.kgr) and looks
up each value again. A single ordered traversal could remove a temporary
vector and those lookups. Preserve cycle detection, byte limits and error
order. Core [slice and trim](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-runtime/src/native/bundled/string.rs#L217-L245)
still copy through a Rust String. A rooted source and checked range could
enable one final copy without borrowing text across GC. Measure both
separately from the collection workloads.

**Separate Host work.** [Host loans](../crates/kagari-runtime/src/host/store/loans.rs#L18-L39)
can use the [four-parameter bound](../crates/kagari-runtime/src/native/binding.rs)
to remove a separately counted
reservation vector and duplicate entry lookup at admission. Keep reverse
release on partial failure, generation, schema, scope, alias and Rust payload
checks, reacquisition after reentry and validation of the entire returned
value. These costs do not explain the two collection rows.

### 8.5 Acceptance evidence for a future change

First restore the member witness and cover both entry routes and retained
layouts. Then compare each shared change against the same parent with paired
Release runs. Separate mixed-bank access, in-capacity reads and writes,
growth, hit, miss, collision, callback and result allocation. Track link time
and image size alongside execution. Use the [generic provider](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-runtime/tests/compact_facade/generic_native.rs),
[scope and cursor](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-runtime/src/vm/native/generic/tests.rs),
[reentry](../crates/kagari-runtime/src/vm/tests/native/reentry.rs) and
[hash table](../crates/kagari-stdlib/src/tests/execution/library_collections/hash_tables.rs)
witnesses for wrong owners, invalid scalars, GC, quotas, callback mutation,
cancellation, traps and reload. Include reference elements, user keys,
external providers and stripped artifacts. Only the member test and isolated
probes above were exercised for correctness in this review.

Reprofile before changing table layout, eliding Option allocation or removing
a Script adapter frame. The [collection constraints](implementation-roadmap.md#collection-follow-ups)
still apply. Primitive types or `ProtocolAdapter` origin alone cannot prove
which executable the program selected.

### 8.6 Native API complexity and call cost

**Authoring.** The [typed extension example](../crates/kagari/examples/typed_native.rs)
already has a [script declaration](../crates/kagari/examples/typed_native/text.kgr)
and a Rust implementation, yet the author also constructs `ExecutableModule`,
`NativeDeclaration` and `FnSignatureCore` by hand. Package setup, export and
source-free loading in that example are separate concerns. Make the verified
declaration the source for the executable contract and derive the adapter
shape from the Rust signature for ordinary functions. Compare the two during
installation. Preserve explicit Host access and generic storage contracts,
and keep standalone linking independent of source. This would remove repeated
authorship. The work happens outside the execution loop.

**Calling.** [Rust to script](../crates/kagari-runtime/src/api/runtime.rs#L110-L121)
already uses a bound typed handle and [fixed argument arrays](../crates/kagari-runtime/src/api/value.rs#L393-L438).
[Direct Native method entry](../crates/kagari-runtime/src/api/runtime/native.rs#L15-L48)
creates a Vec on every call to prepend the receiver. Pass receiver and tail
to admission without allocating this combined buffer. Associated functions
already pass the array directly. This is distinct from the measured direction
below and has no isolated timing here.

**Script to Rust.** The [typed adapter](../crates/kagari-runtime/src/native/binding.rs)
decodes the prepared argument banks into Rust types. A scalar call needs
neither a generic value per parameter nor a lookup by declaration name.
The [source forms](../benchmarks/suites/matched/source_forms.kgr)
repeat the same checked recurrence and accumulation 5,000 times.

| Route | Kagari µs per loop | Lua µs per loop |
| --- | ---: | ---: |
| Direct expression | 60.1 | 55.6 |
| Local script helper | 139.7 | 113.0 |
| Both call the same Rust function | 168.6 | 162.6 |

The forms run (current command: `uv run python scripts/bench.py run matched
--group forms --interpreter-only --runs 7`) used the timing setup of §8.2,
with only review documentation changed.
Compilation and installation were excluded. The matched `forms_host_callback`
ratio was 1.05× [1.01, 1.12]. Despite the name, Kagari uses [ordinary NativeFn](../benchmarks/src/forms.rs#L64-L80)
and Lua uses [mlua](../benchmarks/src/forms.rs#L286-L291).
The separate `forms_native` row compares Kagari calling Rust with Lua calling
a Lua helper. Its 1.46× ratio measures different boundaries. The matched
comparison includes loop and arithmetic costs. It cannot isolate raw dispatch,
price Host loans, or explain generic collection performance.

### 8.7 Draft provider API for a standard library module

**Proposal only.** Keep one public Kagari declaration per operation, one Rust
implementation for each Native operation and one registration site per module.
A declaration is compiler input and documentation. It contributes no script
frame. Place paired files together, with larger algorithms in ordinary Rust
child modules. For example, this is a proposed layout relative to the library
source root.

```text
std/
  random.kgr
  random.rs
  collections.kgr
  collections.rs
  collections/
    vec.rs
    vec/sort.rs
    hash.rs
    hash/table.rs
  json.kgr
  json.rs
  json/
    parse.rs
    write.rs
```

Maintain the separate build inputs of [the source inventory](../library/std/src/lib.rs)
and [portable installation](../crates/kagari-stdlib/src/portable.rs). The
analyzer reads declarations without building Rust providers. A stripped
consumer installs compiled adapters and the verified product without parsing
source. Moving directories alone buys no execution time.

**Authoring sketch.** Use ordinary Rust functions in a module-local registrar.
The example shows selected methods. `RngRef` and `VecRef` are branded handles
for installed storage. Neither contains a borrowed Rust payload. `T` in the
Kagari declaration is supplied by the linked application. One erased Rust
body can work with every element type.

```text
// random.kgr
pub native struct Rng;

impl Rng {
    pub native fn from_seed(seed: u64) -> Self;
    pub native fn next_u64(self) -> u64;
    pub native fn range_i64(self, min: i64, max: i64) -> i64;
}

pub native fn shuffle<T>(rng: Rng, values: Vec<T>);
```

```text
// random.rs, proposed Rust API
fn register(m: &mut NativeModule) -> InstallResult<()> {
    let mut rng = m.storage::<State>("Rng")?;
    rng.associated("from_seed", from_seed)?;
    rng.method("next_u64", next_u64)?;
    rng.method("range_i64", range_i64)?;
    m.function("shuffle", shuffle)
}

fn shuffle(
    cx: &mut NativeCtx<'_>,
    rng: RngRef<'_>,
    values: VecRef<'_>,
) -> Result<(), NativeFault> {
    let mut remaining = values.len(cx)?;
    while remaining > 1 {
        let index = rng.sample_below(cx, remaining)?;
        remaining -= 1;
        cx.check_cancel()?;
        values.swap(cx, remaining, index)?;
    }
    Ok(())
}
```

The module installer owns the identity. It collects storage and operations
once, replacing separate [binding and storage lists](../crates/kagari-stdlib/src/source.rs).
For example, `m.function("gcd", gcd)` accepts an ordinary checked scalar
function in the math module. Context, installation configuration and
protocol requirements are explicit only where used. Resolve selectors to
exact declaration IDs before execution. Distinguish inherent, associated
and trait members, including `Vec.push -> Self` and `MutableList.push -> Unit`.
The typed adapter must independently check receiver, argument relationships,
permissions and result against the verified declaration. An erased handle
cannot authorize an arbitrary element type. Require explicit parameter
relationships where Rust types alone cannot express them. Reject missing,
ambiguous, duplicate or mismatched bindings at installation or linking.

Generate or infer the thin Rust adapter once, with an ordinary function
pointer for stateless code. Do not interpret a registration list, box each
argument, look up names or allocate a callback closure per call. Rust
helpers share the implementation of an operation without dispatching back
through the VM. Keep the original receiver guards, cancellation checks and
commit rules in those helpers. Only share provider-internal behavior that
cannot be replaced independently. Ordinary calls to replaceable script code
must still resolve through the current publication.

**Example execution.** [Shuffle](../library/std/std/random.kgr) currently
calls length once and enters Native twice per step for sampling and swap.
For 1,000 elements that is 1,999 Native entries on the successful source
path. The proposed direct entry makes one Native call and still performs
999 samples and swaps. These are structural counts, with no measured speedup.
Reuse the [sampler](../crates/kagari-stdlib/src/random.rs) and the checked
[structural swap](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-stdlib/src/collections/vec.rs)
as Rust helpers. Never borrow two payloads across VM entry. Fixed state
alone should not require registering an empty Unit lane.

Keep [draw and swap commits](spec/builtins.md#deterministic-random-streams)
separate. Poll inside rejection sampling and before draw commit, and allow
cancellation after a committed draw. Preserve the unsigned bound, revision
changes and the zero-draw case. Moving the loop removes script stepping
inside `shuffle`. The [existing cancellation witness](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-stdlib/src/tests/execution/library_collections/async_cursor.rs#L105-L166)
observes the local `remaining`. Before moving it, decide whether this
debugger visibility is required. If it is, retain the script loop. Otherwise
exercise the same precise cancellation point at the Rust operation boundary
and retain the observed task, permutation and next-word assertions in both
modes. No second production implementation for debugging.

**Apply selectively.**

| Current operation | Candidate boundary | Required evidence |
| --- | --- | --- |
| [Vec indexing, push and get](../library/std/std/collections.kgr) | Already direct. Simplify checked storage access within the adapter as in §8.4. | No extra script frame, correct bounds, returned owner and revision. |
| [Vec sorting](../library/std/std/collections.kgr) | Accept the actual comparator returning Ordering. Inspect the checked variant in Rust. Use a linked Ord requirement for default sort. Drop the boolean adapter closure and `is_less`. | Same stable order and comparator calls. Bind both inherent and trait entries. Preserve left-to-right key evaluation without caching, traps and guard release. |
| [JSON parse and write](../library/std/std/json.kgr) | Bind all four public functions directly. Capture per-installation limits once. Keep ordinary Kagari enums, accessors and conversion traits. | Needs scoped nominal projection and construction, exact Result publication, and shared checked Std collection operations. No Runtime knowledge of JSON. |
| User predicates, selected Hash/Eq, custom collection defaults | Retain real user dispatch and algorithms expressed against public traits. | Current named targets, retained closures, alias behavior, cancellation and diagnostics. |

For the sort pilot, both public declarations select one Rust function.
The following names illustrate typed declaration selectors and scoped handles.
The registrar derives the element relationship from the shared parameter
marker `T0` and checks it against each declaration. It never treats a
Rust function name as authority for method access.

```text
// collections.rs, proposed registration excerpts
m.inherent(VEC).method("sort_by", sort_by)?;
m.trait_impl(VEC, MUTABLE_LIST).method("sort_by", sort_by)?;

// collections/vec/sort.rs, proposed adapter
fn sort_by<'call>(
    cx: &mut NativeCtx<'call>,
    values: VecRef<'call, T0>,
    compare: Callback<'call, (T0, T0), OrderingRef>,
) -> Result<(), NativeFault> {
    stable_sort(cx, values, |cx, left, right| {
        compare.call(cx, (left, right))?.is_less(cx)
    })
}
```

Here `stable_sort` owns the existing exclusive guard, charged scratch,
short element reads and a child scope per comparison. The adapter accepts
the user's original callable. The checked Ordering projection consumes
its result in that scope. It makes no assumption about the ordinal of Less.
The host-language closure is a local Rust argument to the algorithm and
requires no script closure object. This shape needs a nominal result
descriptor beyond the [current generic vocabulary](https://github.com/kagari-lang/kagari/blob/97353144a59eff5afef9236afb6d521098399277/crates/kagari-runtime/src/native/generic.rs).

JSON is the larger boundary change. [Parsing](../library/std/std/json.kgr)
takes eight arguments including three callbacks.
[Writing](../library/std/std/json.kgr) takes thirteen including eight
callbacks. Each object currently loses values during key collection and
looks them up again. Give the writer one checked entry traversal with rooted
children and no active storage loan during recursion. Decode directly into
the same GC-backed types, retaining Serde's syntax, numeric, duplicate-key
and formatting rules. Track container identity on the active path so that
aliases remain valid and cycles fail. Keep [limits and diagnostics](spec/json.md),
quota accounting, `Err` payloads and partial-root cleanup. Do not hide the
callback protocol behind a new script wrapper or copy the entire graph
into a new DTO just to cross the boundary.

[Lua 5.4.9's table library](https://github.com/lua/lua/blob/v5.4.9/ltablib.c#L390-L405)
groups exports by module and keeps the sort loop in the provider with a
[comparator boundary](https://github.com/lua/lua/blob/v5.4.9/ltablib.c#L256-L267).
[PyO3 0.23.5](https://github.com/PyO3/pyo3/blob/v0.23.5/guide/src/function.md#L124-L138)
illustrates deriving adapters from ordinary Rust functions. Kagari needs
independently verified typed declarations, scoped roots and reload-aware
calls. Neither precedent predicts throughput.

**Pilot.** Compare one scalar export and one existing callback operation,
`Vec.sort_by`, before widening the API. Inspect emitted calls, count real
callbacks, temporary roots and allocations, and measure paired Release
runs including the §8.6 control. Separate linking costs. Require the same
adapter path for an external module and a stripped Std artifact. Keep the
template, registration and storage interfaces only if they remove existing
provider work. The subsequent pilot includes JSON and leaves the physical package layout
unchanged.

## 9. Native API and collection storage after the pilot

The [pilot](stdlib-expansion-plan.md#native-provider-pilot) at `e9c2e80c9`
removed avoidable script calls. The four follow-up changes are now implemented.
See [measurements and validation](stdlib-expansion-plan.md#native-api-and-storage-follow-up)
and the [registration guide](native-registration.md).

### 9.1 Authoring and authority

Module identity selects declarations and Rust types describe implementations.
Their lifetimes differ. A bundled selector retains the complete impl header
until source resolution. For example, `Vec.push` returns its receiver, while
`MutableList.push` returns Unit. Matching only the method name cannot preserve
both signatures. A host uses its selected declaration IDs. Both routes share
[ordinary conversion](../crates/kagari-runtime/src/native/binding.rs).
Privileged Host services, receiver loans and VM operations keep separate
authorization. Core and Std now collect operations with storage under the same
owner for offline sealing and portable installation.

### 9.2 Open declarations and reachable layouts

At the pilot revision, `echo<T, U>(x: T) -> T` accepted a provider declaring
`TypeParam(1)` for its parameter. Preparation accepted `echo<i32, i32>` and
rejected `echo<i32, u32>`. The equal substitution hid the wrong relationship.
The [validator](https://github.com/kagari-lang/kagari/blob/e9c2e80c9b3a802ec0280922eb85e3ca80ab9c8c/crates/kagari-runtime/src/native/generic.rs) now compares
all authored binders before concrete import selection. Typed specializations
still use exact application selection.

A second issue came from treating discovery as permission. A private field
could prevent the creation of a requested plan after its request was consumed.
The [layout linker](https://github.com/kagari-lang/kagari/blob/e9c2e80c9b3a802ec0280922eb85e3ca80ab9c8c/crates/kagari-runtime/src/native/generic/nominal.rs)
requires all explicit requests to produce admitted plans. Array and callback
access includes reachable payloads. Opaque transport conveys no authority
to construct the underlying nominal type.

### 9.3 Linked calls

For `values[i]`, the provider previously counted earlier same-bank arguments,
captured the receiver with a cloned descriptor, then created a temporary
scalar carrier to decode the index. The [linked call](https://github.com/kagari-lang/kagari/blob/e9c2e80c9b3a802ec0280922eb85e3ca80ab9c8c/crates/kagari-runtime/src/vm/native/generic.rs)
now supplies the bank and offset. Runtime validates the entire window at
entry. It reads the scalar by coordinate and fetches the owner's layout
by image-local token. Reload keeps the selected body's layout lease separate
from current implementation selection. See [scoped values](architecture/runtime.md#scoped-native-values).

### 9.4 Collection storage

The two control workloads exposed different costs. Vec used separate length
and capacity checks before append. HashMap recreated six lane credentials per
call and captured each fluent receiver twice. A scoped handle now keeps the
rooted owner and layout available across short loans. The [dense row kernel](https://github.com/kagari-lang/kagari/blob/15d8fb28ce44a8b44f99f0342036ab5f0e20a2db/crates/kagari-runtime/src/heap/storage/native/lanes/dense.rs)
prevalidates field and index updates together. The
[table](https://github.com/kagari-lang/kagari/blob/e9c2e80c9b3a802ec0280922eb85e3ca80ab9c8c/crates/kagari-stdlib/src/collections/hash/table.rs) owns probe order,
hashes and relocation policy. Guards, callbacks and checked optional results
remain observable costs. The controls without Host values cannot justify
skipping [Host containment](../crates/kagari-runtime/src/vm/host.rs).
Use [collection semantics](spec/collection-access.md) when investigating
remaining timing differences.

## 10. Collection execution costs after the Native migration

At `15d8fb28c`, both engines perform **four logical collection operations
per element** in both workloads. The measured gap is mostly inside those
operations. The [timing controls and sampling method](stdlib-expansion-plan.md#collection-execution-controls)
separate execution from setup. The conclusions below concern the interpreter
with the installed Core and Std and these particular integer inputs.

### 10.1 Count the same work

The [Vec program](../benchmarks/suites/matched/arrays.kgr) appends,
reads and replaces, then reads again to sum. The [map program](../benchmarks/suites/matched/maps.kgr)
inserts distinct keys, looks up and overwrites each key, then looks it up
again. The [Lua sequence](../benchmarks/suites/matched/arrays.lua)
uses one-based integer keys. The [Lua map](../benchmarks/suites/matched/maps.lua)
uses the same `17*i+1` keys as Kagari. The results are 286670 and 47995.

For the sequence an idealized mutable buffer needs two element reads, two
writes, one length extension and the required position and capacity checks per
element, plus occasional growth. The update may share an address only if no
alias can change its meaning between read and write. For the map, keep the two
source lookups and both insertions independent. With perfect distribution
and one bucket per key there are four bucket selections, three successful
key comparisons and one initial miss per element. A checked Kagari table must
honor four Hash selections and three equality selections in this example.
Arbitrary callbacks make merging the lookup and overwrite observably wrong.
Each get also has a present/absent result. These models count logical work,
without prescribing an instruction sequence or a number of clock cycles.

| Dynamic VM dispatches | Fill | Update | Sum | Fixed | Total |
| --- | ---: | ---: | ---: | ---: | ---: |
| Lua sequence, n = 2000 | 6n | 9n | 6n | 12 | 42,012 |
| Kagari Vec | 5n | 16n − 1 | 6n | 16 | 54,015 |
| Lua map, n = 1000 | 7n | 9n | 8n | 12 | 24,012 |
| Kagari map, outer drive | 11n − 1 | 22n − 1 | 19n − 1 | 19 | 52,016 |
| Kagari map, nested helpers only | 2n | 8n | 4n | 0 | 14,000 |
| Kagari map, combined | 13n − 1 | 30n − 1 | 23n − 1 | 19 | 66,016 |

These formulas describe the measured loop shapes for positive n. Fixed work
includes entry and loop setup or exit. The ratio of dispatch counts is 1.29
for sequences and 2.75 for maps. One Compact `CallNative` may execute a
provider, drive additional bytecode and allocate a result. One Lua table
opcode can handle a hit or perform a resize. Storage visits, allocations
and VM dispatches overlap and cannot be added together.

For independent reproduction use the [benchmark driver](../benchmarks/README.md):
`uv run python scripts/bench.py profile matched arrays maps` profiles each separately.
The observer sees the outer drive. In an isolated count build, bracket one
`run_entry` with counters using `uv run python scripts/bench.py check matched
--interpreter-only --only maps` and repeat with `--only arrays`.
Count each [dispatch](../crates/kagari-runtime/src/vm/dispatch.rs)
by body identity, word PC and opcode across **all** drives. Split the loops
at their back edges. The [nested drive](../crates/kagari-runtime/src/vm/reentry.rs)
passes no observer. Its generated closed i32 protocol helpers explain the
entire 14,000 difference. Verify roots at scoped reservation and publication,
objects at heap storage reservation, and collection visits as in the
[storage controls](stdlib-expansion-plan.md#final-collection-controls).

For Lua 5.4.9 the instruction hook agreed with a separate count immediately
after each [VM fetch](https://www.lua.org/source/5.4/lvm.c.html#luaV_execute)
in a copy of the vendored source (lua-src 551.0.2, MSVC x64 /O2,
LUA_COMPAT_5_3). Count only the fourth invocation of the initialized closure.
Arithmetic on these integers skips the metamethod instruction, comparisons
consume their branch and table creation consumes its extra word. Count direct
array positions at [luaV_fastgeti](https://www.lua.org/source/5.4/lvm.h.html#luaV_fastgeti)
and iterations of the node loop in [luaH_getint](https://www.lua.org/source/5.4/ltable.c.html#luaH_getint).
Keep retries after growth and reinsertion separate from the initial access.

### 10.2 Sequence access

Lua resolves 7,988 of 8,000 positions directly in the array part. Twelve
growth boundaries require another lookup. All 2,000 initial writes to
empty slots enter the finish-set path. None invokes a metamethod.
Vec already performs almost one storage visit per access (8,012 including
12 retries). Reserving capacity up front made little difference.

Consider just `sum + values[i as u64]`. For Vec the script converts the
index, stages the receiver and index, and calls the [Index provider](https://github.com/kagari-lang/kagari/blob/15d8fb28ce44a8b44f99f0342036ab5f0e20a2db/crates/kagari-stdlib/src/collections/vec.rs).
The [generic entry](https://github.com/kagari-lang/kagari/blob/15d8fb28ce44a8b44f99f0342036ab5f0e20a2db/crates/kagari-runtime/src/vm/native/generic.rs)
checks arguments, creates a scope, roots the receiver, binds storage,
reads through a short checked loan, validates the result and unwinds the
scope. The full program performs 18,000 outgoing argument moves for
collection operations, 6,000 conversions, 8,001 generic calls including
the constructor, and 8,001 temporary root publications. It allocates
one 64-byte managed owner plus backing storage. No collection ran in the
counted entry. The update also lacks the fused loop step seen in the
other two loops.

Even fixed arrays have two read routes. The [type checker](../crates/kagari-sema/src/typeck/body/operators.rs)
first tries the declared [Index<u64>](../library/core/core/array.kgr).
[Lowering](../crates/kagari-compiler/src/source/lower/expr/aggregates.rs)
honors that selection. With i32 or i64 indices, the same array uses
aggregate indexing. With u64 indices the 4,000 reads stage arguments and
reach the [scalar array leaf](../crates/kagari-runtime/src/vm/native.rs)
by `CallNative`. All 4,000 writes use `ArraySetScalar`. This asymmetry
survives even though the leaf already avoids the generic adapter.
The cast controls separate the two costs.

### 10.3 Hash table access

A hit with a matching head needs the bucket count, head entry, stored
hash, key and value. The [Std probe](https://github.com/kagari-lang/kagari/blob/15d8fb28ce44a8b44f99f0342036ab5f0e20a2db/crates/kagari-stdlib/src/collections/hash/table.rs)
acquires five separate read loans for these fields. A miss may follow
additional links. Each [loan](https://github.com/kagari-lang/kagari/blob/15d8fb28ce44a8b44f99f0342036ab5f0e20a2db/crates/kagari-runtime/src/vm/native/generic/lanes.rs)
resolves the rooted owner and guard and enters checked heap access.
The probe guard permits reads and rejects aliased writes across callbacks.
A guard is distinct from a heap loan.

| Phase, 1000 keys | Reads | Edits including admission | Hash | PartialEq | Some |
| --- | ---: | ---: | ---: | ---: | ---: |
| First insert | 4,150 | 2,009 | 1,000 | 0 | 0 |
| Two successful get passes | 11,144 | 0 | 2,000 | 2,000 | 2,000 |
| Overwrite | 4,572 | 2,000 | 1,000 | 1,000 | 0 |
| Total | 19,866 | 4,009 | 4,000 | 3,000 | 2,000 |

The phase split is an independent model checked against aggregate counters.
Use [the runtime hash](../crates/kagari-runtime/src/vm/hashing.rs) on a
single i32 part and [Std bucket selection](https://github.com/kagari-lang/kagari/blob/15d8fb28ce44a8b44f99f0342036ab5f0e20a2db/crates/kagari-stdlib/src/collections/hash/index.rs).
Grow from 8 to 2048 buckets at three-quarter occupancy, reusing stored
hashes. Nine rebuilds relocate 1,530 old rows under staging loans. There
are no full-hash collisions. First insertion scans 575 occupied candidates.
At the final size the counts of buckets of lengths 0 through 4 are
1280, 583, 145, 33 and 7. Each complete hit pass therefore skips
`sum(length * (length - 1) / 2) = 286` candidates. Each skip reads HASH
and NEXT. The excess is `2 * (575 + 3 * 286) = 2866`, only 12% of visits.
Even eliminating those skips leaves 21,009 visits. The 4,000 guard entries
and growth estimates and resizes are separate. The two workloads each
publish one temporary receiver root per operation plus one constructor
root. Neither leases an external root.

Lua resolves key 1 in the array part after insertion. The other initial
hash searches, including the first insertion of key 1, inspect 5,452
nodes across 3,997 searches, counting empty and dummy nodes. All 2,997
existing hash-key hits find the first node. Twelve resizes cause 1,023
hash reinserts and 12 retries, adding 1,421 node checks. Of 1,842 total
chain steps, 1,841 occur at 256 hash nodes where the integer hash modulus
is 255 and the stride is 17. These are workload-specific probe counts.
Lua handles integer keys within the table implementation.

Kagari stages 10,000 callback arguments for 7,000 [selected calls](https://github.com/kagari-lang/kagari/blob/15d8fb28ce44a8b44f99f0342036ab5f0e20a2db/crates/kagari-runtime/src/vm/native/generic/callbacks.rs).
Each enters a nested execution, checks stack and depth, runs either
`HashValue` or `EqI32` followed by `ReturnScalar`, and restores the frame
and banks. Staging fits inline. Both get passes produce 2,000 boxed
`Some(i32)` values in total, each 16 bytes in the managed heap, plus
one 64-byte map owner and separate backing. No GC ran in the counted
entry. The allocation count alone cannot explain the measured gap.

### 10.4 Recommended order

This is the original order at `15d8fb28c`. The [follow-up](stdlib-expansion-plan.md#collection-execution-work)
records the chosen boundaries and compares measured counts with these estimates.

1. **Resolve builtin array reads consistently.** First verify when a
   selected Core scalar Index operation is provably identical to checked
   aggregate access. Use the checked identity and installed provider at
   the owning compiler or link boundary. Preserve ordinary call selection
   if that proof is missing. Compare i32, i64 and u64 forms including
   negative and oversized indices, error order, cancellation and retained
   code. Keep the generic Index contract for user methods.
2. **Give simple storage operations a narrower execution contract.**
   Prototype scalar Vec index and replacement using the same checked
   storage kernels. A call that cannot allocate, retain references or
   reenter can consume live outgoing coordinates and publish a scalar or
   unit before window retirement. Preserve guard, bounds, type and owner
   checks. Std defines the operation. Runtime owns the scoped access.
   Treat growth, GC, Host values and fluent reference returns separately.
   Measure read, write and the complete Vec loop before extending it.
3. **Keep table policy in Std and change the unit of access.** Allow a
   bounded read loan during the part of the probe that cannot reenter.
   Read bucket metadata, follow mismatched hashes and protect a candidate
   before releasing the loan for equality. Preserve the probe guard,
   cancellation polls, original key, revision and commit order. With these
   keys a model with one scan per probe, a separate value read after each
   successful get and all current edit admissions costs
   `4000 + 2000 + 4009 = 10009` visits. This is a design estimate.
   Full-hash collisions with unequal keys require resuming after callbacks.
4. **Separate generated protocol operations from arbitrary callbacks.**
   Evaluate direct execution only for verified, exact builtin witnesses
   using the shared hash and equality semantics. Establish trusted evidence
   for source-free inputs and specify observable depth, stack faults,
   tracing, cancellation and reload first. A generated label or scalar
   representation alone cannot establish equivalence. User-defined keys
   still require the current [selected methods](spec/collection-access.md#stored-key-protocols-across-reload).
   Recheck collisions, retained tables across reload, aliasing and traps.

Repeat timing and counts after each change. Preserve the original workloads.
The controls give little reason to redesign growth, change the hash function
or remove observable Option allocations first. Reassess match lowering and
boxing later with quota, identity and trap-order evidence.

## 11. Native provider boundaries at d93f69a0f

The [implementation and measurements](stdlib-expansion-plan.md#native-provider-boundary-review)
use one registration path and one dispatch. The following baseline explains
why a safe short borrow is useful and why an unrestricted execution frame
would compromise reentry. See the [registration guide](native-registration.md)
for the current API.

### 11.1 Where the work occurs

| Boundary | Mechanism | Decision |
| --- | --- | --- |
| Registration | [Scalar functions](../crates/kagari-runtime/src/native/binding/scalar.rs), [typed and scoped adapters](../crates/kagari-runtime/src/native/binding.rs) already produce one operation. | Preserve plain Rust functions for math, exact codecs for DTOs and open schemas for collections. Do not add a competing registration table. |
| Installation and link | [Authored binders](https://github.com/kagari-lang/kagari/blob/d93f69a0fbf0f711ded54f3a5c08ec40fc13f097/crates/kagari-runtime/src/native/generic.rs), [installed authority](../crates/kagari-runtime/src/native/binding.rs) and [verified applications](../crates/kagari-runtime/src/code/native.rs) answer different questions. | Retain all three. Two binders can substitute the same type. A valid artifact can still request a declaration the host never installed. |
| Call | [Direct entry](../crates/kagari-runtime/src/vm/native.rs) hands off outgoing banks. [Selected entry](../crates/kagari-runtime/src/vm/native.rs) owns a temporary suffix. Both reach `invoke_native`. | Keep one dispatch and the two different storage lifetimes. The current image supplies the authorized operation. Never cache a process-wide body pointer by name or scalar width. |
| Heap | [Live loans](https://github.com/kagari-lang/kagari/blob/d93f69a0fbf0f711ded54f3a5c08ec40fc13f097/crates/kagari-runtime/src/heap/storage/native/lanes.rs) check the actual object and guard. [Lane reads](https://github.com/kagari-lang/kagari/blob/d93f69a0fbf0f711ded54f3a5c08ec40fc13f097/crates/kagari-runtime/src/vm/native/generic/lanes.rs) protect references as a group. | Runtime owns the heap, root handoff, Host retention, quota and revision commits. Std owns positions, growth policy, probing and comparison. |
| Return | [Exit](../crates/kagari-runtime/src/vm/native.rs) retires outgoing references and gives callback failure and cancellation precedence. [Scoped publication](https://github.com/kagari-lang/kagari/blob/d93f69a0fbf0f711ded54f3a5c08ec40fc13f097/crates/kagari-runtime/src/vm/native/generic.rs) precedes cursor commit. | A provider returns a typed result to Runtime. Giving it a final destination slot would bypass ordering and cleanup. |

At `d93f69a0f`, `v.len()` used a scoped receiver. Runtime validated the
arguments, created a scope, copied a live receiver into a temporary root,
bound its metadata and lanes, read the length and packaged a generic
scalar for validation.
Only a short checked read and a u64 result are needed. For `v.sort_by(f)`
the comparison can allocate, reenter and trap. A guard spans callbacks,
but the heap loan must end first. An alias reading the length during an
exclusive edit must fail even though the function signature has not changed.

The [collection measurements](stdlib-expansion-plan.md#collection-execution-work)
explain why a single unrestricted callback cannot solve the remaining cost.
At `d93f69a0f`, count `invoke_generic`, `run_temp_scope`,
`scoped_set`, `carrier` and `checked_value` on the unobserved maps entry.
There are 4,001 generic entries and 8,000 child scopes (4,000 probe guards
and 4,000 candidate scopes). This implies 12,001 successful increments
of the [global atomic scope counter](https://github.com/kagari-lang/kagari/blob/d93f69a0fbf0f711ded54f3a5c08ec40fc13f097/crates/kagari-runtime/src/vm/native/generic.rs)
for 4,001 scoped root writes. There are 46,001 carrier checks, including
14,001 checked-value calls. They overlap. These are counts, not a cycle
profile or an explanation of the earlier length regression. No contention
was measured. A guard protects against aliasing, a root keeps a value alive
and a scope authenticates which values may be used. Reducing one does not
automatically remove the other two.

### 11.2 Ownership after consolidation

Registration checks the authored signature. Link resolves exact fields and
result types. Runtime owns admission and retirement, the provider owns the
operation and the heap checks each live loan. This replaces the earlier
index-specific invoker, extra installer routes and two dispatch matches.
Option allocation is shared after protecting the payload. A tuple still
needs a root through the second allocation. A probe guard still spans
equality. Only a rejected full-hash candidate now needs a fresh scope
for another scan. Probe count, candidate count and scope count differ.

### 11.3 Public surface and safety boundary

| Operation | Execution contract | Why |
| --- | --- | --- |
| math | Inferred scalar adapter | Already has a typed Rust signature and no generic scope. |
| Vec or Map length, scalar Vec index and set | Borrow the live window, check actual access, return a scalar or unit | No collection, callback, stored reference or deferred commit. A checked numeric conversion or bounds trap still belongs to the operation. |
| Vec push, reference replacement | Scoped access with short internal edit loans | Capacity admission can collect. Host retention may traverse a graph. [Growth](https://github.com/kagari-lang/kagari/blob/d93f69a0fbf0f711ded54f3a5c08ec40fc13f097/crates/kagari-runtime/src/vm/native/generic/lanes.rs) precedes retention on a full buffer and [bounds](https://github.com/kagari-lang/kagari/blob/d93f69a0fbf0f711ded54f3a5c08ec40fc13f097/crates/kagari-runtime/src/vm/native/generic/lanes.rs) precede it on replacement. |
| HashMap get, Vec sort_by | Scoped orchestration, short reads or edits between calls | The key or comparator can reenter. An unequal candidate may resume probing. Option construction may collect. Preserve the existing verified [protocol proof](https://github.com/kagari-lang/kagari/blob/d93f69a0fbf0f711ded54f3a5c08ec40fc13f097/crates/kagari-runtime/src/code/protocol.rs). |
| JSON | Configured scoped provider | Nested roots, restricted nominal layouts, quota and cursor progress need their existing lifetimes. |

A shared call lifecycle does not require building one unrestricted context
and handing it to everyone. Give a borrowed callback a view with a fresh
lifetime, bounded scalar access and a typed result. Exclude VM allocation,
VM reentry, suspension, result-slot writes and raw heap references.
Never lend an unbounded mutable slice to aliased receivers. Only Runtime
may construct or end the loan. Longer operations use scoped
handles around each short loan. Public `unsafe` access would require a
concrete benefit after comparing the checked projection against a fixed
trusted field. The [full workload comparison](stdlib-expansion-plan.md#native-provider-boundary-review)
tests that distinction. Neither script nor source-free input chooses
which implementation is trusted.

**Counterexamples to a raw frame.** The [reentry test](../crates/kagari-runtime/src/vm/tests/native/reentry.rs)
forces both argument banks to move and collects while the caller is
suspended. [NativeRef](../crates/kagari-runtime/src/native/binding.rs)
holds coordinates. A retained pointer into either bank would be stale.
[Window retirement](../crates/kagari-runtime/src/vm/call.rs)
clears outgoing references. Promote an alias before that point if it must
survive publication. [Callback failure](https://github.com/kagari-lang/kagari/blob/d93f69a0fbf0f711ded54f3a5c08ec40fc13f097/crates/kagari-runtime/src/vm/native/generic/callbacks.rs)
remains sticky even if Rust discards it. [Scoped tests](https://github.com/kagari-lang/kagari/blob/d93f69a0fbf0f711ded54f3a5c08ec40fc13f097/crates/kagari-runtime/src/vm/native/generic/tests.rs)
also reject foreign scopes and noncanonical scalars, and require the tuple
to survive Option allocation. Preserve [atomic edits](https://github.com/kagari-lang/kagari/blob/d93f69a0fbf0f711ded54f3a5c08ec40fc13f097/crates/kagari-runtime/src/heap/storage/native/lanes/dense.rs)
and staged growth. The [external tree](https://github.com/kagari-lang/kagari/blob/d93f69a0fbf0f711ded54f3a5c08ec40fc13f097/crates/kagari-runtime/tests/compact_facade/generic_publication/tree.rs)
also depends on these operations. Do not turn the heap into a collection
of unchecked setters.

### 11.4 Isolated length experiment

Use the [pilot environment](stdlib-expansion-plan.md#pilot-measurements)
and [20,000-iteration length control](stdlib-expansion-plan.md#collection-execution-work).
In a disposable copy of `d93f69a0f`, build the locked Release Lua comparison
binary and link the same typed driver against its libraries at opt-level 3.
Use Windows 11 Pro 26300, i9-12900K, x86_64 MSVC, Rust/Cargo 1.100.0,
default build jobs, warmed build cache, CPU 2 for the measurement process
tree. SDK source, stdlib, JIT and AOT build/load are enabled in the build.
Run only the interpreter, automatic cancellation off. No Lua comparison
or compilation, verification, linking or binding time enters this table.

Select the implementation at registration in **one executable**. A uses the
original scoped body. B through D share a function pointer taking a read
view and returning a fallible u64. Require one managed receiver, unit
metadata, exact prefix count, no callbacks and a direct u64 result. Keep
the normal window validation, failure and cancellation checks, physical
lane count, owner tag, guard and publication. The proof covers the private
metadata position, never an index supplied by script.

- A uses `arg`, `bind_storage`, `len` and generic scalar materialization.
- B borrows the existing `LaneScan` using `read_lane_native`, including its
  layout comparison and the heap's checked length read.
- C uses the same borrow and the checked heap length read alone. Link has
  established prefix storage. The heap still checks the position and prefix.
- D uses the same loan with an unchecked descriptor read. The provider
  proves constant position 0 of 1 for Vec or 4 of 6 for Map. Link proves
  the layout and the live loan checks the physical count. These facts
  must hold together before accessing an initialized descriptor.

Prefill 1,000 entries. Before timing, read length through an alias during
exclusive Vec retain, require the guard fault, then verify the original
sum 46,995 on the same actor. Time alternating Vec and Map loops after
three warmups, eleven samples each. Each call adds the length converted to
i32 20,000 times and must return 20,000,000. Run twelve blocks of four
fresh processes in orders ABDC, BCAD, CDBA, DACB repeated three times.
Report medians of process medians in ns per iteration including the loop,
cast and sum. Ratios compare paired process medians.

| Method | A scoped | B borrowed | C checked | D trusted position | A/C [range] | C/D [range] |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Vec len | 63.84 | 35.31 | 33.51 | 31.79 | 1.907 [1.847, 1.984] | 1.054 [1.023, 1.073] |
| Map len | 57.51 | 35.27 | 33.30 | 31.64 | 1.737 [1.675, 1.830] | 1.045 [1.029, 1.085] |

C saved a paired median 30.36 and 24.32 ns respectively over A. D saved a
further 1.70 and 1.42 ns over C. All twelve blocks agreed on the direction.
The first two-arm pilot also favored the borrowed view in nine pairs.
The main difference bundles scope creation, rooting, binding and result
conversion. The last difference includes the remaining position and prefix
checks. This does not establish which instruction caused the earlier
regression, that a public unsafe API is necessary, or a speedup for
`maps` or `arrays`. Neither main workload calls these length methods in its
hot loops. The probe adds no production entry or benchmark fixture.

## 12. Scalar enum transport after managed-slot inlining

**Measured — Stage 2, not Stage 3.** The [interpreter measurements](interpreter-performance-plan.md#plain-result-and-standard-propagation)
compare P2/P3 with P4/P5 after direct standard `?` lowering was already in place.
Windows Release, precompiled scripts, CPU 2, seven alternating pairs. Times are
independent VM medians; ratios are medians of paired after/before times.

| Workload | Boxed (ms) | Managed immediate (ms) | Paired ratio |
| --- | ---: | ---: | ---: |
| Option chain | 5.4237 | 4.4125 | 0.8187 |
| Result chain | 5.8802 | 4.8048 | 0.8267 |
| Short-lived user enum | 3.4975 | 2.8475 | 0.8056 |

**Static finding.** Returning `Some(42_i32)` no longer requires a wrapper on
64-bit targets. [Prepared layout selection](../crates/kagari-runtime/src/code/aggregate.rs)
permits [immediate construction](../crates/kagari-runtime/src/vm/dispatch/effects.rs),
but [bank selection](../crates/kagari-bytecode/src/program.rs) still sends it
through [the Ref return path](../crates/kagari-runtime/src/vm/call.rs). A live
managed slot can still be visited during [root scanning](../crates/kagari-runtime/src/heap.rs);
the collector skips the immediate rather than tracing an object. This is not a
second allocation, nor evidence that GC dominates the chains.

**Hypothesis — Stage 3.** For that same call, pack the tag and payload into a
scalar, use `ReturnScalar` and test the tag in the caller. This removes the
value from the root set. It may not reduce frame bytes or execution time: both
carriers are already one word and the interpreter still dispatches operations.
Test [the scalar ABI candidate](enum-layout-design.md#stage-3-candidate-compiler-owned-scalar-enum-abi)
before adding a wider carrier or general niche machinery.

1. **P0:** freeze Stage 2 as the baseline. Pair identical sources and call graphs
   under the same pinned procedure. Separate local construct/match from a real
   call/return and the two chains. Check emitted banks and return instructions;
   count wrapper allocations and scanned root slots separately under forced GC.
2. **P1:** measure collection hit/miss and inspect actual JIT/AOT output for
   effect calls and spills. Compare code size, frame footprint and preparation
   cost separately from execution. Keep ordinary scalar loops, reference fields
   and arrays, and mixed boxed enums as controls.
3. Require repeatable gains without control regressions and verify source-free
   admission, reload, GC and parked-task behavior before retiring managed tags.
   Do not credit Stage 3 with Stage 2's allocation savings.

## 13. String and bulk byte operations after SC06

**Recommended boundary.** Keep [String](../library/core/alloc/string.kgr#L26)
as an immutable Runtime value. Its [flat UTF-8 layout](../crates/kagari-runtime/src/heap/storage.rs#L554-L565)
lets Runtime borrow contiguous text without following another object or
revalidating it. A Script wrapper around a mutable `[u8]` would need an extra
edge and a way to exclude writes through aliases. Keep literal handling,
[equality and concatenation](../crates/kagari-runtime/src/vm/dispatch/effects.rs#L84-L103)
and bulk text kernels below Script. Keep builder state, growth policy, cursor
progress and method composition in Kagari. This does not require a Rust
container provider, new VM opcodes, JIT support or a public raw byte view.

**Measured, not attributed.** The [SC06 paired comparison](performance-baseline.md#sc06-script-collections-windows-x64)
measured JSON stringify at 73.5 → 1,189.7 µs (16.146× paired median). Separate
probes found 1 → 9,196 frames per invocation and 2 → 69 natural collections
over 128 calls. Ordinary String concatenation did not show a comparable
regression. The [JSON writer](../library/std/std/json.kgr#L183-L300) traverses
the DOM, checks cycles, builds a text tape and snapshots it before the
[Rust codec](../crates/kagari-stdlib/src/json/write.rs#L46-L110) reconstructs
values and encodes them. No measurement isolates the builder's share yet.

**Source-confirmed work; proposed experiments, not measured gains:**

| Path | Current work | Smallest alternative to measure |
| --- | --- | --- |
| [Builder append](../library/core/alloc/string.kgr#L588-L622) | `push_range` calls [Native `byte_at`](../library/core/alloc/string.kgr#L65) once per byte. Appending `"aé🙂"` executes seven reads even with spare capacity. `push_char` calls `char_byte` for each encoded byte. | One checked range copy or scalar encoding into the destination; publish length only after success. |
| [Builder growth](../library/core/alloc/string.kgr#L573-L586) | Script copies the live prefix byte by byte into a fresh `[u8]`. | Compare a bulk byte-array copy with [Buffer.copy](../library/core/alloc/buffer.kgr#L17-L21). Both use packed storage; changing the builder's backing type is optional. |
| [Builder snapshot](../library/core/alloc/string.kgr#L639-L642) and [from_utf8](../library/core/alloc/string.kgr#L151-L157) | [Decode](../crates/kagari-runtime/src/native/bundled/string/stateless/utf8.rs#L85-L145) fills scratch via `array_element` for each byte. Valid `from_utf8` inputs also pass a separate validation call; snapshots use only the copy path. | Borrow a checked contiguous prefix internally, validate once and copy into the final allocation. Preserve the first invalid offset and incomplete-sequence result. |
| [repeat](../library/core/alloc/string.kgr#L184-L205) | The nontrivial path fills an intermediate `[u8]` in Script, then validates and copies it. | Check total size and quota, then fill one unpublished flat String from whole, already-valid Strings. |

**Minimum attribution experiment.** First replay the same append sequence
without DOM traversal. Separate reserved append, forced growth and `to_string`;
compare short headers and long ASCII/multibyte payloads. Measure `from_utf8`
and `repeat` separately. Then time traversal/tape construction and formatting
of a prebuilt tape independently, and rerun the original JSON case with the
same byte oracle. Count calls, copied bytes, allocations and GC outside timing.
This refines the [existing JSON investigation](implementation-roadmap.md#script-collections-and-concrete-native-bindings),
not a separate migration.

**Constraints.** Root inputs across allocation and reacquire byte views after
any safepoint. No borrowed slice crosses allocation, reentry or suspension.
A mutable array cannot become an immutable String by retaining its storage.
Check alias mutation after snapshot, invalid and truncated UTF-8, quota failure
and retry. Preserve [builder semantics](spec/builtins.md#stringbuilder) and
[execution cancellation](spec/execution.md#opt-in-execution-cancellation):
finite copies need no per-byte polling or rollback.

## 14. Interpreter convergence on Apple ARM64

This review covers `9f985d07f` through `53e16951b`. It supersedes
the implementation descriptions in earlier passes for the [interpreter](architecture/runtime/scalar-execution.md),
[managed representation](architecture/runtime.md#values-and-roots) and
[call handoff](architecture/runtime/calls.md). The [experiments](compiler-mir-modernization-plan.md#ie06ie13-arm64-interpreter-study)
separate controls from retained changes. Reference mechanisms and pinned
sources are in [IE09](compiler-mir-modernization-plan.md#ie09-source-checks-for-arm64-experiments).
Only PUC Lua was timed as a language control in the Mac comparison.

### Follow one update

Consider `a[k - 1] = false`, followed by `k += step` in a loop. The
[measured path](performance-baseline.md#ie12-arm64-segments-on-m1-max)
comes from Sieve. The minimum useful work includes locating the element,
writing a byte, advancing an integer and deciding whether to continue.
Kagari also requires checked arithmetic, an actual bounds check, once-only
evaluation, the right failure location and preservation of committed stores.
A register interpreter still has to select actions and address slots.

1. Type checking establishes i32 arithmetic and the element type. MIR
   can move a literal out of this loop. It cannot assume that an earlier
   read through a mutable alias stays current. The emitter allocates a
   typed slot for each live range and can use the signed immediate for 1.
   A conditional transfer cannot bypass a polling edge.
2. An artifact supplies words. Independent verification proves legal
   targets, lane roles, exact types, initialized inputs and outgoing writes.
   Linking resolves branch ordinals and operand contracts for the selected
   body. No analysis database is needed to run those words.
3. The VM borrows the remaining records and the frame windows. On macOS
   ARM64, in the absence of stepping or Host access, the static leaf
   dispatches on byte 11. It reads the array reference from the reference
   window, the index from the scalar window and the length from the object.
   A negative index has high bits set, so the unsigned comparison rejects
   it. On success it writes the byte. Reading an element follows the same
   path up to the width-specific load, which extends i32 or reads a bool
   byte. A missing reference cannot become a live value.
4. If k overflows on the next instruction, that instruction has no write.
   The leaf returns its address. Rust handles the original operation, maps
   the record to its word in the **selected** image and reports the fault.
   A later reader can still see the preceding array update. A checked
   back edge gives control to Rust before the jump when cancellation is on.
5. For a call, allocation or collection, see the [Point example](architecture/runtime-reading-guide.md#5-walk-through-a-field-read-and-two-calls).
   The outgoing window is the child's parameter prefix. The selected
   caller owns the window coordinates. An ordinary call still consults
   the current installation. Tracing sees the reference bank, temporary
   scopes, leased external roots and actor state. A slot number is never
   sufficient evidence that an object is live.

### What each layer still pays

For `a = b + c`, the algorithm needs only an addition if b and c are
already available. Checked i32 adds require a way to detect overflow
and leave a unchanged on failure. On a path with a fetched three-lane
register instruction and canonical inputs, the [final handler](../crates/kagari-runtime/src/vm/dispatch/arm64/segment.s#L78-L102)
uses three lane loads, two data loads, `adds`, an overflow branch, sign
extension and one store. That is nine instructions on this path.
Fallthrough and the next dispatch add five. The nine are specific to
this representation. A constant or an operand already in a register
would change the count. This says nothing about a cycle lower bound.

| Operation | Fact established before entry | Live work and lifetime limit |
| --- | --- | --- |
| Arithmetic and conversion | Exact domains, lane numbers, immediate width and operation | Overflow, division failure and shift bounds depend on values. The common primary float op skips a type switch. An unhandled key must leave the original operation available for Rust. |
| Branch and constant | Verification admits instruction starts and both successors. Linking binds ordinal and constant storage to this body. | Test a live condition. A taken polling edge needs its own fault origin. Changing the selected body changes the coordinate system. |
| Field and variant | Verified logical field, packed bank-local position and expected tag | Follow the current receiver. Check the actual tag, shape, bounds and write restrictions. Another alias can change the value. A tuple, cell or guarded view cannot use an ordinary mutable struct write. |
| Array and Buffer | Verified receiver and element types, read or write lane | Check current length and physical representation. Vacant reference slots and Buffer initialization remain observable. |
| Direct call and return | The installation verifies the signature, bank counts, result kind and destination. | Select current target. Check available stack and depth, publish call site and loan arguments. Retire child references and restore the suspended selected frame. |
| Closure and interface | Callable and interface contracts, declared slots | The receiver, retained image, capture environment and current provider still matter. The [one-entry proof](compiler-mir-modernization-plan.md#ie12-exposure-after-linking-bank-extents) cannot survive a different weak entry. |
| Allocation and GC | The constructor fixes the tail counts and edge positions | Charge actual storage, retain input roots at the poll, publish once. Marking has to discover live edges. The physical wrapper count depends on the representation. |
| String, Native and Host | Concrete adapter and typed input and return layouts | Resolve live slots, validate ranges, observe cancellation and root a result across allocating projections. Scope, actor, generation, dynamic loans and Host retention checks are independent of static typing. |

The distinction matters in a call such as `add(p.x, p.y)`. Static
selection can remove almost all work for the two field coordinates.
The reads use the actual object. The argument writes remain. Replacing
the call itself by a sum would need proof about the selected implementation
and a way to account for its frame on depth exhaustion, a cancelled
call or an overflow in add. A local arithmetic rewrite alone cannot
supply that proof.

### Recheck the boundaries

- **Compiler.** Recycled load IDs are private to one SSA rewrite. Close
  aliases before reuse, replace the semantic type and carrier together
  and verify again. The guarded preheader admits only scalar literals.
  The first instruction retains its entry span. A negated guard exposed a
  regression in the JIT suite and is now protected at its MIR owner.
  Cross-block input aliases depend on an entire function's store inventory.
  Calls may mutate the object, but cannot change an unassigned local binding.
- **Instruction shape.** The primary byte, direct numeric keys and indexed
  operations serve different costs. Common f64 operations avoid secondary
  selection. Less frequent operations can share the checked evaluator.
  Removing direct keys penalized independent integer kernels. Keep 12 B
  prepared records. None of the experiments established a need for a
  per-instruction handler pointer, another executable image or writable
  instruction patching. The word-to-ordinal map is still needed for faults,
  debug and native projection.
- **Unsafe surface.** The macOS leaf deliberately duplicates part of the
  portable arithmetic and heap access logic. This is the largest new
  maintenance cost. No call, ownership transfer, root scan or error object
  belongs there. Every unsupported shape must stop before its first write.
  Rust supplies the actual keys and storage offsets are asserted. An ABI or
  layout edit requires checking the table, including nonselected entries.
  A new collector barrier, new observer, new polling rule or change to
  scalar representation must cover both projections or withdraw the
  affected keys. A passing structure checker cannot establish those facts.
- **Frame lifetime.** The frame snapshot contributes bank bases only
  across a step. No pointer from a bank is retained across Vec growth,
  callbacks, collection or parking. The active PC may be local until an
  effect, trap or observation needs it. A retained frame owns the old
  body, its constants and metadata. The five real vector capacities
  already determine stack cost. The removed cache imposed a second
  invalidation obligation even on failed growth.
- **Objects.** Packed counts preserve exact tracing and checks without
  a third offset per access. Unusually wide objects need the extended
  header and can cross a size class. Charging follows actual storage.
  Empty variants are non-null immediates on 64-bit targets. Present
  reference payloads remain traced. A single edge is still an ordinary
  allocation, so nesting, Buffer holes and identity do not need another
  decoding convention.
- **Native.** A detached string block has a single owner until publication.
  A returned root is resolved while live. No collection occurs between
  resolution and publication or installation of a temporary root for an
  allocating Option or interface box. The immutable empty and one-byte
  leaves have a closed domain, validated UTF-8 and no quota exemption for
  bounded actors. Host loans, current provider admission, cancellation and
  sticky reentry errors still constrain real Host calls.

### Why the remaining hot paths differ

These are counts from one full invocation using the final products.
A dynamic count measures exposure. Causal estimates require paired
interventions. The [wall samples](performance-baseline.md#where-execution-still-spends-time)
precede the last counted step change. A separate [timing probe](performance-baseline.md#collection-intervals)
in the final build measures 0.955 ms over 603 Towers collections and
0.014 ms over eight List collections. These intervals leave allocation,
initialization and later dereferences outside the timer. They give
little support to prioritizing collector throughput for these two cases.

- **Towers.** [Pop and push](../benchmarks/suites/awfy/micro/towers.kgr#L16-L41)
  can each create a Some containing one edge. There are 9,837,600
  such constructions, 4,924,800 immediate enums and 19,668,601 direct
  calls. Of 68,860,203 staging moves, 59,004,001 precede direct calls
  and 9,837,600 precede enums. [Lua](../benchmarks/upstream/awfy/lua/towers.lua#L42-L61)
  transfers a disk or nil. An extra wrapper is an implementation choice.
  Treating an absent value and an uninitialized Buffer slot identically
  would change behavior. [Tagged-edge trials](compiler-mir-modernization-plan.md#ie11-integrated-tagged-edge-probe)
  show a local benefit but add checks to unrelated pointer paths.
- **List.** Of 348,906,011 steps, 272,115,000 are in
  [is_shorter_than](../benchmarks/suites/awfy/micro/list.kgr#L39-L51).
  Advancing one cursor typically checks Some, loads the node from
  its payload, then loads next from that node. The next test depends on
  both loads. Whole workload totals are 62,634,000 tests, 58,390,500
  reference payload reads and 57,339,000 reference field reads.
  [Lua](../benchmarks/upstream/awfy/lua/list.lua#L68-L80) can follow the
  node directly. Only 93,001 managed allocations and eight collections.
  Reducing the cost of allocating Some alone does little for this walk.
- **DeltaBlue.** [Constraint execution](../benchmarks/suites/awfy/macro/deltablue.kgr#L254-L272)
  accounts for 22,645,405 records. One [vector traversal](../benchmarks/suites/awfy/som/vector.kgr#L116-L123)
  instantiation accounts for 20,751,037. Its linked loop reads last,
  checks the index, reads storage, converts the index and invokes the
  Buffer read and a closure 1,812,211 times each. The callback can
  mutate aliased state, so length and storage cannot be treated as
  invariant across it. Across the workload 5,641,899 direct calls,
  2,929,467 Native calls and 1,992,233 closure calls. The Script strength
  table and local sort also limit a direct implementation comparison.
- **Json.** The Script reader and string scanner account for 49,059,400
  and 27,363,400 records. Across the workload 11,380,707 string loads,
  10,736,400 equality tests and 7,172,600 Native calls remain. Short
  results remove allocations but still require validating byte ranges,
  serving the call and sometimes wrapping the result. A general string
  interner or views retaining the entire parent would introduce new
  ownership and quota costs.
- **Mandelbrot.** [Kagari](../benchmarks/suites/awfy/micro/mandelbrot.kgr#L20-L30)
  and [Lua](../benchmarks/upstream/awfy/lua/mandelbrot-fn-53.lua#L34-L45)
  update a value that feeds the next multiply and eventually the next
  iteration. Kagari completes 99.4% of steps in the ARM leaf. There are
  no managed allocations on this path. It still performs 74,507,423
  binary numeric operations, 16,640,095 JumpIfFalse and 8,345,191
  JumpBack. The [pair experiments](compiler-mir-modernization-plan.md#ie12-transfers-on-the-compact-field-layout)
  did not justify the extra selection. Neither these counts nor the
  rounded timing gap identify a unique remaining cause.
- **Queens.** [Testing a square](../benchmarks/suites/awfy/micro/queens.kgr#L11-L35)
  stops at the first conflict. It can require three array references,
  three checked indices and the reads themselves. The full input has
  12,082,001 direct calls, 37,273,005 staging moves and 14,520,000
  scalar array reads. The [counted step](compiler-mir-modernization-plan.md#ie13-short-numeric-loops)
  helps loop control. It leaves all that data movement intact.
- **Short functions.** Permute's six-instruction swap executes 10,078,000
  times. The Queens getter uses 66,840,000 steps. Saving a
  few instructions in a tail is different from eliminating a call.
  Any shortcut must select the current target, respect depth, handle
  reentry and expose the precise call stack when a later operation traps.
  CD still has 26,148,064 direct calls. is_in_voxel, compare_to and
  compare_numbers together account for 148,488,981 steps. Eliminating
  ordinal conversion at every arithmetic operation helps, but field,
  branch and call dependencies remain.

### Decision order for further work

1. **Outgoing locations.** First test direct production into an existing
   verified, typed outgoing window for **final** pure argument producers.
   The [local adjacency screen](performance-baseline.md#counter-and-cost-definitions)
   finds 41.97M immediate matches, 1.21% of total steps. Require proof
   that no other use, nested call, trap or observer needs the old location.
   Medium implementation risk. Require independent verifier support,
   observer and fault tests. Merely packing the sources left the copies.
2. **Single-edge values.** High potential on Towers, List and Richards,
   high ownership cost. A new representation needs a uniform way to read
   a payload from Script, Native and exported data and to trace a nested
   edge through reload, cancellation and suspension. Require a net win
   against the compact field layout including unrelated array and float
   controls. Do not retag every reference for the benefit of a constructor.
3. **Collection calls.** Measure whether a sealed, bounded storage read
   can borrow existing coordinates through the current provider without
   a second preparation. Preserve access and initialization checks.
   The [independent collection controls](compiler-mir-modernization-plan.md#ie11-aggregate-projections-and-independent-collections)
   matter here. The AWFY SOM vector is a different program from Std Vec.
4. **Conversion chains.** The [short loops](compiler-mir-modernization-plan.md#ie13-short-numeric-loops)
   regress when each step reenters Rust. Compare general sequences on
   real clients before expanding the leaf. Any new mechanism needs to
   preserve narrowing behavior, independent shift counts, trap PCs and
   the existing indexed evaluator. A blanket delay is sensitive to the
   next operation and can make unrelated work slower.
5. **Other platforms.** Start with an interpreter-only control on the
   target machine. Share preparation and tests. Budget a target leaf only
   if long runs dominate and equivalent Rust experiments miss materially.
   The Apple measurements give no x86 speed estimate.

**Separate product decisions.** Freezing reloadable calls for inlining,
giving up precise depth or trap visibility, making Option nullable at
public boundaries, changing integer overflow or replacing the Script
collections with Rust would change a contract. None was adopted. The
experiments do not establish a general speed estimate for those changes.
Keep the original [compiler scale limits](compiler-mir-modernization-plan.md#integrated-evaluation)
open independently of interpreter throughput.

## 15. Calls and abstraction costs

[IE14–IE23](compiler-mir-modernization-plan.md#ie23-integrated-decision)
revisited the open mechanisms in §14. The [paired measurements](performance-baseline.md#ie23-integrated-comparison)
support three narrow changes. First, a verified scalar leaf can read
staged inputs in place. It needs no child window when the entire body
can finish without exposing intermediate state. Second, a reference
literal whose operands already occupy consecutive locals needs no
outgoing copies. Shrinking that window also avoids repeatedly restoring
its suffix on unrelated returns. Third, measured byte conversions and
checked u64 addition fit the existing Apple segment. Other narrow
operators can regress. Keep measuring the Rust handoff, especially for
mixed widths. A new port should start with Rust and repeat the IE22
procedure on that target before duplicating any assembly.

The largest remaining opportunity is expressing a whole sequence of
small, typed operations without paying for every intermediate script
boundary, temporary carrier and general callback. In particular, a
missing allocation does not imply cheap propagation. Even immediate
Option values cross branches and calls. In pointer chains a single
dependent load per link matters even with few allocations. Sealed
Buffer calls are only part of the cost of a validated Script iterator.
Keep ownership with the [library](architecture/runtime.md#library-owned-collections).

A broader optimizer would need to preserve the original edge and
demand, authored access scope, fault location, logical resource checks,
GC visibility and the choice of code at an ordinary call. Prepare at
the image boundary before ABI staging. Reuse typed simplifications for
the interpreter and JIT. Compare the result against canonical execution
on retained frames before introducing a second execution representation.
The current [call contract](architecture/runtime/calls.md) needs no
OSR, reverse graph or full deoptimizer. The isolated native experiment
makes a stronger case for removing packets and runtime crossings than
for replacing indirect branches alone.

The owner subsequently chose [physical heap accounting](spec/runtime.md#collection-pressure-and-failure)
in OC02, allowing representation changes to move the success threshold. See
[the threshold witness](compiler-mir-modernization-plan.md#ie20-one-reference-options-and-temporary-elimination).
There is no measured reason here to freeze ordinary calls, waive depth
checks, expose null to scripts, disable backtraces or change arithmetic.

## 16. Shared optimization and physical work

[OC01–OC10](compiler-mir-modernization-plan.md#oc10-integrated-decision)
replaced the narrow direct scalar leaf check with a bounded expression
shared by the interpreter and JIT. A valid result requires two independent
facts. The admitted product proves the expression for its own body and
edges. The execution engine proves the current activation can consume it
without changing observation, depth, storage, ownership or fault order.
An old closure can keep old arithmetic and still call a new function.
The [release measurements](performance-baseline.md#oc10-reload-and-retirement)
cover owners of actual executable memory.

Generalize by the work that disappears. Store forwarding can remove a
field read while keeping the write. A projected tuple can disappear.
An enum around a shared Node can use that very same Node while keeping
its logical variant. A closure that captures a mutable counter still needs
the shared counter when its identity escapes. A statically known closure
origin selects a body, never the contents of a particular instance.

The remaining common costs are staging and admitting ordinary calls,
reifying values across opaque boundaries and exposing managed state
around helpers. [Measured effects](performance-baseline.md#oc10-integrated-comparison)
differ sharply between scalar JIT loops and reference-heavy programs.
Prioritize precise managed transitions and size limits over broader
interpreter substitution. Track compilation and retained generation
costs as well as steady execution. No evidence here supports a separate
Windows assembly interpreter or removing a semantic check.
