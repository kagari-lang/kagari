# Performance-First Runtime, GC, JIT & Host Boundary Review (`6eb7c931d`)

**Status:** Architectural review snapshot at commit `6eb7c931d` (post-`IP13`,
`NC01`–`NC06`, `J01`–`J06`, and `SL01`–`SL03`). This document records structural
findings, measured baselines already captured in
[performance-baseline.md](performance-baseline.md), cross-cutting language-feature
trade-offs, and a recommended convergence roadmap. It does not activate an
implementation phase on its own; adopted work moves into the
[implementation roadmap](implementation-roadmap.md) and owning plans.

**Methodology & Limits:** Static code audit across `kagari-runtime`,
`kagari-codegen-cranelift`, `kagari-exec`, `kagari-bytecode`, `kagari-stdlib`,
and `kagari-mir` combined with existing measured baselines in
[performance-baseline.md](performance-baseline.md). No new benchmarks were run
for this review; all speedups or targets mentioned in §4 are engineering
estimates that must be validated by paired measurements.

---

## Executive Summary

Kagari's core foundation is sound and does **not** need a ground-up rewrite:
static typing, split untagged scalar / exact reference banks (`Scratch`), a
compact 8-byte non-moving object header with bitmap-page sweep, and isolated
single-driver actors are all aligned with mature high-performance VMs.

The performance gap and high code complexity come from **three systemic layers
built on top of that foundation**:

1. **The runtime does not trust its own bytecode verifier.** Over half of the
   runtime-side codebase (~47.3k prod LOC) exists to encode, verify, and prove
   contracts, yet hot execution paths still re-check `ObjKind`, `layout_tag`,
   `TypeId`, structural `Vec<Ty>` equality, scalar bit validity, and bounds on
   every operation.
2. **Trusted standard-library operations cross the untrusted external-FFI
   boundary.** `Vec`, `HashMap`, `VecDeque`, `String`, `Math`, and `Json` pay
   full generic FFI validation, global `AtomicU64` CAS, per-call
   `HashMap<Ty, _>` lookups, `Arc`+`Mutex` roots, OS stack probes, and even
   `O(N)` transitive GC graph walks (`check_parkable`)—making `arrays` 15.24×
   and `maps` 36.53× slower than PUC Lua 5.4.9.
3. **Cranelift JIT/AOT is currently a scalar-only island wrapped in C-ABI FFI.**
   Because every script call, heap/ref op, and loop back-edge `Poll` bounces
   through indirect `extern "C"` trampolines with `std::panic::catch_unwind`,
   `Arc::clone`, and OS stack probes (and Cranelift `opt_level` defaults to
   `"none"`), **41 of 47 benchmarks run 2×–5× slower under JIT/AOT than under
   the interpreter**.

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

Over half of the runtime-side complexity budget is spent on cold-path contract
formalism and cross-version reload machinery—2.7× the entire VM and 28× the
Cranelift backend.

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
  - On the remaining **41 of 47 workloads**, JIT/AOT are **2×–5× slower than
    the interpreter**:

