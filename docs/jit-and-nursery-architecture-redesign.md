# JIT ABI, Universal Inlining, and Hybrid Moving Nursery Architecture Redesign

**Status:** Proposed master architecture redesign (`RS-A1`–`RS-A3`, `RS-B1`–`RS-B4`,
`RS-C0`–`RS-C4`, **v2 — two-way adversarial red-team hardened**), synthesized from a
four-way code-level autopsy at `9f9559c18` (measured AWFY baseline at `dda6749e2`,
macOS arm64, Cranelift 0.139.1, Zulu OpenJDK 17.0.7+7) and audited against live
Kagari runtime/compiler code and `cranelift-codegen-0.139.1` / `cranelift-frontend-0.139.1`.

This document defines the unified structural redesign required to close Kagari's
tail-latency and throughput gap to HotSpot C2/G1 on the full 14-case AWFY
scorecard (**NA07 target: `≤ 1.30×` overall geomean, every case `< 2.0×`;
NA09 target: `≤ 1.20×` overall**), while simplifying the JIT/runtime boundary
by retiring ~1,000+ lines of fragile local workarounds.

> [!NOTE]
> **Scope & Contracts:** This redesign preserves every observable Kagari
> semantic boundary — exact trap/effect ordering, cooperative cancellation,
> Host isolation and scoped-borrow safety, atomic hot reload with retained
> frames/closures/statics, and source-free `.kbc` verification. No portable
> Compact bytecode format change is required.

---

## 1. Executive Diagnosis & Measured Baseline

### 1.1 The 14-Case AWFY Baseline (`dda6749e2`, arm64 vs HotSpot 17)

