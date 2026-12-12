# Performance-First Runtime, GC, JIT & Host Boundary Review (`6eb7c931d`)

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

**Status:** Architectural review in four passes: the original performance-first
snapshot at commit `6eb7c931d` (post-`IP13`, `NC01`–`NC06`, `J01`–`J06`, and
`SL01`–`SL03`), a second pass at `68c48f666` focused on architecture,
execution flows and core data structures (§5), and an independent source-first
review at `c22ba3a6a` (§6). The fourth pass at `0ec9a0e3d` (§7) follows IP14–16
and J07. Older sections describe their respective revisions, not current costs.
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

1. **No JIT-to-JIT direct calling convention**
   ([`lower/call.rs`](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs#L92-L164),
   [`vm/jit.rs`](../crates/kagari-runtime/src/vm/jit.rs#L123-L218),
   [`vm/jit/call.rs`](../crates/kagari-runtime/src/vm/jit/call.rs#L25-L219)):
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
2. **Zero inline heap or reference operations**
   ([`native/jit.rs`](../crates/kagari-bytecode/src/native/jit.rs#L507-L596),
   [`lower/effect.rs`](../crates/kagari-codegen-cranelift/src/jit/compact/lower/effect.rs#L35-L97),
   [`vm/jit/effect.rs`](../crates/kagari-runtime/src/vm/jit/effect.rs#L13-L97)):
   `ScalarBody` models scalar registers only. Every ref move (`MoveRef`,
   `MoveToOutRef`), struct/array/enum access, cell op, string literal load, and
   allocation lowers to `ScalarInstruction::Effect`, which packs
   `EffectScalars`, makes an indirect C-ABI call to `native_effect` →
   `catch_unwind` → `Arc::clone` → `dispatch_effect` (one PC publish plus a
   second opcode match; field/array reads then take the same `read_aggregate`
   path as the interpreter — there is no bytecode re-decode, the instruction
   tables are pre-expanded per word).
   - *Mature VMs:* pin `ref_base` (or use GC stack maps) and emit direct native
     loads/stores for fields, bounds-checked arrays, enum tags, and fast-path
     allocations.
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
5. **Eager 128-frame stack trace on every `MakeResultErr` (`result_chain` 19.5×
   Lua)** ([`result.rs`](../crates/kagari-runtime/src/vm/result.rs#L22-L88)):
   Every `Err` construction walks up to 128 frames, binary-searches debug
   origins, clones `Arc<ConcreteFunctionIdentity>`, copies up to 4 KiB source
   URIs into `Box<str>`, and inserts into `ErrorOrigins`—even when immediately
   handled by `?` or `match`.
6. **Secondary dispatch traps**: `Switch` always runs `binary_search_by_key`
   ([`code/control.rs`](../crates/kagari-runtime/src/code/control.rs#L28-L34));
   all `u8`/`u16`/`u32`/`u64`/`f32`/bitwise/cast ops escape to
   `Execution::numeric`
   ([`vm/numeric.rs`](../crates/kagari-runtime/src/vm/numeric.rs#L31-L65)) and
   re-validate bit domains; `CallInterface` has no fast path or inline cache;
   and `Fault`'s 37-variant (38 with `serde`) recursive `Box` drop glue forces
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
   scans of 4 weak `HashMap`s and all `finalizers`, scaling pause time with
   total live actor state.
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
   [`bundled/string.rs`](../crates/kagari-runtime/src/native/bundled/string.rs#L216-L270)):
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
     every `Future` inserts into `FutureTable`; every `Result::Err` inserts
     into `ErrorOrigins`; and **after the very first hot reload (`epoch > 0`),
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
   ([`vec.rs`](../crates/kagari-stdlib/src/collections/vec.rs#L214-L221),
   [`generic.rs`](../crates/kagari-runtime/src/vm/native/generic.rs#L465-L468),
   [`generic/lanes.rs`](../crates/kagari-runtime/src/vm/native/generic/lanes.rs#L102-L194)):
   - Performs **3 separate full `checked_native_slot`** trips (`len`,
     `capacity`, `push_row`) on the same `Vec` (quarantine + `ObjKind` +
     `layout_tag` + `TypeId` + access guard each time), **3** `valid_scalar`
     checks, **1 global `AtomicU64` CAS** (`Scope::new`,
     [`generic.rs`](../crates/kagari-runtime/src/vm/native/generic.rs#L115-L118)),
     and 2–4 `Arc` refcount ops.
   - **Critical `O(N^2)` trap when a Host schema is installed**:
     [`generic.rs:465-468`](../crates/kagari-runtime/src/vm/native/generic.rs#L465-L468)
     runs `check_parkable` on every `Ref` returned by a generic native function.
     Because fluent `Vec::push` returns `Self`, whenever `self.host.is_some()`,
     [`check_parkable`](../crates/kagari-runtime/src/vm/host.rs#L266-L310)
     allocates a Rust `Vec` + `HashSet` and traverses **every element reachable
     from the `Vec`** on every single `push`, turning $N$ pushes on `Vec<Ref>`
     into `O(N^2)`.
2. **Zero-collision `map.get(k)` hit**
   ([`hash/table.rs`](../crates/kagari-stdlib/src/collections/hash/table.rs#L30-L152)):
   - Pays **3 global `AtomicU64` CAS**, **6 `checked_native_slot` trips**,
     **4–6 runtime `HashMap<Ty, _>` lookups** (to fetch static builtin
     `TypeToken`s like `u32`/`i64`/`bool` and lane storage metadata!), **2 full
     VM reentries** with **2 TLS-cached stack-limit checks** (even
     for `i32` or `String` keys), and **1 GC allocation for `Option::Some`**
     (even `Option::None` is freshly GC-allocated on every miss).
   - Physically, one populated `HashMap` is fragmented across **8 separate heap
     allocations** (1 GC `LanePayload` + 1 528 B `Lanes` directory malloc + 6
     lane backing blocks) and registered in `heap.finalizers`
     ([`lanes.rs`](../crates/kagari-runtime/src/heap/storage/native/lanes.rs#L143-L152)).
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
| Always-boxed `Option`/`Result` + eager 128-frame `Err` trace | **Extreme** (7×–19.5× Lua) | Medium | **Redesign:** make `Err` trace capture opt-in/trap-only; unbox `Option`/`Result` via multi-value/register returns in MIR + calling convention. |
| 32-transfer hard async slicing + total JIT exclusion of async/scheduled tasks | **High** (6 hot branches in `dispatch.rs`; 31 parks per 1,000-iter loop; 0% JIT on async code) | High | **Decided — Remove VM transfer-slicing `budget`:** delete `budget`, `yield_after_transfer`, `MAX_TRANSFERS_PER_SLICE = 32`, and `drive_bounded` from the core VM. Async tasks yield only at explicit `.await` (including `yield_now().await`); infinite-loop interruption uses `CancellationToken` when enabled (terminating cleanly via `Fault::Cancelled`, not mid-loop stack parking); stack/heap ceilings use `Limits`; sync callees inside async tasks become JIT-eligible. Browser Playground (`kagari-web`) handles interruption in its host adapter (`worker.terminate()` + restart, or `SharedArrayBuffer`-backed `CancellationToken`). *(Compile/verify/decode resource `Budget`s are unrelated and retained.)* |
| Per-call/loop `poll_pending()` (`CancellationToken` + non-alloc GC check + `Opcode::Poll`) | **High** (3 polls per call: `CallDirect`, entry `Opcode::Poll`, `Return*`, plus every loop back-edge; touches both `Arc<Cancellation>` and `GcHeap`; C-ABI FFI in current JIT) | Moderate | **Decided — Allocation-only GC checks + `#[cfg(feature = "cancellation")]`:** (1) Since each actor heap is single-threaded, remove `heap.collection_due_for(0)` from all non-allocating paths and check GC **only at heap allocation sites**; (2) retire `Opcode::Poll` and `Return*` polling; (3) gate execution-time `CancellationToken` polling behind an opt-in Cargo `#[cfg(feature = "cancellation")]` feature so normal trusted scripts pay **zero** cancellation instructions on loops/calls, while sandbox/timeout hosts and `kagari-web` opt in (checking only loop back-edges and calls via a standalone flag, never mixed with GC checks). |
| Full cross-generation hot reload (retained old closures/frames, correspondence proofs, `StructureOrigins`) | Low in interp; **High in JIT & post-reload struct alloc** | High; the ~47k mixed contract footprint is not reload-only | **Re-evaluate scope:** remove unneeded instance-generation tracking; evaluate [simplified hot reload](simplified-hot-reload-design.md) only with the data/code lifetime, actor-retirement and ABI constraints in §6.2. |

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
   - Add a sub-kind and an inline code pointer to the object header; retire
     three of the four weak side tables (§5.2 R2).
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
   - Disable eager 128-frame trace capture on `MakeResultErr`; inline closure
     code pointers into the closure header (removing `CallableTable` `HashMap`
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
     scalar arrays/structs (`1/2/4/8 B`); remove `StructureOrigins` `HashMap`.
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
- Object metadata lives in four weak `HashMap<GcSlot, _>` side tables
  (`callables`, `error_origins`, `futures`, `structure_origins`) instead of
  the 8-byte header: closure calls pay a hash lookup plus a structural
  signature compare (`RT/vm/closures.rs:211-290`), `await_value` probes four
  awaitable kinds sequentially (`RT/vm/futures.rs:174-199`), and every GC pays
  four `retain` walks whose `is_marked` performs the `slot_bit` division.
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
  at four sites in `RT/vm/jit/call.rs`). `FormatBuiltin`, `HashValue`,
  `MakeRange` and `RangeBound` are absent from the effect table, so bodies
  using them are never compiled. The whole image is recompiled on every
  publication (`crates/kagari/src/engine/jit.rs:20-25`) although `ScalarBody`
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
| 8 B `ObjHeader`; closure/Future/error/origin metadata in four weak `HashMap<GcSlot,_>` side tables | Hash lookup + signature compare per closure call; four `retain` walks per GC, each with the `slot_bit` division | Lua closure inlines `proto`; V8 `JSFunction` inlines code; one header sub-tag byte |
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
[simplified-hot-reload-design.md](simplified-hot-reload-design.md). Its priority is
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
scratch. Error traces, weak/root container capacities, static metadata and shared
literal/code allocations are not one unified pressure signal.

The existing eager-trace finding understates this interaction:
[`capture_error_trace` / `capture_source`](../crates/kagari-runtime/src/vm/result.rs#L63-L103)
allocate frame records and copy URI text. The
[128-frame / 4096-byte limits](../crates/kagari-runtime/src/vm/result.rs#L15-L16)
permit roughly **512 KiB of URI bytes for one small Err**, before frame overhead.
This is an upper-bound calculation, not a measured typical trace size.

This does not violate the documented
[`Limits::max_heap_bytes`](../crates/kagari-runtime/src/vm.rs#L65-L74), which is
not a process-RSS limit. It means the field is insufficient as the only service
memory-pressure model. Recorded JSON formatter measurements already distinguish
these quantities: record formatting uses about 1.29 MB more peak requested memory
with the Serde adapter while running faster
([baseline](performance-baseline.md#sl03-default-serde-codec-replacement-windows-x64)).

Track managed occupancy, committed pages, Runtime metadata and shared installation
resources separately. Charge shared resources at their owner; avoid responding to
unreclaimable metadata by repeatedly collecting the script heap. If traces remain,
share source anchors instead of copying each URI per frame.

**Minimum experiment:** hold the script Err payload constant while varying stack
depth and URI length; compare managed live bytes, trace allocation and peak
requested memory before the first collection.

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
scalar outgoing moves from `Stage` to effects and calls to the banked protocol.
Each effect constructs a packet and crosses the helper boundary
([lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/effect.rs#L45-L92)).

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

**Static inference; local, concrete opportunity.**
[`String::from_utf8`](../library/core/alloc/string.kgr#L122-L126) first calls
`utf8_error`, then `copy_utf8`. Both scan through `read_chunk` and UTF-8 validation:
[`Validate`](../crates/kagari-runtime/src/native/bundled/string/stateless/utf8.rs#L60-L74),
[`CopyUtf8` / `read_chunk`](../crates/kagari-runtime/src/native/bundled/string/stateless/utf8.rs#L99-L147).
The second pass also uses element-wise generic array/scalar access.

Combine validation and final String construction through a short-lived bulk byte
view. Preserve first-error offset, incomplete-sequence behavior and cancellation.

A smaller JSON candidate is the in-memory text routed through
[`BufReader<CancellableRead>`](../crates/kagari-stdlib/src/json/parse.rs#L80-L104).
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

The simplified design's [~42 ms attribution](simplified-hot-reload-design.md#1-motivation--design-goal)
likewise overstates canonical re-encoding. The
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

- [`aggregate verification`](../crates/kagari-bytecode/src/verify/structure/aggregates.rs#L286-L307)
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
[`reborrow`](../crates/kagari-runtime/src/vm/native/generic.rs#L213-L218) accepts
an independently branded value; [`carrier`](../crates/kagari-runtime/src/vm/native/generic.rs#L351-L358)
rejects unrelated scopes before reading it. Same-lifetime lanes can name different
objects; [`checked_lane_kind`](../crates/kagari-runtime/src/vm/native/generic/lanes.rs#L512-L523)
also checks the concrete owner. Replace global atomic traffic with a stable heap
nonce plus nonwrapping local sequence if useful, but preserve these distinctions
across actor moves, reentry and pooled Scratch reuse.

#### Two generations need a retirement protocol, not a relative role bit

The [two-generation proposal](simplified-hot-reload-design.md#5-lifecycle-of-live-state-closures-async-tasks--two-generation-bound)
omits N1's Cold recipes, lagging actors and escaped literal data from its owner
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

Nor does every stdlib operation need the generic protocol. Scalar Math binds
through [`unary`](../crates/kagari-stdlib/src/math.rs#L112-L159),
[scalar decoding](../crates/kagari-runtime/src/native/bundled/scalars.rs#L29-L38)
and [`CompactBinding::scalars`](../crates/kagari-runtime/src/native/bundled/numeric.rs#L26-L41).
The Arc is prepared at installation, not allocated per call. This route avoids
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
   actual explicit yields and loss of automatic fairness. Decide default Err
   tracing, persistent Host capture, Cold initializer selection and whether any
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

Start with generic collection calls. [`GenericCtx::arg`](../crates/kagari-runtime/src/vm/native/generic.rs#L158-L180)
recomputes the bank and counts preceding same-bank parameters for each lookup.
Prepare `(bank, offset)` once per linked signature. Separately audit which
[argument checks](../crates/kagari-runtime/src/vm/native/generic.rs#L542-L564)
are already guaranteed by **every** producer. A known parameter type alone does
not establish a non-null reference or valid scalar bits. Compare mixed-bank
argument access and `Vec`/`HashMap` workloads with and without the descriptor;
separate lookup, growth, callback and result costs before attributing a gain.

#### Retain — Dynamic array bounds, object liveness and Host borrows

A verified array element type does not bound today's index. A matching type or
lane layout cannot prove a live object, the [current scope and owner](../crates/kagari-runtime/src/vm/native/generic/lanes.rs#L519-L545),
or a valid Host borrow after reentry. Keep these checks. Study range proofs,
root lifetimes and scoped borrowing independently, with out-of-bounds, forced
GC, wrong-owner and conflicting-borrow witnesses as described in §6.2.

---

## 7. Fourth pass after IP16

**Scope: `0ec9a0e3d`, 2026-12-12.** Source-first review, then comparison with
§§1–6 and the [reload proposal](simplified-hot-reload-design.md). A recurring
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

#### P0 — A reload operand limits ordinary function size before optimization

**Reproduced.** In `fn run(n: i32) -> i32 { var s = n; ...; s }` called by
`main` with 42, generate N copies of `s = s + 1;`, or N consecutive
`if s < k { s = s + 1; } else { s = s - 1; }` with `k = 0..N` exclusive.
Both first failures report `KG_COMPILE_IR_LOWERING` with `capture preoptimization
evidence: update evidence: LimitExceeded`, without requesting a reload.

| Input | Last success / first failure | Successful pre-optimization header samples (N: temps, bytes) |
| --- | ---: | --- |
| Additions | 337 / 338 | 336: 1,010, 4,084; 337: 1,013, 4,096 |
| Conditional diamonds | 84 / 85 | 83: 998, 4,036; 84: 1,010, 4,084 |

[Candidate construction](../crates/kagari-compiler/src/source/program/candidate.rs#L52-L91)
requests [update evidence](../crates/kagari-mir/src/program/updates.rs#L69-L129)
**before** the initial MIR analysis discussed in N3. The [canonical header](../crates/kagari-mir/src/program/updates/canonical.rs#L70-L101)
serializes parameters, return type, locals and all temp representations into one
`Bytes` operand. [Inventory admission](../crates/kagari-exec/src/updates/admission.rs#L164-L180)
visits and encodes it. Both [reference traversal](../crates/kagari-exec/src/updates/references.rs#L238-L257)
and [wire charging](../crates/kagari-exec/src/updates/wire/values.rs#L130-L137)
apply the [4,096 nested limit](../crates/kagari-exec/src/updates/limits.rs#L10-L13)
to the **individual byte string**, independently of the 64 MiB total budget.

Successful KBC header bytes match `44 + 4 × temps` for these inputs. Extrapolating
one more statement gives 4,108 and 4,132 bytes respectively. This strongly
implicates the per-operand limit; the exact rejecting check was not trapped in a
debugger. These are not language-wide statement limits. Separate function-sized
data from small nested operands while bounding total bytes, records and work.
Name the exhausted resource. Longer term, decide which publication invariants
actually require instruction listings rather than increasing every limit.

#### P0 — A cold Never call disables slot reuse and fusion for the whole body

**Measured and disassembled.** Wrap the [arithmetic loop](../benchmarks/lua-comparison/workloads/arithmetic.kgr#L1-L9)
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
[Erasure](../crates/kagari-compiler/src/bytecode/compact_emit/function/result.rs#L74-L116)
clones the function even without an enum projection cut. It can merely [drop a
phantom call destination](../crates/kagari-compiler/src/bytecode/compact_emit/function/result.rs#L157-L185),
yet [emission](../crates/kagari-compiler/src/bytecode/compact_emit/function.rs#L96-L117)
selects `Optimization::None` for every rewritten body, losing fusion and
[interval-based reuse](../crates/kagari-compiler/src/bytecode/compact_emit/slots.rs#L73-L130).

Distinguish destination-only erasure from an actual CFG cut. Preserve analysis
only with a proven point/slot correspondence; otherwise normalize before final
analysis or recompute it. Do not just delete the fallback. Compare the above
pair with an uninhabited enum projection and a diverging await; check cold-path
effects, trap locations, hot opcodes, frame widths and warmed execution.

#### P0 — Synchronous calls still receive suspension records after IP14

**Artifact count plus static inference.** `fn main() -> i32 { 42 }` produced a
1,170,380-byte standalone KBC including bundled libraries: 129 functions, 1,902
instructions, 41 `CallDirect`, 24 `CallClosure`, 96 `CallNative`, no `Await`.
120 functions had reference locals. The 65 direct/closure sites qualify for
**derived** continuation records; the KBC size is not their storage cost.

[Every function](../crates/kagari-bytecode/src/verify/structure.rs#L118-L135)
requests [backward liveness](../crates/kagari-bytecode/src/verify/liveness.rs#L20-L99).
[Park collection](../crates/kagari-bytecode/src/verify/liveness.rs#L102-L143)
includes direct, closure and interface calls even before the zero-width return.
With refs, the fixed point runs even if there are no savepoints. Yet
[direct](../crates/kagari-bytecode/src/catalog.rs#L111-L120),
[closure](../crates/kagari-bytecode/src/verify/structure/closures.rs#L22-L35),
[named value](../crates/kagari-bytecode/src/verify/product.rs#L120-L136) and
[interface](../crates/kagari-bytecode/src/catalog/interfaces.rs#L593-L605)
script targets are synchronous. An async factory returns a Future; it is not
its resume body. Only [Future bodies may await](../crates/kagari-bytecode/src/verify/structure/ops.rs#L431-L454).
A [nested script Future](../crates/kagari-runtime/src/vm/futures.rs#L193-L195)
enters from `Await`, so its parent also remains at `Await`. Only a [pending
await](../crates/kagari-runtime/src/vm/dispatch/effects.rs#L132-L145) reaches
[chain capture](../crates/kagari-runtime/src/vm/driver.rs#L832-L844).

Test skipping park analysis entirely without `Await` and saving only `Await`
masks elsewhere. Still propagate all reads/writes through calls and keep flow,
watch and outgoing-window verification. This changes the [public derived-data
contract](../crates/kagari-bytecode/src/verify.rs#L412-L416) and [sync call](../crates/kagari-bytecode/src/verify/tests/park_cases.rs#L76-L135),
[mixed-site](../crates/kagari-bytecode/src/evidence/tests.rs#L463-L475) and
[linked PC](../crates/kagari-runtime/src/code/tests.rs#L244-L258) assertions.
Preserve their live-result, watch and instruction-start coverage at real waits.
Measure verifier work, retained masks and load time, not loop throughput.

#### P0 — A cold wide constructor sets the clearing cost of every small one

**Disassembled; noisy timing.** In a cold `n < 0` arm return `a[0]` from an
array literal containing 1 or 240 copies of `n`. In the hot arm create `[i]`
and add `a[0]` for `i = 0..50,000` exclusive; check 1,249,975,000 on each of
40 calls. Both bodies have eight scalar locals and hot `MakeArrayScalar count=1`.
Scalar outgoing width changes from 1 to 240. Process medians 390.51 vs. 420.75 ms,
paired ratio 1.0490 (5/7 slower, substantial outliers): **no stable timing claim**.

[Bank ends](../crates/kagari-runtime/src/vm.rs#L621-L630) use maximum outgoing
width. [Array construction](../crates/kagari-runtime/src/vm/arrays.rs#L179-L193)
reaches [`publish_tail`](../crates/kagari-runtime/src/vm/aggregate.rs#L296-L304),
which fills both outgoing suffixes. The additional scalar range is
`239 × 8 × 2,000,000 = 3.824 GB` of logical writes, not measured DRAM traffic.
[Closures](../crates/kagari-runtime/src/vm/closures.rs#L47-L60) share this path.

[Logical consumption](../crates/kagari-bytecode/src/verify/flow.rs#L112-L125)
invalidates the **whole** window. Test omitting only the scalar fill first;
check JIT effects, watches and restoration. Clearing only consumed arguments is
not sufficient for refs: stage an extra ref, construct an empty value and force
GC to check that stale roots do not survive. Keep Rust storage initialized.

#### P1 — Temporary scratch can repeatedly trigger unproductive full collections

**Static inference.** A [long pattern](../crates/kagari-runtime/src/native/bundled/string/text.rs#L81-L87)
uses [one index per byte](../crates/kagari-runtime/src/native/bundled/string/stateless/search.rs#L61-L78).
[`with_index_scratch`](../crates/kagari-runtime/src/vm/native/generic/scratch.rs#L22-L35)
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
After scoped handoff, [Generic callback capture](../crates/kagari-runtime/src/vm/native/generic/callbacks.rs#L102-L119)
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

[Push doubles capacity](../crates/kagari-stdlib/src/collections/vec.rs#L101-L114);
[reserve requests exactly `len + additional`](../crates/kagari-stdlib/src/collections/vec.rs#L338-L353).
[Exact resize](../crates/kagari-runtime/src/vm/native/generic/lanes.rs#L302-L342)
[replaces and copies the live prefix](../crates/kagari-runtime/src/heap/storage/native/lanes/resize.rs#L127-L155).
At 32,000 elements, `N(N−1)/2` [four-byte elements](../crates/kagari-runtime/src/heap/storage/native/lanes.rs#L50-L58)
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
discards the value from each cursor pair and builds a key Vec. The [writer](../crates/kagari-stdlib/src/json/write.rs#L250-L269)
calls `key_at` and [script lookup](../library/std/std/json.kgr#L287-L313) per
member, redoing [Hash/Eq dispatch](../crates/kagari-stdlib/src/collections/hash/table.rs#L101-L144).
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

**Static inference.** [Typed providers](../crates/kagari-runtime/src/native/bundled/string.rs#L217-L245)
copy into Rust `String`; [return conversion](../crates/kagari-runtime/src/vm/native.rs#L840-L844)
[copies into a GC builder](../crates/kagari-runtime/src/vm/native.rs#L923-L940).
Compare unchanged 1 MiB text and short slices against the existing [direct range
construction](../crates/kagari-runtime/src/vm/native/generic/strings.rs#L97-L132).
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
- **Publication is not adoption.** The [proposal](simplified-hot-reload-design.md#32-atomic-publication-boundary-preserved)
  must distinguish [shared publication](../crates/kagari-runtime/src/vm/publication.rs#L108-L148)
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

1. **Remove demonstrated regressions first.** Start with `Never` emission, then
   separate the evidence size limit from ordinary function scale. Independently
   narrow park facts to actual waits and test scalar staging cleanup. Vec growth,
   callback handoff and task cleanup are separable local changes.
2. **Stabilize interpreter execution state.** If serialized, test dense PC before
   the active scalar window, since both affect register allocation. Keep checked
   fetch as control; revisit bounds only after proving all entries and restores
   in §6.5. Compare assembly, retained bytes, linking and paired Release workloads.
3. **Separate execution safety, publication compatibility and retirement.**
   Preserve independent executable validation. Decide what must survive reload
   before shrinking certificates. Measure phase costs and test old closures,
   resumed Futures, Cold statics and lagging actors before imposing a code cap.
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