| Workload | Interpreter | Cranelift JIT | JIT / Interp | Primary Cause |
| :--- | ---: | ---: | ---: | :--- |
| `calls` | 349.4 µs | 992.4 µs | **2.84× slower** | `native_call` FFI + `catch_unwind` + 2× OS stack probe |
| `fibonacci` | 795.4 µs | 2,311.4 µs | **2.91× slower** | Same per-call FFI round-trip on recursion |
| `call_one_arg_scalar` | 1,262.4 µs | 4,835.7 µs | **3.83× slower** | Per-call FFI dominates 1-op body |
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
   Every `CallDirect`, `CallHelper`, `CallClosure`, `CallInterface`, and
   `CallNative`—including self-recursion and self-tail calls—performs an
   indirect `extern "C"` call to `native_call` → `std::panic::catch_unwind` →
   `Arc::clone(frame_lease)` → bytecode re-decode → `poll()` →
   `stacker::remaining_stack()` OS stack probe #1 → `Scratch` frame push →
   `drive_until_boundary` → `try_run_native` (OS stack probe #2 + `Arc::clone`
   #2 + `valid_scalar` return check).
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
   `catch_unwind` → `Arc::clone` → re-decodes the bytecode → executes the
   interpreter's slowest `dispatch_effect` path (bypassing even
   `try_struct_field`/`try_array_access`).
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
   return). Also, `Subscription::advance`
   ([`publication.rs`](../crates/kagari-runtime/src/vm/publication.rs#L162-L192))
   locks a `Mutex` on every actor entry instead of an atomic epoch fast check.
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
   and `Fault`'s 35-variant recursive `Box` drop glue forces awkward `Option`
   workarounds across `dispatch.rs`.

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
2. **Hardware integer division in the inner GC mark loop**
   ([`page.rs`](../crates/kagari-runtime/src/heap/page.rs#L65-L74)):
   `PageHeader::slot_bit` executes `let slot = data / usize::from(self.slot_size);`
   on every traced pointer. Because `48` is not a power of two, this emits a
   ~20–40 cycle hardware `div` instruction per edge. Additionally, `MarkCycle`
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
     allocates an `Arc<Lease>` and acquires a `Mutex` **3 times** per
     create+drop lifecycle. It is built for cross-thread persistent host
     handles, yet call-local Native paths (`NativeCtx::borrow`,
     `construct_enum`, `scalar_pair`, `alloc_payload_root`, `dto`) misuse it
     instead of the zero-lock `GcHeap::scoped` stack.

---

## 3. Host Interop & Standard Library Boundary

### 3.1 The Architectural Mismatch (Comparison with Mature Runtimes)

Mature managed runtimes separate **three distinct interop tiers**. Kagari
currently pushes trusted standard-library collections, strings, math, and JSON
through Tier 3—with more per-call runtime checks than JNI:

| Tier | V8 | HotSpot JVM + Panama | Lua / LuaJIT | Kagari (`6eb7c931d`) |
| :--- | :--- | :--- | :--- | :--- |
| **Tier 1: Trusted stdlib / intrinsics** | Torque/CSA + TurboFan intrinsics (`Array.push`, `Map.get`, `Math.sin`) | Pure Java collections inlined by C2 + `@IntrinsicCandidate` | Trace-compiled table/math/string builtins | Missing (only 2 leaf interpreter arms: `str.len` & scalar `[T]::index`; still FFI in JIT) |
| **Tier 2: Fast leaf native FFI** | `v8::CFunction` Fast API (register ABI, no `HandleScope`) | Panama `critical(true)` | Lua C API flat stack (no locks, no hashing, no allocs) | Missing |
| **Tier 3: Full safe / reentrant Host FFI** | `FunctionCallbackInfo` + `HandleScope` + `TryCatch` | JNI / standard Panama | `lua_pcall` protected reentry | **All stdlib (`Vec`, `HashMap`, `String`, `Math`, `Json`) + external Host FFI** |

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
     VM reentries** with **2 OS `stacker::remaining_stack()` probes** (even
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

Only three costs are truly inherent to safe external Host FFI:
1. Generational handle + `BorrowState` validation on `HostStore` capabilities.
2. Enforcing non-escaping retention for scoped Host handles—which should be a
   **static type rule or an `O(1)` 1-bit `MAY_CONTAIN_HOST` flag**, never an
   `O(N)` transitive graph BFS on every collection operation.
3. Reentrant stack protection and panic containment at genuinely reentrant
   external callbacks—using a cached stack-limit pointer compare rather than
   per-call OS `stacker::remaining_stack()`.

Everything else on `Vec`, `HashMap`, `VecDeque`, `String`, `Math`, and `Json`
is avoidable boundary overhead.

---

## 4. Cross-Cutting Dimensions: Language Trade-Offs, Compiler Ceiling & Roadmap

### 4.1 Language-Feature Cost vs. Complexity Matrix

When optimizing for performance and architectural clarity, language features
fall into clear cost tiers:

| Feature | Hot-Path Tax | Codebase Complexity Tax | Architectural Assessment |
| :--- | :--- | :--- | :--- |
| Static typing & monomorphization | **Negative (big win)** | Medium | **Keep**, and actually trust the verifier by removing redundant runtime re-checks. |
| Checked `i32`/`i64` arithmetic | **Low** (1–2 instrs) | Low | **Keep**; cheap in both interpreter and optimized Cranelift. |
| Runtime graph-BFS Host isolation (`check_parkable` / `reject_host_storage`) | **Extreme** (`O(N)`–`O(N^2)`) | High | **Redesign:** replace runtime DFS with static type constraints (forbidding Host handles inside ordinary containers/closures/async frames) or an `O(1)` 1-bit `HAS_HOST` flag. |
| Always-boxed `Option`/`Result` + eager 128-frame `Err` trace | **Extreme** (7×–19.5× Lua) | Medium | **Redesign:** make `Err` trace capture opt-in/trap-only; unbox `Option`/`Result` via multi-value/register returns in MIR + calling convention. |
| 32-transfer hard async slicing + total JIT exclusion of async/scheduled tasks | **High** (31 parks per 1,000-iter loop; 0% JIT on async code) | High | **Redesign:** stop hard-slicing every 32 transfers by default (rely on `await` + cooperative cancellation or coarse slices); allow sync callees inside async tasks to execute in JIT. |
| Full cross-generation hot reload (retained old closures/frames, correspondence proofs, `StructureOrigins`) | Low in interp; **High in JIT & post-reload struct alloc** | **Very High** (~47k prod LOC) | **Re-evaluate scope:** eliminate `StructureOrigins` side `HashMap` immediately; see [simplified hot-reload design](simplified-hot-reload-design.md) for a flat-table + two-generation alternative. |

### 4.2 Compiler / MIR Optimization & Benchmarking Ceiling

Even after fixing VM, GC, and FFI overhead, two upstream limits cap peak
performance:

1. **No inter-procedural MIR optimization**
   ([`kagari-mir/src/passes.rs`](../crates/kagari-mir/src/passes.rs#L94-L109)):
   MIR runs intra-procedural passes only—there is **no function inlining**,
   **no escape analysis / scalar replacement of aggregates (SROA)**, and **no
   loop bounds/overflow elimination**. In addition, the bytecode slot allocator
   ([`slots.rs`](../crates/kagari-compiler/src/bytecode/compact_emit/slots.rs#L63-L120))
   reuses `TempId` slots only and pins every `LocalId` permanently, inflating
   frame sizes, zeroing cost, and `ParkedFrame` copies. Startup also decodes,
   verifies, and **canonically re-encodes** embedded Core+Std `.kbc` bytes
   (756 KB), accounting for ~42 ms of the ~87 ms `.kbc` cold start.
2. **Benchmark coverage gaps**: existing automated gates focus heavily on
   pure-interpreter microbenchmarks vs. PUC Lua 5.4.9. Missing gates include
   JIT/AOT vs. LuaJIT/native Rust, GC pause & allocation throughput on large
   live heaps, async throughput under parking, Host-attached regression tests
   (which would have caught the `O(N^2)` `check_parkable` bug), and memory RSS.

### 4.3 Recommended 4-Step Architectural Convergence Roadmap

To simplify the codebase, establish a fast core first, and layer safe external
APIs cleanly on top:

1. **Step 1 — Trust the verifier & split Tier 1 stdlib from Tier 3 Host FFI**
   - Remove the `O(N)` `check_parkable` walk from `GenericCtx` returns and lane
     writes (replace with static type proof / 1-bit `HAS_HOST` flag).
   - Eliminate global `AtomicU64` in `Scope::new` (use an actor-local `u64`),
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
