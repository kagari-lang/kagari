# C ABI and Cross-Language SDK Architecture (`FFI01`–`FFI08`)

**Proposal only.** No public C ABI, header, binding package or supported
platform is implied by the sketches below. The [roadmap](../../implementation-roadmap.md#other-queued-designs)
owns activation.

Cross-language SDKs follow **two complementary routes**, both strictly above
the public Rust SDK (`crates/kagari`):

1. **Unified C11 ABI (`crates/kagari-capi`):** powers **C / C++20**,
   **C# (.NET 8+ / Unity / Godot)**, **Go**, and **Java / Kotlin (JDK 22+ FFM)**
   (and zero-cost C11 consumers such as Swift and Zig).
2. **Direct Rust SDK bindings:** powers **Python (`PyO3` / `maturin`)** and
   **TypeScript / Node.js / Bun (`napi-rs`)**, alongside the existing browser
   WASM adapter (`crates/kagari-web`). Skipping the C ABI layer for these
   ecosystems yields half the glue code, zero-copy buffer interop, native
   async/cancellation integration, and turnkey prebuilt packages.

*(For executing Kagari purely on a JVM without any Rust runtime or native
library, see the separate Tier 3 [Standalone JVM Bytecode Backend](jvm-backend.md).)*

## 1. Goals and Architectural Principles

Enable non-Rust applications—game engines (C++ / Unreal, C# / Unity), backend
game servers (Go, Java, .NET, C++), and native tools—to embed Kagari with full
access to Compact bytecode loading, JIT execution, hot reload, actor-local GC
roots, host callbacks, cooperative cancellation, and async tasks.

### Non-negotiable boundaries

1. **One C ABI foundation, strictly above `crates/kagari`:** `crates/kagari-capi`
   depends only on the public `kagari` SDK surface (and `kagari-base` for
   `CancellationToken`). It never reaches into `kagari-runtime` internals,
   `kagari-exec` tables, or raw GC pointers.
2. **Zero duplicate execution or conversion logic:** All bytecode verification,
   hot-reload publication, Host isolation, GC tracing, and async scheduling stay
   owned by `kagari-runtime`.
3. **Zero Rust panics across `extern "C"`:** Every exported C entrypoint wraps
   execution in `std::panic::catch_unwind` and converts panics into a
   `KAGARI_STATUS_PANIC` error record.
4. **Zero raw `GcPtr` or cross-allocator frees:** Foreign hosts interact only
   with opaque actor-local `KagariRoot` handles and explicit `kagari_*_free`
   destructors.
5. **No mandatory Rust async runtime:** Async interop exposes Kagari's explicit
   `submit` + `KagariCompleter` + `drive_ready` state machine
   ([embedding-api.md](../../spec/embedding-api.md#typed-async-calls-scheduling-and-native-waits)),
   bridging natively to C++ event loops, C# `Task`, Go goroutines, and Java
   `CompletableFuture` without pulling Tokio into `libkagari`.
6. **Workspace build isolation:** `crates/kagari-capi` (`cdylib` + `staticlib`)
   must not force `source`, `jit`, or `cancellation` feature unification onto
   unrelated workspace builds. Check the resolved feature graph separately
   for each distributed library.

## 2. Layered Architecture

```mermaid
flowchart TD
    CPP["C / C++20<br/>kagari.h + header-only kagari.hpp"]
    CS["C# (.NET 8+ / Unity / Godot)<br/>csbindgen + Roslyn Source Generator"]
    GO["Go<br/>cgo (optional purego) + kagari-go"]
    JAVA["Java / Kotlin (JDK 22+)<br/>jextract FFM (Panama) + kagari-java"]

    PY["Python (3.10+)<br/>PyO3 + maturin wheels"]
    TS["TypeScript / Node.js / Bun<br/>napi-rs + prebuilt .node"]
    WEB["Browser WASM<br/>crates/kagari-web (+ Tier 1 Wasm)"]

    CAPI["crates/kagari-capi<br/>cdylib + staticlib + cbindgen include/kagari.h<br/>Opaque handles, KagariVal, ActorData, CallbackRoot, CHostObject, Completer"]
    SDK["crates/kagari (Public Rust SDK)<br/>Engine, Program, Runtime, ActorData, CallbackRoot, NativeModule, Root, Task"]
    RT["kagari-runtime + kagari-bytecode + optional kagari-compiler / cranelift"]

    CPP --> CAPI
    CS --> CAPI
    GO --> CAPI
    JAVA --> CAPI
    CAPI --> SDK
    PY --> SDK
    TS --> SDK
    WEB --> SDK
    SDK --> RT
```

| Tier | Layer / Language | Route & Ownership | Primary Responsibility | Explicitly Forbidden |
| --- | --- | --- | --- | --- |
| Foundation | `crates/kagari-capi` | Core repo (C11 ABI) | `kagari_*` symbols, `cbindgen` `include/kagari.h`, `catch_unwind` boundary, `KagariVal`, `KagariRoot`, `KagariCallbackRoot`, `ActorData`, `CHostObject`, `KagariCompleter`, `export_declarations` | Internal runtime imports, built-in Tokio runtime, language-specific wrappers (JNI / Python / Node) |
| **T1** | `bindings/cpp/` (C / C++20) | Official (via `kagari-capi`) | Header-only C++20 RAII wrapper (`kagari.hpp`), template lambda deduction, `std::expected` / `std::span` / coroutine awaiter | Modifying C ABI structs or duplicating C glue |
| **T1** | `bindings/dotnet/` (C# / Unity) | Official (via `kagari-capi`) | `csbindgen` P/Invoke + `Kagari.NET` (`SafeHandle`, `[UnmanagedCallersOnly]`, Roslyn Source Generator `[KagariModule]`/`[KagariFn]`, `Task<T>`, `Span<T>`) | Runtime delegate marshaling incompatible with Unity IL2CPP / NativeAOT |
| **T1** | `bindings/python/` (Python) | Official (**direct `crates/kagari`**) | `PyO3` + `maturin` prebuilt wheels, GIL release during script execution, PEP 3118 Buffer Protocol (NumPy), `asyncio` + `dataclass` mapping | Re-implementing C ABI glue when `PyO3` binds `kagari` directly |
| **T1** | `bindings/node/` (TS / JS) | Official (**direct `crates/kagari`**) | `napi-rs` prebuilt binaries, auto-generated `.d.ts`, `Promise` / `AbortSignal` bridge, `TypedArray` / `Uint8Array` views | Blocking the JS event loop on async script waits |
| **T2** | `bindings/go/` (Go) | Official (via `kagari-capi`) | `cgo` package (`kagari-go`), `cgo.Handle` callbacks, `context.Context` cancellation, goroutine/channel `Completer` bridge | Sharing one `*Runtime` concurrently across goroutines without synchronization |
| **T2** | `bindings/java/` (Java / Kotlin) | Official (via `kagari-capi`) | JDK 22+ FFM (`jextract` from `kagari.h`), `Arena`/`AutoCloseable` lifecycle, `CompletableFuture` bridge | Handwritten JNI C glue |
| **T3** | Swift / Zig / Odin | Community (via `kagari.h`) | Direct C11 header consumption (`@cImport` / Swift C interop); minimal smoke examples only | Heavy handwritten wrapper maintenance in core repo |

### Ergonomic DX non-negotiables (making every SDK pleasant to use)

Foreign SDKs succeed or fail on everyday ergonomics—not just raw FFI coverage:

1. **Zero-boilerplate host registration:** Avoid forcing callers to write
   signature strings and manual `KagariVal[]` unpacking twice. C++20 templates
   and a C# **Roslyn Source Generator** (`[KagariModule]` / `[KagariFn]`)
   derive typed trampolines and Kagari declarations at compile time; Python and
   TypeScript use decorators / typed descriptors.
2. **First-class IDE completion for foreign hosts:** Expose
   `export_declarations` so any C++/C#/Python/TS/Go/Java host can dump
   `.kagari-host/declarations` + `std-profile.toml` for automatic VS Code / Zed
   LSP discovery ([plugin-ergonomics.md](../plugin-ergonomics.md#4-standalone-kagari-host-discovery-in-analyzer-and-live-lsp)).
3. **Ergonomic data mapping across tiers:** Keep `Root` handles for hot live
   objects, expose zero-copy numeric array borrows (`std::span<float>`,
   `Span<float>`, NumPy buffer, `Float32Array`), and support one-call
   structured record conversion (JSON / MessagePack / Serde codec) into native
   `dataclass` / `record` / `struct` / TS interfaces so ordinary records never
   require manual per-field FFI loops.
4. **Actor context, optional hooks, and script callbacks:** Expose `ActorData`
   inside callbacks, `try_bind` for optional mod/plugin hooks, `CallbackRoot`
   for event subscriptions, and `ScopedFunc` for transient frame-scoped borrows.
5. **Prebuilt binary distribution:** Ship prebuilt native artifacts (`pip`
   wheels, `npm` platform packages, NuGet / Unity UPM `runtimes/<rid>/native`,
   GitHub release archives) so host developers never need a Rust toolchain.

## 3. Core C ABI Contract (`include/kagari.h`)

### 3.1 ABI Versioning and Extensible Options

- Export `uint32_t kagari_abi_version(void);` and `#define KAGARI_CAPI_ABI_VERSION 1`.
- Every options struct starts with `uint32_t struct_size;` (initialized by a
  `kagari_*_options_default()` helper) so new optional fields can be added
  without silently misreading caller memory.
- Under Kagari's early development policy, `KAGARI_CAPI_ABI_VERSION` stays `1`
  until first public publication.

### 3.2 Opaque Handles and Thread-Safety Contract

| Handle | Underlying Rust Type | Thread Safety | Ownership / Destruction |
| --- | --- | --- | --- |
| `KagariEngineBuilder*` | `EngineBuilder` | Single-owner (`!Sync`) | Consumed by `kagari_engine_build`, or freed by `kagari_engine_builder_free` |
| `KagariEngine*` | `Engine` (`Arc`) | **`Send + Sync`** | Ref-counted; `kagari_engine_clone` / `kagari_engine_free` |
| `KagariSharedProgram*` | SDK `Program` | **`Send + Sync`** | Shared across all player actors; `kagari_program_clone` / `kagari_program_free` |
| `KagariPreparedUpdate*` | `PreparedUpdate` | Single owner | Consumed once by publication, including on conflict; free an abandoned draft without publishing |
| `KagariRuntime*` | `Runtime` (Actor) | **`Send`, NOT `Sync`** | One mutable owner at a time (e.g. one actor mailbox); `kagari_runtime_free` |
| `KagariFunc*` | `Func` / `AsyncFunc` | **`Send + Sync`** | Reusable across actors of the same SDK `Program`; `kagari_func_free` |
| `KagariRoot` | `uint64_t` slot ID | **Actor-local (`!Send`)** | Valid only with its owning `KagariRuntime*`; `kagari_root_drop(rt, root)` |
| `KagariCallbackRoot` | `CallbackRoot` (`uint64_t` slot ID) | **Actor-local (`!Send`)** | Retained script closure / function handle; valid only with its owning `KagariRuntime*`; `kagari_root_drop(rt, cb)` |
| `KagariCancel*` | `CancellationToken` | **`Send + Sync`** | Triggerable from any thread; `kagari_cancel_trigger` / `kagari_cancel_free` |
| `KagariCompleter*` | Detached completion sender | **`Send` (one-shot)** | Consumed exactly once by `kagari_completer_resolve` / `reject` / `cancel` |
| `KagariTask*` | `Task` handle | **Actor-local (`!Send`)** | Owned by submitting `KagariRuntime*`; `kagari_task_free` |
| `KagariError*` | Owned diagnostic + backtrace | **`Send + Sync`** | Read-only accessors; `kagari_error_free` |

### 3.3 Status Codes, Errors, and Allocator Isolation

```c
typedef enum KagariStatus {
    KAGARI_OK = 0,
    KAGARI_ERR_INVALID_ARGUMENT = 1,
    KAGARI_ERR_COMPILE = 2,
    KAGARI_ERR_VERIFY = 3,
    KAGARI_ERR_LINK = 4,
    KAGARI_ERR_RELOAD = 5,
    KAGARI_ERR_RUNTIME_FAULT = 6,
    KAGARI_ERR_CANCELLED = 7,
    KAGARI_ERR_HOST_CALLBACK = 8,
    KAGARI_ERR_UNSUPPORTED = 9,
    KAGARI_ERR_PANIC = 255
} KagariStatus;

typedef struct KagariSlice {
    const uint8_t* ptr;
    size_t len;
} KagariSlice;

typedef struct KagariBytes {
    uint8_t* ptr;
    size_t len;
    size_t cap;
} KagariBytes;

void kagari_bytes_free(KagariBytes bytes);
void kagari_error_free(KagariError* err);
KagariSlice kagari_error_message(const KagariError* err);
KagariSlice kagari_error_backtrace(const KagariError* err);
```

- All strings and binary payloads cross FFI as explicit `(ptr, len)` UTF-8 /
  byte slices—never assuming NUL-only termination (though `kagari_error_message`
  also keeps a trailing NUL byte for C `printf` convenience).
- Any buffer allocated by Rust (`KagariBytes`) must be freed via
  `kagari_bytes_free`; Rust never calls libc `free` on host-allocated buffers.

### 3.4 Core Lifecycle API Sketch

```c
// Lossless module identity for patch owner authorization
typedef struct KagariModuleIdentity {
    KagariSlice package_id;
    const KagariSlice* segments;
    size_t segment_count;
} KagariModuleIdentity;

// 1. Engine configuration & IDE declaration export
KagariEngineBuilder* kagari_engine_builder_new(void);
KagariStatus kagari_engine_builder_enable_jit(KagariEngineBuilder* b, bool enabled);
KagariStatus kagari_engine_builder_enable_std(KagariEngineBuilder* b, uint32_t std_mask);
KagariStatus kagari_engine_builder_set_limits(KagariEngineBuilder* b, const KagariRuntimeLimits* limits);
KagariStatus kagari_engine_builder_add_module(KagariEngineBuilder* b, KagariModuleBuilder* module, KagariError** out_err);
KagariStatus kagari_engine_build(KagariEngineBuilder* b, KagariEngine** out_engine, KagariError** out_err);

// Export `.kagari-host/declarations` + `std-profile.toml` for LSP completion (requires `source` feature)
KagariStatus kagari_engine_export_declarations(
    const KagariEngine* engine,
    KagariSlice output_dir,
    KagariError** out_err
);

// 2. Loading & hot reload (artifact loading always available; source APIs gated by `source` feature)
KagariStatus kagari_engine_load_bytes(
    const KagariEngine* engine,
    KagariSlice kbc_or_kapp,
    const KagariCancel* cancel,
    KagariSharedProgram** out_program,
    KagariError** out_err
);
KagariStatus kagari_engine_load_package(
    const KagariEngine* engine,
    KagariSlice root_kbc,
    const KagariSlice* companions,
    size_t companion_count,
    const KagariCancel* cancel,
    KagariSharedProgram** out_program,
    KagariError** out_err
);
KagariStatus kagari_engine_compile_source(
    const KagariEngine* engine,
    KagariSlice uri,
    KagariSlice source,
    const KagariCancel* cancel,
    KagariSharedProgram** out_program,
    KagariError** out_err
);
KagariStatus kagari_engine_compile_file(
    const KagariEngine* engine,
    KagariSlice file_path,
    const KagariCancel* cancel,
    KagariSharedProgram** out_program,
    KagariError** out_err
);
KagariStatus kagari_program_reload_source(
    const KagariSharedProgram* program,
    KagariSlice uri,
    KagariSlice source,
    const KagariCancel* cancel,
    KagariError** out_err
);
KagariStatus kagari_program_prepare_patch(
    const KagariSharedProgram* program,
    KagariSlice patch,
    const KagariModuleIdentity* writable_owners,
    size_t owner_count,
    const KagariCancel* cancel,
    KagariPreparedUpdate** out_draft,
    KagariError** out_err
);
KagariStatus kagari_program_publish(
    const KagariSharedProgram* program,
    KagariPreparedUpdate* draft,
    const KagariCancel* cancel,
    KagariError** out_err
);
void kagari_prepared_update_free(KagariPreparedUpdate* draft);

// 3. Function binding, optional hook probing & actor creation
KagariStatus kagari_program_bind_func(
    const KagariSharedProgram* program,
    KagariSlice path,
    KagariFunc** out_func,
    KagariError** out_err
);
// Sets `*out_func = NULL` and returns KAGARI_OK when the path is absent;
// invalid paths, wrong kinds, or signature mismatches still return an error.
KagariStatus kagari_program_try_bind_func(
    const KagariSharedProgram* program,
    KagariSlice path,
    KagariFunc** out_func,
    KagariError** out_err
);
KagariRuntime* kagari_program_create_runtime(const KagariSharedProgram* program);
KagariRuntime* kagari_program_create_fixed_runtime(const KagariSharedProgram* program);
KagariRuntime* kagari_program_create_runtime_with_limits(
    const KagariSharedProgram* program,
    const KagariRuntimeLimits* limits
);

// Attach actor-owned host state retrieved via `kagari_ctx_actor_data(ctx)` inside callbacks.
void kagari_runtime_set_actor_data(
    KagariRuntime* rt,
    void* actor_data,
    KagariDropFn drop_actor_data
);
void* kagari_ctx_actor_data(const KagariNativeCtx* ctx);

// 4. Synchronous execution, entrypoints, scoped borrows & retained callbacks
KagariStatus kagari_runtime_call(
    KagariRuntime* rt,
    const KagariFunc* func,
    const KagariVal* args,
    size_t argc,
    const KagariCancel* cancel,
    KagariVal* out_ret,
    KagariError** out_err
);
KagariStatus kagari_runtime_run_entry(
    KagariRuntime* rt,
    const KagariCancel* cancel,
    KagariError** out_err
);
KagariStatus kagari_runtime_call_callback(
    KagariRuntime* rt,
    KagariCallbackRoot callback,
    const KagariVal* args,
    size_t argc,
    const KagariCancel* cancel,
    KagariVal* out_ret,
    KagariError** out_err
);
// Reentrant invocation from inside a synchronous KagariHostFn
KagariStatus kagari_ctx_call_callback(
    KagariNativeCtx* ctx,
    KagariCallbackRoot callback,
    const KagariVal* args,
    size_t argc,
    KagariVal* out_ret,
    KagariError** out_err
);
```

### Installation versus patch publication

Follow [Rust installation](../../spec/embedding-api.md#artifact-api) and
[patch publication](../../spec/embedding-api.md#incremental-update-target).
A complete application or package starts a **new** installation; supply
any required companion packages separately. An application cannot carry
custom Host requirements. The binding examples therefore assume a patchable
package with its required providers installed. Check patch support at load
when the foreign caller requires updates.

The `KagariModuleIdentity` array represents exact module identities selected by
Host policy (`package_id` + ordered UTF-8 `segments`), never names guessed from
the patch. Validate counts, lengths (<= 64 segments, <= 65,535 UTF-8 bytes) and
identities before conversion. Borrow the array and companion/patch bytes only
for preparation. A successful draft owns its inputs and is
bound to one installation and predecessor. Publication consumes it once;
failed preparation, cancellation before commit and stale or foreign drafts
must leave the prior installation intact. Advance a producer sequence only
after success. A binary commit clears source replay. Cancellation after
commit cannot undo it. The example `apply_patch` helpers below combine these
two calls, not a reload from a second complete artifact. Development hosts
with `source` enabled may alternatively use `kagari_program_reload_source`
against a source-backed installation.

[Transient scripts](transient-scripts.md) would require a separate
binding decision.

## 4. Value Transport, GC Roots, and High-Throughput Data Tiers

Compare four proposed transport tiers. Measure crossing, copying and
allocation costs separately for each language before choosing a default:

| Tier | Mechanism | Allocation Cost | Best Used For |
| --- | --- | --- | --- |
| **Tier 1: Immediate Scalars** | Stack-allocated `KagariVal` tagged union covering all 12 scalar widths + `Unit` / `Bool` / `Char` | Zero heap alloc | `Unit`, `Bool`, `I8..I64`, `U8..U64`, `F32`, `F64`, `Char` |
| **Tier 2: Actor-Local GC Roots** | Opaque `KagariRoot` / `KagariCallbackRoot` (`uint64_t`) handle in actor's root table | 1 handle slot; explicit `kagari_root_drop` | Holding live script structs/arrays/strings/closures across ticks (e.g., `Player` root or event hooks) |
| **Tier 3: Zero-Copy Numeric Array Loans** | Scoped borrow over fixed numeric `Array<T>` (`f32`/`f64`/`i32`/`u8`...) while actor is idle or inside a sync callback | Zero copy; ends before GC/reentry | Pixel/audio buffers, transforms, physics arrays (`std::span`, C# `Span<T>`, NumPy buffer, `Float32Array`) |
| **Tier 4: Bulk Binary / Structured Records** | Single `(const uint8_t*, size_t)` / `KagariBytes` crossing (Protobuf, JSON, or packed `BX01` record codec) | 1 FFI crossing per message | Passing Protobuf messages, config tables, or auto-mapped native `record`/`dataclass`/`struct` payloads without N per-field FFI roundtrips |

```c
typedef enum KagariValTag {
    KAGARI_VAL_UNIT = 0,
    KAGARI_VAL_BOOL = 1,
    KAGARI_VAL_I8 = 2,
    KAGARI_VAL_I16 = 3,
    KAGARI_VAL_I32 = 4,
    KAGARI_VAL_I64 = 5,
    KAGARI_VAL_U8 = 6,
    KAGARI_VAL_U16 = 7,
    KAGARI_VAL_U32 = 8,
    KAGARI_VAL_U64 = 9,
    KAGARI_VAL_F32 = 10,
    KAGARI_VAL_F64 = 11,
    KAGARI_VAL_CHAR = 12,
    KAGARI_VAL_ROOT = 13,       // Actor-local GC Root handle (string/struct/array/enum)
    KAGARI_VAL_HOST_OBJ = 14,   // Registered foreign HostType handle
    KAGARI_VAL_CALLBACK = 15,   // Retained script CallbackRoot handle
} KagariValTag;

typedef struct KagariVal {
    uint32_t tag;
    uint32_t reserved;
    union {
        int64_t i64;
        uint64_t u64;
        double f64;
        uint64_t root;
    } as;
} KagariVal;
```

Helper accessors operate on `KagariRoot` only when given its owning
`KagariRuntime*` (or active `KagariNativeCtx*`):

- `kagari_string_new(rt, KagariSlice utf8, &out_root, &out_err)` /
  `kagari_string_read(rt, root, &out_bytes, &out_err)`
- `kagari_bytes_root_new(rt, KagariSlice data, &out_root, &out_err)` /
  `kagari_bytes_root_read(rt, root, &out_bytes, &out_err)`
- `kagari_array_borrow_slice(rt, root, KagariNumericKind kind, bool writable, &out_loan, &out_ptr, &out_len, &out_err)` +
  `kagari_array_loan_release(rt, loan)` (scoped borrow checked against active execution, reentry, and aliasing rules)
- `kagari_root_to_json` / `kagari_root_from_json` (convenience bridge for
  ergonomic record/struct mapping in dynamic or config-heavy bindings)
- `kagari_root_get_field(rt, root, KagariSlice field_name, &out_val, &out_err)`
- `kagari_root_drop(rt, root)`

Every `KagariRoot` check verifies actor ownership and generation, matching
Kagari's existing `Root` handle safety contract.

## 5. Host Callbacks and Foreign Host Objects (Reverse FFI)

### 5.1 Host Function Registration

Foreign hosts build custom modules via `KagariModuleBuilder*`, declaring exact
Kagari signatures so scripts remain 100% statically type-checked:

```c
typedef void (*KagariDropFn)(void* userdata);

typedef KagariStatus (*KagariHostFn)(
    void* userdata,
    KagariNativeCtx* ctx,
    const KagariVal* args,
    size_t argc,
    KagariVal* out_ret,
    KagariError** out_err
);

KagariModuleBuilder* kagari_module_builder_new(KagariSlice module_path);

KagariStatus kagari_module_add_fn(
    KagariModuleBuilder* module,
    KagariSlice signature_decl,   // e.g. "pub fn grant_item(player_id: i64, item_id: i32) -> bool"
    KagariHostFn callback,
    void* userdata,
    KagariDropFn drop_userdata,   // Invoked when Engine drops; NULL if none
    KagariError** out_err
);
```

- **`drop_userdata` is mandatory for GC'd hosts:** C# frees its `GCHandle`, Go
  calls `cgo.Handle.Delete()`, and Java closes its `Arena` / releases upcall
  state cleanly when the `Engine` is destroyed.
- Inside `KagariHostFn`, `ctx` grants checked access to retrieve actor-owned
  host state (`kagari_ctx_actor_data(ctx)`), create/read `KagariRoot` values,
  invoke retained `KagariCallbackRoot`s reentrantly, inspect `KagariCancel*`,
  or report a `KagariError` back as a script `NativeFault`.

### 5.2 Foreign Host Objects (`CHostObject`) and Scoped Calls

Rust's `HostType` uses `T: Any + Send`. Across C ABI, `kagari-capi` provides
one internal Rust wrapper type:

```rust
struct CHostObject {
    type_tag: u64,
    ptr: *mut c_void,
    drop_fn: Option<extern "C" fn(*mut c_void)>,
}
unsafe impl Send for CHostObject {}
impl Drop for CHostObject { /* invokes drop_fn(ptr) if non-null */ }
```

- Foreign hosts register opaque host types (for example, `host::World`,
  `host::PacketWriter`) with `kagari_module_add_host_type(module, decl, type_tag, policy)`,
  attach methods using `kagari_module_add_host_method(...)`, and register
  checked field getter/setter callbacks via `kagari_module_add_host_field(...)`.
- Scoped vs durable host policies reuse Kagari's existing `HostTypePolicy`
  checks verbatim: `kagari_runtime_call_scoped(...)` lends a temporary foreign
  stack pointer (such as a C++ `FrameCtx&`) for one synchronous call only; the
  capability expires automatically on return and cannot escape into GC fields
  or retained closures, preventing dangling foreign pointers.

## 6. Cross-Language Async and Cancellation Model

Because C ABI has no portable `Future`, `kagari-capi` exposes Kagari's explicit
actor task driver:

```mermaid
sequenceDiagram
    participant Host as Host Thread (C++/C#/Go/Java)
    participant RT as KagariRuntime (Actor)
    participant IO as Host Async Pool (Goroutine / Task / CompletableFuture)

    Host->>RT: kagari_runtime_submit(rt, async_fn, args, &task)
    Host->>RT: kagari_runtime_drive_ready(rt)
    RT->>Host: KagariAsyncHostFn(userdata, ctx, args, completer)
    Host->>IO: Start RPC / DB query with completer
    RT-->>Host: KAGARI_DRIVE_WAITING
    Note over Host,RT: Actor thread is free to process other actors/events
    IO->>RT: kagari_completer_resolve(completer, val) [any thread]
    RT-->>Host: wake_cb(actor_userdata) [posts actor to mailbox]
    Host->>RT: kagari_runtime_drive_ready(rt) [on actor thread]
    RT-->>Host: KAGARI_DRIVE_IDLE
    Host->>RT: kagari_task_take_result(rt, task, &out_val)
```

```c
typedef enum KagariDriveStatus {
    KAGARI_DRIVE_IDLE = 0,
    KAGARI_DRIVE_WAITING = 1,
} KagariDriveStatus;

typedef void (*KagariWakeFn)(void* actor_userdata);

typedef KagariStatus (*KagariAsyncHostFn)(
    void* userdata,
    KagariNativeCtx* ctx,
    const KagariVal* args,
    size_t argc,
    KagariCompleter* completer,   // Thread-safe one-shot completion handle
    KagariError** out_err
);

void kagari_runtime_set_waker(
    KagariRuntime* rt,
    KagariWakeFn wake_cb,
    void* actor_userdata,
    KagariDropFn drop_actor_userdata
);

KagariStatus kagari_runtime_submit(
    KagariRuntime* rt,
    const KagariFunc* async_func,
    const KagariVal* args,
    size_t argc,
    const KagariCancel* cancel,
    KagariTask** out_task,
    KagariError** out_err
);

KagariStatus kagari_runtime_drive_ready(
    KagariRuntime* rt,
    KagariDriveStatus* out_status,
    KagariError** out_err
);

// Thread-safe one-shot completion (consumes `completer`):
void kagari_completer_resolve_val(KagariCompleter* completer, KagariVal val);
void kagari_completer_resolve_bytes(KagariCompleter* completer, KagariSlice bytes);
void kagari_completer_reject(KagariCompleter* completer, KagariSlice message);
```

- **Important:** `kagari_completer_resolve_*` accepts only thread-safe payloads
  (scalars or raw byte/UTF-8 slices copied into detached completion storage—never
  actor-local `KagariRoot`s, since the completing thread does not own the
  actor's GC heap).
- **Cancellation:** `KagariCancel*` maps directly to `CancellationToken`. Any
  thread (or timer/watchdog) can call `kagari_cancel_trigger(cancel)`; when
  built with the `cancellation` feature, loops and calls unwind cleanly with
  `KAGARI_ERR_CANCELLED`.

## 7. Priority Language Binding Blueprints

C ABI languages use a **two-layer thin wrapper** (~300–600 LOC of handwritten
glue on top of auto-generated raw bindings):

1. **Generated raw layer (zero handwritten signatures):** `cbindgen` (`kagari.h`),
   `csbindgen` (`NativeMethods.g.cs`), `cgo` (`#include "kagari.h"`), and
   `jextract` (Java FFM classes).
2. **Idiomatic wrapper:** deterministic resource cleanup (RAII / `SafeHandle` /
   `Close()` / `AutoCloseable`), native error/exception conversion with
   automatic `kagari_error_free`, managed closure/handle lifetimes
   (`drop_userdata`), native async/cancellation bridging, `ActorData`
   retrieval, and compile-time callback generation where the host language
   supports it (C++20 templates, C# Roslyn Source Generator).

Direct Rust SDK bindings (**Python `PyO3`** and **TypeScript/Node `napi-rs`**)
sit directly on `crates/kagari` for lower overhead and native ecosystem tooling.

### 7.1 C and C++ (`bindings/cpp/`)

- **C11:** Consume `include/kagari.h` and link `libkagari` (`cdylib` or
  `staticlib`) directly. Zero extra dependencies.
- **C++20 (`include/kagari.hpp`, header-only):**
  - Move-only RAII handles (`kagari::Engine`, `kagari::SharedProgram`,
    `kagari::Runtime`, `kagari::Root`, `kagari::CallbackRoot`,
    `kagari::CancelToken`) backed by custom deleters.
  - Typed call template `rt.call<int32_t>(fn, player_root, delta)` packing
    `std::array<KagariVal, N>` on the stack with zero heap allocations, plus
    `rt.borrow_span<float>(arr_root)` for zero-copy numeric array access.
  - **Template lambda deduction:** `m.add_fn("log_damage", [](int64_t uid, int32_t dmg) { ... })`
    derives the Kagari signature string and argument unpacking from the C++
    callable type automatically, boxing state into `userdata` + `drop_userdata`.
  - Optional C++20 coroutine awaiter (`kagari::TaskAwaiter`) bridging
    `KagariCompleter*` to Asio / io_uring / Unreal `AsyncTask`.

```cpp
#include <kagari.hpp>

auto engine = kagari::EngineBuilder{}
    .enable_jit(true)
    .enable_std(kagari::Std::All)
    .add_module("game::host", [](kagari::ModuleBuilder& m) {
        // Signature deduced from lambda parameter/return types:
        m.add_fn("log_damage", [](int64_t uid, int32_t dmg) {
            spdlog::info("uid={} dmg={}", uid, dmg);
        });
        m.add_async_fn("fetch_price",
            [](int32_t id, kagari::Completer<int32_t> done) {
                rpc_pool.fetch_price(id, [d = std::move(done)](int32_t price) mutable {
                    d.resolve(price);
                });
            });
    })
    .build().value();

engine.export_declarations(".kagari-host").value();

auto program = engine.load_bytes(package_bytes).value();
auto on_tick = program.try_bind<int32_t(kagari::Root&, double)>("game::on_tick").value();
auto buy_item = program.bind_async<std::vector<uint8_t>(std::span<const uint8_t>)>("game::buy_item").value();

auto actor = program.create_runtime();
actor.set_actor_data(&player_session);
auto cancel = kagari::CancelToken::with_timeout(50ms);

if (on_tick) {
    auto hp = actor.call(*on_tick, player_root, 0.016, cancel);
}
auto reply = co_await actor.call_async(buy_item, proto_bytes, cancel);

program.apply_patch(patch_bytes, writable_owners).value();
```

### 7.2 C# / .NET 8+ and Unity (`bindings/dotnet/`)

- **Binding generation:** Use **`csbindgen`** in build scripts to generate
  `NativeMethods.g.cs` (`[DllImport]` / `[LibraryImport("kagari")]`) directly
  from `crates/kagari-capi/src/lib.rs`, preventing signature drift.
- **Roslyn Source Generator (`Kagari.Generators`):** Annotate ordinary C#
  methods with `[KagariModule("game::host")]` and `[KagariFn]` / `[KagariAsyncFn]`.
  At compile time, the generator emits static `[UnmanagedCallersOnly]`
  trampolines (or Unity `[MonoPInvokeCallback]`), argument unpacking, and exact
  Kagari signature declarations—**zero reflection, zero hand-typed signature
  strings, 100% Unity IL2CPP & NativeAOT compatible**.
- **Idiomatic wrapper (`Kagari.NET`):**
  - `SafeHandle`-derived wrappers (`KagariEngine`, `KagariProgram`,
    `KagariRuntime`, `KagariFunc`, `KagariRoot`, `KagariCallbackRoot`)
    implementing `IDisposable` with debug finalizer leak diagnostics.
  - **Async bridge:** `Runtime.CallAsync<T>(func, args, CancellationToken ct)`
    wires `ct.Register(() => kagari_cancel_trigger(cancel))`, exposes a
    `TaskCompletionSource<T>` for each `KagariTask`, and lets C# async host
    methods resolve `KagariCompleter*` cleanly.
  - **Bulk & numeric arrays:** Pass `ReadOnlySpan<byte>` via `fixed (byte* p = span)`
    and borrow fixed numeric arrays via `using var view = actor.BorrowSpan<float>(arrRoot)`.
  - **Distribution:** NuGet package with `runtimes/{win-x64,linux-x64,osx-arm64}/native/`
    plus a Unity UPM package bundling desktop/mobile plugins.

```csharp
using Kagari;

[KagariModule("game::host")]
partial class GameHost {
    [KagariFn]
    public void LogDamage(long uid, int dmg) => logger.Info($"uid={uid} dmg={dmg}");

    [KagariAsyncFn]
    public Task<int> FetchPrice(int id, CancellationToken ct) => rpcClient.FetchPriceAsync(id, ct);
}

using var engine = new KagariEngineBuilder()
    .EnableJit(true)
    .EnableStd(KagariStd.All)
    .AddModule(new GameHost()) // Source-generated registration (IL2CPP/AOT-safe)
    .Build();

engine.ExportDeclarations(".kagari-host");

using var program = engine.LoadBytes(packageBytes);
using var onTick = program.TryBind<KagariRoot, double, int>("game::on_tick");
using var buyItem = program.BindAsync<ReadOnlyMemory<byte>, byte[]>("game::buy_item");

using var actor = program.CreateRuntime();
actor.SetActorData(playerSession);
using var cts = new CancellationTokenSource(TimeSpan.FromMilliseconds(50));

int hp = onTick is not null ? actor.Call(onTick, playerRoot, 0.016, cts.Token) : 0;
byte[] reply = await actor.CallAsync(buyItem, protoBytes, cts.Token);

program.ApplyPatch(patchBytes, writableOwners);
```

### 7.3 Go (`bindings/go/`)

- **Transport:** Primary package uses **`cgo`** against `include/kagari.h` +
  `libkagari` (with optional `purego` backend later for cgo-free Linux/macOS/Windows
  builds where callback trampolines are bounded).
- **Ownership & GC rules:**
  - Use `runtime/cgo.NewHandle(fn)` for callback `userdata` and a C trampoline
    calling `export kagariGoDropHandle` for `drop_userdata` (`h.Delete()`).
  - Never pass Go pointers containing nested Go pointers across `cgo`; copy
    strings/bytes cleanly (`C.CBytes` or stack scratch for small slices) and
    keep `KagariVal` arrays in C-safe stack/arena buffers.
  - `Runtime` is `Send` in Rust, so Go does **not** need `runtime.LockOSThread()`,
    only single-goroutine ownership (one player goroutine per actor).
- **Go `context.Context` & goroutine async bridge:**
  - `rt.Call(ctx, fn, args...)` spawns a lightweight watcher on `ctx.Done()`
    calling `kagari_cancel_trigger` (cancelled cleanly via `defer` on fast return).
  - `wake_cb` performs a non-blocking send on the actor goroutine's `wakeCh chan struct{}`
    (`select { case wakeCh <- struct{}{}: default: }`); async host callbacks
    launch a goroutine that calls `kagari_completer_resolve_*` when RPC/DB
    returns.
- **Performance note for Go:** Because each `cgo` call costs ~40–80 ns, Go
  servers should prefer coarse-grained script ticks (for example, `on_tick`,
  `handle_packet(proto_bytes)`) and Tier 3 byte-slice records rather than calling
  into Kagari per tiny scalar getter.

```go
eng, err := kagari.NewEngineBuilder().
    EnableJIT(true).
    EnableStd(kagari.StdAll).
    AddModule("game::host", func(m *kagari.ModuleBuilder) {
        m.AddFn("pub fn log_damage(uid: i64, dmg: i32)", func(ctx *kagari.NativeCtx, uid int64, dmg int32) error {
            log.Printf("uid=%d dmg=%d", uid, dmg)
            return nil
        })
        m.AddAsyncFn("pub async fn fetch_price(id: i32) -> i32", func(id int32, done *kagari.Completer) {
            go func() {
                price, err := rpcClient.FetchPrice(id)
                if err != nil {
                    done.Reject(err.Error())
                    return
                }
                done.ResolveI32(price)
            }()
        })
    }).
    Build()
defer eng.Close()

prog, err := eng.LoadBytes(ctx, packageBytes)
defer prog.Close()
onTick, err := prog.Bind("game::on_tick")
buyItem, err := prog.BindAsync("game::buy_item")

actor := prog.CreateRuntime()
defer actor.Close()

callCtx, cancel := context.WithTimeout(ctx, 50*time.Millisecond)
defer cancel()

hp, err := actor.CallI32(callCtx, onTick, playerRoot, 0.016)
reply, err := actor.CallAsyncBytes(callCtx, buyItem, protoBytes)

err = prog.ApplyPatch(ctx, patchBytes, writableOwners)
```

### 7.4 Java / Kotlin (JDK 22+ FFM / Panama, `bindings/java/`)

- **Binding generation:** Run **`jextract`** directly against `include/kagari.h`
  to generate pure-Java `MemorySegment` / `MethodHandle` downcalls—**zero
  handwritten JNI C code** and significantly lower call overhead than JNI.
- **Lifecycle & memory safety:**
  - Wrap handles in `AutoCloseable` classes backed by `Arena.ofConfined()`
    (for single-thread `KagariRuntime` actors) and `Arena.ofShared()` (for
    shared `KagariEngine` / `KagariSharedProgram` and upcall stubs).
  - Host callbacks use `Linker.nativeLinker().upcallStub(...)` allocated in the
    `Engine`'s shared `Arena`, so stub lifetimes match the `Engine` cleanly.
  - Bulk Protobuf/byte payloads pass `MemorySegment.ofArray(...)` / direct
    `ByteBuffer` segments without extra copies.
- **Async bridge:** `runtime.callAsync(func, args)` returns a
  `CompletableFuture<KagariValue>`. Java host async methods attach
  `future.whenComplete((res, err) -> ...)` resolving `KagariCompleter*` from
  any worker or virtual thread, while `wake_cb` schedules
  `runtime.driveReady()` back onto the actor's single-threaded executor.

```java
try (var engine = KagariEngine.builder()
        .enableJit(true)
        .enableStd(KagariStd.ALL)
        .addModule("game::host", m -> {
            m.addFn("pub fn log_damage(uid: i64, dmg: i32)",
                (ctx, args) -> log.info("uid={} dmg={}", args.i64(0), args.i32(1)));
            m.addAsyncFn("pub async fn fetch_price(id: i32) -> i32",
                (args, done) -> rpcClient.fetchPrice(args.i32(0))
                    .whenComplete((price, ex) -> {
                        if (ex != null) done.reject(ex.getMessage());
                        else done.resolveI32(price);
                    }));
        })
        .build();
     var program = engine.loadBytes(packageBytes);
     var actor = program.createRuntime()) {

    var onTick = program.bind("game::on_tick");
    var buyItem = program.bindAsync("game::buy_item");

    try (var cancel = KagariCancel.withTimeout(Duration.ofMillis(50))) {
        int hp = actor.callI32(onTick, cancel, playerRoot, 0.016);
        CompletableFuture<byte[]> reply = actor.callAsyncBytes(buyItem, cancel, protoBytes);
        byte[] bytes = reply.join();
    }

    program.applyPatch(patchBytes, writableOwners);
}
```

### 7.5 Python 3.10+ (`bindings/python/`, direct `PyO3` + `maturin`)

- **Direct Rust SDK binding:** Built directly over `crates/kagari` with `PyO3`
  and packaged via `maturin` (`abi3` wheels across Linux/macOS/Windows so
  `pip install kagari` requires no Rust compiler).
- **GIL & concurrency:** Release the Python GIL (`py.allow_threads`) while
  running synchronous script calls or `drive_ready()`, reacquiring only when
  entering a registered Python host callback. One `Runtime` remains owned by
  one logical caller at a time.
- **Ergonomics:**
  - Decorators (`@mod.fn` / `@mod.async_fn`) inspect Python type annotations
    (`int`, `float`, `bool`, `str`, `bytes`, dataclasses) to synthesize Kagari
    declarations and convert values automatically.
  - Expose PEP 3118 **Buffer Protocol** (`memoryview` / NumPy `ndarray`) over
    borrowed fixed numeric `Array<T>` roots with scoped context managers
    (`with actor.borrow_f32(arr_root) as mv:`).
  - Bridge Kagari async tasks directly to `asyncio.Future` and map
    `asyncio.CancelledError` / `asyncio.timeout` to `CancellationToken`.

```python
import asyncio
import kagari

builder = kagari.EngineBuilder(jit=True, std="all")

@builder.module("game::host")
class GameHost:
    @kagari.fn
    def log_damage(self, uid: int, dmg: int) -> None:
        print(f"uid={uid} dmg={dmg}")

    @kagari.async_fn
    async def fetch_price(self, item_id: int) -> int:
        return await rpc_client.fetch_price(item_id)

engine = builder.build()
engine.export_declarations(".kagari-host")

program = engine.compile_file("scripts/rules.kgr")
on_tick = program.try_bind("game::on_tick")
buy_item = program.bind_async("game::buy_item")

with program.create_runtime() as actor:
    if on_tick is not None:
        hp = actor.call(on_tick, player_root, 0.016, timeout_ms=50)
    reply = asyncio.run(actor.call_async(buy_item, proto_bytes, timeout_ms=50))
```

### 7.6 TypeScript / Node.js / Bun (`bindings/node/`, direct `napi-rs`)

- **Direct Rust SDK binding:** Built directly over `crates/kagari` using
  `napi-rs`, auto-generating strict `.d.ts` definitions and publishing
  per-platform optional prebuilt packages (`npm install kagari`). Browser
  environments continue using `crates/kagari-web` (accelerated by the Tier 1
  [WebAssembly backend](wasm-backend.md)).
- **Ergonomics:**
  - Async script calls return native `Promise<T>` driven via `ThreadsafeFunction`
    wakers without blocking the Node/Bun event loop, and accept standard
    `AbortSignal` (`AbortSignal.timeout(50)`) wired to `CancellationToken`.
  - Pass `Uint8Array` / `Float32Array` directly across the boundary without
    base64 or intermediate array copies, and convert structured records cleanly
    to/from plain JS objects.
  - Wrap handles with `Symbol.dispose` (`using actor = program.createRuntime()`)
    for deterministic TypeScript 5.2+ cleanup alongside GC finalizer safety nets.

```ts
import { EngineBuilder } from "kagari";

const engine = new EngineBuilder({ jit: true, std: "all" })
  .addModule("game::host", (m) => {
    m.addFn("pub fn log_damage(uid: i64, dmg: i32)", (uid: bigint, dmg: number) => {
      console.log(`uid=${uid} dmg=${dmg}`);
    });
    m.addAsyncFn("pub async fn fetch_price(id: i32) -> i32", async (id: number) => {
      return await rpcClient.fetchPrice(id);
    });
  })
  .build();

engine.exportDeclarations(".kagari-host");

const program = engine.loadBytes(packageBytes);
const onTick = program.tryBind("game::on_tick");
const buyItem = program.bindAsync("game::buy_item");

using actor = program.createRuntime();
const signal = AbortSignal.timeout(50);

const hp = onTick ? actor.call(onTick, [playerRoot, 0.016], { signal }) : 0;
const reply: Uint8Array = await actor.callAsync(buyItem, [protoBytes], { signal });
```

## 8. Build Profiles, Packaging, and Symbol Hygiene

| Build Artifact | Cargo Features | Intended Host |
| --- | --- | --- |
| `libkagari` (runtime-only, default for prod) | `--no-default-features --features jit,stdlib` | Production C++/C#/Go/Java servers loading `.kapp` / `.kbc` |
| `libkagari-interp` (no JIT) | `--no-default-features --features stdlib` | iOS / consoles / restricted W^X environments (Unity mobile) |
| `libkagari-full` (with compiler) | `--features source,jit,stdlib` | Dev servers, tools, Python/Node wheels, hosts compiling `.kgr` directly |
| `+ cancellation` | Optional `--features cancellation` | Servers requiring cooperative loop/call timeout interruption |

- Export **only** `kagari_*` symbols (version script on Linux, `.def` /
  `#[unsafe(no_mangle)]` + visibility hidden on macOS/Windows) to avoid symbol
  collisions in large C++/Unity/Go binaries.
- Never bundle `libLLVM` into default `libkagari` or foreign SDK packages; any
  future optional LLVM JIT tier stays behind an isolated opt-in feature.
- Check `cbindgen`-generated `include/kagari.h` freshness in CI so C/C++, Go,
  and `jextract` Java bindings never drift from `crates/kagari-capi`.

## 9. Staged Implementation Plan (`FFI01`–`FFI08`)

| Phase | Scope | Primary Deliverables | Exit Verification |
| --- | --- | --- | --- |
| **FFI01** | Core `crates/kagari-capi` + `cbindgen` | Engine/Program/Runtime lifecycle, `load_bytes`/`load_package`, `compile_source`/`compile_file`/`reload_source`, `export_declarations`, `prepare_patch`/`publish`, full 12-width `KagariVal`, `KagariRoot`, `try_bind`, `run_entry`, `ActorData`, `KagariError`, `KagariCancel`, `include/kagari.h` | Pure C11 integration test compiled with host CC/MSVC covering load, call, root lifetime, reload, declaration export, error/backtrace, cancellation, and panic-catch |
| **FFI02** | Reverse FFI, Callbacks, Loans & Async Bridge | `KagariModuleBuilder`, `KagariHostFn` + `drop_userdata`, `CHostObject` (methods + fields), `ScopedFunc`, `CallbackRoot` + reentrant `call_callback`, numeric array borrow loans, `submit` + `KagariCompleter` + `wake_cb` + `drive_ready` | Multi-threaded C11 async test (worker thread resolves `KagariCompleter` while actor thread drives), GC-during-callback test, scoped-host-escape rejection, array loan alias check, ASan/leak check |
| **FFI03** | C++20 Binding (**T1**) | Header-only `bindings/cpp/include/kagari.hpp` + CMake package (lambda signature deduction, `std::span` array loans, coroutine awaiter) | C++20 test suite: RAII cleanup, typed calls, deduced lambda callbacks, custom `HostType`, reload & coroutine awaiter |
| **FFI04** | C# / .NET / Unity Binding (**T1**) | `csbindgen` generation + `bindings/dotnet/Kagari.Net` + Roslyn Source Generator (`Kagari.Generators`) + NuGet/UPM layout | .NET 8 test suite with generated `[UnmanagedCallersOnly]` callbacks, `GCHandle` leak check, `Task<T>` async RPC, `Span<float>`/`Span<byte>` roundtrip, NativeAOT publish smoke test |
| **FFI05** | Python Binding (**T1**) | `bindings/python/` (`PyO3` + `maturin` `abi3` wheels), `@kagari.fn` decorators, GIL release, NumPy Buffer Protocol, `asyncio` bridge | `pytest` suite: decorator registration, GIL-free concurrency, NumPy zero-copy borrow, `asyncio` timeout cancellation, reload & wheel install smoke test |
| **FFI06** | TypeScript / Node.js / Bun Binding (**T1**) | `bindings/node/` (`napi-rs`), auto-generated `.d.ts`, `Promise`/`AbortSignal`, `TypedArray`, `Symbol.dispose` | Vitest/Node test suite: async `Promise` host callbacks, `AbortSignal.timeout`, `Float32Array` transfer, reload & prebuilt package smoke test |
| **FFI07** | Go Binding (**T2**) | `bindings/go/kagari` (`cgo`) | `go test -race` suite: multi-actor goroutine fan-out, `cgo.Handle` teardown, `context.WithTimeout` cancellation, goroutine async RPC + Proto bytes roundtrip |
| **FFI08** | Java / Kotlin Binding (**T2**) | `jextract` pipeline + `bindings/java/kagari-java` (JDK 22+ FFM) | JUnit 5 suite: `Arena`/`AutoCloseable` cleanup, upcall host callbacks, `CompletableFuture` async RPC, hot reload across calls |

### Cross-Cutting Verification Checklist

- **Memory & allocator safety:** Run C/C++ harness under AddressSanitizer /
  LeakSanitizer to verify zero leaks across `KagariBytes`, `KagariError`,
  `KagariRoot`, `CHostObject`, `drop_userdata`, and cancelled `KagariCompleter`s.
- **GC + foreign callback stress:** Force GC inside a script function called
  reentrantly from a foreign callback while multiple `KagariRoot` handles are
  held on the foreign side.
- **Update continuity:** Hold a `KagariFunc*` across a compatible patch in
  C++/C#/Go/Java. Verify fresh calls select the adopted implementation
  without rebinding while an admitted invocation retains its original body
  and its ordinary inner calls use adopted code. Test foreign/stale drafts,
  unauthorized owners, abandoned drafts, cancellation and a complete artifact
  supplied as a patch. No failed update may change dispatch or leak a draft.
- **Cancellation parity:** Verify both `cancellation` off and on builds; under
  `cancellation` on, triggering `KagariCancel*` from a foreign timer thread
  terminates an infinite script loop cleanly and leaves the `KagariRuntime*`
  reusable.
