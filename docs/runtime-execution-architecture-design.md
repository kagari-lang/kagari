# Runtime Execution, GC Integration, and Native Call Architecture Design

> **Status: Design reference** — The [active implementation plan](backend-implementation-plan.md)
> owns phase scope and acceptance. The sketches below include future Native,
> Host, and async work; they are not the current private kernel's API.

The compact kernel separates current dispatch (`ProgramImage`), exact-epoch
bodies and origins (`CodeLease`), and publication-only compatibility facts
(`LineageReloadState`). Current calls use lineage-stable dispatch slots; generated
bodies and static initializers use lease-local body indices. Actors adopt one
committed snapshot at entry, without chasing a newer publication. Introduction
batches carry the exact static recipes an actor needs when skipping a generation.
The active image still inherits literal leases: an escaped string does not pin
its old code lease, and `LoadString` stays non-allocating. These ownership rules
supersede older whole-image retention sketches below; see the
[pre-RE02 gate](pre-re02-remediation-plan.md#checkpoint-4-code-leases-addressing-separation-and-coherent-reload-linking-kernelcode).
Likewise, older sketches below referencing `retained_images`, `spawn_func`,
`RawTrace`, unrestricted `&mut Runtime` `scope_host` callbacks, or immediate
public `scope.spawn(Future)` cutover are historical design drafts superseded by
the authoritative `RE02` contract in
[backend-implementation-plan.md](backend-implementation-plan.md#entry-gate-pre-re02-remediation).

## 1. Problem Statement and Root-Cause Diagnosis

Recorded measurements in
[performance-baseline.md](performance-baseline.md#bo08-kagarilua-cost-attribution-windows-2026-10-27)
(Windows 10, i7-10700F, `--interpreter-only` against vendored PUC Lua 5.4.9)
show that pure Kagari interpretation currently takes **1.47x–100.84x** Lua time
across matched workloads:

- Pure scalar loops: `branches` **1.47x**, `arithmetic` **1.76x**
- Struct field access: `forms_field` **6.01x**
- Script calls: `calls` **20.07x**, `fibonacci` **39.78x**, `forms_string_calls` **48.49x**
- Native / Host boundaries: `forms_host_callback` **13.33x**, `forms_native` **26.20x**, `entry` **46.02x**
- Object / array / generic workloads: `forms_capture_cell` **43.73x**,
  `forms_interface` **58.04x**, `arrays` **80.49x**, `forms_shared_generic` **91.07x**,
  `forms_byte_state` **100.84x**

Code inspection of `kagari-runtime` and `kagari-gc` reveals that **slow
interpretation, awkward GC integration, and noisy/slow Native call APIs are not
three separate local bugs — they are symptoms of the same underlying execution
model**:

1. **Closure-scoped GC tears the VM into a multi-layer state machine.**
   [`kagari-gc`](../crates/kagari-gc/src/object.rs) exposes `Gc<'gc, T>` handles
   branded to a `Heap::scope(|cx| ...)` closure. Whenever any operation may
   allocate, trigger GC, or call Native/Host code, the interpreter must unwind
   out of `ScalarCursor::execute_slice` → `ExecutionCursor::execute_region` →
   `ExecutionRoots::with` → `memory.scope` → `driver`, convert live references
   into indirect `ValueLocation` coordinates (carrying a 24-byte `SessionId`,
   `ValueBank`, and slot index), and re-admit session/frame/bank/body state on
   reentry. This also multiplies value representations into four overlapping
   carriers (`ScopedValue`, `StoredValue`, `RootedValue`, `ValueView`) and splits
   each frame across disconnected banks (`scalars`, `initialized: [bool]`,
   `managed`, plus `Local`/`Queued`/`Pending`/`Dependency` side tables).
2. **Statically verified bytecode still pays heavy dynamic re-validation on hot
   paths.**
   Even though bytecode passes full static verification before execution, hot
   paths re-check invariants on every step:
   - The 3,000-line scalar dispatch loop checks a separate `initialized: [bool]`
     array per operand and polls cancellation/GC/observer state on **every
     instruction** rather than at loop back-edges and call entries.
   - Field access ([fields/access.rs](../crates/kagari-runtime/src/frame/fields/access.rs))
     repeats layout lookup, `Slots` lookup, `ObjectKind` check,
     `candidate_access`, GC `downcast::<StructObject>`, and
     `object.layout().matches(layout)` + `field.mutable` checks on every access.
   - Even the specialized leaf-call fast path ([cursor/calls.rs](../crates/kagari-runtime/src/frame/cursor/calls.rs))
     bails out whenever a callee has `managed_count != 0` and still performs
     per-call `ModuleStore` checks, `Arc` cloning, and `FrameSlots::allocate`.
3. **One heavy universal Native protocol serves 2 ns primitives and full
   reentrant Host callbacks alike.**
   Calling `[T]::index`, `[T]::len`, or `i8::checked_add` goes through
   [frame/native.rs](../crates/kagari-runtime/src/frame/native.rs): candidate
   argument validation, `NativeActivation::enter` (`Arc` clone), opening and
   closing a GC scope to re-validate arguments against `callee.slot_layout`,
   `gc_safepoint`, building `NativeCall` + `ArgumentValues`, re-opening GC
   scopes inside the callback to decode `ValueView`, writing `ResultPlace`, and
   calling `admit_frame`.

## 2. Guiding Principles and Reference Architectures

The target runtime design follows five core principles:

1. **Verify once at load/link; trust inside the hot loop.**
   Type soundness, register bounds, initialization order, field mutability, and
   module authority are proven once by the verifier and linker. Runtime hot
   paths keep only true language-semantic checks (checked arithmetic overflow,
   division by zero, array bounds, dynamic interface dispatch, hot-reload
   version boundaries, and cooperative safepoints).
2. **Make the VM stack the primary GC root source.**
   `kagari-gc` is already a nonmoving mark-sweep collector. Because live script
   values reside on a contiguous VM value stack, the collector can trace active
   stack frames directly at safepoints without per-slot root leases or
   closure-exit rituals.
3. **Separate the internal VM kernel from the external Host boundary.**
   Trusted runtime internals use a compact, low-overhead heap/stack kernel
   isolated behind a small audited `unsafe` boundary. Untrusted or external Rust
   host code interacts strictly through safe, ergonomic handles (`HandleScope`
   and `Root<T>`).
4. **Stratify Native calls by actual capability.**
   Operations that cannot allocate, collect, or reenter scripts must not pay for
   activation frames, root scopes, or dynamic argument codecs.
5. **Use plain `&mut` split borrows — zero `RefCell` / `Rc` / `Cell` in runtime
   internals.**
   Today's `kagari-runtime` accumulates 51 `RefCell`s, 51 `Cell`s, 55
   `OnceLock`s, and 16 `Rc`s largely because `memory.scope(&self.resources, ...)`
   closure borrows and hot-path lazy caches force interior mutability through
   the entire call tree. Under the target architecture, all read-only metadata
   is precomputed into immutable `Arc<ProgramImage>`, and single-threaded
   `Runtime` internals use direct Rust field split-borrows (`&mut heap`,
   `&mut vm`, `&mut apps`, `&mut hosts`, `&mut tasks`), `Option::take` for cold
   debugger callbacks, 4-byte index handles instead of `Rc`/`Weak`, and explicit
   fallible integer borrow counters (`HostSlot::borrow_state: i32` returning
   `NativeError::BorrowConflict`, never `RefCell` panics that could crash a game
   server). Internal synchronization primitives are restricted strictly to
   cross-thread boundaries (`InterruptFlag`, `SharedProgram` `ArcSwap`,
   cross-thread `Root<T>` drop queue, and `Engine`-level `PagePool` /
   `VmScratch` pools).

### Reference Mechanisms and Differing Assumptions

- **PUC Lua 5.4 (interpreter & calling convention):** Contiguous register/value
  stack, overlapping call windows (zero-copy argument passing), compact
  fixed-width 32-bit register instructions, and safepoint/hook checks at
  backward jumps and calls. *Difference:* Lua is dynamically typed with 16-byte
  tagged `TValue` slots; Kagari is statically typed and can use untagged 8-byte
  slots for monomorphic/concrete frames while retaining checked integer
  overflow traps.
- **OpenJDK HotSpot (managed runtime & GC boundary):** Stack-driven precise
  root scanning, safepoint polling at loop back-edges and method entries,
  `HandleMark` / JNI local-vs-global handles, and tiered native dispatch
  (compiler/VM intrinsics vs. fast leaf calls vs. full managed/JNI transitions).
  *Difference:* Kagari runs a single-threaded nonmoving mark-sweep heap per
  runtime instance (no concurrent pointer relocation or multi-thread
  stop-the-world coordination needed inside one runtime).
- **V8 (`HandleScope`):** O(1) mark-and-truncate handle stack for call-scoped
  managed references passed across native/host callbacks.

## 3. Crate Consolidation, Module Layout, and Core Data Structures

### Crate and Module Simplification

Today `kagari-runtime/src/` spans **40+ top-level modules**, `Runtime` holds
**25 fields and 7 separate caches**, and `kagari-gc` lives in a separate crate
unaware of Kagari object tags or `VmStack`, forcing a thick translation layer
(`ManagedMemory`, `ExecutionRoots`, four value carriers, and `TypeId` downcasts).

Target crate and module topology:

- **Clean `.kbc` boundary (`kagari-bytecode` → `kagari-runtime`):**
  `RE01`–`RE02` keep the runtime independent of compiler/MIR internals. Starting
  at `RE03` (paired with [`MC03`](compiler-mir-architecture-design.md#6-compile-time-kbc-emission--fast-on-verifier-mc03)),
  `kagari-compiler` emits compact Dual-Bank (`refs` + `scalars`) `CompactOp(u32)`
  `.kbc` bytecode with Two-Pool LSRA, dual call-window coalescing, and `O(N)`
  peephole fusion already completed at compile time — so `kagari-runtime`
  performs **only** single-pass `O(N)` validation (+ independent `park_liveness`
  derivation for `is_async` functions only) and direct index/offset/native/string
  linking when building `ProgramImage` (zero duplicate register allocator or
  peephole engine at load time).
- **Fold `kagari-gc` into `kagari-runtime` as `heap/`.** As in Lua 5.4, QuickJS,
  V8, and HotSpot, object headers (`ObjHeader` / `ObjKind`), stack scanning, and
  collection belong to one VM kernel.
- **Collapse 40+ top-level runtime modules into 6 orthogonal subsystems:**

```text
kagari-runtime/src/
├── lib.rs       // Thin public facade: Runtime, RuntimeConfig, public Handle/Root/Host API
├── heap/        // 1. Heap & objects: ObjHeader, ObjKind, flat layouts, GcHeap, HandleScope, RootSlab
├── code/        // 2. Shared immutable ProgramImage, SharedProgram hot reload, CompactOp, layouts, vtables
├── vm/          // 3. Execution kernel: VmState, CallFrame, single run_loop, Safepoint, Trap/ErrorTrace
├── native/      // 4. Native & host boundary: Tier 0/1/2 dispatch, NativeCtx, HostBorrowTable
├── task/        // 5. Async & coroutines: FutureObj, TaskScope, suspended frame snapshot/resume
└── debug/       // 6. Optional observer/debugger hooks (zero cost when None; activated via safepoint_flag)
```

### Core Data Structure Sketches

> Note: The Rust structs below are conceptual architectural sketches fixing
> ownership and data flow, not final field-level ABI definitions.

#### Top-Level Ownership Split: Shared `ProgramImage` vs. Per-Actor `Runtime`

For game-server **one-actor, one-runtime** workloads (10,000–100,000 concurrent
actors running the same scripts), every read-only artifact lives **once** in
`Send + Sync` shared storage (`Engine` + `ProgramImage`), while each per-actor
`Runtime` holds only tiny mutable execution state (~5–16 KB idle):

```text
/// Shared append-only chunked pool for GC_IMMORTAL StringObj literals (Send + Sync).
/// Owned by SharedProgram (outlives all retired ProgramImages so literals that escaped
/// into statics or heap objects never dangle when an older ProgramImage is reclaimed).
pub(crate) struct StringLiteralPool { ... }

/// Immutable shared executable image (1 copy per server, Send + Sync, 0 bytes per Actor).
/// Holds monomorphized PreparedFuncs, active_funcs, layouts, vtables, NativeEntries,
/// and HostTypeMetas. String literals live in SharedProgram::literals.
pub(crate) struct ProgramImage { ... }

/// Atomic hot-reload coordinator shared by 1..N Actors (1 reload publishes to all Actors in O(1)).
pub struct SharedProgram {
    literals: Arc<StringLiteralPool>, // append-only deduplicated immortal StringObj pool (never UAFs)
    current: ArcSwap<ProgramImage>,   // atomic pointer swap after full validation + exact-baseline CAS
    publish_state: Mutex<PublishHistory>, // cold lock (reload-only): exact current epoch + cumulative RetainedDemandSet
    epoch: AtomicU64,
}

/// Per-Actor isolated execution instance (1 Runtime = 1 Program instance; 6 lightweight fields; !Sync).
/// Multi-instance isolation uses separate lightweight Runtimes sharing one SharedProgram / ProgramImage,
/// eliminating cross-App layout_id / vtable_id / statics identity collisions on a shared heap.
pub struct Runtime {
    pub(crate) heap: GcHeap,                   // 1. Actor-private 4 KB pages (backed by Engine PagePool) + RootSlab
    pub(crate) vm: VmState,                    // 2. Safepoint/interrupt flags + ErrorOriginTable (borrows VmScratch on call)
    pub(crate) code: ProgramState,             // 3. Single Program installation: Arc<ProgramImage> + retained old versions + actor-local statics
    pub(crate) hosts: HostStore,               // 4. Actor-private HostSlot slab (HostTypeMeta lives in ProgramImage)
    pub(crate) tasks: Option<Box<TaskRuntime>>, // 5. Lazy TaskScope & queues (None = 8B until first async spawn)
    pub(crate) debug: Option<Box<DebugState>>, // 6. Optional debugger/observer (cold; None by default)
}
```

#### `heap/`: 8-Byte Unified `ObjHeader`, Flat Layouts, Immortal Literals, and Pooled `GcHeap`

```text
/// Unified 8-byte header shared by every managed object.
/// Eliminates TypeId downcasts and external descriptor table lookups on hot paths.
#[repr(C)]
pub(crate) struct ObjHeader {
    pub kind: ObjKind,   // u8: String | ArrayScalar | ArrayRef | Struct | Enum | Tuple | Closure | CellScalar | CellRef | Future | NativeObj | HostHandle | InterfaceScalar | InterfaceRef
    pub gc_color: u8,    // White | Gray | Black | GC_OLD (bit 5, reserved) | GC_LARGE (bit 6) | GC_IMMORTAL (bit 7)
    pub layout_id: u16,  // Direct index into image.layouts[layout_id] (no hash lookup)
    pub aux: u32,        // Struct ref_field_count, Enum (variant_tag<<16)|ref_count, Array len, Interface vtable_id, Closure capture counts
}

/// Pointer-sized non-null VM-internal managed pointer (`8 B` on 64-bit, `4 B` on `wasm32`).
/// Never stores 0 (NonNull validity invariant).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub(crate) struct GcPtr(NonNull<ObjHeader>);

/// Pointer-sized nullable reference slot carrier (`None` == 0usize via NonNull niche — Miri-clean;
/// `size_of::<GcSlot>() == size_of::<usize>()`, asserted `== 8` under `target_pointer_width = "64"`).
/// Used for `VmScratch::refs`, nullable object fields, and `FutureObj::saved_refs`.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
#[repr(transparent)]
pub(crate) struct GcSlot(Option<GcPtr>);
impl GcSlot { pub const NULL: Self = Self(None); }

pub(crate) struct GcHeap {
    allocator: PageAllocator,   // nonmoving 4 KB lazy pages backed by Engine-shared PagePool
    marking: bool,              // fast-path write-barrier guard
    alloc_bytes: usize,
    next_gc_threshold: usize,   // configurable: 16–32 KB in actor mode, 256 KB general default
    max_bytes: usize,
    root_table: RootSlab,       // cross-call persistent Root<T> slab (empty until first Root<T>)
    // Note: gray_stack and handle_stack live in borrowed VmScratch during calls -> 0B when idle!
}
```

Flat single-allocation physical object layouts (zero secondary pointer chases):

- **`StructObj`**: `[ObjHeader] [optional tail shape] [refs: [GcSlot]] [scalars: [u64]]`.
  The checked allocation `Layout` owns alignment and tail offsets. Linking
  maps declared fields to bank and offset; GC reads the initialized reference
  tail directly without a layout-table lookup. Reference fields are never
  stored as integer bits, and Wasm uses the target's pointer width.
- **`EnumObj` & unboxed `Option` niches**:
  - **Zero-allocation immediate `Option`s:** Single-layer `Option<NonNullRef>`
    (`Option<String>`, `Option<Struct>`, `Option<HostHandle>`, etc.) uses the
    null-pointer niche directly in `VmScratch::refs` (`0` = `None`, non-null
    `GcPtr` = `Some(ptr)`, 0 heap allocations, skipped naturally by GC when
    `0`). Single-layer `Option<Scalar32>` (`i8..i32`, `u8..u32`, `bool`, `char`,
    `f32`, fieldless C-like enums) packs `None = 0` and
    `Some(bits32) = (1u64 << 32) | (bits32 as u32 as u64)` in `VmScratch::scalars`
    (0 heap allocations — eliminating `EnumObj` churn on `HashMap::get`,
    `Str::find`, and `Iterator::next`).
  - **General heap `EnumObj`** (multi-field enums, `Result<T, E>`, `Option<i64>`,
    nested `Option<Option<...>>`):
    `[ObjHeader with variant] [optional tail shape] [refs: [GcSlot]] [scalars: [u64]]`
    — flat and drop-free like `StructObj`. GC follows the reference tail
    without consulting a layout table. Carries **no** inline
    `Option<Arc<ErrorTrace>>` field; `Result::Err` origins live out-of-line in
    `ErrorOriginTable` (`vm/` below) so ordinary enums (`Result::Ok`, user
    enums) pay 0 extra bytes and 0 sweep-time `Drop` cost.
- **`ArrayObj`** (fixed length at construction in Kagari, 8B header):
  `[ObjHeader (8B, aux = len)] [elems: [u64] or [GcSlot]]` — one allocation
  with a checked `u32` length, target-specific element alignment and short
  typed accessors. GC skips the scalar tail entirely.
- **`StringObj`**: `[ObjHeader (8B)] [len: u32] [hash: u32] [utf8: [u8; len]]`
  — one allocation, UTF-8 bytes inline. Script string literals are laid out
  identically inside `SharedProgram::literals` (`Arc<StringLiteralPool>`,
  append-only and deduplicated across reloads) with `GC_IMMORTAL` set in
  `ObjHeader::gc_color` and a precomputed non-zero `hash`: **zero branch on
  read**, **zero per-actor heap duplication**, skipped in 1 check during GC
  Mark, and **guaranteed valid across `ProgramImage` retirement** (so literals
  that escape into `statics` or heap objects never UAF when old code images
  are reclaimed). Dynamically allocated strings start with `hash = 0`
  (lazy hash computed & cached only on first `HashMap` lookup or `StrEq` slow
  path); `StrEq` short-circuits in order: pointer equality (instant O(1) for
  immortal literals) → `len` equality → non-zero `hash` equality → `memcmp`.
- **`CellObj` (16 B mutable capture cell)**:
  `[ObjHeader] [value: u64 or GcSlot]` — allocated
  only for variables actually mutated across a closure (read-only captures are
  copied directly into `ClosureObj::captures`); single instruction `CellGet` /
  `CellSet` directly at `ptr + 8`, closing the 43.73x gap on
  `forms_capture_cell`.
- **`ClosureObj` (16–24 B header on 64-bit)**:
  `[ObjHeader (8B, aux = (capture_count << 16) | ref_capture_count)] [func: *const PreparedFunc] [image_id / owner_image] [ref captures: [GcSlot]] [scalar captures: [u64]]`
  — pins the exact immutable `PreparedFunc` AND unambiguously identifies its
  owning `Arc<ProgramImage>` (never guessing image epoch from a shared function
  pointer; kept alive by `active_image` or `ProgramState::retained_images`
  until GC sweep); leading `ref_capture_count` captures (including `Cell`-captured
  scalars boxed into `CellObj`) are GC-traced in the ref bank.
- **`InterfaceObj` (16 B dynamic trait object, zero padding)**:
  `[ObjHeader (aux = vtable_id)] [receiver: GcSlot]` for the RE01 script
  struct profile; future scalar receivers use `u64` in a distinct layout.
  — 1-step dispatch via `active_image.vtables[header.aux].methods[method_idx]`,
  replacing `InterfaceCache` / `DescriptionCache` / `MethodInvocation`.
- **`HostHandleObj` (16 B script proxy for `host struct`)**:
  `[ObjHeader (8B, layout_id = host_type_id, aux = readonly_flag)] [slot_index: u32] [generation: u32]`
  — readonly views share `(slot_index, generation)` with `readonly_flag = 1`,
  preserving Kagari's alias-mutable readonly-view semantics.

#### `vm/`: Lock-Free TLS `VmScratch` Pool, Dual-Bank Value Stacks, 24-Byte `CallFrame`, and Interrupt Bit

On a multi-core game server with 50,000 actors on 16 worker threads, 99.9% of
actors are idle at any millisecond (even `await`-suspended frames live in
compact `FutureObj` inline tails on the heap, leaving the active VM stacks
empty). To avoid any `Mutex` contention on short calls (e.g., 30–80 ns ticks)
**and** stay 100% safe when a Host callback inside `Actor A` synchronously
invokes `Actor B` on the **same worker thread**, `RuntimeConfig::actor()` pops
a `VmScratch` from a **lock-free `thread_local!` `Vec<VmScratch>` LIFO pool**
on top-level call entry (~1–2 ns at depth 1, 0 bytes retained per sleeping
actor, hot in L1/L2 cache, automatically supplying a second `VmScratch` on
nested same-thread cross-actor calls), while `RuntimeConfig::dedicated()` embeds
`VmScratch` directly inside `Runtime` (0 ns borrow cost for single-runtime /
client loops):

```text
/// Popped from lock-free thread_local! Vec<VmScratch> LIFO pool (actor mode) or embedded (dedicated mode).
/// Splitting scalars and refs into two contiguous banks enables simultaneous zero-copy overlapping call windows
/// for both reference and scalar arguments while reducing GC stack scanning to a single slice `refs[0..ref_top)`.
pub(crate) struct VmScratch {
    pub scalars: Vec<u64>,         // contiguous 8-byte scalar stack (skipped by GC)
    pub refs: Vec<GcSlot>,         // contiguous GC-traced nullable reference stack (GcSlot::NULL == 0; Miri-clean)
    pub frames: Vec<CallFrame>,    // active call stack (24 bytes/frame, zero heap allocation)
    pub handle_stack: Vec<GcPtr>,  // call-scoped HandleScope root stack (O(1) truncate on exit)
    pub gray_stack: Vec<GcPtr>,    // GC mark worklist
}

pub(crate) struct VmState {
    pub safepoint_flag: u32,           // merged bitflags: GC_DUE | INTERRUPTED | TASK_CANCELLED | DEBUG_STEP
    pub interrupt: InterruptFlag,      // whole-runtime emergency stop / Watchdog handle synced into safepoint_flag
    pub err_origins: ErrorOriginTable, // nonmoving-GC side table for lazy Result::Err traces
    pub max_frames: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct CallFrame {
    pub func: *const PreparedFunc, // pinned immutable monomorphized body
    pub pc: u32,                   // index into PreparedFunc::ops (updated on call/safepoint/trap, pinned in reg during run_loop)
    pub s_base: u32,               // start offset of this frame in VmScratch::scalars
    pub r_base: u32,               // start offset of this frame in VmScratch::refs
    pub ret_reg: u16,              // caller-frame-relative return register index (in caller's scalar or ref bank)
    pub flags: u16,                // bit 0 = ret_is_ref | async | native-boundary | tail-elided flags
}
// size_of::<CallFrame>() == 24 bytes on 64-bit (`#[cfg(target_pointer_width = "64")]`)
```

#### `code/`: Fixed-Width `CompactOp`, Monomorphized `PreparedFunc`, `VTable`, and O(1) Hot Reload

All script generics are **monomorphized at compile time** (Rust/C++ model): the
runtime executes exclusively concrete `PreparedFunc` units — eliminating
`GenericEnv`, `slot_ref_mask`, `CallBound`, and runtime type erasure completely
while sharing the single `Arc<ProgramImage>` at **0 bytes per Actor**.

```text
/// Fixed 4-byte instruction word (little-endian bits 31..24 | 23..16 | 15..8 | 7..0; `op:8` in low byte).
/// Authoritative 5-consumer spec shared by emitter, verifier, disassembler, Cranelift lifter, and VM.
/// Single-word forms (1 word, +1 PC):
///   ABC : [c:8][b:8][a:8][op:8]     3-register ops (AddI32, GetField, ArrayGet, ...)
///   ABx : [bx:16][a:8][op:8]        constants / statics / narrow helpers
///   AsBx: [sbx:i16][a:8][op:8]      unconditional jumps & simple branches (offset relative to start PC)
/// Inline multi-word forms (Word 1+ read inline via `*ip` — 0 extra dispatch, same L1 line):
///   CallDirect   : Word 0 [ret_reg:8][s_arg_base:8][r_arg_base:8][op:8], Word 1 [flags:8][target_id:24]
///                  (strictly 24-bit target_id + 8-bit flags; eliminates hot-path CallSite heap indirection)
///   CallClosure / CallInterface: explicit receiver register + verified signature/contract evidence
///                  (permitted an explicit extension word; NOT crammed into CallDirect's 2-word layout)
///   JumpIf*      : Word 0 [flags:8][rhs_or_imm8:8][lhs:8][op:8],         Word 1 [branch_offset:i32]
///   ForLoop* : Word 0 [step_imm8:8][limit:8][idx:8][op:8],           Word 1 [back_offset:i32]
///   Jump*Long: Word 0 [0:8][0:8][cond_or_0:8][op:8],                 Word 1 [offset:i32] (for >i16 branches)
///   LoadConstWide: Word 0 [0:8][0:8][dst:8][op:8],                   Word 1 [0:8][const_id:24]
/// Wide-index escape (canonical prefix for >255 register indices ONLY, up to u16 per bank):
///   Op::Wide : [c_hi:8][b_hi:8][a_hi:8][OP_WIDE:8] immediately preceding a primary word (length 1+primary_len);
///              never chained/trailing; unused high-byte lanes MUST be 0; only `pc_wide` is a legal jump target.
///   All relative offsets (`AsBx`, 2-word `i32`, `Switch`) are relative to the instruction start PC (`pc_wide` or Word 0).
///   Per-module u16 static/field limits fail compilation deterministically with `CompileLimitExceeded`.
#[derive(Clone, Copy)]
#[repr(transparent)]
pub(crate) struct CompactOp(pub u32);

pub(crate) struct PreparedFunc {
    pub ops: Box<[CompactOp]>,                  // 4B hot instruction stream (with inline 2-word Call/Branch/ForLoop)
    pub consts: Box<[u64]>,                     // scalars or GC_IMMORTAL StringObj ptrs (owned by SharedProgram::literals)
    /// Signature-only parameter prefixes: invariant across body-only hot reloads!
    ///   refs[0 .. ref_param_count)                    = incoming Ref / OptionRef params
    ///   refs[ref_param_count .. total_refs)           = body-private ref locals
    ///   refs[total_refs .. total_refs + max_out_refs) = outgoing ref call window (zeroed on entry with locals)
    ///   scalars[0 .. scalar_param_count)              = incoming scalar / OptionScalar32 params
    ///   scalars[scalar_param_count .. total_scalars)  = body-private scalar locals
    ///   scalars[total_scalars .. total_scalars + max_out_scalars) = outgoing scalar call window
    pub ref_param_count: u16,
    pub total_refs: u16,
    pub max_out_refs: u16,
    pub scalar_param_count: u16,
    pub total_scalars: u16,
    pub max_out_scalars: u16,
    pub bound_call_sites: Box<[BoundCallSite]>, // cold side table ONLY for NativeCallableApplication bound callbacks
    pub park_liveness: Option<Box<[ParkLiveness]>>, // cold per-await live-ref bitmasks over 0..total_refs
    pub debug_info: Option<Box<FuncDebugInfo>>, // cold PC -> source line/name/epoch (read only on trap/debug)
}

pub(crate) struct VTable {
    pub trait_id: u32,
    pub concrete_type_id: u32,       // supports future interface downcast
    pub methods: Box<[VTableEntry]>, // logical call slots (hot-reload aware) or Native entries
}

/// Shared, immutable, Send + Sync executable image (1 copy across all Actors).
/// Under Kagari's compatible-reload contract (no deletions, frozen existing layouts,
/// additions only — see docs/spec/module-activation.md), building ProgramImage v2
/// inherits `lineage_id` and exact v1 slot IDs by **concrete application identity** —
/// `CompiledInstanceKey` for `active_funcs`, `ConcreteTypeIdentity` for `layouts`
/// (distinguishing e.g. `Box<i32>` vs `Box<String>`), `ConcreteVTableKey` for
/// `vtables`, and canonical `DefinitionId` for non-generic `static_meta` — and
/// appends all newly added entries at the tail: zero tombstones, zero layout drift.
pub(crate) struct ProgramImage {
    pub lineage_id: u64,                         // stable across compatible reloads; validated by Program/SharedProgram TypedFunc
    pub epoch: u64,
    pub literals: Arc<StringLiteralPool>,        // keeps SharedProgram::literals alive for standalone Programs too
    pub funcs: Box<[Arc<PreparedFunc>]>,         // unchanged functions reused via Arc across reloads
    pub active_funcs: Box<[*const PreparedFunc]>, // logical function slot -> active PreparedFunc ptr
    pub layouts: Box<[StructLayout]>,            // append-only, indexed by ObjHeader::layout_id
    pub vtables: Box<[VTable]>,                  // append-only, indexed by InterfaceObj::aux
    pub native_entries: Box<[NativeEntry]>,      // Tier 0/1/2 linked native callbacks (shared!)
    pub host_types: Box<[HostTypeMeta]>,         // Host field getter/setter tables + cold nested-path extensions
    pub reflection: Option<Box<ReflectionCatalog>>, // cold compile-time attributes (#[handler], #[persist]); 0B/Actor
    pub static_meta: Box<[StaticMeta]>,          // append-only per-static { is_ref, const_init, init_func }
}

/// Single per-Runtime program installation state (1 Runtime = 1 Program; O(1) shared hot-reload sync).
pub(crate) struct ProgramState {
    pub shared: Option<Arc<SharedProgram>>,         // present when instantiated from SharedProgram
    pub active_image: Arc<ProgramImage>,            // synced at host top-level entry if shared.epoch changed
    /// Phase-1 (`RE01`) retention: keep full retired `Arc<ProgramImage>`s alive while any
    /// live CallFrame, ClosureObj, or FutureObj still executes a body from that epoch (preserving
    /// that epoch's constants, layouts, and type environment while ordinary inner calls dispatch
    /// via current `active_image.active_funcs`). Per-function fine-grained reclamation is an
    /// optional post-lifecycle optimization.
    pub retained_images: Vec<Arc<ProgramImage>>,
    /// Per-actor GC mark side-table parallel to `retained_images` (empty when `retained_images.is_empty()`).
    /// NEVER store GC mark bits on shared `Arc<ProgramImage>`, which would race across concurrent actor GCs!
    pub retained_image_marks: Vec<bool>,
    pub statics: Vec<u64>,                          // len == active_image.static_meta.len() inside run_loop (0B if static_count == 0)
    pub static_states: Vec<u8>,                     // Uninit | Initializing | Ready | Failed (lazy static activation + cycle detection)
}
```

**Module `static`, monomorphized reload coverage, shared publication contract, and candidate-session retirement:**

- **Zero bounds check in `run_loop`, zero reload storm:** `ProgramImage`
  allocates slots only for reachable `static` declarations in the program (0
  bytes if none). Whenever an actor syncs `active_image` on a top-level call
  after a reload that appended new `static`s, it extends `statics` /
  `static_states` once with `Uninitialized`. Inside `run_loop`,
  `id < statics.len()` is guaranteed, so `LoadStatic(id)` / `StoreStatic(id)`
  needs only one predicted 1-byte check (`static_states[id] == READY`) before
  direct array access. Pure-constant initializers set `StaticMeta::const_init`
  so first access fills the slot without pushing an initializer `CallFrame`.
- **Full retained-demand coverage under monomorphization:** When compiling a
  reload candidate against a baseline `ProgramImage` / manifest, the compiler
  unions the baseline's retained demand envelope (concrete functions, concrete
  layouts, constructors, and concrete interface vtables) into the monomorphizer
  worklist so items still reachable from parked v1 `Future`s or `Closure`s
  (e.g., `helper<Foo>` modified in v2, or boxing a concrete `T` into an
  interface even if v2 source removed its last direct site) are emitted in v2.
  On source-free reload, `SharedProgram::reload` verifies **complete
  retained-demand coverage across functions (`active_funcs`), layouts
  (`layouts`), constructors, and interface `vtables`** before publishing; any
  missing coverage rejects the entire candidate atomically without advancing
  the epoch.
- **Two-step `SharedProgram::reload()` publication contract (end-to-end bound
  baseline + all-or-nothing actor adoption):**
  1. **Cluster-wide candidate availability (`compile_*_for_reload` → `shared.stage_reload(&new_prog)` → `shared.commit(cand)`):**
     Background compilation against `&baseline` embeds the exact baseline
     installation identity and `base_epoch` directly into the candidate
     `Program` / manifest. `shared.stage_reload(&new_prog)` verifies that
     `new_prog`'s embedded baseline matches `shared`'s live `(program_id, epoch)`
     (so a candidate compiled against A cannot be re-stamped with B's identity
     if B published before staging!) and binds it inseparably into
     `ReloadCandidate`. On `commit(cand)` under the cold `publish_state` lock,
     `SharedProgram` re-verifies that `cand.base_id` and `cand.base_epoch`
     still match the live coordinator state (rejecting stale concurrent
     candidates such as C prepared against A after B published) and verifies
     complete coverage of the **cumulative** `RetainedDemandSet`. Only then
     does it merge any new demands into `PublishHistory`, swap `ArcSwap` to v2,
     and advance `epoch`. O(1) `ArcSwap` makes v2 *available* to subscribing
     actors without a stop-the-world pause; it does **not** mutate actors
     mid-execution.
  2. **Per-actor switch boundary (strong exception safety):** Each subscribing
     `Runtime` checks `shared.epoch` exclusively at a **host top-level entry /
     drive boundary** (zero active synchronous frames or host callbacks). An
     actor currently inside a native callback finishes its active top-level
     call on v1 and switches cleanly on its next top-level entry. Before
     mutating any local state, the actor completes all fallible capacity
     reservations (`statics.try_reserve(...)`, `static_states.try_reserve(...)`,
     `retained_images.try_reserve(1)`, `retained_image_marks.try_reserve(1)`);
     on OOM, the actor retains its complete v1 `active_image` and arrays
     untouched (never pairing a v3 `active_image` with shorter v1 static
     arrays). Once reserved, pushing the superseded `Arc<ProgramImage>` into
     `retained_images`, extending new `Uninitialized` slots, and swapping
     `active_image` is infallible. *(Sole `RE01` retention strategy;
     per-function fine-grained reclamation is a future optimization, never
     implemented alongside full-image retention.)*
- **Preserving `static` reload semantics & retiring restricted candidate
  sessions:**
  1. **Preserve [module-activation.md](spec/module-activation.md#lazy-static-activation)
     `static` reload contract in `RE01` (including skipped epochs `A → C`):**
     Do **not** smuggle a spec change into `RE01` — already-`Ready` cells keep
     their live actor values, while still-`Uninitialized` cells preserve their
     introduction-time initializer recipe (carried via `PublishHistory` so an
     actor jumping `A → C` adopts `B`'s introduction recipe for `COUNT`,
     executing `B`'s recipe on first read with inner ordinary calls selecting
     `C`, and incompatible initializer recipe changes remain rejected on
     reload).
  2. **Retire restricted candidate sessions (in `RE03`/`RE04`):** Pre-publication
     trial execution on a half-isolated live actor heap (and its per-write
     `candidate_access` check on `SetField`) is retired; hosts wishing to test
     candidate code before publishing instantiate an independent disposable
     `Runtime` (note: a disposable `Runtime` isolates the script heap and
     `static`s, not external side effects from real writable host bindings —
     use mock or readonly host bindings for dry runs).

#### `native/`: Shared `NativeEntry` / `HostTypeMeta`, Actor-Local `HostStore`, and Ergonomic `NativeCtx`

`NativeEntry[]` and `HostTypeMeta[]` live once inside shared `ProgramImage`
(0 bytes per Actor). Each Actor's `HostStore` holds only its own live host
object slots (0 bytes allocated until the actor inserts a host handle):

```text
pub(crate) enum NativeEntry {
    /// Tier 0: lowered at link time to dedicated VM instructions; never called via this table.
    Intrinsic(IntrinsicOp),
    /// Tier 1a: pure compute / readonly inspection (no NativeCtx, LeafReadArg params, LeafRet return
    /// incl. unboxed OptionScalar32/OptionRef). Carries optional erased `ctx` pointer so closures
    /// capturing readonly config (e.g. Arc<ConfigDb>) stay on the ~3–5 ns Tier-1 fast path!
    LeafRead {
        func: fn(*const (), &VmReadView<'_>, *const GcPtr, *const u64) -> Result<u64, TrapReason>,
        ctx: *const (),
        drop_ctx: Option<fn(*const ())>,
    },
    /// Tier 1b: non-GC-allocating, non-reentrant mutable leaf adapter (RefMut<'_, NativeData> or
    /// HostMut<'_, H>, e.g. `player.heal(10)`, `world.tick += 1`, `Vec<i32>::push`). Cannot allocate
    /// GC objects or reenter scripts -> zero HandleScope push, zero VmScratch realloc, ~4–6 ns!
    LeafMut {
        func: fn(*const (), &mut VmLeafMutView<'_>, *const GcPtr, *const u64) -> Result<u64, TrapReason>,
        ctx: *const (),
        drop_ctx: Option<fn(*const ())>,
    },
    /// Tier 2: GC-allocating, Trace-container-mutating, or script-reentrant adapter. Receives stack
    /// coordinates `(r_arg_base, s_arg_base)` (NEVER raw slices into VmScratch, which would dangle
    /// if reentry reallocates Vec!); adapter unpacks scalars by value and roots refs into
    /// handle_stack as Handle<'scope, T> before invoking the user closure.
    Managed(Arc<dyn Fn(&mut NativeCtx<'_>, u32 /* r_arg_base */, u32 /* s_arg_base */) -> NativeResult<u64> + Send + Sync>),
}

/// Actor-local Host object pool and dynamic borrow tracker (replaces HostRegistry +
/// HostBorrowTable + PreparedHostTypes + AdmittedPaths).
pub(crate) struct HostStore {
    slots: Vec<HostSlot>,       // dense slab (0 hash lookups; empty until first insert_host / scope_host)
    free_head: Option<u32>,
}

enum HostPayload {
    Empty,
    Owned(Box<dyn Any + Send>),                 // owned via rt.insert_host(...)
    Scoped { ptr: NonNull<()>, type_id: TypeId }, // ephemeral borrow via rt.scope_host(&mut data, ...); RAII Drop clears & bumps generation
}

struct HostSlot {
    generation: u32,                     // detects stale HostHandleObj (bumped on remove_host & scope_host Drop)
    borrow_state: i32,                   // 0 = free, >0 = shared (&T) count, -1 = exclusive (&mut T)
    type_id: u16,
    flags: u16,
    payload: HostPayload,                // always outside the GC heap
}

/// Sole context passed to Tier-2 Native/Host callbacks. Drop truncates handle_stack in O(1).
pub struct NativeCtx<'a> {
    rt: &'a mut Runtime,
    handle_mark: usize,
}

/// Call-scoped managed handle: 4-byte Copy index into heap.handle_stack; survives GC inside callback.
#[derive(Clone, Copy)]
pub struct Handle<'scope, T> { slot: u32, _marker: PhantomData<(&'scope (), T)> }

/// Cross-call persistent managed handle into heap.root_table with generation check.
pub struct Root<T> { id: u32, generation: u32, _marker: PhantomData<T> }
```

#### `task/`: Suspended `FutureObj` and Unified `TaskRuntime`

```text
/// Cold or suspended async frame on the GC heap — single flat GC allocation
/// with inline tail `[saved_refs: [GcPtr; total_refs]][saved_scalars: [u64; total_scalars]]`
/// (ZERO `Box<[u64]>`, ZERO Rust `Drop`, safely reclaimed by bitmap/large-object sweep
/// even when cancelled while suspended). GC scans `[0..total_refs)` directly via `self.func`.
#[repr(C)]
pub(crate) struct FutureObj {
    pub header: ObjHeader,               // kind = Future, aux = (state << 16) | total_refs
    pub func: *const PreparedFunc,       // pinned async fn body (kept alive by active_image or retained_images)
    pub pc: u32,
    pub spawn_pc: u32,                   // 4B raw PC in spawn_func
    pub spawn_func: *const PreparedFunc, // 8B raw spawn site (zero string alloc on spawn)
    pub parent_task: u32,                // u32::MAX if host-admitted; links async causal chain
    pub total_scalars: u32,
    // Inline variable-length tail inside the same GC allocation:
    // saved_refs:    [GcPtr; total_refs]    (copied out of VmScratch::refs on suspend)
    // saved_scalars: [u64;   total_scalars] (copied out of VmScratch::scalars on suspend)
}

/// Unified host-driven task scopes and queues (replaces Scheduler + GroupStore + TaskStore).
/// Stored as Option<Box<TaskRuntime>> on Runtime so sync actors pay only 8 bytes.
pub(crate) struct TaskRuntime {
    scopes: Vec<TaskScopeState>, // open/closed, capacity, active count
    tasks: Vec<TaskSlot>,        // Pending | Ready | Completed(u64, is_ref) | Cancelled | Failed (with per-task cancelled flag)
    ready_queue: VecDeque<u32>,  // drained by host drive calls
    active_task: Option<u32>,    // enables per-task cancellation without triggering whole-runtime InterruptFlag
}
```

#### `vm/` Error Traces: Two-Stage Capture (`ErrorOriginTable`) and Lazy Symbolization

Preserves [error-reporting.md](spec/error-reporting.md) semantics (both `Trap`
and `Result::Err` carry detached, hot-reload-safe call stacks and bounded async
provenance) while eliminating eager per-frame string allocation on every
`Result::Err` and every `scope.spawn`, and removing `Option<Arc<ErrorTrace>>`
from `EnumObj`:

```text
pub enum ErrTraceMode {
    /// Default: Trap always captures; Result::Err records a compact 16B/frame RawTrace
    /// in ErrorOriginTable and symbolizes lazily only if inspected/reported.
    RawLazy,
    /// High-frequency production mode: Trap always captures; Result::Err pays 0 cost.
    TrapOnly,
}

/// Compact 16-byte raw frame snapshot (0 string allocations, 0 debug-table lookups at capture time).
#[derive(Clone, Copy)]
pub(crate) struct RawFrame {
    pub func: *const PreparedFunc, // tagged low bit distinguishes NativeId vs Script *const PreparedFunc
    pub pc_and_flags: u32,         // bit 31 = tail_calls_elided, bits 0..31 = instruction offset
}

pub(crate) struct RawTrace {
    pub frames: SmallVec<[RawFrame; 16]>, // capped at 128 frames
    pub omitted: u32,
}

pub(crate) enum ErrTraceEntry {
    Raw(RawTrace),            // fast path: 16B/frame memcpy from VmScratch::frames
    Detached(Arc<ErrorTrace>), // materialized on demand or before retiring an old CodeVersion
}

/// Nonmoving-GC side table keyed by Result::Err GcPtr (0 bytes on EnumObj, 0 Drop on sweep).
pub(crate) struct ErrorOriginTable {
    mode: ErrTraceMode,
    entries: HashMap<GcPtr, ErrTraceEntry>,
}
```

Key mechanics:

1. **Zero steady-state cost for `Trap`:** Normal execution maintains only
   `VmState::frames`. On a trap, the runtime walks `vm.frames` once (including
   native boundary markers) and symbolizes directly via
   `PreparedFunc::debug_info` into a detached `Arc<ErrorTrace>`.
2. **Two-stage lazy capture for `Result::Err`:** Under `ErrTraceMode::RawLazy`,
   constructing `Result::Err` copies only `(func, pc_and_flags)` per active
   frame into `ErrorOriginTable` (e.g. 20 frames = 320 bytes, zero string
   allocations, zero line-table lookups). Full symbolization into a detached
   `Arc<ErrorTrace>` happens *only* if the `Err` actually escapes to the host,
   CLI, or an explicit trace query — errors handled locally via `match` /
   `unwrap_or` never pay symbolization cost.
3. **GC cleanup & zero old-code retention across hot reload:** Because `GcHeap`
   is nonmoving, `GcPtr` keys stay stable; GC sweep runs
   `entries.retain(|ptr, _| heap.is_marked(*ptr))` in O(live `Err`s). Before an
   actor drops a retired `Arc<ProgramImage>` from `ProgramState::retained_images`, any
   live `ErrTraceEntry::Raw` referencing a body owned by that image is materialized
   in-place to `Detached(Arc<ErrorTrace>)`, so retaining an `Err` value never
   pins retired code.
4. **Zero-alloc async provenance & ergonomic error propagation:**
   - `scope.spawn` stores only `(spawn_func, spawn_pc, parent_task)` (12 bytes)
     on `FutureObj` / `TaskSlot` — zero string allocation on the success path;
     `AsyncBoundary` frames are symbolized only when a task actually fails.
   - Both `?` (including `From` conversions) and `core::result::Result::map_err`
     forward the `ErrorOriginTable` entry from the old `Err` `GcPtr` to the new
     `Err` `GcPtr`, preserving root-cause stacks when adding context.
   - Expose read-only trace inspection to both host (`rt.error_trace(&val)`)
     and script (`Result::error_trace(&self) -> Option<String>`) so scripts that
     catch and log errors locally can still record full stack traces without
     exposing mutable runtime internals or retaining GC roots.

## 4. Target Architecture: Four Orthogonal Pillars and Core Flows

```mermaid
flowchart TD
    BC["Verified Bytecode + Linker"] --> Prep["Prepared Compact Instructions + Resolved Offsets/Slots"]
    Prep --> Loop["Single-Loop Register Interpreter (run_loop)"]
    Loop --> Stack["Contiguous VmState (u64 slots + CallFrames)"]
    Loop --> Heap["Internal GcHeap (Fast Alloc + Write Barrier)"]
    Stack -. "Direct Root Scan at Safepoint" .-> Heap
    Loop --> T0["Tier 0: VM Intrinsics (arr[i], len, checked_*)"]
    Loop --> T1["Tier 1: Leaf Native (&[u64] -> Result<u64, Trap>)"]
    Loop --> T2["Tier 2: Managed / Reentrant Native (NativeCtx + HandleScope)"]
    T2 --> Handles["HandleScope Stack + RootSlab"]
    Handles -. "Root Scan" .-> Heap
```

### Pillar 1: Unified Compact Value Layout and Dual-Bank Contiguous Value Stacks

- **8-byte untagged Dual-Bank slots (`refs` + `scalars`) with signature-invariant parameter prefixes:**
  - Splitting `VmScratch` into **`refs: Vec<GcPtr>`** and **`scalars: Vec<u64>`**
    eliminates the geometric conflict between GC ref/scalar separation and
    overlapping call windows. Every monomorphized function (`RE00`) lays out
    its two independent frame slices as:
    - `refs[0 .. ref_param_count)`: incoming `Ref` / `OptionRef` parameters
      (ordered purely by the frozen signature).
    - `refs[ref_param_count .. total_refs)`: body-private ref locals (`0` =
      null/uninitialized/`OptionRef::None`), plus outgoing ref call window
      `refs[total_refs .. total_refs + max_out_refs)`. Frame entry zeroes
      `refs[ref_param_count .. total_refs + max_out_refs)` once so incoming ref
      arguments stay intact and outgoing ref arguments remain safely GC-traced
      across multi-arg evaluation safepoints.
    - `scalars[0 .. scalar_param_count)`: incoming raw 64-bit scalar /
      `OptionScalar32` parameters (ordered purely by the frozen signature).
    - `scalars[scalar_param_count .. total_scalars)`: body-private scalar
      locals, plus outgoing scalar call window
      `scalars[total_scalars .. total_scalars + max_out_scalars)`. Completely
      skipped by GC.
  - **Hot-reload ABI immunity:** Because both parameter prefixes
    (`refs[0..ref_param_count)` and `scalars[0..scalar_param_count)`) depend
    solely on the frozen signature, a v2 body adding new ref or scalar locals
    never perturbs either bank's incoming parameter slots.
  - **Single-slice GC stack scanning (zero stack-map lookup):** GC traces the
    entire active VM stack as **one contiguous slice `scratch.refs[0..ref_top)`**
    without per-PC stack maps or per-frame range splitting.
  - **Zero-allocation `Option` niches:** `Option<NonNullRef>` uses `0` in `refs`
    and `Option<Scalar32>` uses `(1u64 << 32) | bits32` in `scalars`, eliminating
    heap `EnumObj` churn on `HashMap::get`, `Str::find`, and `Iterator::next`.
  - **No `initialized: [bool]` array & no NaN-boxing:** Static verification plus
    entry zeroing of `refs[ref_param_count .. total_refs + max_out_refs)` removes
    all per-operand initialization checks while keeping full-width 64-bit
    `i64`/`u64`/`f64` scalars unboxed.
  - **Full compile-time monomorphization & object-safe dynamic interfaces
    (`RE00`, zero runtime shared generics):** All generic functions, static
    generic trait methods, and non-overridable `IteratorExt` combinators are
    monomorphized at compile time (Rust/Go/C++ model). Dynamic interface values
    dispatch only fixed non-generic virtual methods (1D `VTable`, zero `M × N`
    generic-virtual-method bloat); concrete `NativeImport::callables` callback
    bindings (`[T]::eq`, `Sum`/`Product`) remain verified at load time. Because
    `ProgramImage` is shared across all actors, monomorphized code adds 0 bytes
    per Actor.
- **Fast dual-window call activation & `(s_base_ptr, r_base_ptr)` re-derivation rule:**
  Calling a function pushes a 24-byte `CallFrame` and advances `(s_base, r_base)`
  directly onto the caller's outgoing `(s_arg_base, r_arg_base)` windows inside
  `VmScratch` (zero heap allocation, simultaneous zero-copy overlapping windows
  for both refs and scalars, and zero `CallSite` side-table indirection via
  inline `CallDirect` words). **Pointer-safety invariant:** `run_loop`
  pins `(ip, s_base_ptr, r_base_ptr, consts_ptr)` in local registers across
  non-growing instructions within a frame, and **must re-derive both
  `s_base_ptr = scratch.scalars.as_mut_ptr().add(frame.s_base as usize)` and
  `r_base_ptr = scratch.refs.as_mut_ptr().add(frame.r_base as usize)`** after
  any transfer that may reallocate `VmScratch` (`Call*`, `CallNativeManaged`,
  `Await`, or slow-path calls). `run_loop` also caches
  `(active_image, statics_ptr, static_states_ptr)` in local variables.

### Pillar 2: Compact Prepared Instructions, Single-Loop Interpreter, and Simple Reentry

- **Compact fixed-width instruction words (`CompactOp(u32)` with extensions):**
  Verified `.kbc` v2 instructions execute directly as a dense 32-bit word stream
  (`ABC` / `ABx` / `AsBx` + `Op::Wide` escape + inline 2-word operands for
  `CallDirect`, `JumpIf*`, and `ForLoop*`). Dynamic calls encode a receiver
  and their own contract/result lanes. One logical word PC dispatches each
  instruction, replacing the oversized `ExecutionInstruction` enum. Constant pool indices, struct field byte/slot offsets, direct call
  slots, and native entry indices resolve once during linking.
- **Single continuous dispatch loop (`run_loop(rt, stop_depth)`):** Scalar ops,
  struct/tuple/enum field reads and writes, array indexing, fast-path object
  allocations, ordinary script calls/returns (including frames with managed
  references), and Tier-1 leaf natives (`LeafRead` and `LeafMut`) all execute
  inside one flat `loop` without unwinding cursors or re-entering closures.
- **Synchronous host reentry in 5 lines:** When a Tier-2 Native callback
  reenters a Kagari script function, it pushes a `CallFrame` onto the exact
  same `VmState` and calls `run_loop(rt, current_frame_depth)`, returning when
  `frames.len() == current_frame_depth`. No separate session/activation state
  machine is required.
- **Unified `safepoint_flag` preserving full cooperative cancellation
  boundaries (without business-layer `cx.poll()?` boilerplate):**
  - **Retire pervasive runtime `CancellationToken` plumbing and mandatory
    `cx.poll()?` boilerplate** across ordinary Tier-1 business host callbacks,
    registration APIs, and internal helper plumbing. (Frontend/IDE cancellation
    remains in `kagari-syntax` / `kagari-hir` / `kagari-analyzer`.)
  - Instead, piggyback a single `INTERRUPTED` bit onto `safepoint_flag` polled
    at **entry, calls, backward jumps (`JumpBack` / `ForLoop*`), explicit
    `Opcode::Poll`, and returns** alongside `GC_DUE`, `TASK_CANCELLED`, and
    `DEBUG_STEP` — preserving all existing [execution.md](spec/execution.md)
    cancellation boundaries while letting hosts cleanly interrupt runaway
    scripts via a lightweight `InterruptHandle`.
  - Heavier sandboxing controls (step/instruction budgets, hard memory quotas,
    strict long-native interruption policies) belong strictly to optional
    sandbox configuration/mode, never baseline runtime overhead. (When
    activated, update [execution.md](spec/execution.md) to reflect this
    boundary.)

#### Prepared ISA Blueprint (~108 `CompactOp(u32)` Opcodes) and Specialization / Fusion Policy

Keep the hot opcode table strictly within the **~100–120 opcode** L1 I-cache
sweet spot so `run_loop` stays within ~16–24 KB of machine code:

| Group | Representative Instructions | Count | Design Rule |
| --- | --- | --- | --- |
| **1. Data & Constants** | `MoveScalar`, `MoveRef`, `LoadImmI` (16-bit signed immediate), `LoadBool`, `LoadZero`, `LoadConst` (incl. immortal `StringObj`), `LoadStatic` / `StoreStatic` | ~11 | Small integers (`-32768..32767`) live inline in the instruction word, bypassing constant-pool loads; separate scalar/ref moves preserve bank verification. |
| **2. Hot Typed Arithmetic & Bitwise** | Dedicated checked `Add`/`Sub`/`Mul`/`Div`/`Rem`/`Neg` + bitwise ops for **`i32`, `i64`, `u64`, `f64`**; narrow/cold widths (`i8`/`i16`/`u8`/`u16`/`u32`/`f32`) share one `NumericNarrow` helper opcode | ~32 | Static typing grants zero-guard specialization on primary types without exploding opcode count for cold widths. |
| **3. Immediate Arithmetic** | `AddI32Imm`, `SubI32Imm`, `MulI32Imm`, `AddI64Imm`, `SubI64Imm` | ~7 | Eliminates `LoadImm` + dispatch on ubiquitous `i += 1`, `n - 1`, and `state * 3` steps. |
| **4. Fused Compare-Branch & Loops** | `Jump`, `JumpBack` (polls `safepoint_flag`), `JumpIfTrue`/`False`, **2-word `JumpIfLtI32`/`LeI32`/`EqI32`/`LtI64`/`LeI64`/`EqI64`/`LtF64`/`EqPtr`** (+ immediate variants), **2-word `ForLoopI32` / `ForLoopI64`** | ~22 | Word 1 carries a full signed `i32` branch offset read inline via `*ip` (Lua 5.4 style — zero second dispatch, no `±127` offset overflow); fuses `i += step; if i < limit { safepoint; jump_back }` into 1 loop-tail dispatch. |
| **5. Objects, Fields, Arrays & Cells** | `GetField`/`SetField` (`ptr + 8 + idx*8`), `GetEnumTag`, `MakeStruct`, `MakeEnum`, **`MakeErr`** (only `Result::Err` touches `ErrorOriginTable`), `OptionIsSome`/`OptionUnwrap`, `CellGet`/`CellSet`, `ArrayGet`/`ArraySet`/`ArrayLen`, `StrLen`/`StrEq`/`StrConcatN`, `HostGetField`/`HostSetField` | ~25 | Link-time resolved offsets; Tier-0 built-in instructions close 44x–80x array/cell/string gaps; unboxed `Option` ops avoid heap `EnumObj` allocation; `StrConcatN` allocates multi-segment concatenations in one pass. |
| **6. Calls, Dispatch, Async & Traps** | **2-word** `CallDirect` (O(1) `active_funcs[slot]`), `CallClosure`, `CallInterface` (`vtable`), `CallNativeLeafRead`/`CallNativeLeafMut` (Tier 1), `CallNativeManaged` (Tier 2), `TailCallSelf`, `Return`/`ReturnUnit`, `MakeFuture`, `Await`, `Trap` | ~16 | `CallDirect` embeds its target and banks directly; dynamic calls use explicit receivers and verified contracts. Arguments stage in typed locals before moving into the outgoing window (safe across argument `Await`); generated closure captures use separate checked prefixes. |

**Explicit specialization, superinstruction, and Rust dispatch policy:**

1. **Static type specialization — YES:** Zero runtime guards or deoptimization;
   dedicate opcodes only to hot primary types (`i32`/`i64`/`u64`/`f64`/refs) and
   funnel cold narrow widths into `NumericNarrow`.
2. **Targeted micro-fusion — YES (only the 4 proven high-ROI patterns above):**
   Compare+branch (`JumpIf*`), immediate arithmetic (`Add*Imm`/`MulI32Imm`),
   counted loop tails (`ForLoop*`), and Tier-0 stdlib intrinsics
   (`Array*`/`Str*`/`Cell*`). Any further fusion requires measured
   `benchmark_lua.py` histogram evidence (>5% dynamic instruction share).
3. **Aggressive general superinstructions (300–500+ opcodes) — NO:** Stable Rust
   dispatches via a `match` jump table (no C computed `goto`). Bloating the
   opcode table overflows the 32 KB L1 I-cache, degrades indirect-branch BTB
   prediction, complicates exact sub-expression trap origins
   ([error-reporting.md](spec/error-reporting.md)), and duplicates work better
   handled by future Cranelift JIT compilation of hot functions.
4. **Rust interpreter loop & anti-register-spill discipline:** Never write
   `CallFrame::pc` to memory on every instruction; keep `(ip, s_base_ptr,
   r_base_ptr, consts_ptr)` pinned in local registers inside `run_loop` and
   pass a compact state bundle to `#[cold] #[inline(never)]` out-of-line
   helpers for every complex/allocating/slow arm (GC collection, slow page
   allocation, `MakeErr`, Tier-2 Native entry, `Await`, Trap formatting, lazy
   static init, `StrConcatN`) so LLVM never spills hot VM pointers onto the
   native stack in the dispatch loop header (preventing the register-save
   regression observed in historical `BO17`).

#### Bytecode Preparation Boundary: Compile-Time LSRA & Peephole Fusion (`MC03`) vs. Load-Time `O(N)` Validation & Linking

To avoid maintaining duplicate register-allocation and fusion engines across
`kagari-compiler` and `kagari-runtime` — and to keep `ProgramImage` load and
hot-reload publication sub-millisecond — preparation splits cleanly along the
`.kbc` boundary (see
[Compiler & MIR Architecture (`MC01`–`MC03`)](compiler-mir-architecture-design.md)):

- **Compile-time `.kbc` emission (`kagari-compiler`, `MC03`) — runs once per
  compile/reload build (`O(N)` / `O(N log N)`):**
  1. **Backward Liveness + Exact-Type Two-Pool Dual-Bank LSRA (`O(N log N)`):**
     Fixes signature-only prefixes `refs[0 .. ref_param_count)` and
     `scalars[0 .. scalar_param_count)` and runs two independent Linear Scan
     pools over body-private SSA live intervals — reusing local and scratch
     slots **only within the same exact executable `MirTy`** — across **Ref
     bank** `refs[ref_param_count .. total_refs)` + transient outgoing window
     `max_out_refs` and **Scalar bank**
     `scalars[scalar_param_count .. total_scalars)` + transient outgoing window
     `max_out_scalars`. GC root scanning stays a single contiguous slice
     `refs[0..ref_top)` while compacting typical functions well below 256
     registers per bank.
  2. **Staging-to-window call protocol & independent window verification:**
     Evaluates all call arguments in typed local/staging slots inside
     `0..total_refs` / `0..total_scalars` (fully covered by current-frame
     `park_liveness` and debug-ref liveness across any argument `Await`;
     post-call whole-chain suspension belongs to `RE02`'s `FutureObj`
     frame-freeze contract). Verifier enforces that outgoing window slots are
     written ONLY by designated move ops, never read by ordinary ops, definitely
     written on all CFG paths reaching `Call*` with exact callee signature
     types and zero intervening `Await`/nested `Call*`, and reset after `Call*`
     (`Word 1 = [flags:8][target_id:24]`, zero hot-path `CallSite` side table).
  3. **Oracle-backed `O(N)` peephole pass (`CompactOp(u32)`):**
     After validating the unfused path, enables only fusions backed by an
     actual execution oracle in `MC03` (`Add*Imm`/`Sub*Imm`/`MulI32Imm` via
     Cranelift), then activates and differentially verifies 2-word `JumpIf*`,
     2-word `ForLoopI32`/`ForLoopI64`, `StrConcatN`, and scalar self-tail
     reuse when `RE01`'s synchronous `.kbc` v2 interpreter lands
     (disabled in `OptLevel::Debug`), remapping relative offsets, `Switch`
     tables, and mandatory `FuncDebugInfo` spans in the same pass.
- **Load-time `ProgramImage` construction (`kagari-bytecode` + `kagari-runtime`,
  `RE03`) — linear structural scan + budgeted init/access + async-only
  `park_liveness`:**
  1. **Independent `.kbc` v2 verification & untrusted-input `park_liveness`
     derivation:** Runs a linear `O(N)` structural scan (Dual-Bank register
     bounds, exact per-slot `[MirTy]` types, canonical `Op::Wide` & 2-word
     boundaries, call/layout/native table indices) plus budgeted
     definite-assignment initialization and Host-field access checks (since
     zeroing `refs` guarantees GC safety, not definite assignment of non-null
     `Ref` slots). `VerifiedCompactProgram` retains cold `[MirTy]` headers for
     Cranelift lifting; pure-interpreter `PreparedFunc` may discard them after
     load when JIT is unused. For `is_async` functions containing `Await`, the
     verifier **independently derives** `PreparedFunc::park_liveness` over
     `0..total_refs` (preserving debug-active refs) — never trusting serialized
     bitmasks from untrusted `.kbc` files.
  2. **Direct linking & relocation:** Patches logical call slots (`active_funcs`),
     struct field byte offsets, vtable slots, `NativeEntry` handles, and
     immortal `StringLiteralPool` pointers into immutable `PreparedFunc`s —
     **zero** register reallocation, **zero** jump-offset rewriting, and
     **zero** re-optimization at load time.

*(Heavy SSA GVN, array bounds-check elimination, graph-coloring regalloc, and
cross-function optimization remain strictly in future Cranelift JIT/AOT
backends.)*

### Pillar 3: Direct Internal GC Flow and External Host Handles

Keep the nonmoving mark-sweep collector semantics, organized into one linear
internal flow plus a safe external handle boundary:

1. **VM-internal heap layer (zero-closure kernel):**
   - Fast-path allocation scans the active page's `u64` free bitmap word via
     `tzcnt` inline without leaving `run_loop`; threshold exhaustion invokes
     `#[cold] fn collect(...)` at an allocation site or safepoint.
   - **Mark roots** = four explicit sources: (a) the single contiguous active
     VM ref stack slice `scratch.refs[0..ref_top)`, (b) `handle_stack`, (c)
     `heap.root_table`, and (d) actor-local `ProgramState::statics` and live
     `tasks` Futures.
   - **Mark tracing** dispatches via a single closed `match header.kind` (no
     `dyn GcObject` trait vtables, `ScanState`, or `RootSet` leases).
   - **Sweep** reclaims unmarked objects purely via `4 × u64` bitmap word ops
     (calling Rust `Drop` only for `NativeObj` payloads) without dirtying dead
     object cache lines, and resets survivor colors.
   - **Write barrier**: routed through a single inline `heap.write_barrier(parent, child)`
     hook — no-op (zero cost) in v1 pure STW mark-sweep; optional one-branch
     barrier (`if unlikely(heap.marking)` / `GC_OLD` old-to-young check) only
     when Phase-2 nonmoving sticky generational or incremental collection is
     enabled.
   - All `unsafe` memory operations stay concentrated in `heap/` (verified with
     Miri and GC stress tests); external APIs remain 100% safe Rust.
2. **External Host / Native layer (`HandleScope` + `Root<T>`):**
   - **`Handle<'scope, T>` (call-scoped):** Copyable 4-byte index into
     `heap.handle_stack`; survives GC inside a callback and is released in O(1)
     when `NativeCtx` drops.
   - **`Root<T>` (cross-call persistent):** Owned handle into `heap.root_table`
     with generation validation.
   - Replaces the current four-way value representation (`ScopedValue`,
     `StoredValue`, `RootedValue`, `ValueView(48B)` + `ValueLocation`).

### Pillar 4: Three-Tier Native and Host Call Model

Classify every native operation by its actual runtime capabilities instead of
routing everything through one heavy activation path:

| Tier | Capabilities | Examples | Runtime Mechanism |
| --- | --- | --- | --- |
| **Tier 0: VM Intrinsic** | Language/core built-in with fixed semantics | `[T]::len`, `[T]::index`, `String::len`, `i*::checked_*` / `wrapping_*` / `saturating_*`, `char::try_from` | Recognized by canonical `DefinitionId` at link/prepare time and lowered to dedicated VM instructions; operates directly on `VmScratch` banks and `ObjHeader` (~2–5 ns, no native call boundary). |
| **Tier 1: Leaf Native (`LeafRead` & `LeafMut`)** | Cannot allocate GC objects, trigger GC, or reenter scripts; may compute purely, read `Str<'_>`/`Ref`/`HostRef` (or captured readonly `ctx`), or mutate edge-free `RefMut<'_, NativeData>` / `HostMut<'_, H>` | `std::math::FloatMath` (`sin`, `cos`), `s.contains(pat)`, `s.find(pat)` (`OptionScalar32`), `player.heal(10)`, `world.tick += 1`, `Vec<i32>::push` | Direct function pointer (`{ func, ctx }`) reading `(r_args_ptr, s_args_ptr)` inline inside `run_loop` and writing the result register directly. Zero heap allocation, zero `HandleScope`, zero `VmScratch` realloc, zero post-call cancel check (~3–6 ns). |
| **Tier 2: Managed / Reentrant Native** | May allocate GC objects, trigger GC, mutate `impl Trace` containers, or synchronously reenter Kagari scripts | `String::replace`, `TaskScope::spawn`, `[T]::eq`, `HashMap::insert` with script keys, reentrant Host callbacks | Saves `pc`, records `handle_mark = scratch.handle_stack.len()`, unpacks scalars and roots refs via `(r_arg_base, s_arg_base)` coordinates into `&mut NativeCtx<'_>`, truncates `handle_stack` in O(1) on `Drop`, and re-derives `(s_base_ptr, r_base_ptr)`. |

## 5. GC Architecture Design (`heap/`): Keep vs. Replace, Memory Layout, and Evolution

Inspecting [`crates/kagari-gc/src/`](../crates/kagari-gc/src/heap.rs) shows a
sharp split between **sound underlying collector ideas** and **over-engineered
outer abstractions**:

### 5.1 What to Keep vs. What to Replace

| Existing `kagari-gc` Mechanism | Decision | Rationale |
| --- | --- | --- |
| **Nonmoving mark-sweep** | **Keep** | Ideal for embedded Rust scripts: stable `GcPtr` addresses, zero relocation for Rust `Native<T>` payloads, zero-copy `Str<'_>`, and simple JIT integration. |
| **Size-class paged small allocator + page bitmaps** | **Keep & upgrade** | Eliminates external fragmentation and lets sweep process 64 slots per `u64` bitwise op with strong cache locality. |
| **Cross-thread `Root<T>` release queue** | **Keep & simplify** | Hosts may drop `Root<T>` on another thread without `&mut Runtime`; keep the lightweight drop-ID queue while removing `RootSet`, `Weak<RootLease>`, `credits`, and `TypeId` checks. |
| **Standalone generic library + `heap.scope` branded closures** | **Replace** | Primary source of the 4-layer VM state machine and 4 redundant value carriers. Fold into `kagari-runtime/src/heap/`. |
| **`dyn GcObject` + `ScanState` + `ActiveScan` chunked scanning** | **Replace** | Thousands of lines of resumable scan state machines replaced by a closed ~80-line `match header.kind` tracer. |
| **`Table<Page>` radix tree + dynamic `Descriptor` lookup** | **Replace** | 4 KB address-aligned pages compute `PageHeader*` in one bitmask (`ptr & !0x0FFF`) with zero table lookup and low per-actor fragmentation. |
| **`RetirementBatch` + `MemoryLedger` + `provider_units` + `catch_unwind`** | **Replace** | Plain script objects (`Struct`/`Array`/`String`/`Enum`/`Closure`) have no Rust destructor and sweep purely via bitmaps; only `NativeObj` joins a small `finalizers` list for `Drop`. |

### 5.2 Memory Layout and Collection Mechanics (~500–800 LOC Core)

1. **4 KB address-aligned size-class pages backed by a shared `Engine` `PagePool` (small objects `<= 512 B`, ~99% of allocations):**
   - One clean allocator with **7 fixed size classes** (`16`, `32`, `48`, `64`,
     `128`, `256`, `512` bytes), allocated **lazily** on 4 KB-aligned
     boundaries (untouched size classes allocate 0 pages — no second mixed-slab
     splitting allocator needed in v1):

```text
[PageHeader @ page_base (128 B, 2 cache lines, const-asserted <= 128 B):
   occupied: [u64; 4] (32 B) | marked: [u64; 4] (32 B) |
   slot_size: u16 | slot_count: u16 | data_offset: u16 (128) | size_class: u8 |
   mark_epoch: u64 | page-list links]
[Slot 0 @ page_base + 128: ObjHeader (8B) + inline payload]
[Slot 1 @ page_base + 128 + slot_size: ObjHeader (8B) + inline payload]
...
```

   - **Exact 7-class geometry, complete `Layout` admission & Miri Strict
     Provenance (`4096 - 128 = 3968` usable bytes; all slots ≥ 16-byte aligned;
     unused top bitmap bits permanently `0`):**
     `16 B` → **248** slots (`<= 256`), `32 B` → **124**, `48 B` → **82**,
     `64 B` → **62**, `128 B` → **31**, `256 B` → **15**, `512 B` → **7**.
     An object enters a small-page class ONLY if its complete `Layout` (8B
     `ObjHeader` + payload + inline tail + padding + alignment `<= 16 B`, plus
     exact scan length) fits `slot_size`; larger or over-aligned allocations
     route to `large_objects`. Slot pointers derive from `page_base.byte_add(...)`;
     `ptr.map_addr(|a| a & !0x0FFF)` preserves existing provenance only after
     checking `GC_IMMORTAL`/`GC_LARGE` flags and heap-ownership boundaries (it
     does not itself prove heap membership or live slot occupancy). Each
     size-class cursor caches `(cur_slots_base, free_word: u64, word_offset)`
     so allocation executes `let bit = free_word.trailing_zeros(); free_word &= free_word - 1;`
     — 3 register instructions (`tzcnt` + `blsr`) with **zero memory load from
     the newly allocated slot** (pure write-allocate, no linked-freelist
     pointer chase!).
   - **O(1) immortal skip & page/bitmap lookup during Mark:** Check
     `header.gc_color & GC_IMMORTAL != 0` first (returns immediately for shared
     `StringLiteralPool` string literals without touching any page bitmap; the
     pool outlives retired `ProgramImage`s so escaped literals never dangle).
     For small heap `GcPtr`s, `page = ptr.map_addr(|a| a & !0x0FFF)` and
     `slot = (ptr.addr() - (page.addr() + 128)) / slot_size` — direct bitmap
     access without `Table<Page>` or `ObjectHeader.allocation`.
   - **Large objects (`> 512 B`):** Allocated individually on the system
     allocator, tracked in `large_objects: Vec<LargeAlloc>`, marked via
     `ObjHeader.gc_color`.
2. **Three explicit root sources (plus module/task roots):**
   - **Contiguous VM ref stack (borrowed `VmScratch::refs`):** Trace
     `scratch.refs[0..ref_top)` as **one flat contiguous slice** (skipping `0`
     null / `OptionRef::None` entries) — zero runtime root registration, zero
     per-frame segment arithmetic, zero generic bitmasks, and 0 bytes retained
     when idle.
   - **`HandleScope` stack (borrowed `VmScratch`):** `Vec<GcPtr>` for Tier-2
     Native callbacks, truncated in O(1) on exit.
   - **External `RootSlab`:** Owned host `Root<T>` handles with generation
     validation and a lightweight `Arc<Mutex<Vec<u32>>>` queue for cross-thread
     `Drop`.
   - Plus actor-local `ProgramState::statics` and live `tasks` Futures (string
     literals live in `SharedProgram::literals` and need no GC tracing).
3. **Linear Mark → Sweep cycle + configurable pacing (strict weak-before-free order):**
   - **Mark:** Push root pointers to borrowed `gray_stack`; drain via closed
     `match header.kind` (`Struct` scans `0..header.aux` and `Enum` scans
     `0..(header.aux & 0xFFFF)` with **zero `layouts` lookup**, `ArrayRef` scans
     `0..header.aux`, `ArrayScalar`/`CellScalar`/`InterfaceScalar`/`String` are
     leaf-skipped in 1 arm, `Closure` scans `0..ref_capture_count`, `Future`
     scans its inline tail `saved_refs[0..total_refs)` via `func`, `NativeObj`
     invokes `Trace::trace`). When `!code.retained_images.is_empty()` (skipped
     in 1 branch when empty), mark the owning retired `Arc<ProgramImage>` of
     every live `CallFrame`, `ClosureObj`, and `FutureObj` in the actor-private
     **`ProgramState::retained_image_marks`** bitset — never mutating shared
     `Arc<ProgramImage>` across worker threads!
   - **Sweep (strictly ordered so no weak key ever inspects freed/reused memory):**
     1. **Weak tables & retired-image diagnostic detachment FIRST (while
        every page and `large_objects` allocation is still exclusively owned
        and unmodified):** Prune dead `Result::Err` keys from `ErrorOriginTable`
        (`entries.retain(|ptr, _| is_marked(*ptr))`), materialize any surviving
        `ErrTraceEntry::Raw` referencing a body in an unmarked `retained_images`
        entry into `Detached(Arc<ErrorTrace>)`, and **materialize any live task /
        `FutureObj` `spawn_func` referencing an unmarked `retained_images`
        entry into a detached `SpawnOrigin`** (so a long-lived child task
        running `G` neither pins retired parent `F`'s image nor loses `F`'s
        spawn location if `G` traps later).
     2. **Finalizers (in `RE03` when `NativeObj` connects; `RE01` Slice 1 is
        drop-free managed objects only):** Detach traceable state before
        running Rust `Drop` on unmarked `NativeObj` entries, forbid premature
        slot reuse while finalizers execute, and ensure cleanup continues
        safely even if a destructor panics (all plain script objects need zero
        `Drop`).
     3. **Reclaim memory & retired code LAST (zero dead-cache-line writes):**
        Sweep each 4 KB small page using **4 `u64` bitwise ops on `PageHeader`
        alone** (`occupied[i] &= marked[i]; marked[i] = 0;` — never touching or
        threading dead slots inside the remaining 3,968 bytes of the page!),
        return empty pages (`occupied == [0; 4]`) to the `Engine`-shared
        `PagePool`, enqueue non-full pages for `tzcnt` allocation, free unmarked
        `large_objects`, and drop unmarked `Arc<ProgramImage>`s from
        `ProgramState::retained_images` (using actor-private
        `retained_image_marks`).
   - **Pacing:** Classic 2x growth factor with configurable floor:
     `next_gc_threshold = (live_bytes * 2).max(config.min_gc_threshold)`
     (`16–32 KB` under `RuntimeConfig::actor()`, `256 KB` general default).

### 5.3 Phased Collector Evolution (Simple First, Nonmoving-Compatible Upgrades)

| Phase | Collector Mode | Trade-offs and Trigger |
| --- | --- | --- |
| **Phase 1 (Initial Target)** | **Pure STW bitmap Mark-Sweep** | **Zero write-barrier overhead**, ~500–800 LOC, zero tricolor invariant bugs. On typical embedded script heaps (1–32 MB), bitmap mark-sweep pauses are sub-millisecond (~0.05–0.8 ms), leaving full focus on interpreter throughput and correctness. |
| **Phase 2 (Optional, measured)** | **Nonmoving Generational Sticky Mark-Sweep** (as in Lua 5.4 generational mode) | **Remains 100% nonmoving!** Uses 1 bit in `ObjHeader` (`old`) + a `remembered_set` (recorded when an old object stores a young pointer). Minor GC traces only roots + `remembered_set`, cheaply reclaiming short-lived loop temporaries (`String`/`Tuple`/`Closure`) without scanning long-lived host/game state. |
| **Optional (Ultra-low pause)** | **Object-granularity Incremental Marking** (as in Lua 5.4 incremental mode) | Reuses the same `gray_stack` + one `if unlikely(heap.marking)` write barrier to step N objects per allocation batch — no `ScanState` intra-object resumption machinery required. |

Because `ObjHeader`, 4 KB aligned pages, borrowed `VmScratch`, and `HandleScope`
stay unchanged across all three phases, upgrading from Phase 1 STW to Phase 2
Sticky Generational or object-level incremental marking requires zero changes
to VM instructions, Native APIs, or host bindings.

## 6. Native and Host Binding API Design (Declaration/Linking Split)

The current Native API splits across five distinct callback conventions
(`LoanContext`, `NativeCall -> ValueView`, `NativeCall -> ()` with
`set_result`/`encode_result`, `NativeContext`, and `host::callback`), repeats
type/access facts that Rust already knows, requires double-copying strings, and
needs ~20 lines of internal ABI plumbing just to instantiate a managed Native
object from Rust.

Keeping Kagari's core security invariant — **`.kgr` declarations and Rust
linking stay strictly separated** (source declarations grant zero authority;
linking checks complete signature and access agreement before execution) — the
target API collapses into one ergonomic model:

### 6.1 Unified Rust Function Model (`IntoNativeFn`)

Every Rust binding is written as an ordinary Rust function or closure. Tier
classification inspects the **entire call adapter** at compile time —
**parameter borrowing + body capability + return value materialization** — via
`LeafReadArg` (scalars, `OptionScalar32`, `Str<'_>`, `Ref<'_, T>`, `HostRef<'_, H>`),
`LeafMutArg` (adds edge-free `RefMut<'_, T: NativeData>` and `HostMut<'_, H>`),
and `LeafRet` (scalars, `()`, `bool`, unboxed `OptionScalar32`, and non-allocating
`OptionRef` pass-through):

1. **True Leaf adapters (no `cx` AND all `LeafReadArg`/`LeafMutArg` AND `LeafRet` → Tier 1 `LeafRead` / `LeafMut`):**
   - Guaranteed not to allocate GC objects, trigger GC, or reenter scripts;
     executes inline against `(r_args_ptr, s_args_ptr)` (~3–6 ns, zero
     `HandleScope` push, zero `VmScratch` realloc).
   - Because `LeafRead` / `LeafMut` carry `{ func, ctx: *const () }`, closures
     capturing readonly shared state (e.g. `Arc<ConfigDb>`) and everyday
     mutating host/native methods (`player.heal(10)`, `world.tick += 1`,
     `Vec<i32>::push`, `HashMap<i64, i64>::insert`) stay on **Tier 1** instead
     of falling into Tier 2 `Arc<dyn Fn>`.
   - *Explicit cancellation boundary:* Tier-1 Leaf calls execute as indivisible
     primitive steps with **zero post-call cancellation check** (preserving
     their 3–6 ns fast path); external interrupts or task cancellation are
     observed at the next taken back-edge, call, or Tier-2 Native return. Any
     potentially long O(n) operation requiring immediate cancellation checks
     belongs in Tier 2 rather than Tier 1.

```text
// Scalar math & readonly captures: Tier 1 LeafRead (~3–5 ns).
f64::sin
|a: i32, b: i32| a.wrapping_add(b)
move |id: i32| config_db.base_atk(id) // capturing Arc<ConfigDb> via LeafRead::ctx!

// Zero-copy GC string read & unboxed OptionScalar32 return (Tier 1 LeafRead):
|s: Str<'_>, pat: Str<'_>| s.contains(&*pat)
|s: Str<'_>, pat: Str<'_>| s.find(&*pat).map(|i| i as u32)

// Non-GC mutable native/host methods: Tier 1 LeafMut (~4–6 ns, zero HandleScope!):
|mut p: RefMut<'_, Player>, amount: i32| { p.hp += amount; p.hp }
|mut w: HostMut<'_, World>, dt: f32| { w.tick += 1; w.elapsed += dt; }
```

   *(Note: closures without `cx` that allocate on the GC heap when returning —
   such as `|hp: i32| Player { hp }` or `|s: Str<'_>| s.to_uppercase()` or
   `Option<u64>` — remain identically ergonomic to write, and `IntoNativeFn`
   routes their adapter to **Tier 2 Managed** at compile time; hot primitives
   like `i32::checked_add` lower to **Tier 0 Intrinsics**. Critically, any
   Tier-2 generated adapter drops `RefMut<'_, T>` / `HostMut<'_, H>` borrows
   **before** allocating or materializing the return value on the GC heap.)*

2. **Explicit `NativeCtx` Managed / Reentrant adapters (`cx: &mut NativeCtx<'_>` → Tier 2 Managed):**
   - **Reentry stack safety:** The generated Tier-2 adapter reads stack
     coordinates `(r_arg_base, s_arg_base)`, copies scalar parameters by value,
     and pushes managed reference parameters onto `handle_stack` as
     `Handle<'scope, T>` *before* calling the user function — so reentrant
     script calls that grow `VmScratch::refs` or `VmScratch::scalars` can never
     invalidate an argument slice.
   - **Compile-time `&mut T` vs. GC `Trace::trace(&T)` aliasing & edge-escape
     prevention:**
     - `cx.borrow_mut(handle) -> RefMut<'b, T>` is available **only** for
       edge-free `T: NativeData` (zero managed GC fields). Its lifetime `'b`
       exclusively borrows `&'b mut *cx`, so Rust's borrow checker statically
       forbids calling `cx.alloc_*()`, triggering GC, or reentering scripts
       while any `RefMut` is alive (zero runtime check, Miri-clean).
     - For `T: Trace` containers holding managed `RawSlot`s (`HashMapData`,
       `ListData`, etc.), `NativeCtx` **never** returns a bare `DerefMut`
       `&mut T` that could let user code `mem::take` the whole container into a
       Rust local and drop the guard before allocating. Instead, mutations go
       through controlled `cx.with_traced_mut(handle, |mut_view, heap_view, roots| ...)`
       operations that enforce **root-before-overwrite** (`roots.protect_slot`
       before removing/replacing any sole managed reference) and automatic
       write barriers.

```text
// Single-copy GC string allocation (no intermediate Rust String .to_owned()):
fn trim(cx: &mut NativeCtx<'_>, s: Handle<'_, KagariStr>) -> NativeResult<Handle<'_, KagariStr>> {
    let trimmed: &str = cx.str(s).trim();
    cx.alloc_str(trimmed)
}

// Trapping runtime failure (NativeResult<T> = Result<T, NativeError>):
fn slice(
    cx: &mut NativeCtx<'_>,
    s: Handle<'_, KagariStr>,
    start: u64,
    end: u64,
) -> NativeResult<Handle<'_, KagariStr>> {
    let text = cx.str(s);
    let (Ok(a), Ok(b)) = (usize::try_from(start), usize::try_from(end)) else {
        return Err(NativeError::trap("slice bounds out of range"));
    };
    let sub = text.get(a..b).ok_or_else(|| NativeError::trap("invalid UTF-8 boundary"))?;
    cx.alloc_str(sub)
}

// Generic trait-bound callback (e.g., [T]::eq invoking T::eq):
fn array_eq(
    cx: &mut NativeCtx<'_>,
    a: Handle<'_, Array>,
    b: Handle<'_, Array>,
) -> NativeResult<bool> {
    let len = cx.array_len(a);
    if len != cx.array_len(b) {
        return Ok(false);
    }
    let eq = cx.bound_call::<(Value, Value), bool>(0)?;
    for i in 0..len {
        // Optional interrupt check only for long O(n) built-in loops (not mandatory boilerplate).
        if (i & 0xff) == 0 && cx.is_interrupted() {
            return Err(NativeError::Interrupted);
        }
        let same = cx.with_scope(|cx| {
            let lhs = cx.array_get(a, i)?;
            let rhs = cx.array_get(b, i)?;
            eq.call(cx, (lhs, rhs))
        })?;
        if !same {
            return Ok(false);
        }
    }
    Ok(true)
}
```

3. **Unambiguous Return-Type Separation (`NativeResult` vs. `ScriptResult`):**
   - `NativeResult<T>` (`Result<T, NativeError>`) represents **VM-level failure**
     (trap, OOM, interrupt, host borrow violation).
   - `ScriptResult<T, E>` (a thin wrapper convertible from `Result<T, E>`)
     represents a **Kagari `core::result::Result<T, E>` value** returned to
     script code.
   - This avoids ambiguity with Rust's `?` operator and supports both
     infallible `ScriptResult<char, CharTryFromError>` (`char::try_from`) and
     fallible `NativeResult<ScriptResult<i32, ParseError>>`.

### 6.2 Symmetrical Native Object Models (`native struct` vs. `host struct`)

Align Rust object wrappers directly with Kagari's two nominal external type
categories ([standard-declarations.md](spec/standard-declarations.md#explicit-native-syntax-and-fields)):

| Aspect | Kagari-Managed Native (`native struct`) | Host-Owned External (`host struct`) |
| --- | --- | --- |
| **Ownership** | GC heap owns `T` (dropped automatically on sweep). | Rust Host owns `T` outside the GC heap; Host controls lifetime. |
| **Rust marker** | `#[derive(NativeData)]` (edge-free, zero managed GC fields) or `impl Trace` (traced container holding managed `RawSlot`s). | `#[derive(HostType)]`. |
| **Callback parameter** | Edge-free `NativeData`: `Ref<'_, T>` (`&T`), `RefMut<'_, T>` (`&mut T`), or `Handle<'_, Native<T>>`. Traced `impl Trace`: `Handle<'_, Native<T>>` with controlled `cx` slot/borrow APIs (**no** raw `RefMut` + direct unrooted `T` return, preventing `mem::take(&mut *bag)` from detaching a sole managed child ref across return allocation!). | `HostRef<'_, T>` (`&T`, readonly-view safe), `HostMut<'_, T>` (`&mut T`, rejects readonly views + dynamic borrow checked), or `HostHandle<'_, T>`. |
| **Returning / creating** | Returning edge-free `NativeData` `T` directly auto-allocates on the GC heap; traced `Trace` objects are constructed/mutated via `NativeCtx` (rooting any extracted child in `HandleScope` before removing it from its container); from Rust outside callbacks: `rt.alloc_native(Player { hp: 60 })?`. | Return `HostHandle<'_, T>` / `HostId<T>`; register owned state via `rt.insert_host(val)` or lend existing Rust ECS/Actor state temporarily via `rt.scope_host(&mut data, \|rt, handle\| ...)`. |

> **Retired legacy `Typed Path Mutation` & nested host-object guideline:**
> Single-level `host struct` `.field` / `.field_mut` (`HostGetField` /
> `HostSetField`) plus ordinary host methods and composable sub-`host struct`s
> replace the legacy 76-file `Typed Path Mutation` subsystem (`ReadPath`/
> `SetPath`/`ModifyPath`/`MakePathView`, `HostPathDeclaration`,
> `PreparedHostPathWrite`, `HostPathContext`). Note: if a `host struct` getter
> returns a freshly constructed Kagari value `struct` DTO (e.g., `Vec2`), keep
> its fields `val` (immutable) so `player.pos.x += 1.0` cannot silently mutate
> an unattached copy; expose mutable nested host sub-state as a sub-`host struct`
> handle or explicit setter method.
>
> **Ephemeral scoped borrows (`rt.scope_host` — included in `RE02`/`RE03`):**
> Real Rust ECS/game-server hosts frequently own `World` or `PlayerData`
> directly inside an `ActorState` or ECS storage and cannot move it into
> `rt.insert_host(Box<dyn Any>)`. Because `HostSlot` already validates
> `generation` and `borrow_state`, `rt.scope_host(&mut data, |rt, handle| ...)`
> installs a temporary `HostPayload::Scoped` entry whose RAII `Drop` guard
> clears the pointer and bumps `generation` on scope exit (even on trap or
> panic) — so any escaped script handle cleanly traps `"stale host handle"`
> with zero dangling Rust references (~40 lines of code).

### 6.3 Fluent `ModuleLinker`, `#[derive(HostType)]` Auto-Fields, and Link-Time Static Signature Verification

Replace stringly `NativeTarget::ImplMethod` + manual `NativeCallableContract`
boilerplate with a scoped `ModuleLinker` and `kagari-derive` field generation:

```text
#[derive(NativeData)]
struct Player { hp: i32 }

#[derive(HostType)]
struct World {
    #[kagari(readonly)]
    tick: u64,
    gravity: f32,
    #[kagari(skip)]
    internal_rng: u64,
}

fn link_actors(m: &mut ModuleLinker<'_>) -> LinkResult<()> {
    m.native_struct::<Player>("Player")?
        .method("new", |hp: i32| Player { hp })?
        .method("heal", |mut p: RefMut<'_, Player>, amount: i32| {
            p.hp += amount; // Tier 1 LeafMut: zero HandleScope, RefMut declares mutable access
            p.hp
        })?
        .method("inspect", |p: Ref<'_, Player>| p.hp)?;
    Ok(())
}

fn link_world(m: &mut ModuleLinker<'_>) -> LinkResult<()> {
    m.host_struct::<World>("World")?
        .derived_fields()? // auto-generated by #[derive(HostType)]: binds `tick` (ro) & `gravity` (rw)
        .method("spawn_npc", |mut w: HostMut<'_, World>, name: Str<'_>| -> u64 {
            w.spawn(&*name) // Tier 1 LeafMut!
        })?;
    Ok(())
}

fn link_array(m: &mut ModuleLinker<'_>) -> LinkResult<()> {
    m.inherent("[T]")?
        .intrinsic("len", IntrinsicOp::ArrayLen)?
        .intrinsic("is_empty", IntrinsicOp::ArrayIsEmpty)?;
    m.impl_trait("core::ops::Index<u64>", "[T]")?
        .intrinsic("index", IntrinsicOp::ArrayGet)?;
    m.impl_trait("core::cmp::PartialEq", "[T]")?
        .method_with_bounds("eq", |b| b.require("T", "core::cmp::PartialEq::eq"), array_eq)?;
    Ok(())
}
```

- **Link-time static contract check (zero runtime codec overhead):** Every
  `FromSlot` / `IntoSlot` type reports its expected `ParamExpectation` (scalar
  width, `String`, `Option<T>`, `ScriptResult<T, E>`, `NativeType(TypeId, Access)`,
  `HostType(TypeId, Access)`, or generic `Value`). `ModuleLinker` checks every
  bound Rust function against the checked `.kgr` `FnDecl` at link time and
  rejects missing bindings, extra bindings, type/width mismatches, or access
  mismatches before execution begins. Once linked, runtime calls read `&[u64]`
  slots directly with no `Codec::Exact`, `validate_arguments`, or `admit_frame`.

### 6.4 Worked Complex Case: Generic `HashMap<K: Eq + Hash, V>` Calling Script Traits

Hash-based standard containers combine all four hard runtime requirements at
once: (1) traced managed `K`/`V` storage inside a `native struct`, (2)
synchronous reentrant calls into script `core::hash::Hash::hash` and
`core::cmp::PartialEq::eq`, (3) defense against reentrant mutation of the same
map inside user `hash`/`eq` callbacks, and (4) native-speed fast paths for
built-in scalar and `String` keys.

Four rules make the implementation simple, safe, and fast:

1. **Cache `hash: u64` in every bucket entry (`hashbrown::HashTable<Entry>`):**
   Table growth (`rehash`) is 100% pure Rust memory movement — it never calls
   back into script `K::hash`, never triggers GC, and cannot reenter. Lookups
   compare `entry.hash == target_hash` first and only invoke script `eq` on
   matching hashes.
2. **Type-parameter-aware `Trace` with zero overhead on scalar maps:**
   `HashMap::new` records `key_is_ref: bool` and `val_is_ref: bool` once from
   the concrete generic type arguments. `HashMapData::trace` returns
   immediately when both are `false` (zero GC scan cost for `HashMap<i64, i64>`).
3. **Never hold a table borrow across script callbacks; guard with `version: u64`:**
   Compute `hash` before borrowing the table; during probing, take a brief
   shared borrow to read one candidate `stored_key` into `HandleScope`
   (`cx.protect_slot`), drop the borrow, call script `eq`, and verify
   `data.version == saved_version` afterward (trapping cleanly on reentrant
   structural mutation rather than corrupting bucket indices).
4. **Dual-track `BoundCall`:** Built-in scalar/`String` keys resolve to a fast
   native key helper (zero script reentry, single mutable borrow); custom script
   keys reenter `run_loop` on the same `VmState` stack via `BoundCall::call`.

```text
struct Entry { hash: u64, key: RawSlot, val: RawSlot }

struct HashMapData {
    table: hashbrown::HashTable<Entry>,
    key_is_ref: bool,
    val_is_ref: bool,
    version: u64, // incremented on every structural mutation
}

impl Trace for HashMapData {
    fn trace(&self, tracer: &mut Tracer) {
        if !self.key_is_ref && !self.val_is_ref {
            return;
        }
        for entry in &self.table {
            if self.key_is_ref { tracer.mark_slot(entry.key); }
            if self.val_is_ref { tracer.mark_slot(entry.val); }
        }
    }
}

fn map_insert(
    cx: &mut NativeCtx<'_>,
    map: Handle<'_, Native<HashMapData>>,
    key: Value<'_>,
    val: Value<'_>,
) -> NativeResult<Option<Value<'_>>> {
    let hash_op = cx.bound_call::<(Value,), i64>(0)?;
    let eq_op   = cx.bound_call::<(Value, Value), bool>(1)?;

    // Unified root-before-overwrite helper: roots the previous slot in HandleScope
    // BEFORE overwriting it in the traced container, and emits write barriers.
    // Fast path: built-in scalar / String keys run natively with zero reentry.
    if let Some(fast) = hash_op.as_fast_key(&eq_op) {
        let hash = fast.hash_view(cx.read_view(), key.raw());
        let prev = cx.with_traced_mut(map, |data, view, roots| {
            // Roots any replaced entry's value in `roots` BEFORE overwriting `entry.val`!
            data.insert_or_replace_rooted(hash, key.raw(), val.raw(), roots, |a, b| {
                fast.eq_view(view, a, b)
            })
        })?;
        cx.write_barrier_slots(map, [key, val]);
        return Ok(prev);
    }

    // Script key path: compute hash before borrowing the map.
    let hash = hash_op.call(cx, (key,))? as u64;
    let mut probe_cursor = 0usize;
    loop {
        let (version, candidate) = cx.with_traced_ref(map, |data, roots| {
            let next = data
                .next_with_hash(hash, &mut probe_cursor)
                .map(|(slot_idx, k_raw)| (slot_idx, roots.protect_slot(k_raw)));
            (data.version, next)
        })?;
        match candidate {
            Some((slot_idx, stored_key)) => {
                let matched = eq_op.call(cx, (stored_key, key))?;
                if matched {
                    // Shares the same root-before-overwrite contract inside with_traced_mut:
                    let old_rooted = cx.with_traced_mut(map, |data, _view, roots| {
                        if data.version != version {
                            return Err(NativeError::trap("HashMap mutated during key comparison"));
                        }
                        Ok(data.replace_val_rooted(slot_idx, val.raw(), roots))
                    })?;
                    cx.write_barrier_slot(map, val);
                    return Ok(Some(old_rooted));
                }
                if cx.with_traced_ref(map, |data, _| data.version)? != version {
                    return Err(NativeError::trap("HashMap mutated during key comparison"));
                }
            }
            None => {
                cx.with_traced_mut(map, |data, _view, _roots| {
                    if data.version != version {
                        return Err(NativeError::trap("HashMap mutated during key lookup"));
                    }
                    data.insert_unique(hash, key.raw(), val.raw());
                    data.version += 1;
                    Ok(())
                })?;
                cx.write_barrier_slots(map, [key, val]);
                return Ok(None);
            }
        }
    }
}
```

### 6.5 Worked Complex Case: Custom-Comparator Sorting (`List::sort_by`)

Passing a GC-traced `&mut [RawSlot]` directly to Rust's `slice::sort_by` with a
script comparator fails for three reasons: (1) Rust's sort temporarily moves
elements onto the Rust stack or private scratch buffers where a tracing GC
cannot see them, (2) holding `&mut [RawSlot]` across a script callback cannot
safely survive reentrant mutation of the same list, and (3) `slice::sort_by`
cannot abort early on a script trap or interrupt.

The design handles sorting across three clean cases:

1. **Built-in natural sort (`List::sort()` for scalars / `String`, no script callback):**
   Runs natively in Rust with in-place `slice::sort_unstable` — zero extra
   allocation, zero GC/reentrancy risk, full native throughput.
2. **Custom script comparator (`List::sort_by(cmp)`) — initial Rust-backed path:**
   - **Lock the list in place (`sorting: bool` guard, analogous to Ruby's
     `ARY_TMPLOCK`):** While `sorting` is set, any reentrant mutation of the
     same list traps cleanly (`"List mutated during sort_by"`). Because
     `list.elems` stays read-only and continuously traced by `ListData::trace`,
     **no separate snapshot array copy is needed**.
   - **Sort pure `Vec<u32>` indices (`0..len as u32`):** Only integer indices
     move through the sort algorithm and merge scratch buffer (`4n` bytes each);
     no GC object pointer ever leaves the traced container.
   - **Fallible stable `try_merge_sort`:** A compact (~50-line) stable merge
     sort returning `NativeResult<()>` compares `(elems[i], elems[j])` after
     dropping the list borrow (protecting both elements in `HandleScope`). If
     the comparator traps or is interrupted, sorting aborts immediately leaving
     the original `list` completely untouched (strong exception safety).
   - **Single write-back + clear lock (via RAII guard):** On success, apply the
     final index permutation back to `list.elems` with zero script callbacks,
     emit a slice write barrier, increment `version`, and clear `sorting`.
   - Same pattern applies to other reentrant mutating higher-order container
     operations (`retain`, `dedup_by`, `partition`).
3. **Long-term evolution (post-interpreter parity / JIT):**
   Once pure interpretation matches PUC Lua 5.4 or JIT compilation lands,
   higher-order callback algorithms such as `sort_by` can migrate directly into
   standard-library `.kgr` source (matching OpenJDK `TimSort` and V8 Torque
   `Array.prototype.sort`). All temporaries then live natively on `VmState::slots`
   and the GC heap with zero Rust ↔ VM boundary crossings and full JIT
   inlining of user comparators, while no-callback `List::sort()` retains its
   native Rust fast path.

### 6.6 User-Facing Embedding Facade (`HostPackage` → `Engine` → `Program` → `Runtime`)

Keeping the architectural separation between `.kgr` declarations and Rust
linking should not force embedding users to manually assemble parallel arrays of
`ModuleDecl`, `PackageEnvironment`, `NativeBindings`, `HostRegistrations`,
`SourceSnapshot`, `ExecutionContext`, and `TypeRef`.

Modeled on `wasmtime`'s four-concept layering with a strict **`1 Runtime = 1
Program` instance** invariant (eliminating multi-app same-heap identity
collisions and removing any separate `App` handle), `kagari-runtime` directly
owns these four orthogonal types so the top-level `kagari` crate collapses from
an 8.4k-line duplicate wrapper into a razor-thin (~300–600 lines) feature-
composed SDK umbrella (`source` adds compile-from-source helpers, `stdlib` adds
`std_package()`, `native` adds JIT/AOT hooks — zero second `Engine`/`Runtime`
wrapper layer):

| Public Concept | Role | Threading / Lifetime |
| --- | --- | --- |
| **`HostPackage`** | Cohesive unit packaging one host package's `.kgr` declarations, package dependencies, and `ModuleLinker` bindings together. | Reusable definition; exportable via `engine.export_sdk(...)` for IDE/LSP use. |
| **`Engine`** | Immutable compilation and linking environment holding stdlib/IO selection and installed `HostPackage`s. | `Send + Sync`; share one globally across threads (supports background recompilation). |
| **`Program` / `SharedProgram`** | Immutable verified/prepared executable image (`Arc<ProgramImage>`, `.kbc`-serializable); `SharedProgram` owns the append-only `StringLiteralPool` and atomic epoch handle for O(1) cluster-wide hot reload across thousands of actors. | `Send + Sync`; 1 copy in memory shared zero-copy by all `Runtime`s. |
| **`Runtime`** | Lightweight isolated actor/execution instance (`1 Runtime = 1 Program`) owning private 4 KB GC pages, actor-local statics, Host slots, and `'static` entry handles (borrows `VmScratch` only while executing). | `Runtime` is `!Sync`; `TypedFunc`, `AsyncFunc`, `Root<T>`, and `HostId<T>` are `'static` handles. |

**Key Rust-ergonomics rule — all user handles are `'static` (and `TypedFunc` is `Program`-scoped):**
`TypedFunc<Args, Ret>` (`Clone + Copy`) and `AsyncFunc<Args, Ret>` (`Clone + Copy`)
carry `(lineage_id, call_slot)` rather than borrowing `&'rt Runtime` or binding
to one `runtime_id` — so a game server resolves `on_tick` **once** on `Program`
or `SharedProgram` (`0 B` per actor) and invokes it across all 50,000 actor
`Runtime`s (even across hot reloads!). `Root<T>` and `HostId<T>` carry
`(runtime_id, id, generation)` validation. Applications can store `Runtime`,
cached function handles, and object handles side-by-side inside one `ActorState`
/ `GameState` struct with zero Rust borrow-checker friction.

#### Packaging Declarations and Links (`HostPackage`)

```text
pub fn game_package() -> HostPackage {
    HostPackage::new("game")
        .module("actors", include_str!("kgr/actors.kgr"), |m| {
            m.native_struct::<Player>("Player")?
                .method("new", |hp: i32| Player { hp })?
                .method("heal", |mut p: RefMut<'_, Player>, amount: i32| {
                    p.hp += amount;
                    p.hp
                })?
                .method("inspect", |p: Ref<'_, Player>| p.hp)?;
            Ok(())
        })
        .module("world", include_str!("kgr/world.kgr"), |m| {
            m.host_struct::<World>("World")?
                .field("tick", |w: &World| w.tick)?
                .field_mut("gravity", |w: &World| w.gravity, |w: &mut World, v| w.gravity = v)?
                .method("spawn", |mut w: HostMut<'_, World>, name: Str<'_>| w.spawn(&*name))?;
            Ok(())
        })
}
```

#### Four Core User Workflows

1. **Loading source (four uniform inputs → `Program`):**
   ```text
   let engine = Engine::builder()
       .with_stdlib()                // optional; omit for core/alloc-only runtime
       .with_io_stdout()             // optional; or .with_io(custom_sink)
       .with_package(game_package()) // link-time checks all .kgr <-> Rust signatures
       .build()?;

   let prog = engine.compile_str("main.kgr", src)?;          // single in-memory string
   let prog = engine.compile_file("scripts/main.kgr")?;      // single file on disk
   let prog = engine.compile_project("./scripts")?;          // multi-file project (kagari.toml)
   let bundle = SourceBundle::new("my-mod")                  // in-memory VFS (.pak/.zip/DB)
       .file("main.kgr", main_src)
       .file("combat.kgr", combat_src);
   let prog = engine.compile_bundle(&bundle)?;
   ```
2. **Saving and loading compiled `.kbc` bytecode bundles (works with `source` feature disabled):**
   ```text
   // Build / CI step:
   prog.save_kbc("dist/game.kbc")?;
   let bytes: Vec<u8> = prog.to_kbc_bytes()?; // or to_kbc_bytes_with(KbcOptions::strip_debug())

   // Release runtime (no compiler/HIR needed; reuses the exact same HostPackage links):
   let prog = engine.load_kbc_file("dist/game.kbc")?;
   let prog = engine.load_kbc(&bytes)?;
   ```
3. **Zero-friction atomic hot reload — single-runtime and 10,000-actor server scale:**
   ```text
   // Recompile / prepare ONCE on a background thread (Engine is Send + Sync),
   // passing baseline Program/manifest so retained-demand generic instances are covered:
   let new_prog = engine.compile_project_for_reload("./scripts", &baseline)?;

   // (a) Single-runtime reload:
   rt.reload(&new_prog)?;

   // (b) One-actor-one-runtime server reload (10,000+ actors share one SharedProgram):
   let shared = engine.share_program(prog);              // 1 copy of ProgramImage + StringLiteralPool
   let mut actor_rt = engine.instantiate(&shared, RuntimeConfig::actor())?; // ~1-2 us, 0 code/const copies

   // Stage (binding baseline identity + epoch into ReloadCandidate), then commit ONCE:
   let candidate = shared.stage_reload(&new_prog)?;
   shared.commit(candidate)?;
   // On each actor's next call/tick, a ~1 ns epoch check swaps its active_image pointer;
   // cached TypedFunc / AsyncFunc handles automatically dispatch to the new version,
   // while already-running frames, closures, and Futures retain their pinned selected body.
   ```
4. **Calling functions and manipulating objects from Rust:**
   ```text
   let mut rt = engine.instantiate_program(&prog, RuntimeConfig::dedicated())?;

   // (a) Direct call by path (root export or module-qualified):
   let dmg: i32 = rt.call("combat::calc_damage", (100, 15))?;

   // (b) Program/SharedProgram-scoped strongly-typed handle (resolve ONCE, reuse across 50k actors, ~30–80 ns, hot-reload aware):
   let calc = prog.func::<(i32, i32), i32>("combat::calc_damage")?; // or shared.func(...) / rt.func(...)
   let dmg = calc.call(&mut rt, (100, 15))?;

   // (c) Async entry handle:
   let fetch = prog.async_func::<(i64,), ScriptResult<String, HttpError>>("api::fetch")?;
   let res = fetch.call(&mut rt, (42,)).await?;

   // (d) Direct 1-line object creation, owned host state, and zero-copy scoped host borrows:
   let player = rt.alloc_native(Player { hp: 60 })?;
   rt.write_native(&player)?.hp += 10;
   assert_eq!(rt.read_native(&player)?.hp, 70);

   // Owned host object:
   let world_id = rt.insert_host(World { tick: 0, gravity: 9.8, internal_rng: 1 });
   rt.host_mut(world_id)?.tick += 1;
   rt.remove_host(world_id); // subsequent script access traps cleanly ("stale host handle")

   // Ephemeral scoped borrow of existing Rust ECS/Actor state (RAII invalidation on exit):
   let mut ecs_world = World { tick: 0, gravity: 9.8, internal_rng: 1 };
   rt.scope_host(&mut ecs_world, |rt, world_handle| {
       on_tick.call(rt, (world_handle, 0.016))
   })?;

   // (e) Dynamic escape hatch for REPLs / generic tools (ordinary typed users never need this):
   let val: RootValue = rt.call_dynamic("debug_dump", &[])?;
   ```

#### Human-Friendly Errors and Advanced Boundaries

- **Actionable diagnostics (`kagari::Error` & `ErrTraceMode`):**
  `Error::Compile` formats source snippets with file/line/column ranges;
  `Error::Link` aggregates **all** missing, extra, or mismatched bindings in one
  pass (showing `.kgr` expected vs. Rust supplied shapes); `Error::Runtime`
  formats the trap reason with a detached Kagari call stack (module, function
  name, source line, and async boundaries when `debug_info` is retained).
  Returned `Result::Err` values expose their lazily symbolized stack via
  `rt.error_trace(&val)` (and in-script read-only `Result::error_trace()`);
  hosts can configure `RuntimeConfig::err_trace_mode(ErrTraceMode::RawLazy | TrapOnly)`
  depending on whether high-frequency `Result::Err` paths need zero trace cost.
- **One-actor-one-runtime isolation (`1 Runtime = 1 Program`):** Each `Runtime`
  owns one program installation with completely isolated heap, mutable
  `static`s, and `HostStore`, while sharing `Arc<ProgramImage>`,
  `Arc<StringLiteralPool>`, `PagePool`, and lock-free `thread_local!`
  `VmScratch`. Multiple isolated instances simply create separate lightweight
  `Runtime`s (~5–16 KB idle) rather than multiplexing unrelated programs onto
  one shared GC heap. Large read-only game config tables (items, skills,
  monsters — tens/hundreds of MB) stay once in Rust as `Arc<ConfigDb>` and are
  exposed to every actor via a 16-byte readonly `host struct` handle
  (`HostRef<'_, ConfigDb>`) with zero duplication and zero GC scan cost.

#### One-Actor-One-Runtime Memory Budget (Architectural Estimate)

For a game server with 5,000 script functions, 10,000 string literals, and
idle actors each holding ~2 KB of live script state (illustrative estimates,
not benchmark measurements):

| Component | Per-Actor Idle Cost | Where Shared Data Lives |
| --- | --- | --- |
| Bytecode, `debug_info`, immortal `StringObj` literals | **0 B** | Shared once in `Arc<ProgramImage>` + `SharedProgram::literals` |
| `StructLayout` / `VTable` / `NativeEntry` / `HostTypeMeta` | **0 B** | Shared once in `Arc<ProgramImage>` |
| Hot-reload `active_funcs` table | **0 B** | Shared once via `SharedProgram` (`ArcSwap`) |
| VM value stack, `CallFrame`s, `gray_stack`, `handle_stack` | **0 B** | Borrowed from lock-free `thread_local!` `VmScratch` on call |
| Actor-private GC heap (~2 KB live objects) | **~4–12 KB** | 4 KB lazy pages (7 size classes) backed by `Engine` `PagePool` |
| `Runtime` shell + actor `statics` + lazy `TaskRuntime`/`HostStore`/`ErrorOriginTable` | **~0.5–1 KB** | Actor-local |
| **Estimated total per idle Actor** | **~5–16 KB** | **10,000 actors ≈ 50–160 MB; 50,000 actors ≈ 250–800 MB** |

#### Game-Server Production Primitives (Messaging, Blast-Radius Guards, Reflection)

> **Scope boundary:** `max_frames` / `max_heap_bytes` and `InterruptFlag`
> Watchdog integration belong to core `RE01`–`RE02`; `KagariMsg`,
> `ReflectionCatalog`, and nested `TypedPath` extensions reserve clean hooks in
> `ProgramImage` / `StructLayout` during `RE01`–`RE04` and land post-RE04 to
> keep core runtime milestones finite.

- **Cross-actor messaging & state persistence (`KagariMsg`):** Because actor
  heaps never share `GcPtr`s, provide a built-in layout-driven `KagariMsg`
  (detached immutable `Send + Sync` flat packet, analogous to Erlang message
  copying / Skynet `skynet.pack`). Pure-data script graphs (scalars, `String`,
  `Array`, `Tuple`, pure-data `Struct`/`Enum`; rejecting closures, `Future`s,
  and `HostHandle`s) serialize directly from `StructLayout` into `KagariMsg`
  and materialize into another actor's heap — serving inter-actor mailboxes,
  player DB persistence, and cross-server migration with zero manual glue.
- **Per-actor blast-radius guards (zero-overhead Watchdog + OOM isolation):**
  - `max_frames` prevents runaway recursion; `max_heap_bytes` (e.g., 4–16 MB in
    actor mode) runs an emergency GC before trapping *only* the offending actor
    with `OutOfMemory`, never taking down a multi-actor server process.
  - To catch accidental infinite loops in hotfixed production scripts with
    **0 ns hot-path overhead**, worker threads publish their active
    `(actor_interrupt_flag, tick_start_ms)` into an atomic slot; a background
    Watchdog thread periodically flips `InterruptFlag` on any actor exceeding a
    tick-time threshold, cleanly interrupting it at the next `JumpBack`/`Call`.
- **Shared read-only reflection and direct Host access:** Compile-time
  attributes (`#[handler(LoginReq)]`, `#[persist("player")]` per
  [reflection.md](spec/reflection.md)) live once in shared
  `ProgramImage::reflection` (0 bytes per actor, queried via
  `Program::reflection()` / `Runtime::reflection()` for automatic route/persistence
  discovery). Single-level `HostGetField`/`HostSetField` links by
  [declared field identity](spec/host-interop.md#host-field-registration).
  Nested Rust-owned updates use ordinary Host methods; reflection does not
  synthesize field callbacks or extend handle access.
- **Keep compiler/ABI plumbing out of the primary facade:** `PackageEnvironment`,
  `SourceSnapshot`, `DefinitionId`, `DeclarationCatalog`, and custom VFS hooks
  remain available under `kagari::advanced` (or lower-level crates) without
  cluttering ordinary embedding.
- **Optional future macro ergonomics (`#[kagari::package]`):** Small host
  projects may optionally generate `HostPackage` bindings + exported `.kgr`
  declarations from Rust items via a proc-macro sugar layer built strictly on
  top of this exact `HostPackage` / `ModuleLinker` foundation, never creating a
  second runtime registration model.

## 7. Async Execution and Host Scheduling Design (`task/`)

Kagari's core async premise — **single-threaded cooperative interleaving inside
one exclusively driven `Runtime`, with Rust/Host owning IO threads, timers, and
explicit `TaskScope` lifetimes** ([async-execution-design.md](async-execution-design.md),
[host-task-scope-design.md](host-task-scope-design.md)) — is the right model
for an embedded scripting language (zero script data races, no concurrent GC
coordination, executor-agnostic integration with Tokio, game loops, or actors).

However, the current async surface and driver layers can be streamlined
significantly without sacrificing any semantic or safety guarantee:

### 7.1 Script Surface Simplification

- **Retain Cold `Future<T>` + Shared `Task<T>` + Explicit `TaskScope`:**
  - `Future<T>` remains a cold, single-drive computation retaining captures and
    pinned code version (enabling structured `join` / `try_join` without
    premature execution).
  - `Task<T>` remains a scope-owned, shareable, multi-waiter handle with cached
    terminal output.
  - `TaskScope` remains an explicit host-provided capability; closing/dropping
    the owner cancels all admitted tasks in that scope.
- **Accept `Future<T>` directly in `scope.spawn`:**
  Replace the mandatory zero-arg factory closure `scope.spawn(fn() -> Future<T>)`
  with direct Future admission:

```text
scope.spawn(query_and_apply(id))
scope.spawn(async {
    val data = fetch(id).await?;
    apply(data);
    Ok(())
})
```

  *Explicit semantic choice (aligned with Rust `tokio::spawn` / `JoinSet::spawn`):*
  `Future<T>` is cold (its body does not start before admission), while
  arguments to `scope.spawn(query_and_apply(next_id()))` evaluate left-to-right
  normally before admission checks — even if `scope` is already closed. Callers
  that specifically want to skip argument side effects when a scope is closed
  can check `scope.is_closed()` or use an optional `scope.spawn_with(|| ...)`.
  Passing an already-started aliased `Future` traps immediately under the
  existing single-drive rule.
- **Multi-branch combinators:** Build `join` / `try_join` on a general
  multi-waiter branch list in `TaskRuntime`, naturally enabling future
  `join_all(futures)` and `race(a, b)` without grammar changes.

### 7.2 Ergonomic Async Native Operations (`Completer<T>`)

Eliminate manual operation-ID reservation, slot tokens, and conversion-context
plumbing for `async native fn`:

```text
fn http_get(
    cx: &mut NativeCtx<'_>,
    url: Str<'_>,
) -> NativeResult<PendingFuture<ScriptResult<String, HttpError>>> {
    // Immediate fast path when data is already cached (zero suspend/resume):
    // if let Some(hit) = cache.get(&*url) { return Ok(cx.ready(Ok(hit).into())); }

    let url = url.to_owned();
    let (future, completer) = cx.pending::<ScriptResult<String, HttpError>>();

    // Background IO runs on the host's own executor/pool — never touching the GC heap.
    tokio::spawn(async move {
        let resp = do_http(&url).await;
        completer.complete(resp.into()); // Send + 'static; enqueues result and triggers wake hook
    });

    Ok(future)
}
```

- `Completer<T>` requires `T: IntoHostOutput + Send + 'static` (scalars,
  `String`, `Vec<u8>`, `KagariEnum`, `NativeData`, `HostId<H>`), guaranteeing
  worker threads never touch the GC heap.
- Late or post-shutdown `completer.complete(...)` calls observe an expired
  runtime/slot generation and drop cleanly without panicking or leaking.
- Conversion of `T` into GC objects happens exclusively on the owning VM thread
  when the host drives `Runtime`.

### 7.3 Two Host Driving Modes (Retiring the 5-Concept Driver Maze)

Replace `Call` + `PendingCall` + always-`Pending` `Runtime::poll` + mandatory
`TaskEvent` polling with two direct host driving modes:

1. **Synchronous tick / actor mailbox mode (zero `std::task::Waker` ceremony):**
   ```text
   rt.set_wake_hook(move || mailbox.notify_runtime_ready()); // optional 1-line Actor hook
   let status = rt.drive_ready()?;              // runs ready tasks until blocked/done (pair with Watchdog)
   // Or bounded host-yield driving (coarse safepoint-transfer budget, never per-instruction slicing):
   let status = rt.drive_bounded(10_000)?;      // yields pure-script loops/tail-calls to host (native-reentry loops terminate via InterruptFlag/Watchdog)
   // Optional detached failure callback: rt.on_task_error(|err| ...);
   ```
2. **Rust `async` / Tokio mode (standard `.await`):**
   ```text
   let score: i32 = rt.async_func::<(i32,), i32>("fetch_score")?.call(&mut rt, (42,)).await?;
   // Or drive a whole scope until idle/closed:
   rt.drive_scope(&scope).await?;
   ```

### 7.4 VM Execution: Sync Fast Path, Frame Spill/Resume, Bounded Yield, and Per-Task Cancellation

- **Synchronous fast path on `Op::Await`:** Awaiting a `Cold` script
  `FutureObj` pushes its frame directly onto `VmScratch` and runs inside
  `run_loop`. If it completes without hitting an unfinished external IO wait,
  **zero suspension and zero slot copying occur**. Awaiting an already-completed
  `Task<T>` copies its cached output directly.
- **Single unified scratch-release invariant (both `Op::Await` suspension and
  budget yield):** Before `VmScratch` is ever handed back to the host or
  reused by another task, the **entire active script call chain** of the
  running execution (e.g., `async A → await B → await IO`, or
  `async A → sync B → sync C` hitting a budget yield) must be owned by a
  GC-traced parked state preserving every frame's `pc`, `ret_slot`, pinned
  `*const PreparedFunc`, and GC roots, **and** all active frames/resources must
  be parkable (zero active synchronous Rust Native/Host reentry frames,
  `RefMut`, `HostMut`, or container mutation guards):
  - **On true `Op::Await` wait** (incomplete `PendingFuture` or running `Task`):
    follow the exact 4-step parking order — **(1) root/protect the target
    awaitable**, **(2) build the overlapping-window-safe live-value snapshot**
    across both Dual-Bank stacks (`refs` and `scalars`, splitting each frame
    into its own non-overlapping parked `FutureObj` slice before applying that
    frame's `PreparedFunc::park_liveness` mask over `0..total_refs`, or
    clearing an in-place physical `refs` slot *only* when every covering active
    frame marks it dead — so `A`'s last use of `x` passed into `B` via an
    overlapping `refs` window never wipes `B`'s live parameter!), **(3) validate
    parkability against that live-value graph and active execution resources**
    (so a dead local slot that previously held a non-parkable Host view does
    not falsely reject a legal `await`, while any still-live or transitively
    reachable non-parkable value still rejects!), and **(4) commit `Waiting`
    and release `VmScratch` only after validation succeeds**. **Resume
    write-back invariant:** when restoring the parked chain onto `VmScratch`, a
    cleared dead ref slot in one frame must never overwrite a live ref in
    another frame (restore frames into non-overlapping contiguous `(refs,
    scalars)` slices recomputing `r_base`/`s_base`, or merge by physical slot
    so live slots win), write the await result, and re-enter `run_loop`.
  - **On coarse execution-budget exhaustion (`drive_bounded(budget)` — explicit
    scheduling contract change from per-instruction `Bounded(&mut usize)`;
    update [execution.md](spec/execution.md) on activation):** A single coarse
    transfer budget is decremented on **every taken backward jump** (whether
    `JumpBack` or fused `ForLoopI32`/`ForLoopI64` — fused loops decrement
    exactly once per taken back-edge, and decrementing budget is distinct from
    merely reading `safepoint_flag`), **`TailCallSelf`, script call entries,
    and task-dispatch switches** (0 overhead for ordinary synchronous calls).
    Exhausting the budget sets `YIELD_REQUESTED` in `safepoint_flag`: at a
    parkable pure-script safepoint, `TaskRuntime` applies the exact same
    live-snapshot → parkability-check → commit (`Runnable`) parking protocol
    for the entire active call chain (`[A, B, C]`), returns `VmScratch`, and
    yields to the host. During synchronous Rust reentry or active
    borrow/mutation guards, yield is deferred until returning to the outermost
    pure-script boundary (infinite loops inside native synchronous reentry are
    non-parkable and terminate via `InterruptFlag` / Watchdog rather than
    budget yield).
- **Per-task cancellation & three mandatory arbitration checkpoints:**
  Cancelling a specific `Task A` (e.g., an RPC timeout while `Task B` is
  actively running) sets `TaskSlot[A].cancelled = true`, propagates cancellation
  to any structured child branches/scopes owned by `A`, and schedules `A` for
  cleanup without setting whole-runtime `InterruptFlag` or disturbing `Task B`
  (setting `TASK_CANCELLED` in `safepoint_flag` only if `A == active_task`).
  Cancellation is arbitrated at **three boundaries** (with zero per-instruction
  polling):
  1. **On any Tier-2 Native return to script:** After a synchronous or async
     Native callback returns and **before** handing its result to script code
     or executing the next script instruction (e.g., `native_work(); state.done = true`),
     `run_loop` checks `TASK_CANCELLED | INTERRUPTED`; if cancelled, completed
     external host effects stay intact while subsequent script instructions
     never execute.
  2. **Before resuming a continuation:** When an awaited IO `Completer` or
     child `Task` completes and enqueues a result, `TaskRuntime` checks
     `TaskSlot::cancelled` and owning `TaskScope` closure **before** delivering
     the await value or executing post-`await` script instructions (preventing
     post-`await` side effects such as `mark()` on an already-cancelled task).
  3. **Before publishing terminal completion:** Before writing `Completed(val)`
     to a `TaskSlot` or waking awaiters, `TaskRuntime` re-checks `cancelled` /
     scope closure and publishes `Cancelled` (discarding any racy payload) if
     cancelled. Standalone synchronous host calls (`rt.call`) remain governed
     by `InterruptFlag` / Watchdog.

## 8. Performance Proof: Static Elimination, Per-Path Cost Accounting, and Verification Gates

Design-level efficiency is demonstrated not by optimistic estimates, but by
accounting for every atomic machine operation on canonical hot paths and
verifying that **nothing statically provable at compile, verify, or link time
survives into runtime execution**. Any hot-path operation outside the
irreducible semantic work set indicates a design leak.

### 8.1 Static Elimination Matrix

| Domain | Proven Before Execution (**0 Runtime Cost**) | Irreducible Semantic Work Kept at Runtime |
| --- | --- | --- |
| **Values & registers** | Bank kind (`refs` vs. `scalars`), register index bounds, `initialized: [bool]` bitmap, scalar width agreement, unboxed `OptionScalar32`/`OptionRef` layouts, full generic monomorphization (`RE00`), signature-fixed parameter prefixes. | Entry zeroing of `refs[ref_param_count .. total_refs + max_out_refs)` only (0 ops for pure-scalar frames; incoming params untouched across hot reload). |
| **Control flow & safepoints** | Jump target validity (primary-instruction boundaries), non-fallthrough function ends, `bool` branch condition type. | One `if unlikely(safepoint_flag != 0)` at entry, calls, backward jumps (`JumpBack` / 2-word `ForLoop*`), explicit `Poll`, and returns (preserving all cooperative cancellation boundaries; shared by GC pacing, host interrupt, and debugger step). |
| **Objects & fields** | `ObjectKind` check, `downcast`, `layout.matches`, `field.mutable`, struct/tuple field byte offsets. | Direct pointer dereference `*(obj_ptr + offset)`; inline `heap.write_barrier(parent, child)` (0-cost no-op in Phase-1 STW) on reference-field writes only. |
| **Script calls & hot reload** | Callee existence, arity, parameter/return type compatibility, dual outgoing window bounds. | One `code.active_funcs[slot]` array load (hot-reload call selection) + one stack-depth bound check (inline two-word `CallDirect`, no `CallSite` indirection). |
| **Native & Host boundaries** | Arity, scalar widths, `Option`/`ScriptResult` shape, `Ref`/`RefMut`/`HostRef`/`HostMut` access contracts, `BoundCall` slots (all checked at link time via `ModuleLinker` + `ParamExpectation`). | Tier 0: language bounds/overflow traps only; Tier 1 (`LeafRead` / `LeafMut`): one indirect `{ func, ctx }` call (+ 3 integer ops for `HostMut` generation/borrow check); Tier 2: `handle_mark` integer save/truncate + Host `generation` & `borrow_state` integer checks. |

### 8.2 Operation-by-Operation Cost Accounting (7 Canonical Workloads)

> Note: Expected relative ranges against PUC Lua 5.4 below are **architectural
> design targets** derived from operation counts, not measured claims. Every
> target must be validated empirically via `scripts/benchmark_lua.py` as stages
> `RE01`–`RE04` land.

#### 1. Tight Scalar Loop (`arithmetic` / `branches`: `while i < n { s = s + i; i = i + 1; }`)
- **Operations per iteration:** `LtI32` + `JumpIfFalse` (2 slot reads, compare,
  branch) → `AddI32` (2 slot reads, `add` + `jo` overflow check, 1 slot write)
  → `AddI32Imm` (1 slot read, `add` + `jo`, 1 slot write) → `JumpBack` (1
  `if unlikely(safepoint_flag != 0)` branch).
- **Eliminated vs. current (1.47x–1.76x Lua):** No `initialized` array checks,
  no per-instruction polling, no dynamic tag checks (Lua 5.4 checks tags on
  16-byte `TValue` slots for every arithmetic op).
- **Design target:** `<= 1.0x` PUC Lua 5.4.

#### 2. Empty and Parameterized Script Calls (`calls` / `fibonacci`: `fn noop()` & `fn add(a: i32, b: i32) -> i32`)
- **`CallDirect` (inline 2-word):** (1) 1 L1 load `callee = active_image.active_funcs[slot]`
  (cached local `active_image` pointer, 24-bit `slot` read from `*ip`); (2) 1
  stack/depth capacity compare; (3) save caller `pc`, push 24-byte `CallFrame`
  (zero heap allocation); (4) zero **only**
  `refs[ref_param_count .. total_refs + max_out_refs)` (`0` for pure-scalar
  callees; incoming parameters in `refs[0..ref_param_count)` and
  `scalars[0..scalar_param_count)` stay invariant across body-only hot reloads;
  both banks overlap directly onto caller's `(r_arg_base, s_arg_base)` windows
  with zero `CallSite` side-table lookup); (5) switch local `(func, s_base_ptr,
  r_base_ptr, ip)` and stay inside `run_loop` (re-deriving caller
  `(s_base_ptr, r_base_ptr)` on return if `VmScratch` grew).
- **`Return`:** write `caller_bank[ret_reg]` (`0` writes for `()`),
  `frames.pop()`, restore caller `(func, s_base_ptr, r_base_ptr, ip)` in
  `run_loop`.
- **Eliminated vs. current (20x–48x Lua):** Zero `FrameSlots` heap allocations,
  zero `Arc::clone`, zero `ModuleStore` lookups, zero loop exits, zero
  `managed_count != 0` slow-path bailouts.
- **Design target:** `~0.8x–1.2x` PUC Lua 5.4.

#### 3. Struct Field Read/Write (`forms_field`: `p.x = p.x + 1`)
- **Operations:** `GetField` loads `ptr = r_base_ptr[p]` and reads
  `*(ptr + 8 + offset)` (2 memory loads) → `AddI32Imm` → `SetFieldScalar`
  writes `*(ptr + 8 + offset)` (zero write barrier for scalar fields).
- **Eliminated vs. current (6.01x Lua):** Zero `downcast`, zero
  `layout.matches`, zero `field.mutable` check, zero `candidate_access`
  (restricted candidate sessions retired in §3), zero `Slots` lookup. Unlike
  Lua's hash/metatable table lookup, Kagari uses a statically resolved constant
  offset.
- **Design target:** `< 0.7x` PUC Lua 5.4 (faster than Lua).

#### 4. Hot Standard-Library Operations (`arrays`: `sum = sum + arr[i]`, `arr.len()`, `s.len()`, `i32::checked_add`)
- **Current path (80.49x Lua on `arrays`):** Scalar loop checks `initialized` +
  `poll_requested` per step → hitting `arr[i]` (`core::array` `Index::index`)
  unwinds `execute_scalars` → `ExecutionCursor` → `memory.scope` → `driver` →
  runs `invoke_selected_native` (`candidate_arguments`, `Arc` clone in
  `NativeActivation::enter`, re-opens `memory.scope` for `validate_arguments`,
  closes scope, `gc_safepoint`, constructs `NativeCall` + `ArgumentValues`,
  re-opens scope inside callback for `ValueView`, writes `ResultPlace`,
  `admit_frame`, tears down `NativeActivation`) → re-enters
  `execute_admitted_region` and `memory.scope`.
- **Target path (Tier-0 VM intrinsics):**
  1. Entire loop stays inside `run_loop`.
  2. `arr.len()` compiles to 1 load `*(ptr + 4)` (`ObjHeader::aux`); `s.len()`
     compiles to 1 load `*(ptr + 8)`.
  3. `arr[i]` executes `ArrayGetScalar(tmp, arr_reg, i_reg)`: 1 `len` load + 1
     bounds check + 1 direct element load `*(ptr + 8 + idx * 8)`.
  4. `sum = sum + tmp` executes `AddI32` directly on `s_base_ptr[...]`.
  5. Loop back-edge runs one `if unlikely(safepoint_flag != 0)`.
- **Preserved guarantees:** Exact out-of-bounds and checked-overflow traps,
  GC liveness of `arr` in `VmScratch::refs`, responsive host
  interrupts, hot reload, and host isolation.
- **Design target:** `<= 1.0x` PUC Lua 5.4 (target `< 0.7x` on dense typed
  arrays).

#### 5. Tier-1 Leaf Native Calls (`LeafRead`: `f64::sin(x)`, `s.contains(pat)`, `s.find(pat)`; `LeafMut`: `player.heal(10)`, `world.tick += 1`)
- **Empty / scalar `LeafRead` (`noop()`, `f64::sin`, capturing `Arc<ConfigDb>`):**
  1 array load `entry = active_image.native_entries[slot]` + 1 indirect call
  `(entry.func)(entry.ctx, &view, r_args, s_args)` + return to `run_loop` (~3–5 ns).
- **Zero-copy string & unboxed `Option` `LeafRead` (`s.contains(pat)`, `s.find(pat)`):**
  reads 2 `GcPtr` slots directly as `Str<'_>` (`&str` into nonmoving `StringObj`
  bytes), runs Rust `str::contains`/`str::find`, writes `bool` or unboxed
  `OptionScalar32` directly to destination scalar register — zero heap
  allocation, zero `HandleScope`, zero `NativeActivation`, zero `.to_owned()` copy.
- **Non-GC mutable `LeafMut` (`player.heal(10)`, `world.tick += 1`, `Vec<i32>::push`):**
  validates `generation` + `borrow_state` in 3 integer ops, mutates `NativeData`
  or `HostSlot` payload directly, resets `borrow_state`, returns to `run_loop`
  (~4–6 ns, zero `HandleScope` push, zero `VmScratch` realloc).

#### 6. Tier-2 Managed / Host Native Calls (`world.spawn_npc("goblin") -> String`)
- **Operations:** (1) save caller `pc`; (2) `handle_mark = scratch.handle_stack.len()`;
  (3) unpack scalars and push managed ref arg handles via `(r_arg_base, s_arg_base)`
  (amortized 0 allocation); (4) `HostMut<World>` indexes `host_pool[id]`, checks
  `generation`, flips `borrow_state: 0 -> -1` (3 integer ops); (5) callback calls
  `cx.alloc_str(...)` (inline `tzcnt` bitmap fast path); (6) on drop/exit, resets
  `borrow_state = 0`, `handle_stack.truncate(handle_mark)`, writes return slot,
  re-derives `(s_base_ptr, r_base_ptr)`, and resumes `run_loop`.
- **Design target:** ~20–40 ns per call (~10x–30x faster than current
  `forms_host_callback` / `forms_native`), with every remaining step directly
  required by host borrow safety, generation validation, or GC rooting.

#### 7. Host Entry Point (`entry`: `on_tick.call(&mut rt, (a, b))`)
- **Preparation (once, outside hot loop):** `prog.func::<(i32, i32), i32>("on_tick")?`
  (or `shared.func(...)` / `rt.func(...)`) resolves the name and verifies
  parameter/return shapes once, returning a `Copy` `TypedFunc` holding
  `(lineage_id: u64, call_slot: u32)` reusable across all subscribing actors.
- **Per-call hot path:** (1) 1 integer compare `rt.code.active_image.lineage_id == self.lineage_id`
  + 1 load `callee = rt.code.active_image.active_funcs[self.call_slot]`
  (hot-reload aware; single-runtime epoch check); (2) write scalar args directly
  into borrowed `scratch.scalars[s_top..]` and ref args into `scratch.refs[r_top..]`;
  (3) push 1 24-byte `CallFrame` and call `run_loop(rt, prev_depth)`; (4) read
  return `i32` directly from `scratch.scalars[ret_slot]`.
- **Eliminated vs. current (46.02x Lua: 2,800 ns vs. 61 ns):** Zero name lookup,
  zero `Session` setup/teardown, zero `ConversionContext`, zero heap allocation.
- **Design target:** ~30–80 ns (on par with PUC Lua 5.4's `61 ns`).

### 8.3 Falsifiable Engineering Verification Gates

To prevent wasted work from creeping back during implementation, every stage
enforces five automated verification gates:

1. **Compile-time hot-struct size assertions:**
   `size_of::<ObjHeader>() == 8`, `size_of::<CallFrame>() == 24`, and
   `size_of::<CompactOp>() == 4` checked by `const` assertions.
2. **Zero-heap-allocation hot-path tests (counting allocator):**
   Assert **0 Rust & GC heap allocations** across 10,000 warmed iterations of
   tight scalar loops, empty and parameterized script calls, struct field
   reads/writes, `arrays`, `for x in 0..n` / inlined `Option` chains,
   `String::contains`, `String::find` (`OptionScalar32`), Tier-1 `LeafRead` &
   `LeafMut` (`player.heal`, `world.tick += 1`), and top-level
   `TypedFunc::call`.
3. **Release assembly spot-checks on `run_loop`:**
   Inspect release machine code for `AddI32`, `GetField`, `ArrayGet`,
   `CallDirect`, and `CallNativeLeafRead`/`CallNativeLeafMut` to confirm zero
   hot-loop register spills of `(ip, s_base_ptr, r_base_ptr)`, and no unexpected
   atomics, locks, formatting/panic bloat, or uninlined helper calls in hot arms.
4. **Staged paired benchmarks (`scripts/benchmark_lua.py`):**
   Measure before/after pairs after each stage (`RE01`–`RE04`) and verify each
   workload family moves toward its operation-count budget without regressing
   semantic tests.
5. **End-to-end soundness acceptance scenario (Dual-Bank ABI + reentry + GC + hot
   reload + `scope_host`):**
   Park a v1 `Future`, publish a v2 reload that changes `f(s: String, n: i32)`'s
   body-local ref slots without changing its signature, resume the v1 `Future`
   so it calls v2 `f` with `(String, i32)`, trigger synchronous host reentry,
   `VmScratch::{refs, scalars}` growth (realloc), and a full GC sweep
   (collecting an escaped v1 immortal literal check + a cancelled suspended
   `FutureObj`) inside that call, and assert exact arguments, return value,
   selected v2 target, and zero memory leaks or UAF under Miri/ASan.
   Additionally verify: (a) **3-gen reused-function & spawn-site liveness
   (2-GC check) + multi-actor concurrent GC**: v1 creates `F`, v2 reuses
   `Arc<PreparedFunc>` `F`, an actor started on v2 creates a closure to `F`,
   and parent `F` spawns a child task running `G` then exits; v3 replaces `F` →
   **GC #1** (closure still live) proves `F`'s owning image stays alive in
   `retained_images` (marked strictly in actor-private `retained_image_marks`,
   verified race-free across two threads running GC concurrently on sibling
   actors sharing `SharedProgram`) without UAF; then drop the closure while
   keeping `G` live and run **GC #2** → proves the retired image *is* reclaimed
   while `G`'s `spawn_func` was detached into `SpawnOrigin`, so a subsequent
   trap in `G` still reports `F`'s exact spawn site; (b) **same-thread cross-actor reentry**: inside a Host
   callback invoked by `Actor A` (`RuntimeConfig::actor()`), synchronously call
   `Actor B` on the same worker thread — verifying TLS `Vec<VmScratch>` LIFO
   pool pops a second scratch without borrow conflict; (c) **`rt.scope_host`
   safety**: script caches a scoped `HostHandleObj` in a `static` and attempts
   access after `scope_host` exits (or unwinds via trap) → deterministically
   traps `"stale host handle"`; (d) a compile-fail test ensuring
   `RefMut<'_, T>` is unavailable on `impl Trace` types and cannot be held
   across `cx.alloc_*` / GC, plus a Miri test replacing a **sole child GC ref**
   via `with_traced_mut` (root-before-overwrite) while forcing GC and verifying
   the exact child survives intact; (e) **nested `A.await B -> B.await IO` true
   suspension** where `A`'s last use of live aliased array `x` passes `x` to
   `B` via an overlapping `refs` call window alongside one dead local array in
   `A` → dropping the host root + GC reclaims the dead array while keeping
   `B`'s overlapping parameter `x` intact and another task reuses `VmScratch`,
   and resuming observes `42` in `x` and executes both `B`'s and `A`'s
   post-`await` effects exactly once; and (f) `drive_bounded` yielding from
   `async A -> sync B -> sync C` (and fused 2-word `ForLoopI32` /
   `TailCallSelf`), plus cancellation arriving during a synchronous
   `native_work()` or queued `Completer` preventing any subsequent script
   mutation (`state.done = true` / `mark()`).

## 9. Semantic Invariants That Must Remain Intact

Any detailed design built on this direction must preserve all Kagari semantic
boundaries:

1. **Observable execution semantics:** Left-to-right once-only evaluation,
   checked numerics, exact trap ordering, completed side effects before traps,
   and shared object reference semantics.
2. **Hot-reload call selection:** Ordinary calls select the current active
   implementation; created closures, Futures, admitted frames, and queued
   invocations retain their selected bodies/providers and type environments
   ([module-activation.md](spec/module-activation.md#live-installations-and-call-selection)).
   Pre-resolved direct-call slots must use a single version/epoch invalidation
   or indirection table updated atomically on publication rather than per-call
   hash/lock lookups.
3. **Host boundary safety:** Rust host state stays outside the script heap;
   scoped borrow validation and readonly-view enforcement stay intact on
   Tier-1/Tier-2 Host paths.
4. **Async suspension and `TaskScope`:** Before parking an execution chain
   (single frame or nested `A.await B`), (1) protect the awaitable, (2) derive
   the overlapping-window-safe live-value snapshot per
   `PreparedFunc::park_liveness` (never clearing a shared physical slot still
   live in another covering frame), (3) validate parkability against that
   live-value graph and active execution resources, and (4) commit `Waiting` /
   `Runnable` and release `VmScratch`. On resume, restore frames without letting
   any frame's cleared dead slot overwrite another frame's live value (e.g.,
   non-overlapping layout with recomputed `(s_base, r_base)`, or live-wins
   physical-slot merge).
5. **JIT alignment (Cranelift / LLVM):** The unified object header, precomputed
   field offsets, contiguous frame layout, safepoint flag, and Tier-0/1/2
   runtime helpers serve as the shared ABI for future native backends, avoiding
   duplicate object/call models between interpreter and JIT.

## 10. Staged Evolution Plan and Open Detail-Design Topics

The **authoritative execution sequence, per-phase scope, slices, and acceptance
criteria** live exclusively in
[Backend & Runtime Implementation Plan (`RE00`–`RE04`)](backend-implementation-plan.md#1-strategic-order-target-footprint-and-non-negotiable-rules)
(8 sequential phases: `RE00` → `MC01` → `MC02` → `MC03` → `RE01` → `RE02` →
`RE03` → `RE04`). Do not duplicate or diverge from that schedule here:
- **`RE01`** owns `kernel/{heap,code,vm}` (drop-free 128B-header paged GC +
  Miri, `ProgramImage` + `retained_images`, Dual-Bank `VmScratch` + sync
  `run_loop`, and dedicated zero-fallback new-kernel benchmarks); see the
  [implementation evidence](backend-implementation-plan.md#re01-implementation-and-local-evidence)
  for the current packed code, mutex-protected publication coordinator and
  supported synchronous interface profile.
- **`RE02`** owns `kernel/{task,host}` (`FutureObj` async suspension,
  `drive_bounded`, `HostStore`);
- **`RE03`** owns `kernel/native` (Three-Tier Native, `NativeObj` finalizers,
  `ModuleLinker`, `kagari-derive`, public SDK/CLI `.kbc` v2 + JIT cutover, and
  deferred call-rewrite publication/admission);
- **`RE04`** owns legacy deletion (`kagari-gc`, legacy runtime, `.kbc` v1,
  `kagari-exec` POD slimming) and final paired benchmarks.

### Remaining Implementation-Level Details (Deferred to Per-Stage Specs)

All core runtime data structures and execution/GC/Native/async models are now
fixed in §3–§7. Only low-level encoding and secondary feature details remain to
be specified when activating `RE01`–`RE04`:

1. **Exact opcode numbering & `Op::Wide` bit encoding:** Concrete byte
   assignment for the ~108 `CompactOp(u32)` instructions defined in §4 Pillar 2
   and `Op::Wide` escape decoding rules.
2. **GC `unsafe` kernel invariants & Miri suite:** Exact pointer provenance
   contracts inside `kagari-runtime::heap` and deterministic GC stress tests.
3. **Debugger single-step hooks:** Exact breakpoint/inspection protocol toggled
   via `DEBUG_STEP` in `safepoint_flag` without slowing non-debug execution.
4. **Advanced Native bindings:** Closure arguments (`fn(T) -> U`),
   `#[derive(KagariEnum)]`, unified `#[kagari::export]` declaration+linker
   proc-macro sugar, and optional sandbox step/memory budgets.
5. **JIT ABI alignment:** Sharing `ObjHeader`, `StructLayout`, `VTable`,
   `safepoint_flag`, and Tier-0/1/2 runtime helpers with Cranelift/LLVM
   ([native expansion gates](review.md#native-expansion-gates)).

## 11. Post-RE04 Follow-Up: Modular `.kbc` Archive and Delta Reload

> **Scope boundary:** `RE01`–`RE02` require **no changes** to the existing
> `.kbc` format; `RE03` pairs with [`MC03`](compiler-mir-architecture-design.md#6-compile-time-kbc-emission--fast-on-verifier-mc03)
> to emit compact Dual-Bank `CompactOp(u32)` bytecode directly from the
> compiler. Packaging `.kbc` into a modular per-module delta archive is a
> **post-RE04 follow-up** that naturally pairs with replacing the unmaintained
> `bincode` codec
> ([codec follow-up](frontend-and-identity-architecture-plan.md#follow-up-after-fa03--replace-the-unmaintained-artifact-codec))
> and the on-disk incremental build cache
> ([incremental cache follow-up](frontend-and-identity-architecture-plan.md#8-post-fa06-follow-up-on-disk-red-green-incremental-cache-deferred)).

### Why Split Compile Cache, Module Blobs, and Delivery Archive

Today [`KbcArtifact`](../crates/kagari-bytecode/src/artifact.rs) serializes a
whole program into a single monolithic `bincode` blob that bundles transitive
dependency bytecode (`core`, `alloc`, `std`) directly inside every output. That
makes small user `.kbc` artifacts carry ~400 KB of duplicated foundation/stdlib
code, forces full re-serialization on one-module edits, and forces reload
to decode, verify, and prepare unchanged modules.

To keep user mental models unambiguous while supporting fast incremental builds
and delta hot reload, **only two on-disk artifacts ever exist** (never loose
per-module `.kbc` files); per-module `ModuleBlob`s are strictly **internal
sections inside a `.kbc` archive**, never a separate shipped file format:

| Artifact / Concept | On-Disk Form? | Owner & Lifetime | Purpose |
| --- | --- | --- | --- |
| **1. Incremental build cache** (`.kagari-cache/`) | Yes — build-dir cache (`dep_graph.bin` + `blobs.bin`, `.gitignore`d) | Compiler-internal, disposable, **never shipped** (analogous to `target/debug/incremental/`) | Per-`DefinitionId` body & per-`CompiledInstanceKey` red-green dependency tracking for fast recompilation. |
| **2. Delivery archive** (`*.kbc`) | Yes — **sole shipped output file** | Consumed directly by `Engine::load_kbc` and hot reload (analogous to Java `.jar`, without ZIP overhead) | Single-file distribution with zero decompression overhead and O(1) slice access. |
| **3. `ModuleBlob` (internal section)** | **No standalone disk file** | Byte slice embedded inside `*.kbc` (analogous to a `.class` entry *inside* a `.jar`) | Independent per-`ModuleIdentity` verification, BLAKE3 content hashing, and O(M) delta reload. |

### Flat-Indexed `.kbc` Archive Layout

Rather than wrapping modules in a ZIP container (which adds deflate overhead and
prevents direct slice/mmap access), a modular `.kbc` is a **single flat-indexed
archive**:

```text
+-------------------------------------------------------------------+
| KbcHeader (fixed-size)                                            |
|   magic = b"KBC\0", format_version, flags (e.g. HAS_DEBUG),       |
|   package_id, dir_offset, deps_offset, debug_offset, total_len    |
+-------------------------------------------------------------------+
| ModuleDirectory (compact index table)                             |
|   [0] ModuleIdentity("game::combat")                              |
|       content_hash: [u8; 32] (BLAKE3 of ModuleBlob bytes)         |
|       offset: u32, len: u32                                       |
|   [1] ModuleIdentity("game::ui")                                  |
|       content_hash: [u8; 32], offset: u32, len: u32               |
|   ...                                                             |
+-------------------------------------------------------------------+
| ExternalDeps (contract digests ONLY — no bundled dep bytecode)    |
|   - core  @ abi_digest_core  (satisfied by Engine built-in core)  |
|   - std   @ abi_digest_std   (satisfied by Engine / standard.kbc) |
|   - host  @ abi_digest_host  (satisfied by registered HostPackage)|
+-------------------------------------------------------------------+
| ModuleBlob[0]  (independent, self-contained, postcard-encoded)    |
|   types / structs / enums / traits / impls / consts / functions   |
|   local string & constant pool + symbolic cross-module refs       |
+-------------------------------------------------------------------+
| ModuleBlob[1]  ...                                                |
+-------------------------------------------------------------------+
| Optional DebugSection (omitted when stripped)                     |
|   source file paths, line/column maps, local variable names       |
+-------------------------------------------------------------------+
```

### Key Architectural Properties

1. **No dependency bytecode duplication:** `standard.kbc` contains only `std`
   `ModuleBlob`s plus an `ExternalDeps` digest referencing `core`. A user game
   or plugin `.kbc` contains only user `ModuleBlob`s plus digests referencing
   `core`, `std`, and the host's `HostPackage` ABI. On load, `Engine` checks
   the `ExternalDeps` digests against its built-in `core`/`std` and registered
   `HostPackage`s (rejecting mismatches with a clear link diagnostic).
2. **O(M) hash-diff delta hot reload (following the §3 staging/commit contract):**
   When `shared.stage_reload(&new_program)` builds a `ReloadCandidate` against a
   newly built `.kbc` (or standalone `rt.reload(&new_program)` performs the
   equivalent baseline-validated reload on a local installation):
   - **Unchanged hash:** skip decoding, verification, and bytecode preparation
     completely; reuse existing `Arc<PreparedFunc>`s and `active_funcs` slots.
   - **Changed hash:** decode, verify, and prepare *only* the modified
     `ModuleBlob`s into the candidate `ProgramImage`. Staging never publishes;
     `shared.commit(candidate)` publishes the new `Arc<ProgramImage>` atomically
     on `SharedProgram` per §3, each actor adopts it at its next host top-level
     boundary, and GC reclaims only the superseded `Arc<PreparedFunc>`s from
     `ProgramState::retained_images` once no live frames/closures/Futures
     reference them.
   - **Link-time cross-module resolution:** cross-module calls and type
     references inside a `ModuleBlob` stay symbolic (by canonical
     `ModuleIdentity` + item name/signature) and are resolved into O(1)
     `FuncId`/`TypeId` indices once at load/reload time, so recompiling one
     module never invalidates unrelated `ModuleBlob`s.
3. **Zero-decompression random access and clean debug stripping:** Reading
   `KbcHeader` + `ModuleDirectory` locates any module slice directly in O(1)
   without decompressing an entire archive, enabling lazy module loading if
   desired. Because `DebugSection` lives in a separate trailing section,
   `KbcOptions::strip_debug()` can drop paths/line tables for production builds
   without changing any `ModuleBlob` payload or its `content_hash`. (Whole-file
   compression such as zstd remains an optional outer transport layer when
   disk/network bandwidth matters more than load latency.)
4. **Monomorphized generic specializations:** Because all executable script
   generics are monomorphized at compile time, each concrete specialization
   carries its structured `CompiledInstanceKey` (`ConcreteFunctionIdentity`)
   and is deduplicated by key at archive/load time if multiple modules
   instantiate the same concrete type arguments.
5. **Zero public API churn:** The user-facing facade in §6.6 stays unchanged —
   `Program::save_kbc`, `Engine::load_kbc`, `Engine::load_kbc_bytes`,
   `SharedProgram::reload`, and `Runtime::reload` continue to operate on a
   single `.kbc` artifact while gaining smaller bundles and automatic delta
   reload underneath.