Measured with `uv run python scripts/bench.py run awfy --full --engines jit,java-jit --overflow-checks on --runs 6 --warmups 30 --samples 11`
(see [native-runtime-workloads-plan.md](native-runtime-workloads-plan.md#post-gc-integration)
and [individual AWFY diagnoses](native-runtime-workloads-plan.md#individual-awfy-diagnoses)):

- **Suite geometric mean:** `1.738×` overall (`1.616×` micro, `1.979×` macro) —
  missing the `1.30×` overall target solely because **7 lagging cases** (`1.94×`
  to `5.84×`) dominate the tail, while the other 7 cases already run at
  `0.58×`–`1.47×`.

| Case | JIT (ms) | HotSpot (ms) | Paired Ratio | GC % | Gen. Code % | Primary Measured Bottleneck |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| **Storage** | 106.87 | 18.38 | **5.836×** | 18.0% | 31.7% | `repeat_ref` C helper (41.9%), 5.46M framed recursive calls, 186 GC pauses (4.88M traced slots) |
| **Havlak** | 153.93 | 31.10 | **4.985×** | 32.4% | 43.2% | 8/9 `for_each` un-inlined, ~50 ms GC (premature Old promotion + 256 KiB incremental storms), `new_buffer` (7.7%) |
| **JSON** | 137.84 | 55.85 | **2.467×** | 4.7% | 29.0% | **36.2% frame publication/return** + **25.4% Native `String.slice`** (240.8k misses → 583.1k publications + OS `malloc`) |
| **DeltaBlue** | 22.74 | 10.65 | **2.140×** | 24.2% | 66.6% | 3/4 `for_each` un-inlined (Projection `3.10×`), Old→Old write-barrier churn, `Method` heap churn |
| **Queens** | 23.12 | 11.25 | **2.066×** | 0.2% | 83.5% | Un-hoisted `ReadRoot` fields, no post-inline CSE, 1.14M framed recursive calls, 40k scalar-array `Effect`s |
| **CD** | 52.04 | 25.79 | **2.016×** | 4.4% | 78.9% | Un-inlined `tree_insert` (526.7k boxed `InsertResult`), 6.32M framed `recurse` calls, `Option<Ref> ==` bloat |
| **Bounce** | 21.20 | 10.96 | **1.938×** | 0.3% | 97.7% | Missing cross-merge S2LF / Split-If (15M heap reloads, `-18.5%` on `else if`), no DSE, checked overflow (`-11.2%`) |
| *List / Towers* | 25.7 / 25.8 | 17.5 / 17.6 | 1.47× | <1% | >95% | Framed recursive calls (`tak` / `move_disks`), `ReadRoot` reloads, leaf functions skipping `egraph` |
| *NBody* | 20.73 | 15.06 | 1.377× | 0% | 99% | MIR `Call` clears `val self.bodies`, no `AliasRegion`/`readonly`, un-hoisted `i_body` fields |
| *Permute / Mandelbrot / Sieve / Richards* | — | — | 1.13× / 1.02× / 0.94× / 0.58× | 0% | >99% | Already competitive or faster than HotSpot |

> [!IMPORTANT]
> **Overflow Policy Parity Note:** Kagari's `--release` script profile
> ([exports.rs](../crates/kagari/src/engine/source/exports.rs#L60-L69),
> [args.rs](../crates/kagari-cli/src/args.rs#L428)) already defaults to
> **wrapping** integer arithmetic (`overflow_checks = false`), matching Rust
> `--release` and Java's wrapping `int` arithmetic. However, the AWFY harness
> ([awfy.py](../benchmarks/tools/awfy.py#L51)) ran with `--overflow-checks on`,
> adding `-11.2%` on Bounce, `-4.6%` on Queens, and `-3.5%` on Storage. Even
> with `--overflow-checks off`, the structural gaps on Storage, Havlak, JSON,
> DeltaBlue, CD, and Queens remain `2.0×`–`5.6×` and require the architectural
> changes below.

---

## 2. Root-Cause Autopsy: Three Interlocking Walls + Five Local Leaks

Recent local optimizations (e.g., 4-word unrolling in `repeat_ref` at
`9f9559c18` yielding `-3.08%` on Storage; `JI4` empty-vector prefix peeling at
`dda6749e2` yielding `+0.01%` on Havlak and `+0.55%` on DeltaBlue) yielded
diminishing returns because they worked *around* **three structural walls**:

### Wall 1: Software Shadow Stack Without Native GC Stack Maps

Kagari's GC currently scans only the external shadow stack `Scratch.refs` and
materialized `Scratch.frames` ([vm/roots.rs](../crates/kagari-runtime/src/vm/roots.rs#L1-L140)),
with one Compact bytecode PC word per outer frame. Although Kagari already runs
on **Cranelift 0.139.1** (which provides native `UserStackMap` used by
Wasmtime), native stack maps are unused. This single choice creates three
cascading failures:

1. **All-or-Nothing Leaf-Only Inlining Collapse:**
   - Inlined reference locals are assigned `Home::Local` (Cranelift registers/vars
     with no slot in `JitBanks.roots`, [lower/roots.rs](../crates/kagari-codegen-cranelift/src/jit/compact/lower/roots.rs#L212-L218)).
   - Because `direct::publish` cannot reconstruct an inlined frame or trace
     `Home::Local` roots, [inline.rs](../crates/kagari-codegen/src/compact/graph/inline.rs#L189-L212)
     and [flow.rs](../crates/kagari-codegen/src/compact/graph/flow.rs#L298-L345)
     reject any inlining that leaves **any residual call** or **any
     `NativeEffect::Runtime` op** (which includes every heap allocation,
     `Buffer<Ref>::write`, `NewBuffer`, `StringSlice`, and `StaticRoot` at
     [exec/jit.rs](../crates/kagari-exec/src/jit.rs#L629-L642)).
   - Consequence: full expansion succeeds on only **1 of 9** Havlak `for_each`
     sites and **1 of 4** DeltaBlue sites (either blocked immediately by
     `Buffer<Ref>::write` or blowing past `growth = 256` / `depth = 4` because
     cold `grow()` cannot remain a residual call); CD's `tree_insert` cannot
     inline into `put`; JSON's `read()` cannot inline anywhere; and
     [inline.rs](../crates/kagari-codegen/src/compact/graph/inline.rs#L171)
     (`cost.reaches_cycle && body.banked()`) bans recursive self-inlining for
     **every method taking `self` or any reference** (blocking Storage and Queens).
2. **Heavy Shadow-Stack Call Tax on Every Framed / Recursive Call:**
   - [physical/call.rs](../crates/kagari-codegen/src/compact/physical/call.rs#L305-L345)
     forces *every* recursive cycle — even pure 0-alloc `Queens::place_queen` —
     into `FrameExposure::DuringCall`.
   - [physical/call.rs](../crates/kagari-codegen/src/compact/physical/call.rs#L128)
     sets `root_end = 0` for framed calls: **zero reference arguments pass in
     registers** (store to `Scratch.refs` in caller → immediate reload in callee).
   - Every recursive call in Storage executes **~11 memory stores + ~6 memory
     loads** ([lower/direct.rs](../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs#L844-L943)):
     eagerly zero-clearing 5 uninitialized child root slots (`27.3M` zero stores
     in Storage), storing PC words into `sites[depth]`, spilling/reloading the
     `pending` `StackSlot`, unconditional return-root stores (`publish_result`),
     4-lane packed capacity arithmetic, and consuming 4 fixed GP registers.
3. **Contagious `direct::publish` + Cascading `direct::finish` Unwind Storms:**
   - Any operation lacking a bespoke non-collecting `JitVmCtx` leaf calls
     [direct::publish](../crates/kagari-runtime/src/vm/jit/direct.rs#L34-L142),
     materializing all $D$ pending ancestor frames into `Scratch.frames` and
     zeroing `pending` via `reset_depth()`.
   - Zeroing `pending` is **one-way and contagious**: every ancestor up to the
     published root loses its fast return path and must unwind individually
     through C ABI [direct::finish](../crates/kagari-runtime/src/vm/jit/direct.rs#L180-L226)
     (`catch_unwind` + `retire_child` + `refresh_jit_banks` + `refresh_roots`).
   - In JSON, 240,800 multi-byte `String.slice` calls trigger **583,102
     publications + 583,102 `direct::finish` calls** (**36.2%** of total CPU),
     making a 2-byte ASCII slice at depth 4 **142× slower** than a 1-byte slice
     (`0.20 ms → 28.41 ms`).

### Wall 2: Non-Moving 2 MiB Segregated Bitmap Nursery + 1-Survival Immediate Tenuring

1. **`O(allocated_pages)` Minor Sweep Locks Nursery at 2 MiB:**
   - [heap.rs](../crates/kagari-runtime/src/heap.rs#L51) hardcodes
     `YOUNG_BUDGET = 2 MiB` (capped at `6 MiB` when promotion exceeds `1/3`,
     never adapting to heap size or pause headroom).
   - [page.rs](../crates/kagari-runtime/src/heap/page.rs#L155-L204) sweeps
     every touched 4 KiB page bitmap and calls OS `dealloc`/`alloc(4096)` on
     excess empty pages — making a large 32–300 MiB nursery pause-prohibitive
     (compare HotSpot G1's `O(live)` copying Eden, reaching 304 MiB on Storage
     for `0.71` pauses/run and `0.39 ms` GC vs Kagari's `186` pauses and
     `18.7 ms` GC = **48× slower GC**).
2. **1-Survival Promotion Causes Severe Nepotism (Storage) & Incremental Storms (Havlak):**
   - **Storage:** Every ~6 trees (2 MiB), Minor GC fires mid-tree and promotes
     half of Tree #k directly to **Old**. Tree #k finishes writing its second
     half into those Old ancestors (`dirty.parents`), then dies completely —
     **leaving dead Old ancestors in `dirty.parents`**. Six trees later, Minor GC
     traces those dead Old parents and resurrects/promotes the entire dead second
     half of Tree #k (`4,885,013` traced slots for 100% ephemeral trees!).
   - **Havlak:** Each pass allocates ~5 MiB of pass-scoped data (`> 2 MiB`
     nursery). ~32% prematurely promotes to Old, triggering repeated incremental
     Major GCs whose `STEP_BYTES = 256 KiB` ([collection.rs](../crates/kagari-runtime/src/heap/collection.rs#L102-L121))
     drives ~220k frame publications and whose `classes.freeze()` locks all
     partial pages behind `unswept` (`22,778` OS page attaches), making
     generational+incremental GC **+16.3% slower** than synchronous full GC on
     Havlak.
3. **7-Class Segregated Bitmaps Structurally Prevent Dynamic Inline TLAB Allocation:**
   - `SLOT_SIZES = [16, 32, 48, 64, 128, 256, 512]` (`> 512 B` goes to OS
     `malloc`/`free`, [page.rs](../crates/kagari-runtime/src/heap/page.rs#L17))
     cannot bump-allocate variable sizes inline. Storage's 4.096M leaf arrays
     must enter Rust `repeat_ref` (~89 insns/call, **41.9%** of Storage) while
     rounding 72–88 B arrays to 128 B (**79.7 MB / 23% pure padding**). Fixed
     inline allocation still falls out-of-line on the last bit of every 64-bit
     word (every 7–64 objects).
   - Write barriers ([physical/access.rs](../crates/kagari-codegen/src/compact/physical/access.rs#L471-L515))
     have no contiguous young address range to filter Old→Old writes (77% of
     Havlak, 61% of DeltaBlue).
4. **Unpacked 8-Byte Struct Scalars & 64-Bit References:**
   - Every struct scalar field occupies 8 bytes ([storage.rs](../crates/kagari-runtime/src/heap/storage.rs#L1175)),
     inflating Havlak's `SimpleLoop` to **128 B vs Java's 48 B (2.67×)** and
     `std::Vec::new()` to **3 objects / 80 B vs Java's 1 object / 24 B**.

### Wall 3: Dropped Cranelift Alias Metadata & Missing Post-Inlining SSA Pipeline

1. **All 5 `Area` Alias Classes Discarded in Cranelift:**
   - [physical/memory.rs](../crates/kagari-codegen/src/compact/physical/memory.rs#L12-L19)
     defines disjoint `Header`, `Field`, `Roots`, `Elements`, `Unaligned`
     (lowered to `!tbaa` in LLVM), but [lower/payload.rs](../crates/kagari-codegen-cranelift/src/jit/compact/lower/payload.rs#L40-L45)
     drops them all to untagged `MemFlagsData::trusted()` with zero `readonly`
     or `can_move` flags. Every array store clobbers every struct field and
     immutable array length load in Cranelift.
2. **Incomplete Post-Inlining Optimizer:**
   - [graph.rs](../crates/kagari-codegen/src/compact/graph.rs#L297-L305) runs
     only `expand()` then `memory()` — no post-inlining CSE/GVN, no cross-merge
     Store-to-Load Forwarding (Phi construction), no Split-If, and no DSE/store
     sinking (Bounce executes **15M redundant heap reloads** across `if/if`
     joins; rewriting to `else if` alone saved **-18.48%**).
   - JIT [memory.rs](../crates/kagari-codegen/src/compact/graph/memory.rs#L88-L96)
     and [memory/loops.rs](../crates/kagari-codegen/src/compact/graph/memory/loops.rs#L19-L30)
     ignore `Transfer::ReadRoot` completely and only hoist from loop headers
     (never loop bodies). MIR [memory.rs](../crates/kagari-mir/src/passes/memory.rs#L332-L335)
     wipes even immutable `val` fields on any `Call` (including `.len()` and
     `.sqrt()`).
   - Every inlined trap ([lower.rs](../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs#L885-L905))
     clones a full `terminal_failure` epilogue instead of jumping to a shared
     cold stub (Queens `place_queen` bloated `1,884 → 2,516 B`), and loop-free
     leaf bodies skip Cranelift's `egraph_pass` ([lower.rs](../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs#L255-L261)).
3. **Narrow Escape Analysis & Value Transport Gaps:**
   - `MakeClosure` with `roots != 0` sets `requires_host_check = true`
     ([managed.rs](../crates/kagari-bytecode/src/native/jit/managed.rs#L142-L151)),
     which [escape.rs](../crates/kagari-codegen/src/compact/graph/escape.rs#L34)
     refuses to scalar-replace even when 100% inlined (so Havlak's sole inlined
     `find_set` closure still heap-allocates).
   - [transport.rs](../crates/kagari-exec/src/layout/transport.rs#L111-L163)
     rejects `Bool` (via `integer_layout()`) and `Ref | Ref` enums from
     `GroupLayout`, forcing all 526,722 `InsertResult<K, V>` values in CD onto
     the heap.
   - `select()` ([inline.rs](../crates/kagari-codegen/src/compact/graph/inline.rs#L45-L78))
     does not trace `Op::Field { shape: Prefix }`, breaking nested closure
     forwarding (DeltaBlue `Variable::consumers`).

### Five High-ROI Low-Level Leaks (Fixable Immediately in Stage A)

1. **[NativeCtx::build_string](../crates/kagari-runtime/src/vm/native.rs#L945-L981) bypasses page allocation:** Every `>= 2` byte Native string (241,000 in JSON) calls OS `malloc`/`free` (`Block::new` + `GC_LARGE`), ignoring existing [GcHeap::build_string](../crates/kagari-runtime/src/heap/strings.rs#L27-L57); `short_slice` ([text.rs](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/text.rs#L226-L232)) caps at `width <= 1`. (Migrating `build_string` must split-borrow `(&GcHeap, &[GcSlot])`, check cancellation before slot commit, root the returned string across `materialize_native_output`/`native_option_ref`, and keep `page_string_class`'s bounded-quota guard.)
2. **`ArrayRepeatScalar` & `ConstructorKind::ScalarArray` bypass inline/leaf allocation 100%:** [lower.rs](../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs#L613-L630) and [compiled.rs](../crates/kagari-runtime/src/code/compiled.rs#L647-L654) route all 40,000 Queens arrays and 16,400 JSON object tables to `native_effect → direct::publish`, even though [GcHeap::try_array](../crates/kagari-runtime/src/heap/arrays.rs#L126-L138) already supports `RepeatScalar`.
3. **[reserve_existing](../crates/kagari-runtime/src/heap.rs#L431-L445) refuses non-collecting page attachment** when a class's active word empties within ceiling (while `class.unswept == 0`), and audited non-panicking leaves (`try_reserve`, `try_array`, `try_new_buffer`, `try_slice`) wrap every call in redundant `catch_unwind`. (`renew_leaf` MUST stay in Stage A to re-derive `banks.heap` provenance under Rust Stacked/Tree Borrows until Stage C retires `banks.heap`.)
4. **[PageHeader::slot_bit](../crates/kagari-runtime/src/heap/page.rs#L72-L80) executes a runtime hardware integer division** (`data / stride`) inside the innermost GC mark loop.
5. **`Option<String>` is heap-boxed (16 B)** because [verify/layout.rs](../crates/kagari-bytecode/src/verify/layout.rs#L85-L92) omits `BuiltinType::String` from `EnumStorage::Direct`, and **`Option<Ref> == Some(x)`** emits multi-block structural equality ([equality.rs](../crates/kagari-compiler/src/source/lower/expr/equality.rs#L248-L288)) instead of a single raw pointer compare in `kagari-codegen` when linked as 64-bit `EnumStorage::Direct` with `RefEq`.

### Separate Accounting: Unavoidable Semantic Costs & Benchmark-Port Disparities

- **64-bit pointers vs Java CompressedOops:** Disabling `-XX:-UseCompressedOops`
  alone slows Java Storage from `18.49 → 42.52 ms` (`2.3×`). Kagari keeps full
  64-bit pointers (compressed pointers stay out of scope), carrying an honest
  `~1.20×`–`1.45×` memory-bandwidth residual on pure pointer-tree microbenchmarks.
- **AWFY port disparities (tracked separately from compiler work):**
  - [som/vector.kgr](../benchmarks/suites/awfy/som/vector.kgr#L12-L14) eagerly
    calls `Buffer::new(0)` (Java leaves `storage = null`), creating `986,811`
    extra empty `Buffer` objects in Havlak (`-5.60%` when deferred).
  - [havlak.kgr](../benchmarks/suites/awfy/macro/havlak.kgr#L211-L238) allocates
    fresh arrays every pass and indexes `UnionFindNode.parent: i32` through
    `Buffer::read` (Java reuses arrays across passes and uses a direct `parent`
    reference).
  - [deltablue.kgr](../benchmarks/suites/awfy/macro/deltablue.kgr#L137-L147)
    routes constraint endpoint registration through a closure (`variables`),
    whereas Java `ScaleConstraint` calls `addConstraint` directly.

---

## 3. Target Architecture Overview

### 3.1 Old Interlocked Model vs. New Three-Layer Orthogonal Architecture

```mermaid
flowchart TB
    subgraph OLD["Old Architecture: Three Interlocking Walls"]
        direction TB
        O1["Shadow Stack Scratch.refs + 1 PC/Frame<br/>Couples GC Scanning, Frame Materialization, and Inlining"]
        O2["All-or-Nothing Leaf-Only Inliner<br/>Bans Residual Calls, Runtime Ops, and Banked Recursion"]
        O3["Non-Moving 2 MiB Bitmap Nursery<br/>No Dynamic TLAB / 1-Survival Immediate Promotion"]
        O4["Dropped Cranelift Area Aliasing + No Post-Inline CSE/S2LF"]

        O1 -->|"No inlined frame recovery"| O2
        O1 -->|"direct::publish + cascading direct::finish"| O5["JSON 61.6% pub+malloc / Storage 11 stores per call"]
        O3 -->|"C helper allocs + 186 Minors + nepotism"| O6["Storage 5.84x / Havlak 4.99x"]
        O2 --> O6
        O4 -->|"15M reloads + 10x bounds checks"| O7["Bounce 1.94x / Queens 2.07x"]
    end

    subgraph NEW["Target Architecture: Three Orthogonal Layers"]
        direction TB
        N1["Layer 1: Native Register ABI + Cranelift UserStackMap<br/>Register Ref Args / Single SP Stack Guard / FP-Chain Walker"]
        N2["Layer 2: Universal Inliner + Post-Inline SSA + AliasRegion<br/>Residual Calls + 2-Level Recursion + ReadRoot LICM + S2LF/Split-If"]
        N3["Layer 3: Hybrid Moving TLAB Nursery + Non-Moving Old<br/>5-Insn Inline TLAB + Survivor Aging + 2-Insn Write Barrier + Packed Structs"]

        N2 --> N1
        N1 -->|"Cold GC stub scans native stack in place<br/>Zero CallFrame materialization"| N3
        N3 -->|"Contiguous nursery range enables<br/>TLAB bump alloc and 2-insn barrier filter"| N1
    end
```

### 3.2 Primary-Source Precedents

| Reference Runtime | Mechanism Adopted | Kagari Boundary Adaptation |
| --- | --- | --- |
| **Wasmtime / Cranelift 0.139** (`user_stack_maps.rs`, `machinst/abi.rs`, `traphandlers/backtrace.rs`) | `UserStackMap` on GC-capable calls, `preserve_frame_pointers = true`, `Function::stack_limit`, Cranelift exit trampolines for FP-chain walking across nested Host reentry | Same Cranelift 0.139 already in `Cargo.lock`; `UserStackMap` is producer-managed (no `regalloc2` auto-reload), so Kagari emits explicit cold-only `stack_store` / `stack_load` + SSA Phis around GC-capable calls, keeping hot loops in registers while updating slots in place for moving GC. |
| **OpenJDK HotSpot C2 / G1** (`buildOopMap.cpp`, `output.cpp`, `macro.cpp`, `g1BarrierSetC2.cpp`) | Separate GC OopMaps from cold `ScopeDesc` trap/backtrace metadata; inline TLAB bump allocation for fixed & dynamic arrays; multi-cycle Survivor aging; 2-level recursive inlining | No speculative deoptimization or class hierarchy analysis needed; Kagari keeps static closed types and preserves explicit reload boundaries. |
| **Go 1.23 / 1.24** (`stkframe.go`, `stack.go`, `mbarrier.go`) | Lightweight `SP < stack_limit` check decoupled from GC maps; register-based internal ABI; natural-alignment struct packing | Single-threaded actor model eliminates stop-the-world thread preemption complexity; cooperative cancellation remains an explicit poll. |

---

## 4. Detailed Subsystem Designs

### 4.1 Subsystem A: Hybrid Moving TLAB Nursery + Non-Moving Old Generation

#### Memory Topology & Promotion Lifecycle

```mermaid
flowchart LR
    subgraph NURSERY["Contiguous Young Nursery: nursery_base .. nursery_base + nursery_size"]
        direction LR
        EDEN["Eden Space (16-64 MiB Adaptive)<br/>Inline Bump-Pointer TLAB<br/>top --> end"]
        FROM["From-Survivor (2-8 MiB)<br/>Object age = 1 .. K-1"]
        TO["To-Survivor (2-8 MiB)<br/>Cheney Evacuation Target"]
        EDEN -->|"Minor GC: Copy live only O(live)<br/>Reset Eden top in O(1)"| TO
        FROM -->|"age + 1 < K"| TO
        TO -.->|"Flip Roles"| FROM
    end

    subgraph OLD["Non-Moving Old Generation (Existing 4 KiB Pages + Large Blocks)"]
        PAGES["Non-Moving Segregated Pages<br/>Existing Incremental Tri-Color Mark-Sweep"]
        DIRECT["Pre-Tenured Direct Allocations<br/>Large > 8 KiB / Static Literals / Pinned NativePayload"]
    end

    FROM -->|"age >= K (default K=3)<br/>or To-Survivor Full --> Promote"| PAGES
    OLD -->|"Remembered Set / Dirty Cards<br/>Recorded ONLY when child in Nursery"| NURSERY
```

#### Heap Geometry, Alignment & Pacing Rules
- **Lazy, Adaptive Contiguous Nursery Reservation:** Each actor reserves its
  contiguous young region `[nursery_base, nursery_base + nursery_size)` lazily
  on first young-eligible allocation, starting small (**256 KiB** Eden + 2×64 KiB
  Survivors so multi-actor workloads with 1,000 idle/small actors do not reserve
  20 GiB RSS) and growing adaptively up to **16–64 MiB** Eden (2–8 MiB
  Survivors) based on allocation rate and Minor GC pause target (`< 2 ms`
  target), strictly bounded by explicit Host `max_heap_bytes`.
- **Small-Quota & 32-Bit Old-Only Bypass:** Actors with `max_live_bytes < 64 KiB`
  (covering exact byte-quota tests such as `with_limit(0/16/32/128/512)`) and
  32-bit targets bypass the moving nursery and allocate directly in the existing
  non-moving Old generation (`tlab_top = tlab_end = 0`, `barrier_base = 1`,
  `barrier_size = usize::MAX - 1`).
- **2 GiB Offset Exclusion for `GcSlot::inline_enum` & Overflow Headroom:**
  Every `GcSlot::inline_enum(tag, Some(bits))` encodes `(bits << 31) | (tag << 2)
  | 0b11` ([kagari-exec/src/heap.rs](../crates/kagari-exec/src/heap.rs#L38-L43)),
  so bits `18..30` are always `0` (`word & 0x7FFF_FFFF <= 0x3_FFFF = 256 KiB - 1`).
  Place `[nursery_base, nursery_base + nursery_size)` strictly inside
  `(K * 2 GiB + 256 KiB, (K + 1) * 2 GiB)` (simply offset past the first 256 KiB
  of any 2 GiB virtual boundary, with `nursery_base + nursery_size <= usize::MAX
  - 8192`). This makes collision between any `inline_enum` immediate and the
  unsigned range check `(child - nursery_base) < nursery_size` **mathematically
  impossible**, and guarantees `tlab_top + bytes` cannot wrap `usize::MAX`.
- **8-Byte Alignment Invariant:** Although `ObjHeader` has `align_of == 4`,
  every 64-bit TLAB, Survivor, and Old allocation enforces **≥ 8-byte alignment**
  (and `PRODUCT_DATA = 16` preserves 8-byte alignment for `ProductArray`). This
  guarantees UB-free BX01 `&[f64]` / `&[i64]` slices and ensures low-3-bit-zero
  forwarding pointers.
- **Exact Quota Clamping, `live_bytes` Sync & `gc-stress` Compatibility:**
  - TLAB slices of **64–256 KiB** are handed out to `vmctx.tlab_top` /
    `vmctx.tlab_end`, clamped to `tlab_end = tlab_top + min(slice, eden_rem,
    quota_rem)`.
  - Whenever `stress_active() || dirty.full_required || quarantined ||
    fail_object_allocation`, clamp **`tlab_end = tlab_top` (0-byte TLAB)** so
    every allocation enters the slow path and honors `gc-stress` and failpoints.
  - Every Rust heap entry (`admit_bytes`, large alloc, GC poll, `live_bytes`
    query) flushes uncommitted TLAB bytes first (`live_bytes += tlab_top -
    tlab_start; tlab_start = tlab_top`), eliminating stale-quota overshoot.
  - Charge a consistent logical `align8(size)` against user `max_live_bytes`
    across Eden, Survivor, and Old promotion (absorbing segregated Old-page
    size-class padding outside user quota) so Cheney promotion can never fail a
    tight `max_live_bytes` limit mid-evacuation.
- **Pre-Tenured Non-Moving Old Allocations:** The following allocate directly
  in the existing non-moving Old generation and never move:
  1. Large objects `> TLAB_MAX (8 KiB)` (including large BX01 arrays such as
     Retro-NES 245 KB and UI 680 KB buffers).
  2. Interned static string literals ([heap/strings.rs](../crates/kagari-runtime/src/heap/strings.rs#L17-L57)).
  3. **All `ObjKind::Native` objects** (both drop-free and drop-bearing — avoids
     over-aligned `#[repr(align(32))]` payloads and missing size/align fields in
     `NativeVTable`, and guarantees BX01 `m.method` receivers are physically
     disjoint from script `[T]` arrays).
  4. **All `ObjKind::Future` objects** (avoids `clear_future_captures` shrinking
     an Eden/From object's apparent size in place and breaking linear walks).

#### `ObjHeader.gc_color` 8-Bit Layout & Forwarding Contract

All 8 bits of `ObjHeader.gc_color: u8` ([heap/storage.rs](../crates/kagari-runtime/src/heap/storage.rs#L34-L40),
[kagari-exec/src/heap.rs](../crates/kagari-exec/src/heap.rs#L23-L33)) are
occupied today (`b0=REMEMBERED, b1=BARRIER, b2=LARGE, b3=IMMORTAL, b4=TUPLE,
b5=STRUCT, b6=SHARED_CLOSURE, b7=GC_MARKED`). Because every `> 8 KiB` object
pre-tenures in Old (`OLD | LARGE`), **no Young object ever has `OLD` (`b0 | b1`),
`LARGE` (`b2`), `IMMORTAL` (`b3`), or `GC_MARKED` (`b7`)**. Gating `LARGE` and
`GC_MARKED` checks on `flags & OLD != 0` frees **`b2` and `b7` as a 2-bit
Survivor `age` counter (`0..=3`, supporting `K <= 4`)** on Young objects while
preserving `b3 (IMMORTAL)` untouched for mutation checks (`InvalidSlot`,
`arm64/segment.s` `READONLY = IMMORTAL | TUPLE`) and keeping `b0 == 0` on every
live Young object:

| Object State | `b0` | `b1` | `b2` | `b3` | `b4..b6` | `b7` | Semantics |
| --- | :---: | :---: | :---: | :---: | :---: | :---: | --- |
| **Live Young** (Eden / Survivor) | `0` | `0` | `age[0]` | `0` | `TUPLE`/`STRUCT`/`SHARED_CLOSURE` | `age[1]` | `flags & OLD == 0`; `age = ((b7>>6) \| (b2>>2))` in `0..=3`; write barrier skips (`BARRIER == 0`). |
| **Forwarded Young** (mid-Cheney only) | `1` | *(64-bit aligned `new_addr \| 1` across bytes `0..8`)* | — | — | — | — | Whole 8-byte `ObjHeader` overwritten with `(new_addr \| 1)` **strictly AFTER** copying intact header+payload to `To-Survivor`/Old. |
| **Old Page Object** | `REMEMBERED` | `BARRIER` | `0` | `0` | semantic flags | `GC_MARKED` | `flags & OLD != 0`; `LARGE == 0`; non-moving 4 KiB page. |
| **Old Large Block** (`> 8 KiB`) | `REMEMBERED` | `BARRIER` | `1 (LARGE)` | `0` | semantic flags | `GC_MARKED` | `flags & OLD != 0`; `LARGE == 1`; appended card table on `ArrayKind::Ref`. |
| **Immortal Literal** | `0` | `0` | `0` | `1 (IMMORTAL)` | semantic flags | `0` | Static read-only literal outside nursery. |

*(Alternative if `K > 4` is ever needed: partition `To-Survivor` by an `age1_end`
address watermark requiring 0 age bits in `ObjHeader`.)*

#### Cheney Copying Minor GC (`O(live)`) & Incremental Major GC Interlocking

1. **Infallible Pre-Reservation (Before Moving Any Byte):** Unlike the current
   non-moving collector's `MarkCycle::drop` rollback, Cheney overwrites
   `ObjHeader`s and updates roots in place. Before moving any byte, Minor GC
   pre-reserves:
   - `Retirement` buffers and `WeakTable` re-key headroom (`entries.try_reserve(young.len())` + `next_young: Vec<GcSlot>` for `CallableTable.untagged`, `FutureTable`, and `StructureOrigins`);
   - `dirty.parents` and (during `Phase::Mark`) `mark.work.gray` slack;
   - Old-generation promotion reserve pages/blocks (worst-case promotable Survivor
     bytes).
   If pre-reservation fails (OS OOM / `fail_mark_growth` / `fail_retirement`),
   abort cleanly *before* mutating any nursery byte and fall back to a
   non-moving Full GC or surface `GcError::AllocationFailure`. If a hostile
   `NativePayload::trace_mut` panics mid-evacuation, quarantine the heap
   immediately (`self.quarantined = true`).
2. **Freeze TLAB & Evacuate Roots (`&mut [GcSlot]`):** Flush `eden_top =
   vmctx.tlab_top`, reset `to_top = to_start`. Walk every root slot mutably
   (native stack slots, VM `Scratch.refs`, `handles`, `scoped`, `guards`,
   `static_roots`, remembered Old parents/cards, Old `NativePayload`s via
   `NativeEdge(Cell<GcSlot>)` / `trace_mut`). For any `GcPtr` in `[nursery_base,
   nursery_base + nursery_size)`:
   - If `(header_word & 1) != 0`, replace root with `header_word & !1`.
   - Else choose destination: `To-Survivor` (with `age + 1`) if `age + 1 <
     effective_K` and `To-Survivor` has room; otherwise promote to non-moving
     Old (clearing `age`, setting `OLD` / `BARRIER`, and **marking BLACK** if
     `Phase::Mark` is active).
   - **Copy intact header + payload FIRST**, **THEN** overwrite the old 8-byte
     `ObjHeader` with `(new_addr | 1)`, and update the root slot to `new_addr`.
3. **Cheney Breadth-First Scan & Tri-Color Bridge:**
   - Scan `To-Survivor` (`scan_ptr < to_top`) and the promoted-object scan list
     to evacuate transitive young descendants and update interior ref slots.
   - **During `Phase::Mark`:** Whenever a scanned `To-Survivor` or newly
     promoted object references a **white Old** object, push that Old target
     onto `mark.work.gray` (preserving tri-color soundness across interleaved
     Minors).
4. **Incremental Major GC `Stop::Remark` Survivor Flush (`effective_K = 0`):**
   - At `Stop::Remark` (once per Major cycle), run Minor evacuation with
     **`effective_K = 0`**, force-promoting all live Eden/Survivor objects to
     non-moving Old (allocated **BLACK**, marking referenced `CallableTable` /
     `LoadedLiterals`, and pushing white Old targets to `mark.work.gray`).
   - This preserves the exact `0 young objects / dirty.parents.is_empty()`
     precondition required by `Stop::Finish`, `Phase::Sweep`, `CallableTable::prune(Full)`,
     `LoadedLiterals::sweep()`, and `WeakTable::prune(Full)` — eliminating all
     four multi-age Survivor vs. incremental Sweep hazards (freed Survivor
     closures/literals, `GcPtr::is_marked` crashing on Survivor addresses, and
     dead frozen Old parents remaining in `dirty.parents`).
5. **Weak Tables & Remembered-Set Retention:**
   - Re-key forwarded `WeakTable` entries (tolerating already-claimed `Future`s
     whose `remove(&old)` returns `None`), evict unforwarded young keys, and
     retain keys whose new address lies in `To-Survivor` inside `next_young`.
   - After ordinary Minors (when `To-Survivor` is non-empty), retain in
     `dirty.parents` — and retain dirty per-card bytes on Old large arrays —
     **only** those Old parents/cards still holding a `To-Survivor` reference;
     clear all others (eliminating Storage nepotism while never losing live
     Old→Survivor edges).
6. **Flip & Reset `O(1)`:** Flip `From`/`To` Survivor roles, reset `eden_top =
   eden_start` in **`O(1)`**, and issue a fresh clamped TLAB to `vmctx`.

#### Natural-Alignment Struct Scalar Packing & BX03 / Consumer Contract (`RS-C3`)
- **Zero-Syntax `value struct` Parity (BX03 / AOT / Hot-Reload Safe):**
  - Pack **`value struct`s in declaration order with natural alignment**, matching
    existing `Product::product_layout` ([product.rs](../crates/kagari-exec/src/layout/storage/product.rs#L58-L99))
    byte-for-byte. This guarantees 100% deterministic parity across BX03
    layout-checked host records ([host-bulk-data-exchange-design.md](host-bulk-data-exchange-design.md)),
    offline LLVM AOT, standalone `.kbc`, and hot-reload compatibility
    ([patch/scope.rs](../crates/kagari-bytecode/src/patch/scope.rs#L326)) with
    **zero `#[repr(C)]` syntax or wire format change**.
  - Apply descending-alignment scalar reordering (`8B → 4B → 2B → 1B`) **only
    to ordinary reference `struct`s** (such as Havlak's `SimpleLoop`, which
    shrinks from `8 + 32 + 32 = 72 B` rounded to **128 B** down to `8 + 32 + 13
    = 53 B` → **56 B**, `-56.3%` bytes with zero size-class rounding in TLAB).
- **Self-Describing Header Sizing for Cheney:** Change `FieldCounts(aux)`
  ([heap/storage.rs](../crates/kagari-runtime/src/heap/storage.rs#L133-L152))
  from `(refs: u16, scalar_count: u16)` to **`(refs: u16, scalar_bytes: u16)`**
  (and `TailHeader.scalar_bytes: u32`) so Cheney computes exact object byte
  length `align8(header + refs * 8 + scalar_bytes)` from the header alone.
- **Single Authoritative `StructScalarLayout` Across All 8 Consumers:** Derive
  `(byte_offset, ArrayKind / width / signedness, total_scalar_bytes)` solely
  from verified `StructLayout` + `StorageLayouts` and migrate all 8 consumers
  together:
  1. `kagari-exec` (`FieldLayout` / `AllocationLayout` in `kagari-exec/src/jit.rs`);
  2. `kagari-runtime` `heap/storage.rs` & `heap/structure_origins.rs`;
  3. **ARM64 asm interpreter** (`vm/dispatch/arm64/segment.s:425-445, 488-498`, currently hardcoding `lsl #3` 8-byte loads and `aux >> 16` word counts);
  4. VM Rust interpreter (`vm/aggregate.rs`, `code/aggregate.rs` `PreparedInstruction` width + sign-extension metadata for `i8`/`i16`/`i32`);
  5. Inline `value struct` / `WideEnum` / `GroupLayout::Product` / `ProductArray` boxing (`vm/aggregate/wide.rs`, `vm/aggregate/value.rs`, `vm/frame/value.rs`);
  6. Reflection (`code/reflection.rs`, `vm/aggregate.rs`);
  7. DTO (`vm/dto.rs`);
  8. Cranelift JIT & LLVM AOT (`physical/access.rs`, `lower/allocation.rs`).

#### Complete Moving-Nursery Root Ownership Contract (Requires Pre-`RS-C1` Migration `RS-C0`)

Every holder of `GcPtr` or `GcSlot` in `kagari-runtime` must be updated in place
during Minor GC — **no Rust local or parked async struct may cache a raw
`GcSlot` across any GC poll (`poll_heap`/`poll_tail`) or suspension point**:

| Root Owner (`crates/kagari-runtime/src/`) | Nursery Action on Minor GC |
| --- | --- |
| Native JIT stack frames (`UserStackMap` slots) | Walked via FP-chain (`exit_fp → entry_fp`, `SP = FP - frame_size`); live stack slots updated in place; explicit cold-path `stack_load` reloads updated pointers into SSA Phis. |
| VM interpreter frames (`vm/scratch.rs:refs`) | Passed as `&mut [GcSlot]` and updated in place (retiring dead slots first via `CallFrame::retire`). |
| Host, SDK, guard & static roots (`heap.rs`: `handles`, `scoped`, `guards`, `static_roots`) | Updated in place; Rust callers hold opaque index handles (`EntryValue`, `NativeRoot<T>`, `Root`), never raw `GcSlot`s across polls. |
| Async parked/pending structs (`vm/parking.rs` `ParkedChain`, `vm/driver.rs` `ColdFuture`, `join/owned.rs` `ColdPair`, `vm/futures.rs` `PendingAwait`) | **`RS-C0` Prerequisite:** Remove all cached raw `GcSlot` fields; always resolve live slots from `heap.root_slot(&root)` / `heap.refs(heap.root_slot(_refs))` on restore/resume. |
| Rust helpers spanning `poll_heap`/`poll_tail` (`vm/arrays.rs`, `strings.rs`, `aggregate/value.rs`, `wide.rs`, `interfaces.rs`, `closures.rs`, `dto.rs`, `native.rs`, `driver/script.rs`, `join/owned.rs`) | **`RS-C0` Prerequisite:** Carry frame indices, `&Root`, or scoped-root indices across every poll and re-read `GcSlot` *after* the poll (matching `vm/native/host.rs:242-244`). |
| Remembered set (`heap/barrier.rs`: `dirty.parents` / large-array cards) & Old `NativePayload`s (`NativeEdge`) | Scanned and updated in place (`NativeEdge(Cell<GcSlot>)` / `trace_mut`); entries/cards retaining no `To-Survivor` pointers are dropped after ordinary Minors (and cleared completely at `Stop::Remark`). |
| `WeakTable` (`CallableTable.untagged`, `FutureTable`, `StructureOrigins`) | Pre-reserved before Cheney; forwarded keys re-keyed, `To-Survivor` keys retained in `next_young`, unforwarded young keys evicted. |
| `NativeLoanFn` (`SharedReceiver`/`MutableReceiver`) & BX01 array borrows (`m.func`/`m.method`, `Runtime::array_slice*`) | Cannot allocate or trigger GC while loans are active ([callback.rs](../crates/kagari-runtime/src/native/binding/callback.rs#L342-L358) decodes owned args before lending slices and drops loans before output allocation/reentry; `Runtime::array_slice*` holds `&self`/`&mut self`). 8 B alignment guarantees UB-free slices for all 10 numeric types. |
| Large `> 8 KiB`, string literals (`strings.rs:leaves`), **all `ObjKind::Native`**, **all `ObjKind::Future`** | Pre-tenured directly in non-moving Old generation — never moved. |

---

### 4.2 Subsystem B: Native Register ABI + Cranelift `UserStackMap` + Cold `ScopeDesc`

#### Execution, Safepoint, and Trap Flow

```mermaid
flowchart TD
    CALL["Script Call f(self, a, b)"] -->|"Scalar + Ref Args in CPU Registers<br/>0 Shadow-Stack Stores / 0 Local Zero-Clears"| PROLOG["Callee Prologue<br/>Cranelift Function::stack_limit Check<br/>(SP - frame_size < vmctx.stack_limit)"]
    PROLOG --> HOT["Hot Path Execution in Registers"]

    HOT -->|"99.9% TLAB Hit<br/>5 Inline Instructions, No Call, No Safepoint"| HOT
    HOT -->|"0.1% TLAB Exhausted or Large > 8 KiB<br/>Cold Block: stack_store Live Refs"| STUB["Cranelift Exit Trampoline -> Rust Slow Stub<br/>1. Capture FP & return PC into EntryAnchor<br/>2. Refill TLAB or Run Moving Minor / Major GC"]

    STUB -->|"GC Triggered"| WALK["Native FP-Chain Stack Walker<br/>Walk EntryAnchors (SP = FP - frame_size)<br/>Binary-Search Code-Range Registry -> StackMapTable<br/>Update Live Native Stack Slots In Place"]
    WALK --> RESUME["Cold Block: Non-readonly stack_load -> SSA Phi<br/>Merge Updated Refs With Hot Path<br/>Zero CallFrame Materialization / Zero direct::finish"]
    STUB -->|"Refill Without GC"| RESUME

    HOT -->|"Cold Trap / Bounds / Overflow / Cancel"| TRAP["Shared Cold Trap Stub -> Exit Trampoline<br/>Interleave EntryAnchors + Scratch.frames<br/>Reconstruct Exact Logical + Inlined Stack Trace"]
```

#### Key ABI & Runtime Contracts
1. **Register-Based Calling Convention:**
   - Pin 1 register for `vmctx` (holding `tlab_top`, `tlab_end`, `barrier_base`,
     `barrier_size`, `stack_limit`, `cancel_flag`, `exit_anchor_top`,
     `bindings`, and cold stub pointers).
   - Pass both scalar **and** reference parameters in standard native GP/FP
     argument registers; return scalar or reference results in standard return
     registers.
   - Completely eliminate `Scratch.refs` argument staging, `clear_words` eager
     local zero-filling, `JitBanks.sites` PC recording, `pending` `StackSlot`
     spills/reloads, and `complete_child` `terminal` return branches.
2. **Decoupled Stack-Overflow Guard (`max_stack_bytes` + OS Guard Safety):**
   - Use Cranelift 0.139's built-in `Function::stack_limit` +
     `stack_limit_handler` (`machinst/abi.rs:2440-2485`), which checks
     `SP - total_stacksize < vmctx.stack_limit` **before** subtracting `SP` and
     **before** `probestack` (so large frames cannot overshoot Windows guard
     pages).
   - Compute `vmctx.stack_limit = max(os_limit + margin, entry_sp -
     remaining_max_stack_bytes)` on JIT entry so `RuntimeLimits::max_stack_bytes`
     remains strictly enforced and the cold handler distinguishes
     `Fault::StackOverflow` vs. `Fault::NativeStackOverflow`.
3. **Producer-Managed Cranelift 0.139.1 `UserStackMap` (No `SafepointSpiller`):**
   - Enable `preserve_frame_pointers = true` in `host_isa`
     ([kagari-codegen-cranelift/src/lib.rs](../crates/kagari-codegen-cranelift/src/lib.rs#L133-L163)),
     retaining inline stack probes (`enable_probestack`, `probestack_strategy =
     inline`) for Windows x64 MSVC guard pages, and explicitly disable
     `sign_return_address` (or strip arm64e PAC bits before PC lookup).
   - **Critical Cranelift 0.139.1 Contract:** `UserStackMap` does **not**
     auto-spill or auto-reload via `regalloc2` (`user_stack_maps.rs:11-30`), and
     `cranelift-frontend`'s `SafepointSpiller` (`declare_var_needs_stack_map`)
     rewrites *every* use of a variable live across *any* call (including a 0.1%
     cold TLAB refill or `f64::sin`) into a `StackSlot` load — destroying hot
     loops. Therefore Kagari MUST **not** use `SafepointSpiller`. Instead:
     - Keep all live references in SSA registers across hot blocks and across
       non-collecting calls (`f64::sin`, `memcpy`, write barrier, Fast Native
       Leaf — zero stack maps, zero spills).
     - Around GC-capable calls *only* (cold TLAB refill/alloc stub, script
       calls, full Runtime calls), explicitly emit `stack_store` →
       `dfg.append_user_stack_map_entry` → **non-`readonly`, non-`can_move`
       `stack_load`**, merging hot-path and reloaded cold-path references at the
       join block via SSA block parameters (Phis).
   - Emit two immutable per-batch cold tables indexed via a shared sorted
     **code-range registry** (`[code_start, code_end) → BatchTables`), enabling
     `O(log N)` lookup across multiple Tiered JIT batches and cross-generation
     hot-reload images:
     - **`StackMapTable`**: sorted `(code_offset: u32, frame_size: u32,
       sp_offset_bitmap)` where `frame_size = frame_layout.active_size() ==
       sp_to_fp()` (asserting `dynamic_stack_slots.is_empty()`). Recover each
       frame's SP directly via **`SP_frame = FP_frame - frame_size`** (immune to
       `CallConv::Tail` and Windows x64 shadow-space layout).
     - **`ScopeDescTable`**: sorted `(code_offset: u32, lease_id: u32,
       logical_func_id, bytecode_pc, parent_inline_scope_idx,
       tail_elided_slot_opt)` for exact backtrace, fault-PC, and
       `ErrorFrame::tail_calls_elided` reconstruction across arbitrary inlining
       depth (0 bytes touched on the happy path).
4. **Cranelift Exit Trampoline, Mixed VM↔JIT Interleaving, `GuardScope` & Hot Reload:**
   - **Cranelift-Compiled Exit Trampoline:** Because Windows x64 MSVC and
     release Linux x64 Rust `extern "C"` functions omit standard `[fp]=prev_fp`
     chains, every JIT → Rust GC/Runtime/Trap call routes through a tiny
     **Cranelift-compiled exit trampoline** (non-tail CC,
     `preserve_frame_pointers = true`, `setup_area_size = 16`,
     `incoming_args_diff = 0`) that writes `get_frame_pointer()`,
     `get_return_address()`, and current `vm_frame_depth` into a stack-allocated
     `EntryAnchor`, calls Rust `extern "C"`, and restores `vmctx.exit_anchor_top`
     unconditionally on return (plus RAII guard on Rust-side unwind/trap).
   - **Mixed VM ↔ JIT Backtraces:** `capture_backtrace()` and
     `NativeCtx::script_failure()` merge `EntryAnchor` segments and
     `Scratch.frames` in exact causal order using each anchor's `vm_frame_depth`.
   - **`GuardScope` (`kagari-alloc::buffer::Guard`) Safety:** Key `GuardScope`
     by native frame identity `(anchor_id, fp, inline_depth)` instead of
     `scratch.frames.len() + pending`, release all guards with `fp <=
     unwinding_fp` on trap/exit, and move guard root storage out of LIFO
     `heap.scoped` into a dedicated `guards` root table scanned/updated by GC.
   - **Per-Actor `set_jit_exclusions`:** Because `PagedTable` (`Exports`) is
     shared across sibling actors, an actor with non-empty exclusions nulls
     `vmctx.bindings` / forces `general` entry so direct `PagedTable` calls
     never bypass per-actor exclusions.
   - **Hot Reload Dual-Entry, Transitive `assumptions` & Code-Lease Liveness:**
     - Preserve dual compilation (`current` with cross-function inlining +
       un-inlined `general` routing ordinary calls via `PagedTable`/Runtime,
       [compact.rs](../crates/kagari-codegen-cranelift/src/jit/compact.rs#L106-L143))
       so retained v1 closures, active frames, and unread v1 static initializers
       strictly select v2 for ordinary inner calls after publication
       ([module-activation.md](spec/module-activation.md#live-installations-and-call-selection)).
     - Record every transitively inlined callee (including `Prefix`-forwarded
       closures) in `JitEntry::assumptions` so `Tiered::invalidate` drops
       invalidated callers to `general`. Keep `allows_retained_current`
       restricted to lease-neutral scopes OR carry per-scope `lease_id` in
       `ScopeDescTable` and explicit `CodeLease` provenance on inlined
       literal/closure ops.
     - Prevent executing-code UAF during Major GC by keeping closure receivers
       rooted in caller/callee `UserStackMap` across the call (and pinning any
       entered non-adopted `CodeLease`/`Batch` on the active `EntryAnchor` until
       turn exit).
   - **LLVM AOT Alignment:** LLVM's `gc "statepoint-example"` / stackmap
     intrinsic consumes the exact same `StackMapTable` (`frame_size` + SP
     bitmap) and `ScopeDescTable` format, keeping JIT and AOT unified on one
     runtime stack walker.

---

### 4.3 Subsystem C: Universal Inlining, Post-Inline SSA Pipeline & Cranelift Aliasing

```mermaid
flowchart LR
    KBC["Verified Compact Bytecode"] --> SSA["Typed Compact SSA"]
    SSA --> INL["Pass 1: Universal Inliner<br/>• Residual calls allowed<br/>• Runtime ops & allocs allowed<br/>• 2-level banked recursive unroll<br/>• Closure Prefix field forwarding"]
    INL --> PEA["Pass 2: Enhanced Escape & Value Transport<br/>• Inlined closures with ref captures<br/>• Boxed Enum scalar replacement<br/>• Cross-Phi PEA & GroupLayout(Bool, Ref|Ref)"]
    PEA --> OPT["Pass 3: Post-Inline SSA Cleanup<br/>• ReadRoot + ReadScalar GVN & Loop-Body LICM<br/>• Cross-Merge S2LF (Phi) + Split-If + DSE<br/>• MIR val fields survive ordinary Call<br/>• Shared cold trap exit blocks"]
    OPT --> CLIF["Pass 4: Cranelift Lowering (OptLevel::Speed)<br/>• Consistent AliasRegionData across all emitters<br/>• Split HeaderFlags (mut) vs HeaderMeta (readonly)<br/>• No can_move on heap derefs; leaf egraph"]
    CLIF --> OUT["Native Code + StackMapTable + ScopeDescTable"]
```

#### Specific Compiler Fixes Unlocked
1. **Universal Inlining (Unblocks Havlak 9/9, DeltaBlue 4/4, CD `tree_insert`, JSON `read`, Storage/Queens Recursion):**
   - Remove the `inline.rs:194` ban on residual calls, the `inline.rs:196` /
     `flow.rs:341` ban on `NativeEffect::Runtime` ops inside inlined scopes, and
     the `inline.rs:171` ban on `body.banked()` recursive self-inlining — made
     safe by `UserStackMap`, `ScopeDescTable` (with per-scope `lease_id`), and
     dual-entry (`current`/`general`) + transitive `JitEntry::assumptions`
     invalidation!
   - Cold sub-calls (e.g., `SomVector::grow`) remain ordinary residual calls
     inside an inlined `for_each` loop instead of blowing the 256-op budget.
   - Extend `select()` ([inline.rs](../crates/kagari-codegen/src/compact/graph/inline.rs#L45-L78))
     to look through `Op::Field { shape: Prefix }` on closure constructors
     (recording the forwarded callee in `assumptions`), unblocking nested
     closure forwarding in DeltaBlue `Variable::consumers`.
   - Allow bounded **2-level recursive self-inlining** for small recursive
     kernels (`Storage::build_tree_depth`, `Queens::place_queen`, `List::tak`,
     `Towers::move_disks`).
2. **Escape Analysis & Value Transport Upgrades:**
   - Allow `escape.rs` to scalar-replace a `requires_host_check = true` closure
     **only** when (a) guarded at runtime by `no_host_handles` (replaying the
     retention check/`MakeClosure` on miss, preserving
     [docs/spec/jit.md](spec/jit.md#L564-L572) — even an always-empty
     traversal MUST run the Host retention check), or (b) static transitive
     type closure proves no captured root type can transitively contain a
     `HostHandle`.
   - Support `GroupLayout` for `BuiltinType::Bool` and `Ref | Ref` two-payload
     enums (updating `vm/aggregate/value.rs`, `vm/jit.rs`
     `validate_component_root` + `valid_scalar_bits(Bool)` checking `bits <= 1`,
     `CallFrame::retire`, and `bytecode/verify/groups.rs`), plus boxed-enum
     scalar replacement in `escape.rs` (eliminating CD's 526,722 `InsertResult`
     allocations).
   - Add `BuiltinType::String` to `EnumStorage::Direct` (0-byte `Option<String>`).
     Keep `kagari-compiler` `equality.rs` target-neutral; lower `Option<Ref> ==
     Some(x)` to a single pointer `cmp` in **`kagari-codegen`** only when the
     linked enum is 64-bit `EnumStorage::Direct` and payload equality is `RefEq`
     (`ProtocolPlan::Primitive`, never `String`/`value struct`/custom `PartialEq`).
3. **Post-Inline Memory, CFG & Cranelift Aliasing:**
   - **Cranelift 0.139.1 `AliasRegionData` Contract:** Cranelift 0.139.1 uses
     user-defined `AliasRegionData` entities, and regionless accesses occupy a
     disjoint bucket from named regions (`alias_analysis.rs:24-27`). Split
     `Area::Header` into mutable **`HeaderFlags`** (`gc_color` byte 0 + large
     array cards — **never `readonly`**) vs. **`HeaderMeta`** (`kind`/`tag`/`aux`
     length). Tag **every** load and store consistently across
     `lower/payload.rs`, `lower/allocation.rs`, `lower/managed/`, and
     `lower/direct.rs` (keeping `Area::Unaligned` in the same region as
     `Area::Elements` when both access array tails) so `AliasAnalysis` never
     reorders reads ahead of initializing stores. **Never** set
     `with_can_move(true)` on heap dereferences (prevents hoisting loads above
     `is_ref` checks on `Option<Ref>` or above object initialization); apply
     `with_readonly(true)` only to `HeaderMeta` and `val` loads proven
     post-initialization.
   - **Stage-Aware `Transfer::ReadRoot` LICM & MIR `val` Preservation:**
     - In Stage A (`RS-A2`, before `UserStackMap` exists), restrict JIT
       `Transfer::ReadRoot` forwarding/LICM strictly to **safepoint-free
       (non-collecting) loops/regions** (or `val` fields whose parent receiver
       is proven live in the original bytecode `local_roots` at every safepoint
       in the loop, valid only while Stage A's heap is non-moving); defer
       general cross-safepoint `ReadRoot` LICM to `RS-B4` once `UserStackMap`
       owns liveness.
     - In MIR [memory.rs](../crates/kagari-mir/src/passes/memory.rs#L332-L335),
       retain `!layout.mutable` `Location::Field` entries across
       `memory_barrier(instruction)` **only when `!instruction.effects().may_suspend`**
       (keeping full clear on `Await` to avoid bloating parked Future frames and
       keeping the fallback clear on unexpected `WriteAggregateField`).
   - Add post-inlining CSE (unifying `c + r`, `c - r + 7`, and reloaded
     `self.free_*` in Queens), single-word cross-merge Store-to-Load Forwarding
     (inserting SSA `Phi` across diamonds like Bounce's `self.x`), Split-If
     (folding dead `500 < 0` in Bounce), and shared cold trap exits (eliminating
     18 cloned `terminal_failure` epilogues in Queens).
   - Enable Cranelift `egraph_pass` on loop-free leaf helpers too (currently
     skipped by [lower.rs](../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs#L255-L261)).

---

### 4.4 Subsystem D: Fast Native Call Boundary & Host Interop Synergy (BX01–BX03 & IP20)

Real embedding workloads (`kagari-demos` UI & Retro-NES, plus `IP20.3`) exposed
a severe second-order effect of Wall 1 on **Script → Rust Native calls**:

- **Measured Native-Call Cliff:**
  - On the 10,001-node UI benchmark (35,003 `m.func` calls/frame), JIT spent
    **6.63 ms** (~190 ns per `m.func` call!) vs **1.61 ms** after batching into
    1 BX01 array call.
  - In `IP20.3`, replacing 5,000 short-label UTF-8 copy loops with a bulk
    Native `write_text` call made the **VM 4.4×–5.3× faster**, yet made the
    **JIT 29.8×–33.7× slower** — because every `write_text` and every
    user-registered `m.func` misses the bundled `LeafOp` table and hits
    [call_from_jit](../crates/kagari-runtime/src/vm/jit/call.rs#L34-L75) →
    `direct::publish` → `catch_unwind` → `Arc<BoundThunk>` dynamic dispatch →
    `refresh_jit_banks` → cascading `direct::finish`.
- **Target Fast Native Leaf Channel (`RS-B3`):**
  - **Strict Eligibility:** Classify synchronous, non-reentering, non-allocating
    `m.func` / `m.method` callbacks — strictly **excluding** `NativeCtx`,
    `HostCtx`, and any `Owned`/`Record` input or output (anything that could
    trigger a moving GC while raw slice pointers sit in registers) — taking only
    scalars, `&str`, `&[T]`, `&mut [T]`, optional `&CancellationToken`, or
    `HostType`/`NativeData` receivers, plus audited panic-free stdlib helpers
    sharing the exact same non-allocating contract:
    - Bulk byte/text writers: `write_text`, `write_char`, `copy_prefix`;
    - Read-only search/cursor queries outside `TextQuery`: `String.contains`,
      `find`, `rfind`, `find_from` (zero-alloc scalar/2-word `Option<u64>`
      group return), `word_start`, and `word_end`. (Allocating helpers such as
      `utf8_error -> Option<Utf8Error>` and `copy_utf8 -> String` remain on the
      normal stack-mapped Runtime path, which no longer triggers
      `direct::publish` after `RS-B3`.)
    All eligible entries route through the **Fast Native Leaf** channel at link
    time without hand-writing per-function Cranelift IR.
  - **Soundness, Panic, Loan & Cancellation Contract:**
    - JIT invokes a generated/monomorphized thin C-ABI trampoline directly with
      register scalar args and `(ptr, len)` slice/string pairs — **zero
      `direct::publish`, zero `Scratch.frames` materialization, zero
      `refresh_jit_banks`, zero `Arc<BoundThunk>` boxing**.
    - Every **user** Fast Native Leaf trampoline MUST wrap the closure in
      `catch_unwind` + `Result<_, NativeFault>` handling, stashing
      `Stopped::Panic` / `Stopped::Fault` in `vmctx` and returning a sentinel so
      JIT branches to the cold unwind stub (attaching `ScopeDescTable` location
      and resuming unwind only after control returns to Rust per
      [docs/spec/jit.md](spec/jit.md#L455)). Only provably panic-free stdlib
      leaves (`write_text`, `write_char`, `copy_prefix`, `contains`, `find`,
      `rfind`, `find_from`, `word_start`, `word_end`) skip `catch_unwind`
      (still returning a fault sentinel on explicit range/offset errors such as
      `find_from` invalid offset).
    - Emit the pre-call cancel poll when `EXECUTION_CANCELLATION` is enabled and
      run `check_native_exit` on `Result`/cancel-token signatures so
      cancellation precedence over provider `Err(NativeFault)` / return values
      is preserved ([vm/native.rs](../crates/kagari-runtime/src/vm/native.rs#L710-L717)).
    - Multi-slice alias checks (`check_aliases`) run in 2–4 inline pointer
      compares (when `>= 1` `&mut [T]` appears alongside other slices) before
      entering the closure.
  - **Extend BX01 `&[T]`/`&mut [T]` to synchronous `m.method`:**
    - For `HostType` receivers (`host_method!`), retain `HostAccess::method_receiver`
      (domain/generation/revocation check + RAII `HostLoans` guard) and
      `check_aliases`; `HostObj` lives in `HostStore`, physically disjoint from
      script `[T]` arrays.
    - For `NativeData` receivers (`m.method(&mut T, &mut [U])`), both objects
      live in `GcHeap` (though `ObjKind::Native` pre-tenures in Old, physically
      disjoint from young `[U]`); derive both mutable pointers from raw
      `GcSlot`s under **one exclusive `&mut GcHeap` borrow** (avoiding Miri
      Stacked/Tree Borrows UB), decode any owned/DTO args before loans start,
      and run `check_aliases` across slice args. This unlocks natural OOP APIs
      (`renderer.present(pixels)`, `audio.push_samples(buf)`) without adding
      specialized registration methods to `ModuleBuilder`.
  - **Close `Buffer<Product>` (`Vec<value struct>`) JIT Parity Gap (`RS-B3`):**
    - [compiled.rs](../crates/kagari-runtime/src/code/compiled.rs#L493-L498)
      currently returns `None` for any non-move `NativeInvoker::Buffer` whose
      storage is `ArrayKind::Product`, forcing every `Vec<UiNode>` / `Vec<value
      struct>` read or write through slow `CallNative` even though fixed
      `[value struct]` arrays already have `JitInstruction::ProductArray`.
    - Lower `Buffer<Product>::read` and `Buffer<Product>::write` directly via
      the existing `ProductArray` / `ProductTransfer` JIT path (preserving the
      `PRODUCT_DATA` header stride and `no_host_handles` / `ReadRoot` /
      `WriteRoot` barriers where applicable), eliminating the `CallNative`
      cliff for growable `value struct` buffers in UI and game workloads.
- **Interpreter Lesson from `IP20.2` (Avoid Hot-Loop Lookahead):**
  - `IP20.2` showed that adding speculative `MakeStruct + ArraySetRef`
    lookahead inside the VM's hot dispatch `match` regressed plain integer
    arrays by `-13.3%` to `-22.5%` (register pressure & I-cache bloat) despite
    eliminating 12,502 temporary objects (`3.2 MB`). Any future VM direct-write
    optimization for wide `value struct`s (needed before revisiting BX03.2)
    must emit an explicit compound bytecode/MIR op or widen the scalar-group
    carrier (>3 fields), never add speculative lookahead to the generic VM loop.

---

## 5. Step-by-Step Operation Breakdown & Quantitative Proof

Below is the exact instruction, memory-traffic, and GC cost proof across all
**six hot primitives** that account for `> 90%` of AWFY execution time.

### 5.1 Primitive 1: Dynamic-Length Allocation (`ArrayRepeatRef/Scalar`, `Buffer::new`, `String.slice`)

**Target Inline Sequence (arm64 / x64 equivalent):**
1. **Pre-multiply length check (no overflow):** Unsigned-compare `len` *before*
   scaling: `cmp len, #MAX_TLAB_ELEMS_FOR_WIDTH; b.hi cold_alloc` (1–2 insns;
   rejects negative `i32`, `> u32::MAX`, multiplication wrap, and `> 8192 B`
   atomically); then `bytes = align8(8 + len * elem_width)`.
2. **Metadata guards (preserved from bitmap path):** Fixed `struct` keeps
   `vmctx.struct_epoch != u16::MAX` (falling back to `StructureOrigins` after
   65,535 hot reloads); `MakeClosure` keeps `current_closure_tag` and
   `no_host_handles` (when `requires_host_check == true`).
3. **TLAB bump:** `ldr ptr, [vmctx, #TLAB_TOP]; add next, ptr, bytes; ldr end, [vmctx, #TLAB_END]; cmp next, end; b.hi cold_refill; str next, [vmctx, #TLAB_TOP]` (6 insns; 2 loads, 1 store; `99.9%+` hit; guaranteed no wrap since `nursery_base + nursery_size <= usize::MAX - 8192`).
4. **Header & payload:** Write 8-byte `ObjHeader` (`str hdr, [ptr]`) (1–2 insns), then inline overlapping 4-word `stp` fill (arrays/buffers) or UTF-8 boundary check + inline short `memcpy` (`String.slice`) (16–24 insns for mean length 5.5–8).

| Metric | Current: Storage `repeat_ref` | Current: JSON `slice(len≥2)` depth 4 | **Target: Inline TLAB** | HotSpot C2 (arm64) |
| --- | ---: | ---: | ---: | ---: |
| Hot-path instructions | **~89** (31 FFI + 9 class + 22 bitmap + 27 fill) | **~1,200+** (`publish` 5 frames + `malloc` + 5× `finish`) | **~28–36** | **~34** |
| C ABI / FFI crossings | 1 + `catch_unwind` | **6** + 6× `catch_unwind` + OS `malloc` | **0** (1 in ~10k cold refill) | **0** |
| Frame publications | 0.47% | **100%** (5 frames/call) | **0** | **0** |
| Size-class padding | **23.0% (79.7 MB on Storage)** | OS `malloc` header + alignment | **0%** (8 B align only) | **0%** (8 B align only) |

### 5.2 Primitive 2: Fixed-Size Allocation (`struct`, `closure`, fixed arrays)

| Metric | Current (`take_bit` bitmap) | **Target (Inline TLAB)** | HotSpot C2 |
| --- | --- | --- | --- |
| Steps | Null check `reserve` → load `active.free` → `free&(free-1)==0` miss on last bit → load `live_bytes` & `ceiling` → checked add → compare → `ctz` + `imul` + `add` → store `free` → store `live_bytes` | Load `tlab_top` → `add next, top, #SIZE` → cmp `tlab_end` → store `tlab_top` → store `header` | `top + #SIZE <= end` → store `top` → store `header` |
| Instructions (excl. fields) | **~16–20** (`ctz` + `imul` + 2 branches) | **~6** | **~5–6** |
| Slow-path miss frequency | Every **7–64** objects (`1 in 41` on Storage) | Every **~2,000–8,000** objects | Every ~4,000 objects |
| Metadata stores | 2 (`active.free` + `live_bytes`) | **1** (`tlab_top`; `live_bytes` batched at refill) | **1** |

### 5.3 Primitive 3: Direct & Recursive Calls (Storage 5.46M, CD 6.32M, Queens 1.14M)

| Metric (Storage 2-ref + 1-scalar call) | Current (Framed Shadow-Stack ABI) | **Target (Register ABI + `UserStackMap`)** | HotSpot C2 |
| --- | --- | --- | --- |
| Reference arguments | 2 stores to `Scratch.refs` → 2 immediate reloads | **CPU registers (0 memory ops)** | CPU registers |
| Uninitialized child root clears | **5 × 8 B stores** (`27.3M` stores in Storage) | **0** (StackMap tracks live slots only) | **0** |
| PC & `pending` bookkeeping | `pending` load + `sites` load + `pc` store + callee `pending` store/load + `select` | **0** (native return PC indexes tables) | **0** |
| Stack overflow guard | 4-lane `JitCapacity` subtract + mask + debit | **Single `SP < vmctx.stack_limit` compare** | Guard page / SP check |
| Reference return | Reg + unconditional bank store + caller `terminal` branch | **Register return only (0 stores, 0 branches)** | Register return |
| Memory ops / instructions | **6 loads + 11 stores (~42 insns)** | **1 load + 0 shadow stores (~8 insns)** | ~6–8 insns |
| 2-level recursive self-inlining | **Banned for all `banked()` functions** (5,460 calls/tree) | **Enabled** (~273–1,365 calls/tree, -75% to -95% calls) | 2 levels (273 calls/tree) |

### 5.4 Primitive 4: Generational & Incremental-Mark Write Barrier

Because Kagari's incremental Major Mark (`Phase::Mark`) uses a Steele-style
post-write barrier (not SATB) to catch Old→Old mutations before `Stop::Remark`,
the barrier loads **mutable** `vmctx.barrier_base` / `vmctx.barrier_size`
(non-`readonly` across safepoints):
- **`Phase::Idle | Phase::Sweep`:** `(nursery_base, nursery_size)` (placed past
  the first 256 KiB of its 2 GiB region) — filters `NULL`, **100% of
  `inline_enum` immediates**, static literals, and **100% of Old→Old writes**
  in 3 instructions without touching `parent`!
- **`Phase::Mark`:** `(1, usize::MAX - 1)` — still filters `NULL`
  (`0usize.wrapping_sub(1) == usize::MAX >= usize::MAX - 1`), while letting
  every non-null Old & Young store fall through to `BARRIER` dirtying for
  `Stop::Remark` with **zero extra hot-path instructions**.

**Target Sequence (Struct/Closure Field + Large Old `Ref`-Array Card Marking):**
```asm
sub  tmp, child, barrier_base    ; unsigned range check (Idle/Sweep = nursery; Mark = all non-null)
cmp  tmp, barrier_size           ; 256 KiB 2 GiB offset excludes all inline_enum immediates
b.hs done                        ; Idle/Sweep: 77% Havlak / 61% DeltaBlue skip WITHOUT loading parent!
ldrb flags, [parent, #FLAGS]     ; HeaderFlags (mutable, never readonly)
tbz  flags, #BARRIER_BIT, done   ; Young->Young or already-remembered non-carded Old skipped
; For ArraySetRef on LARGE Old arrays (> 8 KiB): inline card store `cards[idx >> 6] = 1`
; then call `record_old_to_young_cold` only if REMEMBERED == 0 (never dereferences `child`!)
bl   record_old_to_young_cold
done:
```

| Workload Write Pattern | Current Barrier | **Target Barrier (`Idle/Sweep` / `Phase::Mark`)** | HotSpot G1 Barrier |
| --- | --- | --- | --- |
| Old → Old (Havlak 77%, DeltaBlue 61%) | Loads `parent` header → sees `BARRIER` → **pollutes remembered set** | **`Idle/Sweep`: 3 insns, 0 parent load, 0 pollution** (`Phase::Mark`: falls through cleanly for Steele remark) | ~6–8 insns (region xor + card) |
| Young → Young (Storage) | Loads `parent` header → skips | 5 insns (`sub`/`cmp` + `tbz #BARRIER_BIT` → skip) | ~4 insns |
| Immediate / `None` / `inline_enum` / `Tree::Empty` | Elided only when statically proven non-ref | **Mathematically filtered in 3 insns even on dynamic joins** (`Idle/Sweep`) | Filtered on `null` |
| Large Old `Ref` Array (`> 8 KiB`) | Inline card store + `remember_generated` | **Preserved inline card store** (`cards[idx >> 6] = 1`) behind range + `BARRIER` + `LARGE` | Card mark |

### 5.5 Primitive 5: Script → Rust Native Calls (`m.func` / `m.method` / `write_text`)

| Metric | Current (`native_call` via `direct::publish`) | **Target (Fast Native Leaf Thunk)** |
| --- | ---: | ---: |
| User `m.func`/`m.method` (scalars / `&str` / `&[T]` / `&mut [T]`) | **~150–300+ ns** (`direct::publish` + `catch_unwind` + `BoundThunk` + `refresh_jit_banks` + cascading `direct::finish`) | **~12–22 ns** (register args + `(ptr, len)` direct C-ABI call + `catch_unwind` sentinel + cancel/loan/alias checks; zero frame publication, zero bank refresh) |
| Audited panic-free stdlib bulk leaf (`write_text`, `copy_prefix`) | **~150–300+ ns** (`IP20.3`: VM `+5×`, **JIT `-33.7×` cliff**) | **~6–12 ns** (no `catch_unwind`, zero frame publication — **both VM and JIT faster**) |

### 5.6 Primitive 6: Minor GC Cost Model (Analytical Proof)

Let $A$ = total allocated bytes, $E$ = Eden size, $L$ = live young bytes at GC
boundary, $K$ = Survivor tenure age (`3`):

$$\text{Current GC cost} \approx \frac{A}{2\text{ MiB}} \cdot \Big(c_{\text{mark}}(L + L_{\text{nepotism}}) + c_{\text{div}} N_{\text{marked}} + c_{\text{sweep}} \frac{2\text{ MiB}}{4\text{ KiB}}\Big)$$

$$\text{Target GC cost} \approx \frac{A_{\text{compact}}}{E} \cdot \Big(c_{\text{copy}} L_{\text{true\_live}} + O(1)_{\text{reset}}\Big)$$

- **Storage (`A`: 346.4 MB → `266.7 MB` with zero class padding; `E = 32 MiB`):**
  - Pauses: `165 Minors + 21 Majors = 186` → **`~8` Minors, `0` Majors** (`-95.7%`).
  - Live data at each Minor = 1 half-tree (`~14K` slots) copied to **Survivor
    (`age = 1`)**, never Old → tree finishes and dies → **`0` nepotism**!
  - Traced slots: `4,885,013` → **`~112,000`** (`-97.7%`).
  - GC time: **`18.7 ms` → `~0.6–1.2 ms`** (`15×–30×` faster).
- **Havlak (`A`: 262.9 MB → `~175 MB` after removing empty Buffers + compact `SimpleLoop`; `E = 32 MiB`):**
  - Each ~3.5 MiB pass fits **9 passes per Eden** → Minor pauses drop `~70` →
    **`~6–8`**. Pass-scoped objects age once in Survivor and die — **zero
    premature Old promotions, zero incremental Major storms, zero 256 KiB
    step wakeups, zero `classes.freeze()` page storms**.
  - GC time: **`~50 ms` → `~4–7 ms`** (`7×–12×` faster).

### 5.7 Full 14-Case AWFY Analytical Projection

Model assumptions: arm64 baseline at `dda6749e2`, `--overflow-checks=off`
(matching `--release` and Java), explicitly retaining a conservative `1.25×`
memory-bandwidth tax for 64-bit references vs Java CompressedOops and a `+10%`
Cranelift-vs-C2 residual margin on the aggregate.

| Case | HotSpot (ms) | Current JIT (ms / Ratio) | Quantified Reduction Sources | Projected (ms) | Projected Ratio |
| --- | ---: | ---: | --- | ---: | ---: |
| **Storage** | 18.4 | 106.9 (`5.82×`) | Inline TLAB `repeat_ref` (`44.8→13`), 2-lvl unroll + reg calls (`33.9→9`), copying GC (`18.7→1.0`), misc (`9.5→3`) | **23–28** | **1.25×–1.52×** |
| **Havlak** | 31.1 | 153.9 (`4.95×`) | Copying nursery GC (`50→5.5`), 9/9 `for_each` inline + closure EA + `ReadRoot` (`66.5→29`), publish gone (`25.5→2`), TLAB `Buffer` (`11.9→2.5`) | **36–45** | **1.16×–1.45×** |
| **JSON** | 55.9 | 137.8 (`2.47×`) | Zero `publish`/`finish` (`49.9→0`), TLAB `slice` (`35→5`), inlined `read*` + `AliasRegion` (`40→33`), GC (`6.5→2`) | **41–50** | **0.73×–0.89×** |
| **DeltaBlue** | 10.6 | 22.7 (`2.14×`) | 4/4 `for_each` inline (`-29%` proved), `Option==` 1 `cmp`, copying GC + Old→Old barrier (`5.5→1.0`) | **10.5–12.5** | **0.99×–1.18×** |
| **Queens** | 11.3 | 23.1 (`2.05×`) | Post-inline CSE + `ReadRoot` LICM + `AliasRegion` + reg recursion 2-lvl unroll + 40k TLAB arrays + release wrap | **11.5–13.5** | **1.02×–1.20×** |
| **CD** | 25.8 | 52.0 (`2.02×`) | Inlined `tree_insert` + `InsertResult` EA (`-10–14%`), reg `recurse` (`-18–25%`), `Option==` + `AliasRegion` + TLAB GC | **28–34** | **1.09×–1.32×** |
| **Bounce** | 11.0 | 21.2 (`1.94×`) | Cross-merge S2LF + Split-If (`-18.5%` proved), release wrap (`-11.2%` proved), DSE + `AliasRegion` + `abs` | **12.8–14.5** | **1.16×–1.32×** |
| **List / Towers** | 17.5 / 17.6 | 25.7 / 25.8 (`1.47×`) | Reg recursion + 2-lvl unroll + `ReadRoot` LICM + leaf `egraph` | **19–21** | **1.09×–1.20×** |
| **NBody** | 15.1 | 20.7 (`1.38×`) | MIR `val` immune to `Call` + loop-body LICM + `AliasRegion`/`readonly` | **16.5–18.0** | **1.09×–1.19×** |
| **Richards / Sieve / Mandelbrot / Permute** | — | `0.58×` / `0.94×` / `1.02×` / `1.13×` | Preserved (Permute slightly faster via reg recursion) | Unchanged / faster | **0.58×–1.10×** |

- **Projected 14-case geometric mean:** **`~1.13×`** at the conservative upper
  bound of each case (`~1.24×` adding an extra `+10%` real-world safety margin),
  with **0 of 14 cases above `1.6×`** — clearing **NA07 (`≤ 1.30×`)** cleanly
  and placing **NA09 (`≤ 1.20×`)** within reach.

---

## 6. Architecture Simplification & Deletion Ledger

Following the repository simplification policy, legacy workarounds are deleted
as soon as their architectural replacement passes acceptance:

| Superseded Component | Current Owner | Replaced By | Deleted In |
| --- | --- | --- | --- |
| `JitBanks.sites`, `pending` `StackSlot`, `direct::publish`, `direct::finish` | `lower/direct.rs`, `lower/roots.rs`, `vm/jit/direct.rs` | `UserStackMap` + FP-chain walker + cold `ScopeDescTable` | **RS-B3** |
| `inline/prefix.rs`, `escape/sink.rs`, `Op::Probe` (~850 LOC) | `kagari-codegen/src/compact/graph/` | Universal inliner + enhanced PEA | **RS-B4** |
| Bespoke `repeat_ref`, `new_buffer`, `short_slice` C-leaf whack-a-mole & `renew_leaf`/`banks.heap` | `lower/allocation.rs`, `lower/managed/text.rs`, `vm/jit.rs`, `heap/page.rs` | Unified 5-insn inline TLAB (`vmctx.tlab_top`/`tlab_end`) + single cold `alloc_slow` stub | **RS-C2** |
| `PageHeader::slot_bit` runtime integer division | `kagari-runtime/src/heap/page.rs:75` | 7-entry class reciprocal/shift table (for Old pages) | **RS-A1** |
| `FrameExposure::DuringCall` forced on all recursion | `kagari-codegen/src/compact/physical/call.rs:344` | Cranelift `Function::stack_limit` + `stack_limit_handler` (`max_stack_bytes` + OS guard) | **RS-B2** |

*(Note: dual-entry `current` + `general` compilation and transitive
`JitEntry::assumptions` are intentionally **retained** to preserve Hot Reload
call-selection semantics under Universal Inlining.)*

---

## 7. Phased Implementation & Verification Plan (`RS-A` → `RS-C`)

### Stage A — Middle-End Foundations & Five Low-Level Leaks (`RS-A1`–`RS-A3`)
*Target: suite geomean `1.74× → ~1.40×`; immediate relief on JSON, Bounce, Queens, NBody, CD.*

- **`RS-A1` (Runtime Leaks & Pacing Hygiene):**
  - Route `NativeCtx::build_string` through `GcHeap::build_string` using
    split-borrows `(&GcHeap, &[GcSlot])`, pre-commit `check_cancel()`, rooted
    `NativeString::Rooted(Root)` across `materialize_native_output` /
    `native_option_ref`, and `page_string_class`'s bounded-quota guard; add
    non-collecting page-backed `try_slice` leaf behind `short_slice` (same
    bounded-quota guard).
  - Wire constant-size `ArrayRepeatScalar` / `ConstructorKind::ScalarArray` to
    inline bitmap allocation and dynamic `ArrayRepeatScalar` to `try_array`.
  - Permit `reserve_existing` to attach a fresh page only when
    `class.unswept == 0 && live <= ceiling` (returning `None` on OOM or
    `unswept > 0`); strip `catch_unwind` **only** from audited panic-free leaves
    (`try_reserve`, `try_array`, `try_new_buffer`, `try_slice`) while **keeping
    `renew_leaf`** until Stage C retires `banks.heap`; replace
    `PageHeader::slot_bit` division with a shift/reciprocal table; land GC
    pacing fixes `H4`/`H5` from [gc-implementation-redteam-review.md](gc-implementation-redteam-review.md).
- **`RS-A2` (Cranelift Aliasing & Post-Inline SSA Pipeline):**
  - Split `Area::Header` into mutable `HeaderFlags` vs. `HeaderMeta`; tag all
    loads and stores consistently with Cranelift 0.139.1 `AliasRegionData`
    buckets across `lower/payload.rs`, `lower/allocation.rs`, `lower/managed/`,
    and `lower/direct.rs` (keeping `Area::Unaligned` with `Area::Elements` for
    array tails). Never set `with_can_move(true)` on heap dereferences; mark
    only post-init `HeaderMeta` and `val` loads `with_readonly(true)`. Enable
    `egraph_pass` on loop-free leaf bodies.
  - Extend JIT `memory.rs` and `memory/loops.rs` with `Transfer::ReadRoot`
    forwarding and loop-body LICM strictly on **safepoint-free loops/regions**
    (or `val` fields whose parent is live in bytecode `local_roots` at every
    safepoint); in MIR `memory.rs`, preserve `!layout.mutable` `Location::Field`
    across `memory_barrier(instruction)` **only when `!instruction.effects().may_suspend`**
    (preserving `Await` and unexpected-write clears).
  - Add post-inlining CSE, single-word cross-merge S2LF (Phi insertion),
    Split-If, and shared cold trap exits.
- **`RS-A3` (Value Transport & Closure/Option Cleanup):**
  - Extend `GroupLayout` to `Bool` and `Ref | Ref` enums (updating
    `vm/aggregate/value.rs`, `vm/jit.rs` `validate_component_root` +
    `valid_scalar_bits(Bool)` checking `bits <= 1`, `CallFrame::retire`, and
    `bytecode/verify/groups.rs`, verified with source-free bytecode fixtures).
  - Add `String` to `EnumStorage::Direct`; keep `kagari-compiler` `equality.rs`
    target-neutral and lower `Option<Ref> == Some(x)` to a single pointer `cmp`
    in **`kagari-codegen`** only for 64-bit `EnumStorage::Direct` + `RefEq`.
  - Allow `escape.rs` to scalar-replace `requires_host_check = true` closures
    **only** under runtime `no_host_handles` guard (replaying retention check on
    miss) or static transitive no-`HostHandle` proof; let `select()` traverse
    `Prefix` fields.

### Stage B — Native Register ABI, `UserStackMap` & Universal Inlining (`RS-B1`–`RS-B4`)
*Target: suite geomean `~1.40× → ~1.25×–1.30×`; unlocks Havlak, DeltaBlue, CD, Queens, Storage.*

- **`RS-B1` (Cranelift Exit Trampoline, FP-Chain Walker, `UserStackMap` & `ScopeDescTable`):**
  - Enable `preserve_frame_pointers = true` alongside inline stack probes and
    disabled arm64 `sign_return_address` (or PAC strip). Implement manual
    cold-only `stack_store` / `dfg.append_user_stack_map_entry` / non-`readonly`
    non-`can_move` `stack_load` + SSA Phis around GC-capable calls (**no
    `SafepointSpiller`**).
  - Emit `StackMapTable` (including `frame_size = frame_layout.active_size()`,
    asserting `dynamic_stack_slots.is_empty()`, recovering `SP = FP -
    frame_size`) and `ScopeDescTable` (including `lease_id` and
    `tail_elided_slot_opt`) indexed by a shared sorted code-range registry
    `[code_start, code_end) -> BatchTables`.
  - Implement Cranelift-compiled exit trampolines populating `EntryAnchor`
    (`exit_fp`, `exit_pc`, `vm_frame_depth`, pinned non-adopted `CodeLease`s)
    with RAII `exit_anchor_top` restoration, mixed VM↔JIT backtrace
    interleaving, and cross-platform validation (Windows x64 MSVC, macOS arm64,
    Linux x64) against `heap/verify.rs` and VM backtrace oracle.
- **`RS-B2` (Native Register ABI, `Function::stack_limit` & `GuardScope` Decoupling):**
  - Switch JIT script calls to register ref passing + Cranelift
    `Function::stack_limit` / `stack_limit_handler` enforcing both OS guard
    headroom and `RuntimeLimits::max_stack_bytes` (`StackOverflow` vs.
    `NativeStackOverflow`); eliminate `Scratch.refs` arg roundtrips, eager
    child root zeroing, and `pending`/`sites` bookkeeping.
  - Key `GuardScope` by `(anchor_id, fp, inline_depth)` with a dedicated
    GC-scanned `guards` root table; force `general`/null `vmctx.bindings` on
    actors with non-empty `set_jit_exclusions`.
- **`RS-B3` (Decouple GC/Alloc Stubs, Hardened Fast Native Leaf & Delete `direct::publish`/`direct::finish`):**
  - Route slow allocation / GC / cold Runtime helpers through exit-trampolined
    stack-mapped cold stubs with zero `CallFrame` materialization; delete
    `direct::publish` and `direct::finish`.
  - Add the **Fast Native Leaf** direct C-ABI trampoline for eligible
    synchronous non-allocating `m.func` / `m.method` callbacks (excluding
    `NativeCtx`/`HostCtx`/`Owned`/`Record`), wrapping every user callback in
    `catch_unwind` + `Result<_, NativeFault>` sentinel handling, pre-call cancel
    poll, `check_native_exit`, `HostAccess::method_receiver` + RAII loans, and
    `check_aliases`; route audited panic-free stdlib leaves (`write_text`,
    `write_char`, `copy_prefix`, `String.contains`/`find`/`rfind`/`find_from`/
    `word_start`/`word_end`) through the same channel without `catch_unwind`.
  - Extend BX01 `&[T]`/`&mut [T]` slice borrows cleanly to synchronous
    `m.method` (single exclusive `&mut GcHeap` derivation for `NativeData`
    receivers to satisfy Miri Stacked/Tree Borrows), and wire
    `Buffer<Product>::read`/`write` (`Vec<value struct>`) to reuse the existing
    `JitInstruction::ProductArray` lowering instead of falling back to
    `CallNative` (`compiled.rs:493`).
- **`RS-B4` (Universal Inlining, Cross-Safepoint `ReadRoot` LICM & Workaround Deletion):**
  - Permit residual calls, `NativeEffect::Runtime` ops, and 2-level recursive
    self-inlining in `inline.rs` while preserving dual-entry (`current` +
    `general`), transitive `JitEntry::assumptions` (incl. `Prefix`-forwarded
    closures), per-scope `lease_id` provenance, and executing-code closure
    rooting; enable general cross-safepoint `Transfer::ReadRoot` LICM; add
    boxed-enum scalar replacement; delete `inline/prefix.rs`, `escape/sink.rs`,
    and `Op::Probe`.

### Stage C — Moving-Root Audit, Hybrid Moving TLAB Nursery & Compact Struct Layout (`RS-C0`–`RS-C4`)
*Target: suite geomean `~1.25× → ~1.12×–1.24×`, every single AWFY case `< 1.6×`.*

- **`RS-C0` (Mandatory Pre-Moving-GC Root Migration & `&mut [GcSlot]` Audit):**
  - Eliminate all cached raw `GcSlot` fields from async/parked structs
    (`ParkedChain.refs`, `ColdFuture`, `ColdPair`, `PendingAwait`) by resolving
    through `heap.root_slot(&root)` / `heap.refs(heap.root_slot(_refs))`.
  - Refactor all 10+ runtime helpers holding raw `GcSlot` across
    `poll_heap`/`poll_tail` (`vm/arrays.rs`, `strings.rs`, `aggregate/value.rs`,
    `wide.rs`, `interfaces.rs`, `closures.rs`, `dto.rs`, `native.rs`,
    `driver/script.rs`, `join/owned.rs`) to pass frame/`&Root`/scoped indices
    and re-read slots after the poll.
  - Switch GC root slices (`heap/collection.rs`, `vm/roots.rs`) to
    `&mut [GcSlot]` and update `NativeEdge` to `Cell<GcSlot>` / `trace_mut`.
- **`RS-C1` (Contiguous Moving Nursery, Cheney Scavenger & Inc-GC Interlocking):**
  - Implement lazy adaptive `256 KiB → 16–64 MiB` Eden + To/From Survivor
    (`K = 3`, 2-bit `age` in `b2/b7` gated by `flags & OLD == 0`, 8 B alignment,
    256 KiB 2 GiB offset exclusion, Old-only bypass for `max_live_bytes < 64 KiB`
    and 32-bit targets), pre-tenuring `> 8 KiB`, static literals, **all
    `ObjKind::Native`**, and **all `ObjKind::Future`**.
  - Implement infallible pre-reserved Cheney evacuation (pre-reserving
    `Retirement`, `WeakTable` re-key headroom + `next_young`, `dirty.parents` /
    `mark.work.gray`, Old promotion reserve; heap quarantine on `Native` trace
    panic), `Stop::Remark` `effective_K = 0` Survivor flush, BLACK promotion +
    `Young → White Old` gray enqueueing during `Phase::Mark`, and selective
    `dirty.parents`/card retention for `To-Survivor` edges.
  - Upgrade `heap/verify.rs` to forwarding-map graph isomorphism + multi-age
    Survivor checks; verify with forced-evacuation `gc-stress` under Miri/ASAN.
- **`RS-C2` (Unified 5-Instruction Inline TLAB & Dynamic 2-Instruction Write Barrier):**
  - Lower all fixed and dynamic allocations (`struct`, `ArrayRepeat*`, `Buffer`,
    `String`) to pre-multiply length-checked inline TLAB bump (preserving
    `struct_epoch != u16::MAX`, `requires_host_check`, `current_closure_tag`,
    0-byte `tlab_end` clamp under `gc-stress`/quarantine/`full_required`, and
    Rust-entry `live_bytes` sync) + cold `tlab_refill`/`alloc_slow` stub.
  - Switch write barrier to mutable `(child - barrier_base) < barrier_size`
    (`(nursery_base, nursery_size)` in `Idle|Sweep`, `(1, usize::MAX - 1)` in
    `Phase::Mark`) while preserving inline card marking on large Old `Ref`
    arrays; delete bespoke `repeat_ref`/`new_buffer`/`short_slice` leaf
    workarounds and `renew_leaf`/`banks.heap`.
- **`RS-C3` (Natural-Alignment Struct Scalar Packing Across All 8 Consumers):**
  - Keep **`value struct`s in declaration order with natural alignment**
    (matching `Product::product_layout` for zero-syntax BX03 / AOT / hot-reload
    parity); apply descending-alignment reordering (`8B → 4B → 2B → 1B`) **only
    to ordinary reference `struct`s**.
  - Change `FieldCounts(aux)` to `(refs: u16, scalar_bytes: u16)` (and
    `TailHeader.scalar_bytes: u32`) and migrate all 8 consumers under one
    authoritative `StructScalarLayout` (including `vm/dispatch/arm64/segment.s`,
    VM Rust interpreter, `wide.rs`/`value.rs`/`frame/value.rs`/`structure_origins.rs`,
    Reflection, DTO, and JIT/AOT `FieldLayout`).
- **`RS-C4` (Full Scorecard, Reload, Pause & Multi-Platform Acceptance):**
  - Run paired 14-case AWFY vs HotSpot (both `--overflow-checks=off` release
    parity and `--overflow-checks=on` diagnostic control), GC throughput/P99
    pause/RSS benchmarks, hot-reload soak (`verify reload-soak`), Host reentry
    & scoped-borrow tests, and Windows/macOS/Linux CI verification.

---

## 8. Two-Way Adversarial Red-Team Hardening Changelog (v2)

Two independent red-team audits against live Kagari source and
`cranelift-codegen-0.139.1` / `cranelift-frontend-0.139.1` surfaced **11
CRITICAL, 10 HIGH, and 9 MEDIUM** design defects in v1, all resolved in v2:

| ID | Severity | v1 Defect Caught | v2 Architectural Resolution |
| --- | --- | --- | --- |
| `AB-C1` | CRITICAL | Assumed Cranelift 0.139 `UserStackMap` auto-spills/reloads via `regalloc2`; `SafepointSpiller` ruins hot loops | Manual cold-only `stack_store` / `stack_load` + SSA Phis around GC-capable calls; zero spills on hot loops/non-collecting calls (§4.2, `RS-B1`). |
| `AB-C2` | CRITICAL | Dropped `frame_size`; `FP_callee + 16` breaks Windows x64 MSVC stubs, `CallConv::Tail`, and arm64 PAC | Store `frame_size` (`SP = FP - frame_size`); use Cranelift-compiled exit trampolines; disable `sign_return_address`/strip PAC (§4.2, `RS-B1`). |
| `AB-C3` | CRITICAL | Fast Native Leaf lacked `catch_unwind`, `HostHandle`/loan checks, cancel precedence, and `NativeData` Miri safety | Wrap user Fast Native Leaf in `catch_unwind` + `Stopped::Panic/Fault` sentinel, cancel poll/`check_native_exit`, `HostAccess` + `check_aliases`, single `&mut GcHeap` derivation (§4.4, `RS-B3`). |
| `AB-C4` | CRITICAL | `Area::Header` `readonly + can_move` & partial `AliasRegion` tagging break write barriers & hoist above `is_ref`/init | Split `HeaderFlags` (mut) vs `HeaderMeta` (`readonly` post-init); ban `can_move` on heap derefs; tag all load/store emitters with `AliasRegionData` (§4.3, `RS-A2`). |
| `AB-C5` | CRITICAL | Universal Inlining violated Hot Reload selection, `ScopeDescTable` lease attribution, and active-code GC liveness | Retain dual-entry (`current`/`general`) + transitive `assumptions`, per-scope `lease_id`, and closure rooting / anchor `CodeLease` pinning (§4.2, §4.3, `RS-B4`). |
| `AB-C6` | CRITICAL | Stage A `Transfer::ReadRoot` LICM/forwarding caused UAF/`NULL` before `UserStackMap` exists | Restrict Stage A `ReadRoot` to safepoint-free regions (or `local_roots`-live `val` parents); defer general LICM to `RS-B4` (§4.3, `RS-A2`). |
| `C-C1` | CRITICAL | Static nursery range write barrier broke incremental `Phase::Mark` Steele Old→Old dirtying (silent UAF) | Mutable `vmctx.barrier_base`/`barrier_size`: `(nursery_base, nursery_size)` in `Idle\|Sweep`, `(1, usize::MAX - 1)` in `Phase::Mark` (§5.4, `RS-C2`). |
| `C-C2` | CRITICAL | Multi-age Survivors (`K = 3`) broke 4 incremental Major GC invariants (`Finish`/`Sweep`/`WeakTable`/`dirty.parents`) | Force-evacuate Survivors (`effective_K = 0`, BLACK + gray enqueue) at `Stop::Remark`; selective `dirty.parents`/card retention after ordinary Minors (§4.1, `RS-C1`). |
| `C-C3` | CRITICAL | `ObjHeader.gc_color` has 0 free bits (`u8::MAX` full); overloading `b3 (IMMORTAL)` breaks mutations | Gate `LARGE (b2)` & `GC_MARKED (b7)` on `flags & OLD != 0` → 2 free Young `age` bits (`K <= 4`), copy-first `(new_addr \| 1)` forwarding (§4.1, `RS-C1`). |
| `C-C4` | CRITICAL | 14+ runtime/async sites cache raw `GcSlot` across polls/suspension; GC entrypoints take `&[GcSlot]` | Mandatory **`RS-C0`** migration eliminating cached `GcSlot`s, re-reading after every poll, switching to `&mut [GcSlot]`, and forced-evacuation `gc-stress` (§4.1, `RS-C0`). |
| `C-C5` | CRITICAL | `NativeEdges::trace` is immutable, `NativePayload` lacks size/align, and Cheney cannot roll back mid-move OOM | Pre-tenure **all** `ObjKind::Native` (& `Future`); `NativeEdge(Cell<GcSlot>)`/`trace_mut`; pre-reserve all buffers before moving any byte (§4.1, `RS-C0`, `RS-C1`). |
| `AB-H1`–`H6` | HIGH | Multi-image walking, `GuardScope` depth, VM↔JIT backtraces / `tail_elided` / `set_jit_exclusions` / `max_stack_bytes`, closure Host-check discharge, `build_string` rooting/cancel, `renew_leaf` Miri provenance | Sorted code-range registry, `(anchor_id, fp)` `GuardScope` + `guards` root table, `vm_frame_depth` + `Function::stack_limit`, runtime `no_host_handles` guard, split-borrow rooted `build_string`, retain `renew_leaf` until `RS-C2` (§4.2–4.3, `RS-A1`–`B2`). |
| `C-H1`–`H4` | HIGH | `inline_enum` collision & large-array cards, `WeakTable` rehash/`verify.rs`, tight `max_heap_bytes`/RSS/`gc-stress`, BX03/`FieldCounts`/8 struct-packing consumers (incl. `arm64/segment.s`) | 256 KiB 2 GiB nursery offset + inline cards, pre-reserved `WeakTable` + isomorphism `verify.rs`, lazy nursery + `< 64 KiB` Old-only bypass + 0-TLAB `gc-stress`, declaration-order `value struct` + `(refs, scalar_bytes)` + all 8 consumers (§4.1, §5.4, `RS-C1`–`C3`). |
| `AB-M1`–`M4`, `C-M1`–`M5` | MEDIUM | Target-neutral `Option==`, MIR `val` on `Await`, `reserve_existing` vs `unswept`, `GroupLayout` validation, `Future` shrink, TLAB mul overflow, TLAB epoch/host/tag guards, 8 B align/32-bit, Fast Native Leaf signature exclusion | `kagari-codegen`-only 64-bit `Option==`, `!may_suspend` gate, `unswept == 0` guard, explicit group validators, pre-tenured `Future`, pre-multiply `len` compare, preserved TLAB guards, ≥ 8 B align + 32-bit Old-only, strict leaf signature filter (§4.1–§5.1, `RS-A1`–`C2`). |
