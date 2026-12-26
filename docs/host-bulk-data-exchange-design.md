# Kagari Host Bulk Data Exchange Design (`BX01`–`BX04`, v2 — Red-Team Hardened)

> [!NOTE]
> **Status:** Red-team-hardened queued design (implementation not yet started).
> This v2 revision incorporates all soundness, alignment, padding-UB,
> aliasing, escape-check, JIT LICM data-race, SDK-compatibility, and C ABI
> safety fixes from the 2-way red-team audit against `main`. See
> [Host interop](spec/host-interop.md),
> [Value semantics](spec/value-semantics.md#value-struct-snapshots),
> [Runtime ownership](runtime-ownership-and-host-api-design.md), and
> [C ABI and cross-language FFI](c-abi-and-ffi-design.md).

---

## 1. Motivation & Empirical Evidence

Kagari's existing host interop (`HostType`, `NativeRoot`, `Shared<T>`, `DtoRoot`)
provides strong, memory-safe **object-level interop (Control Plane)**. However,
real-time games, emulators, physics/voxel engines, audio DSP, and C++/C# engine
integrations spend most of their frame budget moving **high-frequency bulk
numeric streams (Data Plane)** across the script ↔ host boundary.

Observed bottlenecks across real Kagari demos (`kagari-demos`):

| Workload | Data / Frame | Current Workaround | Boundary Cost Today | Target with Bulk Protocol |
| --- | --- | --- | --- | --- |
| `retro-nes` (PPU + APU) | `256×240` RGBA (`245 KB`) + `735` PCM samples | 16-arg `span16(...)` + audio callbacks | **~3,890 calls/frame** + `Mutex` locks | **1 slice borrow** or **0-copy swap** |
| `factory-sim` (GPU Instancing) | `18,780+` belt items & tiles (`~600 KB`) | Per-item `gpu::item(...)` callbacks | **~20,000+ calls/frame** + `Vec::push` | **1 bulk buffer submit** → `wgpu` |
| `voxel-craft` (3D Greedy Mesh + Camera) | `52,226` quads + 12 camera uniforms | `mesh::quad(...)` + **CSV string** parsing | **52,226 calls** + string alloc/parse | **1 chunk buffer** + typed POD struct |
| ROM / Asset / Network Ingress | `32 KB`–`16 MB` binary blobs | `Vec<u8>` conversion into GC `[u8]` | Full copy + eats `max_heap_bytes` | **0-copy `ScopedSlice<u8>`** / external buffer |

### Goals
1. **Eliminate per-element FFI call overhead** (turn 20,000 calls/frame into 1 call/frame).
2. **Enable true zero-copy interop** for GPU staging buffers (`wgpu`/Vulkan),
   audio ring buffers (`cpal`), and foreign-owned native memory (C++ `std::span`,
   Unity `NativeArray<T>`, WebAssembly typed arrays).
3. **Keep large binary buffers off the GC heap** when desired, without breaking
   `RuntimeLimits` accounting.
4. **Preserve every Kagari safety invariant**: zero UB (alignment, padding,
   aliasing, null-pointer), zero data races, zero raw `GcPtr` escape, zero
   silent numeric reinterpretation, actor isolation (`Runtime: Send + !Sync`),
   cooperative cancellation, and seamless `.kgr` hot reload.

---

## 2. Non-Negotiable Architecture Invariants

```mermaid
flowchart LR
    subgraph Script["Kagari Actor (Send, !Sync)"]
        ARR["GC Heap Arrays<br/>[u32], [f32], [GpuInstance]"]
        VIEW["ScopedSlice&lt;T&gt;<br/>(non-escaping native handle)"]
        XBUF["ExchangeBuffer&lt;T&gt;<br/>(exclusive-owner native handle)"]
    end

    subgraph Host["Rust / C++ / C# Host"]
        GPU["wgpu / Vulkan<br/>Staging &amp; VBO"]
        AUD["cpal Audio Thread<br/>(Front Buffer / SPSC Ring)"]
        EXT["Unity NativeArray /<br/>C++ std::span"]
    end

    ARR -->|"BX01: Scoped &[T] / &mut [T]<br/>(1-call zero-copy borrow)"| GPU
    EXT -->|"BX02a: ScopedSlice&lt;T&gt;<br/>(1-activation borrow)"| VIEW
    XBUF <-->|"BX02b: Wait-Free TripleBuffer<br/>commit() / SPSC Ring (0-copy)"| AUD
    XBUF <-->|"BX02b: Wait-Free TripleBuffer<br/>commit() (0-copy)"| GPU
```

1. **No raw `GcPtr` escape:** Borrowed script slices (`BX01`) exist strictly
   inside one non-reentrant synchronous host callback (`ModuleBuilder::func`) or
   a direct `&self` / `&mut self` borrow on `Runtime`, with zero GC safepoints
   and zero VM reentry while the slice lives.
2. **No aliased `&mut` UB:** Passing the same script array twice when either
   parameter is `&mut [T]` MUST be rejected in a **pre-view pass over raw
   `GcSlot`s BEFORE creating any slice reference**, trapping deterministically
   with **`RuntimeErrorKind::HostBorrowConflict`** ([error.rs:17](../crates/kagari-runtime/src/error.rs#L17)).
3. **No cross-domain type punning:** A `[u32]` cannot be borrowed as `&[f32]` or
   `&[u8]` implicitly ([host-interop.md](spec/host-interop.md#fixed-width-numeric-host-boundary));
   reinterpretation stays explicit on the Rust host side (e.g.
   `bytemuck::cast_slice::<T, u8>`).
4. **No data races on external buffers:** External memory (`BX02`) NEVER exposes
   concurrent unsynchronized shared pointers. Access is either
   **activation-scoped** (`ScopedSlice<T>` with pairwise byte-range overlap
   rejection) or **wait-free exclusive ownership transfer**
   (`TripleBuffer<T>` / SPSC `HostRingWriter<T>`). Never block inside script on
   a lockstep `Mutex`/`Condvar`.
5. **Explicit memory accounting:** External buffers live outside
   `max_heap_bytes` and are governed by `RuntimeLimits::max_external_bytes`.
6. **Zero GC write-barrier gaps:** Every `BulkElement` strictly excludes GC
   references and Host handles (`ObjHeader::ref_shape() == (0, 0)`), so raw
   `&mut [T]` writes never miss Generational or Incremental GC write barriers.

---

## 3. Unified Element Contract (`#[lang = "bulk_element"]` `BulkElement`)

Both proposals share one **compiler-sealed** marker trait
(`#[lang = "bulk_element"] pub trait BulkElement`, whose manual `impl` is
rejected by Sema — preventing scripts from writing `impl BulkElement for String`
and breaking memory safety!).

### Tier A — Fixed-Width Scalars (`BX01` / `BX02`)
Guaranteed identical physical layout across Kagari GC scalar arrays, Rust
slices, and C ABI:
- `u8`, `i8`, `u16`, `i16`, `u32`, `i32`, `u64`, `i64`, `f32`, `f64`.
- (`bool` and `char` are strictly excluded due to invalid bit-pattern UB.)
- **Documented scalar-array alignment limit (`BX01`):** Because
  `HEADER_SIZE = 8` ([arrays.rs:65](../crates/kagari-runtime/src/heap/storage/arrays.rs#L65))
  and `ObjHeader` has `align = 4`, scalar array data starts at `ptr + 8` (8 B
  aligned on 4 KiB pages, 4 B aligned on `Block` for `u8`..`f32`, 8 B aligned
  for `u64`/`i64`/`f64` — **never** guaranteed 16 B aligned). That is 100% sound
  for `&[T]`/`&mut [T]` of the matching scalar `T` and `bytemuck::cast_slice::<T, u8>`,
  but callers must NOT `cast_slice` a scalar `[f32]` to a 16-byte-aligned SIMD
  type!

### Tier B — Zero-Padding, Layout-Verified POD `value struct` (`BX03`)
To allow zero-copy `&[GpuInstance]` or `ExchangeBuffer<GpuInstance>` without
uninitialized-padding UB or alignment UB:

```kagari
#[repr(C)]
pub value struct GpuInstance {
    pub val x: f32,
    pub val y: f32,
    pub val kind: u32,
    pub val flags: u32,
}
```

**Mandatory soundness rules (enforced by Sema, Verifier, `Product`, and `#[derive(KagariPod)]`):**
1. **Zero internal or trailing padding (`size == sum(field sizes)`):**
   Kagari's `Array::product` / `insert_product` / `fill_product`
   ([arrays.rs:405-444](../crates/kagari-runtime/src/heap/storage/arrays.rs#L405-L444))
   project `&[u8]` / `&mut [u8]` over all `stride` bytes assuming every byte is
   initialized, and `bytemuck::Pod` / `cast_slice` likewise forbids padding.
   Requiring zero padding in BOTH Kagari's `#[repr(C)]` `BulkElement` check and
   Rust's `#[derive(KagariPod)]` (`const` assertion) eliminates uninitialized
   padding UB completely! (Users insert explicit `_pad: u32` fields when needed.)
2. **Alignment capped at `<= 16` (supporting `align(16)` for WGSL/SIMD `Vec4`/`Mat4`):**
   `ArrayLayout::product` starts data at `PRODUCT_DATA = 16`
   ([kagari-exec/src/heap.rs:13](../crates/kagari-exec/src/heap.rs#L13)), matching
   4 KiB pages (`DATA_OFFSET = 128`, `ALIGN = 16`, `SLOT_SIZES` 16-byte
   multiples). Propagate explicit `align(16)` into `Product::alignment()` so
   `Block::new` allocates 16-byte aligned storage for `> 512 B` arrays; reject
   `align > 16` (`align(32)`/`align(64)`) explicitly at compile/verify time.
3. **Guaranteed `ArrayKind::Product` (NO silent boxed fallback!):**
   Reject `#[repr(C)]` POD `value struct`s that exceed `MAX_INLINE_WORDS` or
   `MAX_TYPE_DEPTH`, contain ZST / `()` / `bool` / `char` / refs, or would
   silently fall back to `ArrayKind::Ref` in
   [product.rs:19-34](../crates/kagari-exec/src/layout/storage/product.rs#L19-L34).
4. **Native-endian `Product` encoding:** Switch `Product::read`/`write`
   ([product.rs:138-162](../crates/kagari-exec/src/layout/storage/product.rs#L138-L162))
   from `from_le_bytes`/`to_le_bytes` to native byte order (`from_ne_bytes`/
   `to_ne_bytes`) so `#[repr(C)]` slices stay sound on all target endiannesses,
   and align `u64`/`f64` per target C ABI (or gate `BX03` on 64-bit targets).
5. **256-bit BLAKE3 link-time verification:** `#[derive(KagariPod)]` emits
   `PodLayoutDescriptor { size, align, blake3_digest: [u8; 32] }` validated at
   bind/link time — zero per-element runtime checks, zero 64-bit hash collision
   risk.

---

## 4. Proposal 1 (`BX01`): Scoped Zero-Copy Borrowing of Script Arrays `[T]`

> **Core idea:** Mirror Kagari's existing `&str` callback borrowing and
> `Runtime::string(&self, &StringRoot)` for contiguous script arrays `[T]`.
> Zero new script syntax required.

### 4.1 Rust Host Callback API (`ModuleBuilder::func`)

```rust
let engine = Engine::builder()
    .module("host::video", |m| {
        // Read-only zero-copy borrow of Kagari `[u32]`
        m.func("present_rgba", |pixels: &[u32], width: i32, height: i32| {
            let bytes: &[u8] = bytemuck::cast_slice(pixels);
            queue.write_texture(tex, bytes, layout, size);
        })?;

        // Mutable zero-copy fill of Kagari `[u8]`
        m.func("read_packet", |dst: &mut [u8]| -> i32 {
            let n = dst.len().min(64);
            dst[..n].fill(0xAB);
            n as i32
        })?;
        Ok(())
    })?
    .build()?;
```

### 4.2 Direct `Runtime` Slice Borrowing (`ArrayRoot<T>`, No Closures Needed!)

Re-export existing `ArrayRoot<T>` ([api/value.rs:29](../crates/kagari-runtime/src/api/value.rs#L29))
from `kagari` (and extend `T` support to `KagariPod` in `BX03`). Mirror
`Runtime::string(&self, &StringRoot)` ([api/runtime.rs:367-373](../crates/kagari-runtime/src/api/runtime.rs#L367-L373))
directly — Rust's `&self` / `&mut self` borrow on `Runtime` already statically
excludes GC, reentry, and aliasing without closure boilerplate:

```rust
// Read-only `&self` direct zero-copy borrow:
let pixels: &[u32] = actor.array_slice(&fb_root)?;
queue.write_texture(tex, bytemuck::cast_slice(pixels), layout, size);

// Mutable `&mut self` direct zero-copy borrow:
let dst: &mut [u8] = actor.array_slice_mut(&rom_root)?;
dst[..rom.len()].copy_from_slice(&rom);
```

### 4.3 Sound Pre-View Alias Checking & Reentrancy Rules (`BX01`)

1. **Redesign `StringInputs<'a>` (`&GcHeap`) → `BorrowedInputs<'a>` (`&mut GcHeap`) with Pre-View Alias Validation:**
   Today `callback.rs:397` invokes `$param::view(cx.string_inputs(), $arg)`
   independently per argument over `Copy` `&GcHeap`. Forming `&mut [T]` from
   `&GcHeap` or checking aliases *after* creating a slice reference is UB under
   Stacked/Tree Borrows.
   - **Required implementation:** Before calling any parameter's `view`, run a
     single pre-view pass over all borrowed slice arguments' raw `GcSlot`s:
     - Multiple `&[T]` sharing a `GcSlot`: **Allowed**.
     - Any `&mut [T]` sharing a `GcSlot` with any other `&[T]` or `&mut [T]` in
       the same call: **Trap immediately with `Fault::Host(HostFault::BorrowConflict)`
       (`RuntimeErrorKind::HostBorrowConflict`)** before creating any slice!
     - Mixed `(owned: Vec<u32>, dst: &mut [u32])` is safe because Phase 1
       decodes owned arguments before Phase 2 borrows slices.
   - For `ArrayKind::Product` (`BX03`), assert `array.kind == ArrayKind::Product`,
     `slots.stride == size_of::<T>()`, `slots.bitmap.is_null()`, and
     `data_ptr % align_of::<T>() == 0`. Assert `header.gc_color & GC_IMMORTAL == 0`.
2. **Scope of `&mut [T]` across callback kinds:**
   - `ModuleBuilder::func` (`Plain`): strictly non-reentrant — supports both
     `&[T]` and `&mut [T]`.
   - `host_method!` / `snapshot_method!`: either restrict `&mut [T]` initially
     to `ModuleBuilder::func`, or extend `HostCallPolicy::valid_for`
     ([declarations/host.rs:212-220](../crates/kagari-exec/src/declarations/host.rs#L212-L220))
     and `host_receiver` (`vm/native/host.rs:141-145`) with the same pre-view
     alias check.
   - `func_with_ctx` (`&mut NativeCtx`) / `HostFn` (reentrant): provide
     `NativeCtx::array_slice(&self, ...)` and `array_slice_mut(&mut self, ...)`
     so Rust's borrow checker statically forbids holding slices across
     allocations or `HostCtx::reenter`.
3. **Keep `BX01` strictly on `[T]` (do NOT couple runtime to `std::collections::Vec<T>`):**
   Reaching into optional `std::collections::Vec`'s private `(buffer, length,
   revision, guard)` layout would bypass `Guard::exclusive()` during `retain`/
   `sort_by`, break `std`-free embeddings, and collide with `Buffer` occupancy
   bitmaps. Use `[T]` for fixed/preallocated `BX01` buffers and `BX02a`
   (`ScopedMutSlice<T>`) for variable-length outputs!

---

## 5. Proposal 2 (`BX02`): GC-External Exchange Memory

> **Core idea:** Decouple large/host-owned/cross-thread buffers from the script
> GC heap via two canonical language **`native struct`** types (matching
> `alloc::buffer::Buffer<T>` in [kagari-sema/src/language/native.rs:25-35](../crates/kagari-sema/src/language/native.rs#L25-L35)
> — **NOT** generic `host struct`, which is forbidden across 4 compiler layers!):
> - **`BX02a` (`core::exchange::ScopedSlice<T>` / `ScopedMutSlice<T>`)**:
>   Host lends existing external memory for one synchronous activation.
> - **`BX02b` (`core::exchange::ExchangeBuffer<T>` + `TripleBuffer<T>` / SPSC `HostRingWriter<T>`)**:
>   Long-lived GC-external memory with wait-free ownership transfer and hot-reload
>   persistence.

### 5.1 Mode 2A: `ScopedSlice<T>` / `ScopedMutSlice<T>` (Dedicated `ScopedViews` Table)

**Why NOT `ScopedFunc<T: Any + Send, A, R>` or `HostStore`:**
Existing `bind_scoped` / `scope_host` ([api/runtime.rs:193-201](../crates/kagari-runtime/src/api/runtime.rs#L193-L201))
only accepts a single `'static` leading `Host` parameter (`params[0]`), and
issuing a handle in `HostStore` permanently poisons `no_host_handles = false`
for the actor's lifetime ([host/store.rs:212-218](../crates/kagari-runtime/src/host/store.rs#L212-L218))!

**Clean dedicated mechanism:**
- Add a lightweight `ScopedViews` table on `Vm` storing raw
  `ScopedViewEntry { ptr: NonNull<u8>, len: usize, elem: BulkElemDesc, generation: u64, writable: bool, active: bool }`
  (**never** holding a live Rust `&mut [T]` across script execution!) plus a
  **non-monotonic `active_scoped_views: u32` counter** (returns to `0` on exit,
  so zero permanent `no_host_handles` deoptimization!).
- Expose a dedicated Rust Host call API supporting **`0..N` lifetime-scoped
  views at any parameter positions** (rejecting pairwise byte-range overlaps
  involving any writable view at ingress!):
  ```rust
  let mesh_chunk = program.bind_with_views::<(i32, i32, ScopedMutSliceArg<f32>), i32>("mesh_chunk_into")?;
  let written = actor.call_with_views(&mesh_chunk, (cx, cz, ScopedMutSlice::new(&mut staging)), &cancel)?;
  ```
- **Mandatory escape-check wiring (closing the `opaque_storage_reference` bypass!):**
  Because `opaque_storage_reference` ([representation.rs:95-104](../crates/kagari-exec/src/abi/representation.rs#L95-L104))
  currently returns `true` for all `TyKind::NativeObject(_)`, explicitly return
  **`false`** for `ScopedSlice<T>` and `ScopedMutSlice<T>` (and any composite
  containing them), and check BOTH `host_handle(slot)` AND `scoped_view(slot)`
  inside `Execution::reject_host_storage` (`vm/host.rs:349`, gated on
  `!no_host_handles() || active_scoped_views > 0`) and `Execution::check_parkable`
  (`vm/host.rs:292`)! That guarantees storing `ScopedSlice`/`ScopedMutSlice` in
  `static`, structs, arrays, enums, closures, cold `Future`s, or across `await`
  traps deterministically with **zero** bypass and **zero** permanent actor
  poisoning.

### 5.2 Mode 2B: `ExchangeBuffer<T>`, Wait-Free `TripleBuffer<T>` & SPSC Audio Ring

**Why `ExchangeBuffer<T>` is a canonical `native struct` (NOT `host struct`):**
`reject_host_storage` forbids storing even durable `HostHandle`s in `static`,
structs, or arrays (`docs/spec/host-interop.md:201`). As a canonical
`TyKind::NativeObject`, `ExchangeBuffer<T>` CAN legally be stored in `static`,
structs, or closures across frames and `.kgr` hot reloads!

**Why drop lockstep `DoubleBuffer` inside script:**
Blocking on a 2-buffer `Mutex`/`Condvar` inside `fb.commit(n)` can deadlock
single-threaded hosts or stalled consumers and violates cooperative cancellation
([execution.md](spec/execution.md)). Use **wait-free `TripleBuffer<T>`** for
multi-threaded frame exchange (and SPSC `HostRingWriter<T>` for `cpal` audio);
if a host wants strict 2-buffer lockstep, the host swaps synchronously between
actor calls with zero blocking inside script!

**Mandatory safety & lifecycle rules (`BX02b`):**
1. **Strict `commit(n)` bounds check:** `fb.commit(n)` MUST validate
   `n <= fb.len()` **before** swapping, trapping deterministically with
   `IndexOutOfBounds` on overflow (never exposing OOB slice length to the render
   thread!).
2. **Dropped consumer & aborted frame semantics:**
   - If the host drops `host_rx`, `fb.commit(n)` returns `false` (or no-ops
     safely without panicking/blocking);
   - If script traps mid-frame before `commit(n)`, the front buffer stays safely
     on frame `N - 1` (callers performing partial updates should clear/overwrite
     the back buffer at frame start).
3. **Stage 1 API (`.get`/`.set`/`.read_slice`/`.write_slice`):** Do **not**
   assume `fb[i] = v` in Stage 1 (`PlaceKind::Index` assignment in
   `crates/kagari-sema/src/typeck/body/places.rs:94-150` is currently hardcoded
   to `MutableList::set`; defer bracket write syntax until a general
   `#[lang = "index_mut"]` protocol is added to `core::ops`).
4. **Hot-reload type pinning:** The actor's durable exchange registry pins
   `(ElemKind, Option<PodLayoutDescriptor>)` at registration; reloads attempting
   to bind `"video.fb"` with a mismatched `T` or changed `#[repr(C)]` layout
   fail cleanly at link/adoption time.
5. **External memory accounting:** `RuntimeLimits` adds `max_external_bytes`
   (updated via builder/constructor to avoid breaking struct literals).
   `actor.register_exchange_buffer(...)` charges the **total** backing bytes
   owned by the channel (`3 × len × size_of::<T>()` for `TripleBuffer`,
   `cap × size_of::<T>()` for `HostRingWriter`) against `max_external_bytes`
   and credits them back when the handle is unregistered or the actor drops.

---

## 6. C ABI Projection (`BX04` — Dependent on `FFI01`–`FFI02` in `crates/kagari-capi`)

> [!NOTE]
> `crates/kagari-capi` is not yet created (`FFI01`–`FFI06` in
> [c-abi-and-ffi-design.md](c-abi-and-ffi-design.md) are unstarted). `BX04`
> layers cleanly on top of `FFI01`–`FFI02` once `kagari-capi` exists.

Hardened C11 contract eliminating all 6 FFI UB traps:

```c
// Use fixed-width integer codes/flags (NEVER C `bool` or Rust `#[repr(C)] enum` across FFI!)
#define KAGARI_ELEM_U8   1u
#define KAGARI_ELEM_I8   2u
#define KAGARI_ELEM_U16  3u
#define KAGARI_ELEM_I16  4u
#define KAGARI_ELEM_U32  5u
#define KAGARI_ELEM_I32  6u
#define KAGARI_ELEM_U64  7u
#define KAGARI_ELEM_I64  8u
#define KAGARI_ELEM_F32  9u
#define KAGARI_ELEM_F64  10u
#define KAGARI_ELEM_POD  100u

#define KAGARI_VIEW_WRITABLE (1u << 0)

typedef struct KagariPodLayout {
    size_t  size;
    size_t  align;          // must be power of two <= 16
    uint8_t digest[32];     // 256-bit BLAKE3 layout fingerprint
} KagariPodLayout;

typedef struct KagariTypedView {
    void*                  ptr;        // NULL allowed ONLY when len == 0 (mapped to NonNull::dangling())
    size_t                 len;        // element count (checked: len * elem_size <= ISIZE_MAX)
    uint32_t               elem_kind;
    uint32_t               flags;      // KAGARI_VIEW_WRITABLE
    const KagariPodLayout* pod_layout; // required iff elem_kind == KAGARI_ELEM_POD, else NULL
} KagariTypedView;
```

**Mandatory C ABI ingress & lifetime rules:**
1. **Inline `KAGARI_VAL_TYPED_VIEW` in `args[]` + `const KagariCancel* cancel`:**
   Pass `KagariTypedView` directly as a tagged `KagariVal` entry in the existing
   `kagari_runtime_call` argument list (unambiguous parameter-slot mapping and
   native cancellation support!).
2. **Strict pointer/alignment/overflow/overlap validation at C boundary:**
   - Reject `len > 0 && ptr == NULL` with `KAGARI_ERR_INVALID_ARGUMENT`;
   - Map `len == 0` to `NonNull::dangling()` (never passing `NULL` to Rust slice
     APIs!);
   - Validate `(ptr as usize) % elem_align == 0`, `len.checked_mul(elem_size) <=
     Some(isize::MAX as usize)`, and `(ptr as usize).checked_add(byte_len).is_some()`;
   - Reject pairwise byte-range overlaps among passed `KagariTypedView`s
     whenever either view has `KAGARI_VIEW_WRITABLE`; use `ptr::copy` (memmove)
     for slice-to-slice copies.
3. **Explicit acquire/release pair for C/C++ `ExchangeBuffer` reads (zero UAF!):**
   ```c
   KagariStatus kagari_exchange_buffer_new(
       uint32_t elem_kind, const KagariPodLayout* pod_layout, size_t elem_len,
       KagariExchangeBuffer** out_buf, KagariError** out_err);
   KagariStatus kagari_exchange_buffer_acquire_front(
       KagariExchangeBuffer* buf, KagariTypedView* out_front_view);
   void kagari_exchange_buffer_release_front(KagariExchangeBuffer* buf);
   void kagari_exchange_buffer_free(KagariExchangeBuffer* buf);
   ```
   The front buffer cannot be recycled by the actor's next `commit()` until the
   host calls `release_front()`.

---

## 7. Runtime Internals, Sound JIT LICM & Hot Reload

### 7.1 Staged Integration

1. **Stage 1 (`BX01`–`BX03`, Library + Runtime Intrinsics):**
   - `BX01` (`&[T]` / `&mut [T]` + `Runtime::array_slice(_mut)`): lives entirely
     in `kagari-runtime` (`BorrowedInputs` pre-view alias check) and `kagari`
     `IntoCallback` / `ArrayRoot<T>` re-exports.
   - `BX02` (`ScopedSlice<T>`, `ScopedMutSlice<T>`, `ExchangeBuffer<T>`):
     canonical `native struct`s in `library/core` with `.get`, `.set`,
     `.read_slice`, `.write_slice`, `.fill`, `.commit`. Bulk `read_slice`/
     `write_slice` already execute a single native `ptr::copy` (>95% of the
     win for frame/chunk/instance transfers!).
2. **Stage 2 (`BX04`, Sound Cranelift JIT Loop Hoisting):**
   - Model ALL `ExchangeBuffer` / `ScopedSlice` backing pointers as a single
     coarse memory-effect bit (**`Words::EXCHANGE`**) in
     [memory/effects.rs](../crates/kagari-codegen/src/compact/graph/memory/effects.rs#L12-L86).
   - **Strict aliasing & clobber discipline (zero cross-thread data race!):**
     - Hoist `(active, generation, writable, base_ptr, len)` to the loop
       preheader **ONLY** when the loop body contains **zero** `Words::EXCHANGE`
       clobbers (i.e., zero `commit()`, zero host/native callbacks, zero unknown
       script/closure/interface calls — defeating aliased `val a = fb; val b = fb;
       b.commit(n)` completely!).
     - **Pure cancellation back-edge polls (`Poll::BackEdge`) do NOT clobber
       `Words::EXCHANGE`:** they can only trap/cancel (never swap buffers), so
       tight pixel/mesh loops retain full preheader hoisting while preserving
       cooperative cancellation!
     - Any loop containing a `Words::EXCHANGE` clobber reloads `(base_ptr, len)`
       after the clobber (or skips hoisting).

---

## 8. Phased Implementation Roadmap & Acceptance Tests (`BX01`–`BX04`)

| Phase | Deliverable | Scope | Acceptance Gate |
| --- | --- | --- | --- |
| **`BX01`** | Pre-view alias-checked `&[T]` / `&mut [T]` callback borrowing (`ModuleBuilder::func`) + re-exported `ArrayRoot<T>` + `Runtime::array_slice(&self)` / `array_slice_mut(&mut self)` for Tier A scalars | `kagari-runtime`, `kagari` | • Migrate `retro-nes` `span16` → 1 call/frame;<br>• Aliased `(&[u32], &mut [u32])` and `(&mut [u32], &mut [u32])` trap `RuntimeErrorKind::HostBorrowConflict` before creating any slice (verified under Miri!);<br>• Empty (`len == 0`) arrays and pointer-equality zero-copy verified. |
| **`BX02a`** | Canonical `native struct` `ScopedSlice<T>` / `ScopedMutSlice<T>`, `ScopedViews` table + non-monotonic `active_scoped_views` counter, `call_with_views`, and full `opaque_storage_reference` / `reject_host_storage` / `check_parkable` escape enforcement | `library/core`, `kagari-sema`, `kagari-exec`, `kagari-runtime`, `kagari` | • Escape into `static`, struct, array, enum, closure, cold `Future`, and across `await` all trap deterministically;<br>• After call exits, `no_host_handles` remains `true` (zero permanent actor deoptimization!);<br>• `voxel-craft` writes chunk meshes straight into host buffer. |
| **`BX02b`** | Canonical `native struct` `ExchangeBuffer<T>`, wait-free `TripleBuffer<T>`, SPSC `HostRingWriter<T>`, `RuntimeLimits::max_external_bytes`, and hot-reload layout pinning | `library/core`, `kagari-sema`, `kagari-runtime`, `kagari` | • `commit(n > capacity)` traps `IndexOutOfBounds` before swap; dropped `host_rx` returns `false` without blocking;<br>• Multi-threaded render + `cpal` audio stress test passes under TSan/Miri with zero data races;<br>• `.kgr` hot reload preserves active buffers and rejects type mismatches. |
| **`BX03`** | Compiler-sealed `#[lang = "bulk_element"]`, `#[repr(C)]` zero-padding POD `value struct` (`align <= 16`, native-endian `Product`, zero boxed fallback), and `#[derive(KagariPod)]` with 256-bit BLAKE3 link verification | `kagari-syntax`, `kagari-sema`, `kagari-exec`, `kagari-bytecode`, `kagari-derive`, `kagari-runtime` | • Padded structs, `align > 16`, `bool`/`char`, and ref-bearing structs rejected at compile time (both Kagari & Rust derive);<br>• `align(16)` `Mat4` array `> 512 B` passes alignment assertion & `bytemuck::cast_slice` under Miri;<br>• `factory-sim` uploads `[GpuInstance]` directly to `wgpu::Queue::write_buffer`. |
| **`BX04`** | Cranelift JIT `Words::EXCHANGE` loop-hoisted direct load/store + `crates/kagari-capi` `KagariTypedView` / `acquire_front` / `release_front` *(gated on `FFI01`–`FFI02`)* | `kagari-codegen`, `kagari-codegen-cranelift`, `kagari-capi` | • Aliased `val a = fb; val b = fb; b.commit(n)` loop test proves zero stale-front-buffer write under TSan;<br>• Pure tight `ExchangeBuffer<u32>` loop reaches within 5% of native `[u32]` JIT speed;<br>• C ABI adversarial tests cover `(NULL, 0)`, `(NULL, 1)`, misaligned `ptr`, size overflow, overlapping mutable views, and `acquire_front`/`release_front`. |
