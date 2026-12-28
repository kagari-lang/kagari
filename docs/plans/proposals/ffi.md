# C ABI and Cross-Language FFI Architecture (`FFI01`–`FFI06`)

**Proposal only.** No public C ABI, header, binding package or supported
platform is implied by the sketches below. The [roadmap](../../implementation-roadmap.md#other-queued-designs)
owns activation. The proposed C ABI crate
(`crates/kagari-capi`) would sit above the public Rust SDK (`crates/kagari`)
and support bindings for four priority language families:
**C / C++**, **C# (.NET / Unity)**, **Go**, and **Java / Kotlin (JDK 22+ FFM)**.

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
    CS["C# (.NET 8+ / Unity IL2CPP)<br/>csbindgen P/Invoke + Kagari.NET"]
    GO["Go<br/>cgo (optional purego) + kagari-go"]
    JAVA["Java / Kotlin (JDK 22+)<br/>jextract FFM (Panama) + kagari-java"]

    CAPI["crates/kagari-capi<br/>cdylib + staticlib + cbindgen include/kagari.h<br/>Opaque handles, KagariVal, CHostObject, KagariCompleter"]
    SDK["crates/kagari (Public Rust SDK)<br/>Engine, SharedProgram, Runtime, NativeModule, Root, Task"]
    RT["kagari-runtime + kagari-bytecode + optional kagari-compiler / cranelift"]

    CPP --> CAPI
    CS --> CAPI
    GO --> CAPI
    JAVA --> CAPI
    CAPI --> SDK
    SDK --> RT
```

| Layer | Owner | Responsibility | Explicitly Forbidden |
| --- | --- | --- | --- |
| `crates/kagari-capi` | Core repo | C11 ABI (`kagari_*` symbols), `cbindgen`-generated `include/kagari.h`, `catch_unwind` boundary, `KagariVal` / `KagariRoot` / `KagariBytes`, `CHostObject` adapter, `KagariCompleter` async bridge | Internal runtime imports, built-in Tokio runtime, language-specific wrappers (JNI / Python / Node) |
| `bindings/cpp/` | Official binding | Header-only C++20 RAII wrapper (`kagari.hpp`), `std::expected`/error adapter, C++20 coroutine awaiter | Modifying C ABI structs or duplicating C glue |
| `bindings/dotnet/` | Official binding | `csbindgen`-generated P/Invoke + `Kagari.NET` (`SafeHandle`, `[UnmanagedCallersOnly]` callbacks, `Task<T>`, `Span<byte>`) | Runtime delegate marshaling incompatible with Unity IL2CPP / NativeAOT |
| `bindings/go/` | Official binding | `cgo` package (`kagari-go`), `cgo.Handle` callbacks, `context.Context` cancellation, goroutine/channel `Completer` bridge | Sharing one `*Runtime` concurrently across goroutines without synchronization |
| `bindings/java/` | Official binding | JDK 22+ FFM (`jextract` from `kagari.h`), `Arena`/`AutoCloseable` lifecycle, `CompletableFuture` bridge | Handwritten JNI C glue |

*(Note: Python (`PyO3`), Node.js (`napi-rs`), and Browser WASM (`crates/kagari-web`)
sit directly on `crates/kagari` rather than layering through `kagari-capi` when
idiomatic GC/event-loop ergonomics matter.)*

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
| `KagariSharedProgram*` | `SharedProgram` (`Arc`) | **`Send + Sync`** | Shared across all player actors; `kagari_program_clone` / `kagari_program_free` |
| `KagariPreparedUpdate*` | `PreparedUpdate` | Single owner | Consumed once by publication, including on conflict; free an abandoned draft without publishing |
| `KagariRuntime*` | `Runtime` (Actor) | **`Send`, NOT `Sync`** | One mutable owner at a time (e.g. one actor mailbox); `kagari_runtime_free` |
| `KagariFunc*` | `Func` / `AsyncFunc` | **`Send + Sync`** | Reusable across actors of the same `SharedProgram`; `kagari_func_free` |
| `KagariRoot` | `uint64_t` slot ID | **Actor-local (`!Send`)** | Valid only with its owning `KagariRuntime*`; `kagari_root_drop(rt, root)` |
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
// 1. Engine configuration
KagariEngineBuilder* kagari_engine_builder_new(void);
KagariStatus kagari_engine_builder_enable_jit(KagariEngineBuilder* b, bool enabled);
KagariStatus kagari_engine_builder_enable_std(KagariEngineBuilder* b, uint32_t std_mask);
KagariStatus kagari_engine_builder_set_limits(KagariEngineBuilder* b, const KagariRuntimeLimits* limits);
KagariStatus kagari_engine_builder_add_module(KagariEngineBuilder* b, KagariModuleBuilder* module, KagariError** out_err);
KagariStatus kagari_engine_build(KagariEngineBuilder* b, KagariEngine** out_engine, KagariError** out_err);

// 2. Loading & hot reload (artifact loading always available; source APIs gated by `source` feature)
KagariStatus kagari_engine_load_bytes(
    const KagariEngine* engine,
    KagariSlice kbc_or_kapp,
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

// 3. Function binding & actor creation
KagariStatus kagari_program_bind_func(
    const KagariSharedProgram* program,
    KagariSlice path,
    KagariFunc** out_func,
    KagariError** out_err
);
KagariRuntime* kagari_program_create_runtime(const KagariSharedProgram* program);
KagariRuntime* kagari_program_create_runtime_with_limits(
    const KagariSharedProgram* program,
    const KagariRuntimeLimits* limits
);

// 4. Synchronous execution
KagariStatus kagari_runtime_call(
    KagariRuntime* rt,
    const KagariFunc* func,
    const KagariVal* args,
    size_t argc,
    const KagariCancel* cancel,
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

The proposed owner array represents exact module identities selected by
Host policy, never names guessed from the patch. Specifying its lossless C
representation and companion-package inputs remains an FFI01 requirement.
Validate counts, lengths and identities before conversion. Borrow the array
and bytes only for preparation. A successful draft owns its inputs and is
bound to one installation and predecessor. Publication consumes it once;
failed preparation, cancellation before commit and stale or foreign drafts
must leave the prior installation intact. Advance a producer sequence only
after success. A binary commit clears source replay. Cancellation after
commit cannot undo it. The example `apply_patch` helpers below combine these
two calls, not a reload from a second complete artifact.

[Transient scripts](transient-scripts.md) would require a separate
binding decision.

## 4. Value Transport, GC Roots, and High-Throughput Data Tiers

Compare three proposed transport tiers. Measure crossing, copying and
allocation costs separately for each language before choosing a default:

| Tier | Mechanism | Allocation Cost | Best Used For |
| --- | --- | --- | --- |
| **Tier 1: Immediate Scalars** | Stack-allocated `KagariVal` tagged union | Zero heap alloc | `Unit`, `Bool`, `I8..I64`, `U8..U64`, `F32`, `F64`, `Char` |
| **Tier 2: Actor-Local GC Roots** | Opaque `KagariRoot` (`uint64_t`) handle stored in actor's root table | 1 handle slot; explicit `kagari_root_drop` | Passing live script structs/arrays/strings back into subsequent calls (for example, holding a player's `Player` root across ticks) |
| **Tier 3: Bulk Binary DTO / Proto** | Single `(const uint8_t*, size_t)` / `KagariBytes` crossing | 1 FFI crossing per message | Passing Protobuf messages, game config tables, or large nested DTOs without N per-field FFI roundtrips |

```c
typedef enum KagariValTag {
    KAGARI_VAL_UNIT = 0,
    KAGARI_VAL_BOOL = 1,
    KAGARI_VAL_I32 = 2,
    KAGARI_VAL_I64 = 3,
    KAGARI_VAL_U64 = 4,
    KAGARI_VAL_F32 = 5,
    KAGARI_VAL_F64 = 6,
    KAGARI_VAL_CHAR = 7,
    KAGARI_VAL_ROOT = 8,        // Actor-local GC Root handle (string/struct/array/enum)
    KAGARI_VAL_HOST_OBJ = 9,    // Registered foreign HostType handle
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
`KagariRuntime*`:

- `kagari_string_new(rt, KagariSlice utf8, &out_root, &out_err)` /
  `kagari_string_read(rt, root, &out_bytes, &out_err)`
- `kagari_bytes_root_new(rt, KagariSlice data, &out_root, &out_err)` /
  `kagari_bytes_root_read(rt, root, &out_bytes, &out_err)`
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
- Inside `KagariHostFn`, `ctx` grants checked access to create/read
  `KagariRoot` values, inspect `KagariCancel*`, or report a `KagariError` back
  as a script `NativeFault`.

### 5.2 Foreign Host Objects (`CHostObject`)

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
  `host::PacketWriter`) with `kagari_module_add_host_type(module, decl, type_tag, policy)`
  and attach methods using `kagari_module_add_host_method(...)`.
- Scoped vs durable host policies reuse Kagari's existing `HostTypePolicy`
  checks verbatim: a scoped C++/C#/Go/Java pointer cannot be stored into script
  GC fields or outlive its call, preventing dangling foreign pointers.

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

Each priority language uses a strict **two-layer thin wrapper** (~300–600 LOC
of handwritten glue on top of auto-generated raw bindings):

1. **Generated raw layer (zero handwritten signatures):** `cbindgen` (`kagari.h`),
   `csbindgen` (`NativeMethods.g.cs`), `cgo` (`#include "kagari.h"`), and
   `jextract` (Java FFM classes).
2. **Thin idiomatic wrapper (four responsibilities only):** deterministic
   resource cleanup (RAII / `SafeHandle` / `Close()` / `AutoCloseable`), native
   error/exception conversion with automatic `kagari_error_free`, managed
   closure/handle lifetimes (`drop_userdata`), and native async/cancellation
   bridging. Host callbacks are declared with standard Kagari signature strings
   (for example `"pub fn log_damage(uid: i64, dmg: i32)"`) rather than inventing
   a per-language schema DSL.

### 7.1 C and C++ (`bindings/cpp/`)

- **C11:** Consume `include/kagari.h` and link `libkagari` (`cdylib` or
  `staticlib`) directly. Zero extra dependencies.
- **C++20 (`include/kagari.hpp`, header-only):**
  - Move-only RAII handles (`kagari::Engine`, `kagari::SharedProgram`,
    `kagari::Runtime`, `kagari::Root`, `kagari::CancelToken`) backed by custom
    deleters.
  - Typed call template `rt.call<int32_t>(fn, player_root, delta)` packing
    `std::array<KagariVal, N>` on the stack with zero heap allocations.
  - Lambda host registration automatically boxing C++ callables into
    `userdata` + `drop_userdata` (`delete static_cast<Fn*>(p)`).
  - Optional C++20 coroutine awaiter (`kagari::TaskAwaiter`) bridging
    `KagariCompleter*` to Asio / io_uring / Unreal `AsyncTask`.

```cpp
#include <kagari.hpp>

auto engine = kagari::EngineBuilder{}
    .enable_jit(true)
    .enable_std(kagari::Std::All)
    .add_module("game::host", [](../kagari::ModuleBuilder& m) {
        m.add_fn("pub fn log_damage(uid: i64, dmg: i32)", [](../int64_t uid, int32_t dmg) {
            spdlog::info("uid={} dmg={}", uid, dmg);
        });
        m.add_async_fn("pub async fn fetch_price(id: i32) -> i32",
            [](../int32_t id, kagari::Completer<int32_t> done) {
                rpc_pool.fetch_price(id, [d = std::move(done)](../int32_t price) mutable {
                    d.resolve(price);
                });
            });
    })
    .build().value();

auto program = engine.load_bytes(package_bytes).value();
auto on_tick = program.bind<int32_t(kagari::Root&, double)>("game::on_tick").value();
auto buy_item = program.bind_async<std::vector<uint8_t>(std::span<const uint8_t>)>("game::buy_item").value();

auto actor = program.create_runtime();
auto cancel = kagari::CancelToken::with_timeout(50ms);

auto hp = actor.call(on_tick, player_root, 0.016, cancel);
auto reply = co_await actor.call_async(buy_item, proto_bytes, cancel);

program.apply_patch(patch_bytes, writable_owners).value();
```

### 7.2 C# / .NET 8+ and Unity (`bindings/dotnet/`)

- **Binding generation:** Use **`csbindgen`** in build scripts to generate
  `NativeMethods.g.cs` (`[DllImport]` / `[LibraryImport("kagari")]`) directly
  from `crates/kagari-capi/src/lib.rs`, preventing signature drift.
- **Idiomatic wrapper (`Kagari.NET`):**
  - `SafeHandle`-derived wrappers (`KagariEngine`, `KagariProgram`,
    `KagariRuntime`, `KagariFunc`, `KagariRoot`) implementing `IDisposable` so
    native resources are deterministic on `using` blocks and safe under .NET GC.
  - **Unity IL2CPP / NativeAOT requirement:** Host callbacks **must** use static
    `[UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]` trampolines
    (or Unity `[MonoPInvokeCallback]`) dispatching through `GCHandle.FromIntPtr(userdata)`
    with `drop_userdata` calling `GCHandle.Free()`. Never marshal instance
    delegates directly as function pointers.
  - **Async bridge:** `Runtime.CallAsync<T>(func, args, CancellationToken ct)`
    wires `ct.Register(() => kagari_cancel_trigger(cancel))`, exposes a
    `TaskCompletionSource<T>` for each `KagariTask`, and lets C# async host
    callbacks resolve `KagariCompleter*` inside `.ContinueWith(...)`.
  - **Bulk data:** Pass `ReadOnlySpan<byte>` via `fixed (byte* p = span)` for
    zero-copy Protobuf/config transfers.

```csharp
using Kagari;

using var engine = new KagariEngineBuilder()
    .EnableJit(true)
    .EnableStd(KagariStd.All)
    .AddModule("game::host", m => {
        m.AddFn<long, int>("pub fn log_damage(uid: i64, dmg: i32)",
            (uid, dmg) => logger.Info($"uid={uid} dmg={dmg}"));
        m.AddAsyncFn<int, int>("pub async fn fetch_price(id: i32) -> i32",
            async (id, ct) => await rpcClient.FetchPriceAsync(id, ct));
    })
    .Build();

using var program = engine.LoadBytes(packageBytes);
using var onTick = program.Bind<KagariRoot, double, int>("game::on_tick");
using var buyItem = program.BindAsync<ReadOnlyMemory<byte>, byte[]>("game::buy_item");

using var actor = program.CreateRuntime();
using var cts = new CancellationTokenSource(TimeSpan.FromMilliseconds(50));

int hp = actor.Call(onTick, playerRoot, 0.016, cts.Token);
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
  `handle_packet(proto_bytes)`) and Tier 3 byte-slice DTOs rather than calling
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

## 8. Build Profiles, Packaging, and Symbol Hygiene

| Build Artifact | Cargo Features | Intended Host |
| --- | --- | --- |
| `libkagari` (runtime-only, default for prod) | `--no-default-features --features jit,stdlib` | Production C++/C#/Go/Java servers loading `.kapp` / `.kbc` |
| `libkagari-interp` (no JIT) | `--no-default-features --features stdlib` | iOS / consoles / restricted W^X environments (Unity mobile) |
| `libkagari-full` (with compiler) | `--features source,jit,stdlib` | Dev servers, tools, hosts compiling `.kgr` directly |
| `+ cancellation` | Optional `--features cancellation` | Servers requiring cooperative loop/call timeout interruption |

- Export **only** `kagari_*` symbols (version script on Linux, `.def` /
  `#[unsafe(no_mangle)]` + visibility hidden on macOS/Windows) to avoid symbol
  collisions in large C++/Unity/Go binaries.
- Check `cbindgen`-generated `include/kagari.h` freshness in CI so C/C++, Go,
  and `jextract` Java bindings never drift from `crates/kagari-capi`.

## 9. Staged Implementation Plan (`FFI01`–`FFI06`)

| Phase | Scope | Primary Deliverables | Exit Verification |
| --- | --- | --- | --- |
| **FFI01** | Core `crates/kagari-capi` + `cbindgen` | Engine/Program/Runtime lifecycle, `load_bytes`, `compile_source`, `prepare_patch`, `publish`, draft cleanup, `KagariVal`, `KagariRoot`, `KagariError`, `KagariCancel`, `include/kagari.h` | Pure C11 integration test compiled with host CC/MSVC covering load, call, root lifetime, reload, error/backtrace, cancellation, and panic-catch |
| **FFI02** | Reverse FFI & Async Bridge | `KagariModuleBuilder`, `KagariHostFn` + `drop_userdata`, `CHostObject`, synchronous reentry, `submit` + `KagariCompleter` + `wake_cb` + `drive_ready` | Multi-threaded C11 async test (worker thread resolves `KagariCompleter` while actor thread drives), GC-during-callback test, scoped-host-escape rejection, ASan/leak check |
| **FFI03** | C++20 Binding | Header-only `bindings/cpp/include/kagari.hpp` + CMake package | C++20 test suite: RAII cleanup, typed calls, lambda callbacks, custom `HostType`, reload & coroutine awaiter |
| **FFI04** | C# / .NET / Unity Binding | `csbindgen` generation + `bindings/dotnet/Kagari.Net` | .NET 8 test suite with `[UnmanagedCallersOnly]` static callbacks, `GCHandle` leak check, `Task<T>` async RPC, `Span<byte>` DTO roundtrip, NativeAOT publish smoke test |
| **FFI05** | Go Binding | `bindings/go/kagari` (`cgo`) | `go test -race` suite: multi-actor goroutine fan-out, `cgo.Handle` teardown, `context.WithTimeout` cancellation, goroutine async RPC + Proto bytes roundtrip |
| **FFI06** | Java / Kotlin Binding | `jextract` pipeline + `bindings/java/kagari-java` (JDK 22+ FFM) | JUnit 5 suite: `Arena`/`AutoCloseable` cleanup, upcall host callbacks, `CompletableFuture` async RPC, hot reload across calls |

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
