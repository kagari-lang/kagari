# Performance-First Runtime, GC, JIT & Host Boundary Review (`6eb7c931d`)

**Status:** Architectural review in two passes: the original performance-first
snapshot at commit `6eb7c931d` (post-`IP13`, `NC01`–`NC06`, `J01`–`J06`, and
`SL01`–`SL03`), and a second pass at `68c48f666` focused on architecture,
execution flows and core data structures (§5). This document records structural
findings, measured baselines already captured in
[performance-baseline.md](performance-baseline.md), cross-cutting language-feature
trade-offs, and a recommended convergence roadmap. It does not activate an
implementation phase on its own; adopted work moves into the
[implementation roadmap](implementation-roadmap.md) and owning plans.
Factual errors found by the second pass are corrected in place (§1.3, §1.4,
§2.3, §3.3) and listed in §5.1.

**Methodology & Limits:** Static code audit across `kagari-runtime`,
`kagari-codegen-cranelift`, `kagari-exec`, `kagari-bytecode`, `kagari-stdlib`,
and `kagari-mir` combined with existing measured baselines in
[performance-baseline.md](performance-baseline.md). The second pass read the
interpreter core, heap/GC, linking, the verifier, the native call paths, the
stdlib collections and the async scheduler first-hand, and covered the
contracts/reload pipeline, Host boundary, task system and JIT backend with
parallel full-file deep reads whose claims were re-verified against source
before acceptance. No new benchmarks were run
for this review; all speedups or targets mentioned in §4 are engineering
estimates that must be validated by paired measurements. Quantities in §5 were
counted from source, not measured.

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
   `Arc::clone`, and stack-limit checks (and Cranelift `opt_level` defaults to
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
| `calls` | 349.4 µs | 992.4 µs | **2.84× slower** | `native_call` FFI + `catch_unwind` + 2× stack-limit checks |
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
   `Arc::clone(frame_lease)` → `poll()` → stack-limit check #1 → `Scratch`
   frame push → `drive_until_boundary` → `try_run_native` (stack-limit check
   #2 + `Arc::clone` #2 + `valid_scalar` return check). The stack checks are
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
     allocates an `Arc<Lease>` and acquires a `Mutex` **3–4 times** (including
     the deferred release drain) per create+drop lifecycle. It is built for
     cross-thread persistent host handles, yet call-local Native paths
     (`NativeCtx::borrow`, `construct_enum`, `scalar_pair`, `alloc_payload_root`,
     `dto`) misuse it instead of the zero-lock `GcHeap::scoped` stack.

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

Only three costs are truly inherent to safe external Host FFI:
1. Generational handle + `BorrowState` validation on `HostStore` capabilities.
2. Enforcing non-escaping retention for scoped Host handles—which should be a
   **static type rule or an `O(1)` 1-bit `MAY_CONTAIN_HOST` flag**, never an
   `O(N)` transitive graph BFS on every collection operation.
3. Reentrant stack protection and panic containment at genuinely reentrant
   external callbacks—using an inline stack-limit compare in generated code.
   (`stacker`'s limit is already TLS-cached, so only the call overhead
   remains; Cranelift 0.137's `FunctionParameters::stack_limit` emits the
   inline form and is currently unused.)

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

### 4.3 Recommended Architectural Convergence Roadmap

To simplify the codebase, establish a fast core first, and layer safe external
APIs cleanly on top:

0. **Step 0 — Representation-layer prerequisites (see §5.2, §5.9)**
   - Intern `Ty` per image (or globally) and cache each carrier's `T::ty()`;
     make builtin type tokens an array indexed by `BuiltinType`.
   - Turn the verifier seal into positive, non-`Option` facts consumed by the
     linker and the JIT, then delete the hot-path re-checks listed in §5.3.
   - Add a sub-kind and an inline code pointer to the object header; retire
     three of the four weak side tables (§5.2 R2).
   - Make page size classes powers of two to remove the mark-loop division.
   These are prerequisites rather than one more step because they are the
   common root of the §1.3, §1.4, §2.3 and §3 findings; the per-site cleanups
   below assume them.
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

**R1 — The verifier produces negative proofs, not positive facts.**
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

The code pays both the `unsafe` audit cost (460 `unsafe {}` blocks, 133
`unsafe fn`, 433 SAFETY comments in non-test `kagari-runtime` code) and the
defense cost (723 `Result<_, Fault|GcError>` signatures) without collecting
what either alone should buy. *Mature comparison:* JVM and Wasmtime verify
once and hand later stages non-optional typed facts; unchecked fast paths
follow naturally.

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
- Host containment is a runtime graph walk (`check_parkable`, fresh `Vec` +
  `HashSet` per call, `RT/vm/host.rs:266-310`) instead of a static
  `MAY_CONTAIN_HOST` bit (§3.3 already proposes the bit).

### 5.3 Repeated-validation map (producer → consumer)

Every row names the guarantee, the re-check, and how often the re-check runs.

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
2. **The global scope counter** (`RT/vm/native/generic.rs:115-118`): a
   process-global `AtomicU64` CAS plus an ancestor-chain compare to prove what
   the `'scope` lifetime brand on `GenericValue`/`LaneId` already proves; the
   "identities exhausted" arm is unreachable. Every generic call and every
   `with_temp_scope` (sort, equality, Debug: 1–2 per element) touch this
   shared cache line.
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
8. **The seal is not trusted by its own consumers**: `Option` accessors
   (`BC/verify.rs:288-427`) force ≈70 assertions downstream; the types carry
   failure modes that cannot occur (cf. R1).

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
  `EX/updates.rs:129-142`), the second with no non-test reader beyond a budget
  charge. `DemandEnvelope` is a monotone union that grows with reload history
  (`EX/updates.rs:234-246`), unlike Erlang's two-generation bound.
- **JIT bridge structure.** Every vmctx helper wraps `catch_unwind`
  (`RT/vm/jit.rs:274-290`) although panics can only originate in the five Rust
  entry points — entry-level containment would suffice. `try_run_native`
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
  re-cloning (`RT/vm/parking.rs:145-172`).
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
| `PageHeader::slot_bit` divides by a runtime stride (48 is not a power of two) | Hardware division per traced edge | Power-of-two classes; shift/mask |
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
  park masks, budgeted and cancellation-aware. Only its output shape is wrong
  (R1).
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
- Panic containment in the JIT bridge is required (no unwind info for JIT
  frames), just misplaced at helper granularity.

### 5.9 Sequencing

Step 0 in §4.3 is deliberately ordered: type interning (R2) unblocks the
signature compares, token lookups and §5.3 row 12 without touching semantics;
the positive-fact seal (R1) then makes the §5.3 deletions mechanical; the
header sub-kind retires the side tables and the `slot_bit` division together.
The tier split (§4.3 Step 1) and the async yield path (§5.5) build on that
foundation and were previously blocked on exactly these representation
choices.
