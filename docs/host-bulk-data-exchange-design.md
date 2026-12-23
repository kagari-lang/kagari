# Kagari Host Bulk Data Exchange Design (`BX01`–`BX04`)

**Status:** queued design written on 2026-12-23; implementation not yet started.
This document specifies the bulk numeric & POD data-plane interop layer across
`crates/kagari`, `crates/kagari-runtime`, `crates/kagari-codegen-cranelift`, and
`crates/kagari-capi`. See [Host interop](spec/host-interop.md),
[Value semantics](spec/value-semantics.md#value-struct-snapshots),
[Runtime ownership](runtime-ownership-and-host-api-design.md), and
[C ABI and cross-language FFI](c-abi-and-ffi-design.md).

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
4. **Preserve every Kagari safety invariant**: zero UB, zero data races, zero raw
   `GcPtr` escape, zero silent numeric reinterpretation, actor isolation
   (`Runtime: Send + !Sync`), and seamless `.kgr` hot reload.

---

## 2. Non-Negotiable Architecture Invariants

```mermaid
flowchart LR
    subgraph Script["Kagari Actor (Send, !Sync)"]
        ARR["GC Heap Arrays<br/>[u32], [f32], [VoxelVertex]"]
        VIEW["ScopedSlice&lt;T&gt;<br/>(non-escaping capability)"]
        XBUF["ExchangeBuffer&lt;T&gt;<br/>(exclusive-owner handle)"]
    end

    subgraph Host["Rust / C++ / C# Host"]
        GPU["wgpu / Vulkan<br/>Staging &amp; VBO"]
        AUD["cpal Audio Thread<br/>(Front Buffer)"]
        EXT["Unity NativeArray /<br/>C++ std::span"]
    end

    ARR -->|"BX01: Scoped &[T] / &mut [T]<br/>(1-call zero-copy borrow)"| GPU
    EXT -->|"BX02a: ScopedSlice&lt;T&gt;<br/>(1-activation borrow)"| VIEW
    XBUF <-->|"BX02b: Ping-Pong swap()<br/>(ownership transfer, 0-copy)"| AUD
    XBUF <-->|"BX02b: Ping-Pong swap()"| GPU
```

1. **No raw `GcPtr` escape**: Borrowed script slices (`BX01`) exist strictly
   inside one synchronous host call or exclusive `&mut Runtime` closure, with no
   VM reentry and no GC safepoints during the borrow.
2. **No aliased `&mut` UB**: Passing the same script array twice when either
   parameter is `&mut [T]` MUST fail deterministically at the boundary with a
   structured `RuntimeErrorKind::BorrowConflict` (never creating aliased
   `&mut [T]`).
3. **No cross-domain type punning**: A `[u32]` cannot be borrowed as `&[f32]` or
   `&[u8]` implicitly (matching [fixed-width numeric host boundary](spec/host-interop.md#fixed-width-numeric-host-boundary));
   reinterpretation stays explicit on the Rust host side (e.g.,
   `bytemuck::cast_slice`) where Rust's own `Pod` rules apply.
4. **No data races on external buffers**: External memory (`BX02`) NEVER exposes
   concurrent unsynchronized shared pointers. Access is either
   **activation-scoped** (`ScopedSlice<T>`) or **exclusive ownership transfer**
   (`ExchangeBuffer<T>` / Ping-Pong `DoubleBuffer<T>`).
5. **Explicit memory accounting**: External buffers live outside
   `max_heap_bytes` and are governed by a dedicated
   `RuntimeLimits::max_external_bytes` ceiling.

---

## 3. Unified Element Contract (`BulkElement`)

Both proposals share one element contract so scalars work immediately and
`value struct` plugs in cleanly without changing the buffer APIs.

### Tier A — Fixed-Width Scalars (Phase 1)
Guaranteed identical physical layout across Kagari GC arrays, Rust slices, and C ABI:
- `u8`, `i8`, `u16`, `i16`, `u32`, `i32`, `u64`, `i64`, `f32`, `f64`.
- (`bool` and `char` are intentionally excluded from raw slice reinterpretation
  because of invalid bit-pattern invariants; use `u8` / `u32` explicitly if needed.)

### Tier B — Layout-Verified POD `value struct` (Phase 3)
Kagari already supports `value struct` with inline array element stride. To allow
zero-copy `&[VoxelVertex]` or `ExchangeBuffer<GpuInstance>` without risking
compiler field reordering:
- **Kagari side**: An explicit layout attribute on an edge-free `value struct`
  (all fields recursively satisfy `BulkElement`, zero GC references/strings/closures/host handles):
  ```kagari
  #[repr(C)]
  pub value struct GpuInstance {
      pub val x: f32,
      pub val y: f32,
      pub val kind: u32,
      pub val flags: u32,
  }
  ```
- **Rust side**: `#[derive(KagariPod)]` (requiring `#[repr(C)] + Copy + 'static`)
  emits a deterministic `PodLayoutDescriptor { size, align, field_hash }`.
- **Link-time verification**: `Engine` / `HostContract` validates
  `(size, align, field offsets, exact field types)` at bind/link time—zero
  runtime per-element checks, zero silent ABI mismatch.

---

## 4. Proposal 1 (`BX01`): Scoped Zero-Copy Borrowing of Script Arrays

> **Core idea:** Mirror Kagari's existing `&str` callback borrowing
> (`crates/kagari/examples/typed_native.rs`) for contiguous script arrays `[T]`.
> Zero new script syntax required.

### 4.1 Rust Host Callback API (`ModuleBuilder`)

```rust
use kagari::{Engine, Executable};

let engine = Engine::builder()
    .module("host::video", |m| {
        // Read-only zero-copy borrow of Kagari `[u32]`
        m.func("present_rgba", |pixels: &[u32], width: i32, height: i32| {
            // Directly upload to wgpu texture / egui ColorImage with zero FFI loop.
            // `pixels` is valid only for this synchronous call; no VM reentry allowed.
            let _bytes: &[u8] = bytemuck::cast_slice(pixels);
        })?;

        // Mutable zero-copy fill of Kagari `[u8]` (e.g. ROM / network packet / audio input)
        m.func("read_packet", |dst: &mut [u8]| -> i32 {
            let n = dst.len().min(64);
            dst[..n].fill(0xAB);
            n as i32
        })?;
        Ok(())
    })?
    .build()?;
```

### 4.2 Direct `Runtime` Slice Access from Host (`Root<[T]>`)

When the host drives the frame loop and already holds a `Root<[T]>` (e.g.,
returned once from `init_world()`):

```rust
// Read script framebuffer directly into wgpu without even invoking a script callback
actor.with_array_slice::<u32, _, _>(&fb_root, |pixels: &[u32]| {
    queue.write_texture(tex, bytemuck::cast_slice(pixels), layout, size);
})?;

// Write ROM bytes directly into a preallocated script `[u8]`
actor.with_array_slice_mut::<u8, _, _>(&rom_root, |dst: &mut [u8]| {
    dst[..rom.len()].copy_from_slice(&rom);
})?;
```

### 4.3 Kagari Script Usage (Zero New Syntax)

```kagari
use host::video;

static val FRAMEBUFFER: [u32] = [0u32; 61440]; // 256 x 240

pub fn step_frame() {
    // Pure Kagari PPU renders directly into FRAMEBUFFER (JIT-compiled)
    render_scanlines(FRAMEBUFFER);
    // Single 0-copy call replaces 3,840 `span16` calls
    video::present_rgba(FRAMEBUFFER, 256, 240);
}
```

### 4.4 Safety & Aliasing Rules (`BX01`)
1. **Non-moving GC guarantee**: Kagari's mark-sweep collector is non-moving, and
   synchronous `ModuleBuilder::func` callbacks cannot trigger GC or reenter the
   VM—so the backing `[T]` pointer is stable for the entire closure.
2. **Multi-argument alias check**: Before invoking a host callback with
   parameters `(a: &[T], b: &mut [T])` or `(a: &mut [T], b: &mut [T])`, the
   runtime compares their `ObjectId`s:
   - Multiple `&[T]` pointing to the same `ObjectId`: **Allowed**.
   - Any `&mut [T]` sharing an `ObjectId` with another `&[T]` or `&mut [T]` in
     the same call: **Traps immediately with `BorrowConflict`**.
3. **Range / `Vec<T>` convenience (optional follow-up)**: For
   `std::collections::Vec<T>`, either expose `vec.as_array()` / pass `(buf, len)`
   or allow `m.func` to accept `&[T]` from `Vec<T>` via its underlying active
   `[..len]` prefix of `Buffer<T>` (only when `T: BulkElement` and no occupancy
   holes exist).

---

## 5. Proposal 2 (`BX02`): GC-External Exchange Memory

> **Core idea:** Decouple large/host-owned/cross-thread buffers from the script
> GC heap via two strictly safe primitives:
> - **`BX02a` (`ScopedSlice<T>` / `ScopedMutSlice<T>`)**: Host lends existing
>   external memory (`&[T]` / `&mut [T]`) for one synchronous script activation.
> - **`BX02b` (`ExchangeBuffer<T>` & `DoubleBuffer<T>`)**: Long-lived
>   GC-external memory blocks with exclusive ownership transfer (`swap` / `commit`)
>   between host threads and a Kagari Actor.

### 5.1 Mode 2A: `ScopedSlice<T>` / `ScopedMutSlice<T>` (Activation-Scoped External Memory)

Ideal when **the host already owns the memory** (Unity `NativeArray<T>`, C++
`std::vector`, `wgpu::BufferViewMut` mapped staging buffer, network recv buffer)
and wants Kagari to read/write it in place with **zero copy** and **zero GC
allocation**.

#### Rust Host API
Reuses Kagari's existing `ScopedFunc` activation model (where scoped
capabilities automatically expire on return, trap, or cancellation):

```rust
use kagari::{ScopedMutSlice, ScopedSlice};

// Bind once on SharedProgram:
let mesh_chunk = program.bind_scoped::<(i32, i32, ScopedMutSlice<f32>), i32>("mesh_chunk_into")?;

// Per dirty chunk: map GPU staging buffer (or host Vec<f32>) and lend directly to Kagari
let mut staging: Vec<f32> = vec![0.0; 65536];
let written_floats = actor.call_scoped(
    mesh_chunk,
    (cx, cz, ScopedMutSlice::new(&mut staging)),
)?;
queue.write_buffer(&chunk_vbo, 0, bytemuck::cast_slice(&staging[..written_floats as usize]));
```

#### Kagari Script API
`ScopedSlice<T>` and `ScopedMutSlice<T>` are provided by `core::host` (or
`std::host`) as **non-escaping scoped types** (identical escape rules to
existing `scoped_host` handles—cannot be stored in `static`, ordinary
structs/arrays, closures, or live across `await`):

```kagari
use std::host::ScopedMutSlice;

pub fn mesh_chunk_into(cx: i32, cz: i32, out: ScopedMutSlice<f32>) -> i32 {
    var cursor = 0u64;
    // Direct indexed writes (or bulk copy_from from local scratch array)
    out.set(cursor, 1.0f32);
    out.set(cursor + 1u64, 2.0f32);
    // Bulk fast path: copy a pre-packed `[f32]` batch in one memcpy
    cursor += out.write_slice(cursor, quad_verts, 0u64, 24u64);
    cursor as i32
}
```

#### Safety Enforcement (`BX02a`)
- Backed by a runtime-local `ScopedBufferSlot { ptr, len, elem_ty, generation, writable, active }`.
- Reuses Kagari's existing **scoped capability retention checks** (`vm/host.rs`):
  attempting to store `out` in a `static`, array, struct field, or closure traps
  deterministically.
- On return, trap, panic unwind, or cancellation, `active` is immediately
  cleared and `generation` incremented—dangling access is impossible.

---

### 5.2 Mode 2B: `ExchangeBuffer<T>` & `DoubleBuffer<T>` (Ping-Pong Ownership Transfer)

Ideal for **multi-threaded real-time loops** (e.g., `cpal` audio thread reading
PCM while Kagari synthesizes the next frame; `wgpu` render thread presenting
frame `N` while Kagari simulates frame `N+1`), **large persistent off-heap data**
(16 MB voxel world / ROM), and **zero-loss `.kgr` hot reload**.

#### Ownership State Machine (Zero Data Races)

```mermaid
stateDiagram-v2
    [*] --> HostOwned: ExchangeBuffer::new(len)
    HostOwned --> ActorOwned: actor.attach_buffer(buf)<br/>or swap()
    ActorOwned --> HostOwned: script calls buf.commit()<br/>or actor.take_buffer(handle)
    ActorOwned --> Revoked: host revokes / Runtime drops
    HostOwned --> [*]: drop(buf)
```

For **`DoubleBuffer<T>`** / **`TripleBuffer<T>`** (the most ergonomic pattern
for games & emulators):
- Internally holds two (lockstep) or three (wait-free) aligned heap allocations
  (`Box<[T]>`) plus an atomic/mutex swap slot:
  - **Back buffer**: Exclusively owned by the Kagari `Runtime` actor while
    executing (zero locks during per-pixel / per-vertex writes).
  - **Front buffer**: Exclusively readable by the host render/audio thread
    (`front.as_slice()`).
- When the script finishes writing a frame, it calls `fb.commit(written_len)`
  (or host calls `channel.swap(&mut actor)`):
  - Swaps Front ↔ Back pointers in **O(1) (~5 ns, 0 bytes copied)**.
  - With `TripleBuffer<T>`, neither the script actor nor the render thread ever
    blocks waiting for the other.

#### Rust Host API

```rust
use kagari::exchange::{DoubleBuffer, TripleBuffer, ExchangeHandle};

// 1. Allocate 256x240 RGBA triple-buffer OUTSIDE GC heap (counted against max_external_bytes)
let (mut host_rx, script_tx) = TripleBuffer::<u32>::new(256 * 240);

// 2. Register buffer channel into actor (survives `.kgr` hot reload)
let fb_handle: ExchangeHandle<u32> = actor.register_exchange_buffer("video.fb", script_tx)?;

// 3. Render thread (completely lock-free, never touches `Runtime`)
if let Some(frame) = host_rx.acquire_latest() {
    let pixels: &[u32] = frame.as_slice();
    queue.write_texture(tex, bytemuck::cast_slice(pixels), layout, size);
}
```

#### Kagari Script API

```kagari
use std::host::ExchangeBuffer;

// Bound once by name or passed via init; persists across live `.kgr` hot reload
pub fn render_frame(fb: ExchangeBuffer<u32>) {
    val n = fb.len();
    var i = 0u64;
    while i < n {
        fb[i] = compute_pixel(i); // JIT lowers to bounds-checked direct store
        i += 1u64;
    }
    // O(1) pointer swap to render thread — zero memcpy, zero lock during loop
    fb.commit(n);
}
```

#### Audio Ring-Buffer Variant (Built on the Same Mechanism)
For `retro-nes` / `retro-gb` `cpal` audio:
- `HostRingWriter<f32>` (single-producer actor → single-consumer `cpal`
  callback) wraps a lock-free SPSC ring buffer (`head` / `tail` atomics).
- Script writes a batch `audio.push_slice(samples, 0u64, count)` in 1 call;
  `cpal` drains on the OS audio thread with **zero `Mutex` contention and zero
  audio glitches**.

---

## 6. C ABI Projection (`crates/kagari-capi`)

Both `BX01` and `BX02` map cleanly onto C11 / C++20 / C# Unity / Go / Java FFM
without exposing GC internals:

```c
typedef enum KagariElemKind {
    KAGARI_ELEM_U8  = 1, KAGARI_ELEM_I8  = 2,
    KAGARI_ELEM_U16 = 3, KAGARI_ELEM_I16 = 4,
    KAGARI_ELEM_U32 = 5, KAGARI_ELEM_I32 = 6,
    KAGARI_ELEM_U64 = 7, KAGARI_ELEM_I64 = 8,
    KAGARI_ELEM_F32 = 9, KAGARI_ELEM_F64 = 10,
    KAGARI_ELEM_POD = 100 // requires matching 64-bit layout_fingerprint
} KagariElemKind;

// BX01 / BX02a: Borrowed typed memory view (valid ONLY for one synchronous call/activation)
typedef struct KagariTypedView {
    void*           ptr;
    size_t          len;         // element count (NOT byte count)
    KagariElemKind  elem_kind;
    uint64_t        layout_hash; // 0 for scalars; verified POD fingerprint for structs
    bool            writable;
} KagariTypedView;

// BX02a: Pass C++ std::span<float> or Unity NativeArray<float> straight into Kagari
KagariStatus kagari_runtime_call_scoped_views(
    KagariRuntime* rt,
    const KagariFunc* func,
    const KagariVal* args,
    size_t arg_count,
    const KagariTypedView* views,
    size_t view_count,
    KagariVal* out_ret,
    KagariError** out_err
);

// BX02b: Allocate / swap GC-external exchange buffer
KagariStatus kagari_exchange_buffer_new(
    KagariElemKind elem_kind,
    size_t elem_len,
    KagariExchangeBuffer** out_buf,
    KagariError** out_err
);
KagariStatus kagari_exchange_buffer_swap(
    KagariExchangeBuffer* buf,
    KagariTypedView* out_front_view
);
```

- **Unity C# (`Kagari.NET`)**: Pins `Span<T>` / passes
  `NativeArray<T>.GetUnsafePtr()` directly into `KagariTypedView` with zero
  managed allocation.
- **C++20 / Unreal**: Passes `std::span<T>` / `TArray<T>` directly into
  `ScopedMutSlice<T>`.

---

## 7. Runtime Internals, JIT Lowering & Hot Reload

### 7.1 Zero-Churn Staged Compiler Integration

To avoid destabilizing Parser/Sema/MIR/Verifier all at once, implement in two
distinct compiler stages:

1. **Stage 1 (Library + Runtime Intrinsics — No New Syntax)**:
   - `BX01` (`&[T]` / `&mut [T]`) lives entirely in `kagari-runtime` native
     binding decoders + `crates/kagari` `IntoCallback` traits.
   - `BX02` (`ScopedSlice<T>`, `ExchangeBuffer<T>`) are registered opaque
     builtin/std types with methods (`len`, `get`, `set`, `read_slice`,
     `write_slice`, `fill`, `commit`).
   - Even before per-element JIT inlining, `write_slice` / `read_slice` perform
     a single native `memcpy`—already giving >95% of the speedup for
     chunk/frame/instance transfers.
2. **Stage 2 (Cranelift JIT Fast Path)**:
   - Recognize `ScopedSlice::get/set` and `ExchangeBuffer::get/set` as
     MIR/Compact memory intrinsics.
   - At loop preheaders (LICM), emit a single check validating
     `(slot_active, generation, writable)` and loading `(base_ptr, len)` into
     registers.
   - Inside the loop body, `buf[i] = val` compiles to **1 bounds compare + 1 raw
     machine load/store**—matching ordinary `[T]` JIT throughput (~60+ Mvox/s)
     with zero FFI call overhead.
   - At any `commit()` / `swap()` / host call / safepoint, reload
     `(base_ptr, len)` from the slot so pointer swaps are always observed safely.

### 7.2 Hot Reload Compatibility
- **`BX01`**: Ordinary `[T]` statics already persist across `reload_files(...)`;
  host callbacks keep matching signatures automatically.
- **`BX02a` (`ScopedSlice`)**: Never persists across calls, so hot reload
  between frames has zero interaction complexity.
- **`BX02b` (`ExchangeBuffer`)**: Lives in the actor's durable exchange table
  keyed by handle/name; reloading `.kgr` code leaves GPU/audio buffers intact
  with **zero dropped frames and zero state loss**.

### 7.3 Resource Limits
Extend `RuntimeLimits`:
```rust
pub struct RuntimeLimits {
    pub max_heap_bytes: usize,
    pub max_stack_bytes: usize,
    pub max_external_bytes: usize, // NEW: caps total ExchangeBuffer allocations owned by this actor
}
```

---

## 8. Phased Implementation Roadmap & Acceptance Tests

| Phase | Deliverable | Scope | Acceptance Gate |
| --- | --- | --- | --- |
| **`BX01`** | Scoped `&[T]` / `&mut [T]` callback borrowing + `Runtime::with_array_slice(_mut)` for scalars | `kagari-runtime`, `kagari` | Migrate `retro-nes` `span16` → 1 call/frame; alias conflict (`(&mut a, &mut a)`) deterministically traps `BorrowConflict`; zero-copy verified by pointer equality test. |
| **`BX02a`** | `ScopedSlice<T>` & `ScopedMutSlice<T>` (host-owned external memory lent per activation) | `kagari-runtime`, `kagari`, `kagari-stdlib` | Escape attempts (storing in `static`, struct, array, closure, async task) all rejected; post-return/post-trap access impossible; `voxel-craft` chunk meshing writes straight to host buffer. |
| **`BX02b`** | `ExchangeBuffer<T>`, `DoubleBuffer<T>` / `TripleBuffer<T>`, SPSC `HostRingWriter<T>` | `kagari-runtime`, `kagari`, `kagari-stdlib` | Multi-threaded render + `cpal` audio stress test under Miri / TSan with zero data races; hot reload preserves active buffers; `max_external_bytes` limit enforced. |
| **`BX03`** | `#[repr(C)]` POD `value struct` (`BulkElement` Tier B + `#[derive(KagariPod)]`) | `kagari-syntax`/`sema`/`bytecode`, `kagari-derive`, `kagari-runtime` | Layout mismatch rejected at link time; `factory-sim` writes `[GpuInstance]` directly to `wgpu::Queue::write_buffer`. |
| **`BX04`** | Cranelift JIT loop-hoisted direct load/store for `BX02` + `kagari-capi` `KagariTypedView` | `kagari-codegen-cranelift`, `kagari-capi` | Inner loop over `ExchangeBuffer<u32>` within 5% of native `[u32]` JIT speed; C++20 & C# `Span<T>` FFI smoke tests pass. |

---

## 9. Open Design Questions for Review

1. **Syntax ergonomics for `BX02`**: Should `ScopedMutSlice<T>` and
   `ExchangeBuffer<T>` support ordinary bracket indexing `buf[i]` / `buf[i] = v`
   right away (via an `Index`/`IndexMut` builtin protocol), or start with
   `.get(i)` / `.set(i, v)` + `.write_slice(...)` first to minimize
   frontend/sema changes?
2. **Double-buffer vs. Triple-buffer default**: For games/emulators (`wgpu` +
   `cpal`), `TripleBuffer` guarantees neither the script thread nor render
   thread ever blocks the other, at the cost of `3×` buffer RAM (`735 KB` for
   NES, `1.8 MB` for `factory-sim`). Should `DoubleBuffer` (strict lockstep) and
   `TripleBuffer` (wait-free latest-frame) both be offered in
   `kagari::exchange`?
3. **`Vec<T>` zero-copy borrowing in `BX01`**: Should `m.func` allow borrowing
   `&[T]` directly from `std::collections::Vec<T>` (using its contiguous
   `0..len` prefix) in addition to fixed `[T]` arrays, so dynamic meshes like
   `voxel-craft`'s variable-size chunk vertices don't need an extra `(buf, count)`
   tuple?
