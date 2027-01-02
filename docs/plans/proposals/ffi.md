# C ABI and Cross-Language SDK Architecture (`FFI00`–`FFI09`)

**FFI00–FFI09 implemented (89 C11 exports in `crates/kagari-capi`).** The
[embedding API](../../spec/embedding-api.md),
[generated C11 header](../../../crates/kagari-capi/include/kagari.h),
[Host interop](../../spec/host-interop.md) and [packages](../../spec/packages.md)
are authoritative over the design sketches below. The bindings are in-tree,
not published distributions. The [roadmap](../../implementation-roadmap.md#verification-and-open-ci-acceptance)
tracks the remaining platform checks.

Cross-language SDKs follow **two complementary routes**, both strictly above
the public Rust SDK (`crates/kagari`, including `kagari::advanced`):

1. **Unified C11 ABI (`crates/kagari-capi`):** powers **C / C++20**,
   **C# (.NET 8+ / Unity / Godot)**, **Go**, **Java (JDK 22+ FFM)**,
   **Kotlin Multiplatform (JVM, Android, iOS/Desktop Native)**, and
   **Dart / Flutter (`dart:ffi`)**, plus zero-cost
   C11 consumers such as Swift and Zig.
2. **Direct Rust SDK bindings:** powers **Python (`PyO3` / `maturin`)** and
   **TypeScript / Node.js / Bun (`napi-rs`)**, reusing the same public dynamic
   SDK contracts without an extra C marshaling layer.

*(Note: existing `crates/kagari-web` currently depends directly on
`kagari-runtime` and `kagari-bytecode` rather than sitting solely above the
public `kagari` SDK, so it is not treated as a precedent for this layering
boundary. For executing Kagari purely on a JVM without any Rust runtime or
native library, see the separate Tier 3
[Standalone JVM Bytecode Backend](jvm-backend.md).)*

## 1. Goals and Architectural Principles

Enable non-Rust applications—game engines (C++ / Unreal, C# / Unity), backend
game servers (Go, Java, .NET, C++), and tooling/automation hosts (Python,
TypeScript/Node)—to embed Kagari with verified Compact loading, Cranelift JIT,
hot reload, actor-local GC roots, host callbacks, cooperative cancellation, and
async tasks.

### Prerequisite: public dynamic SDK boundary (`FFI00`)

The shipped Rust SDK (`crates/kagari`) provides rich generic embedding APIs
(`TypedFunc`, `AsyncFunc`, `ScopedFunc`, `CallbackRoot<A, R>`, `ActorData`,
`ModuleBuilder::func` / `pending_func`, `HostType`, `PreparedUpdate`,
`try_bind*`), but foreign hosts supply types and signatures **at runtime**:

- Dynamic calls need cloneable actor leases so `f(player, player)` can borrow
  the same script object twice without moving it out of the handle table.
- Descriptor-based registration must work in runtime-only builds without
  importing the source frontend to parse signature strings.

Therefore, **dynamic invocation, dynamic signature inspection, structured
dynamic provider registration, and dynamic async bridging belong in the public
Rust SDK** (`FFI00` / `FFI02a`), shared by `kagari-capi`, `PyO3`, and `napi-rs`
so three bindings never reimplement type conversion or execution adapters.

### Non-negotiable boundaries

1. **Strictly above `crates/kagari`:** `crates/kagari-capi` depends only on the
   public `kagari` crate (`default-features = false`, obtaining
   `CancellationToken`, `PreparedUpdate`, and `ModuleIdentity` via
   `kagari::advanced` without pulling `kagari-base` or `kagari-runtime`
   internals directly).
2. **Zero duplicate execution or verification logic:** Bytecode verification,
   hot-reload publication, Host isolation, GC tracing, and async scheduling
   remain owned by `kagari-runtime`.
3. **Zero panics or foreign exceptions across ABI boundaries:** Every
   `extern "C"` entrypoint wraps execution in `std::panic::catch_unwind`,
   converts unwinding panics to `KAGARI_ERR_PANIC`, and marks any affected
   `KagariRuntime*` as poisoned. Foreign hosts must catch C++ exceptions, Go
   panics, and managed/Python/Java exceptions before returning across callbacks.
4. **Zero raw `GcPtr` or cross-allocator frees:** Foreign hosts interact only
   with opaque validated handles and explicit `kagari_*_free` destructors.
5. **No mandatory Rust async runtime:** Async interop exposes Kagari's explicit
   `submit` + `Task` + `KagariCompleter` + `drive_ready` state machine
   ([embedding-api.md](../../spec/embedding-api.md#typed-async-calls-scheduling-and-native-waits)),
   bridging to host executors without pulling Tokio into `libkagari`.
6. **Workspace build & feature isolation:** `crates/kagari-capi` defaults to an
   **empty feature set**, forwarding `source`, `jit`, `stdlib`, and
   `cancellation` explicitly. `scripts/check_features.py` must verify each
   distributed profile's dependency closure independently.

## 2. Layered Architecture

```mermaid
flowchart TD
    CPP["C / C++20<br/>kagari.h + header-only kagari.hpp"]
    CS["C# (.NET 8+ / Unity / Godot)<br/>csbindgen + Roslyn Source Generator"]
    GO["Go<br/>cgo (optional purego) + kagari-go"]
    JAVA["Java (JDK 22+, FFI08a)<br/>Header-generated FFM (Panama) + kagari-java"]
    KMP["Kotlin Multiplatform (FFI08b)<br/>commonMain + coroutines (kagari-kotlin)"]
    KMP_AND["androidMain<br/>thin JNI shim -> kagari.h (AAR)"]
    DART["Dart / Flutter (FFI09)<br/>dart:ffi + NativeCallable"]

    PY["Python (3.11+ abi3 / 3.10+)<br/>PyO3 + maturin wheels"]
    TS["TypeScript / Node.js / Bun<br/>napi-rs + prebuilt .node"]

    CAPI["crates/kagari-capi (89 C11 exports)<br/>cdylib + staticlib + cbindgen include/kagari.h"]
    SDK["crates/kagari (Public Rust SDK + Dynamic Surface)<br/>Engine, Program, Runtime, Dynamic Call/Registration, Root, Task"]
    RT["kagari-runtime + kagari-bytecode + optional kagari-compiler / cranelift"]

    CPP --> CAPI
    CS --> CAPI
    GO --> CAPI
    JAVA --> CAPI
    KMP -- "jvmMain" --> JAVA
    KMP -- "nativeMain (cinterop)" --> CAPI
    KMP -- "androidMain" --> KMP_AND
    KMP_AND --> CAPI
    DART --> CAPI
    CAPI --> SDK
    PY --> SDK
    TS --> SDK
    SDK --> RT
```

| Tier | Layer / Language | Route & Ownership | Primary Responsibility | Explicitly Forbidden |
| --- | --- | --- | --- | --- |
| Foundation (Shipped) | `crates/kagari-capi` | Core repo (C11 ABI, 89 exports) | `kagari_*` symbols, `cbindgen` `include/kagari.h`, `catch_unwind` + poisoning, actor-tagged handle tables, dynamic ABI marshaling | Reaching into `kagari-runtime` internals, built-in Tokio runtime, language-specific wrappers |
| **T1** | `bindings/cpp/` (C / C++20) | Official (via `kagari-capi`) | Header-only C++20 RAII wrapper (`kagari.hpp`), lambda signature deduction + explicit escape hatch, coroutine `Task` awaiter | Modifying C ABI structs or assuming C++23-only stdlib types without fallback |
| **T1** | `bindings/dotnet/` (C# / Unity) | Official (via `kagari-capi`) | `csbindgen` P/Invoke + `Kagari.NET` (`SafeHandle`, Roslyn Source Generator static trampolines, `Task<T>`, scoped numeric spans) | Runtime instance-delegate marshaling or mutating actor root tables from GC finalizers |
| **T1** | `bindings/python/` (Python) | Official (**direct `crates/kagari`**) | `PyO3` + `maturin` prebuilt wheels, GIL release on calls/drives, typed width annotations, buffer-lifetime-safe NumPy views, `asyncio` bridge | Assuming Python `int` uniquely identifies narrow/unsigned Kagari widths |
| **T1** | `bindings/node/` (TS / JS) | Official (**direct `crates/kagari`**) | `napi-rs` prebuilt binaries, `.d.ts` generation, explicit descriptors, `bigint` 64-bit integers, `Promise` / `AbortSignal` bridge | Running long synchronous scripts on the JS event-loop thread |
| **T2** | `bindings/go/` (Go) | Official (via `kagari-capi`) | `cgo` package (`kagari-go`), `uintptr_t` / C-boxed `cgo.Handle`, `context.Context` cancellation, non-lossy `wakeCh` + goroutine `Completer` | Casting `cgo.Handle` directly to `unsafe.Pointer` or sharing one `*Runtime` concurrently |
| **T2** | `bindings/java/` (Java, `FFI08a`) | Official (via `kagari-capi`) | JDK 22+ FFM (generated from `kagari.h`), thread-safe `Arena` lifecycle, upcall stubs tied to provider lifetime, `CompletableFuture` bridge | Handwritten JNI C glue for JDK 22+, `Arena.ofConfined()` on migratory executors, or `.join()` on the actor executor |
| **T2** | `bindings/kotlin/` (Kotlin Multiplatform, `FFI08b`) | Official (via `FFI08a` + `kagari-capi`) | Shared `commonMain` `AutoCloseable` DSL + `kotlinx.coroutines` actor bridge over `jvmMain` (FFM), `nativeMain` (`cinterop` + `StableRef`), and `androidMain` (thin JNI AAR) | Calling `Runtime` concurrently outside its single-lane dispatcher, enabling JIT on iOS, or assuming FFM exists on Android ART |
| **T2** | `bindings/dart/` (Dart / Flutter, `FFI09`) | Official (via `kagari-capi`) | Header-generated `dart:ffi`, isolate-owned handles, revocable numeric loans, `Future<T>` driver | Foreign-thread `isolateLocal` calls, escaping borrowed native views, actor mutation from finalizers |
| **T3** | Swift / Zig / Odin | Community (via `kagari.h`) | Direct C11 header consumption (`@cImport` / Swift C interop); minimal smoke examples only | Heavy handwritten wrapper maintenance in core repo |

### Ergonomic DX guidelines

1. **Zero-boilerplate host registration where supported:** C++20 templates and
   a C# Roslyn Source Generator (`[KagariModule]` / `[KagariFn]`) derive static
   trampolines and descriptors at compile time (with explicit signature escape
   hatches for overloaded/generic callables); Python and TypeScript use
   explicit width-annotated descriptors.
2. **IDE completion for foreign hosts:** Expose `Engine::export_declarations`
   targeting the standard `<dir>/declarations` layout (for example
   `.kagari-host/declarations`, paired with `.kagari-host/std-profile.toml` per
   [standalone editor publications](../../spec/packages.md#standalone-editor-publications))
   so VS Code / Zed LSP discovers foreign host APIs automatically.
3. **Prebuilt binary distribution:** Ship prebuilt native libraries (`pip`
   wheels, `npm` platform packages, NuGet / Unity UPM `runtimes/<rid>/native`,
   GitHub release archives) so host developers do not need a Rust toolchain.
   Treat Unity IL2CPP, Python `abi3` buffer slots, Node/Bun, and Java FFM as
   explicit release verification targets rather than assumed compatibility.

## 3. Core C11 ABI Contract (`include/kagari.h`)

### 3.1 Versioning, Capabilities, and ABI Soundness Rules

- Export `uint32_t kagari_abi_version(void);` (`#define KAGARI_CAPI_ABI_VERSION 1`)
  and `uint32_t kagari_capabilities(void);` returning a bitmask of compiled
  features (`KAGARI_CAP_SOURCE`, `KAGARI_CAP_JIT`, `KAGARI_CAP_STDLIB`,
  `KAGARI_CAP_CANCELLATION`).
- Keep **one uniform `include/kagari.h`** across all feature builds: when built
  without `source`, source-compilation symbols remain exported and deterministically
  return `KAGARI_ERR_UNSUPPORTED` with a diagnostic error.
- **Fixed-width enums across C ABI:** All enum parameters and struct tags cross
  the ABI as `uint32_t` (never transmuting raw foreign integers into Rust
  `enum`s) and are explicitly validated at entry.
- **Slice safety:** `(NULL, 0)` is explicitly normalized to an empty Rust slice
  `&[]` (never passed to `slice::from_raw_parts`). `(NULL, non_zero)` or lengths
  exceeding `isize::MAX` return `KAGARI_ERR_INVALID_ARGUMENT`.
- **`out_*` parameter contract:** Every fallible function documents which
  `out_*` pointers may be `NULL`, initializes non-null `out_*` to `NULL`/zero
  on entry, writes outputs only on `KAGARI_OK`, and leaves `*out_err` non-null
  on any non-`KAGARI_OK` status (when `out_err != NULL`).
- **Builder consumption:** Because Rust's `EngineBuilder` methods consume `self`,
  CAPI stores `Option<EngineBuilder>` inside `KagariEngineBuilder*`. Failed
  configuration steps report an error while leaving the builder either intact
  (for invalid arguments) or transitioned to an empty/consumed state that only
  accepts `kagari_engine_builder_free` (never double-freeing). `build` always
  consumes the builder handle.
- **Runtime exclusivity & poisoning:** `KagariRuntime*` maintains an atomic/cell
  active-call guard checked **before** constructing `&mut Runtime`. Any
  reentrant call through a saved `KagariRuntime*` while a call is active
  returns `KAGARI_ERR_INVALID_STATE` rather than causing Rust `&mut` aliasing
  UB. If a Rust panic is caught inside an active actor call, the runtime enters
  a sticky `poisoned` state; subsequent calls return `KAGARI_ERR_PANIC` and
  only `kagari_runtime_free` is permitted.

### 3.2 Opaque Handles and Thread-Safety Contract

| Handle | Underlying Rust Representation | Thread Safety | Ownership / Destruction |
| --- | --- | --- | --- |
| `KagariEngineBuilder*` | `Option<EngineBuilder>` | Single owner (`!Sync`) | Consumed by `kagari_engine_build`, or freed by `kagari_engine_builder_free` |
| `KagariEngine*` | `Engine` (`Arc`) | **`Send + Sync`** | Ref-counted; `kagari_engine_clone` / `kagari_engine_free` |
| `KagariSharedProgram*` | SDK `Program` | **`Send + Sync`** | Shared across actors; `kagari_program_clone` / `kagari_program_free` |
| `KagariPreparedUpdate*` | `PreparedUpdate` | Single owner | Consumed once by `kagari_program_publish` (even on conflict); abandoned drafts freed via `kagari_prepared_update_free` |
| `KagariRuntime*` | Exclusive actor wrapper (`Runtime` + `actor_id` + handle table + exclusivity/poison flags) | **`Send`, NOT `Sync`** | One mutable owner at a time; `kagari_runtime_free` |
| `KagariFunc*` | Bound sync / async / scoped handle + inspected signature | **`Send + Sync`** | Reusable across actors of the same `Program`; `kagari_func_free` |
| `KagariRoot` | `struct { uint64_t actor_id; uint32_t slot; uint32_t generation; }` (16-byte value handle) | Lease transferable; **access actor-local** | Validated against owning `KagariRuntime*` (`actor_id`, `slot`, non-wrapping `generation`) plus SDK lease checks; `kagari_root_drop(rt, root)` |
| `KagariCallbackRoot` | Same 16-byte validated handle referencing a `CallbackRoot` lease | Lease transferable; **access actor-local** | Retained script closure/function value; `kagari_root_drop(rt, cb)` |
| `KagariCancel*` | `kagari::advanced::CancellationToken` | **`Send + Sync`** | `kagari_cancel_new` / `clone` / `trigger` / `is_cancelled` / `free` |
| `KagariCompleter*` | Ref-counted one-shot completion handle (`Arc<CompleterState>`) | **`Send + Sync`** | `kagari_completer_retain` / `release`; `resolve_*` / `reject` / `cancel` do not free the pointer while other holders exist |
| `KagariTask*` | Dynamic task wrapper | **Actor-local (`!Send`)** | Owned by submitting `KagariRuntime*`; `kagari_task_cancel` / `poll` / `take_result` / `free` |
| `KagariError*` | Owned diagnostic record | **`Send + Sync`** | Read-only accessors (`kind`, `code`, `message`, `backtrace`); `kagari_error_free` |

### 3.3 Status Codes, Errors, and Allocator Isolation

```c
typedef enum KagariStatus {
    KAGARI_OK = 0,
    KAGARI_ERR_INVALID_ARGUMENT = 1,
    KAGARI_ERR_INVALID_STATE = 2,      // Active reentry on Runtime*, poisoned runtime, stale/foreign handle
    KAGARI_ERR_CONFIG = 3,             // Builder/profile/limit configuration error
    KAGARI_ERR_COMPILE = 4,
    KAGARI_ERR_VERIFY = 5,
    KAGARI_ERR_LINK = 6,
    KAGARI_ERR_BIND = 7,               // Path, target kind, signature, or host binding mismatch
    KAGARI_ERR_RELOAD_CONFLICT = 8,    // Incompatible update, stale/foreign draft, unauthorized owner
    KAGARI_ERR_RUNTIME_FAULT = 9,      // Script trap, bounds, overflow, stack/heap limit
    KAGARI_ERR_CANCELLED = 10,
    KAGARI_ERR_HOST_CALLBACK = 11,
    KAGARI_ERR_UNSUPPORTED = 12,       // Disabled Cargo feature or unsupported carrier/mode
    KAGARI_ERR_PANIC = 255
} KagariStatus;

typedef struct KagariSlice {
    const uint8_t* ptr;
    size_t len;
} KagariSlice;

// Opaque owned byte buffer; callers read via `kagari_bytes_slice` and never mutate allocator metadata.
typedef struct KagariBytes KagariBytes;

KagariSlice kagari_bytes_slice(const KagariBytes* bytes);
void kagari_bytes_free(KagariBytes* bytes);

void kagari_error_free(KagariError* err);
uint32_t kagari_error_kind(const KagariError* err);
KagariSlice kagari_error_code(const KagariError* err);      // Optional diagnostic code (empty if none)
KagariSlice kagari_error_message(const KagariError* err);
KagariSlice kagari_error_backtrace(const KagariError* err); // Empty unless captured/available
```

- All strings and binary payloads cross FFI as explicit `(ptr, len)` slices.
  `KagariBytes` is an opaque handle so foreign callers cannot tamper with Rust
  `Vec` capacity/pointer metadata before calling `kagari_bytes_free`.
- `KagariError` mirrors `crates/kagari/src/failure.rs::Error` and
  `ExecutionError` metadata (`kind`, `code`, `location`, `conversion_stage`).
  Full synchronous backtraces are not guaranteed on every failure unless
  explicitly captured (e.g., via `NativeCtx::capture_backtrace`).

### 3.4 Core Lifecycle API Sketch (Aligned to Shipped `crates/kagari`)

```c
// Lossless module identity for patch owner authorization
// (`package_id` is opaque; `segment_count == 0` denotes the package root;
// concatenated segment UTF-8 bytes <= 65,535; segment count validated per target contract).
typedef struct KagariModuleIdentity {
    KagariSlice package_id;
    const KagariSlice* segments;
    size_t segment_count;
} KagariModuleIdentity;

// JIT mode values matching `JitMode` (`KAGARI_JIT_OFF = 0`, `EAGER = 1`, `TIERED = 2`)
KagariEngineBuilder* kagari_engine_builder_new(void);
void kagari_engine_builder_free(KagariEngineBuilder* b);
KagariStatus kagari_engine_builder_set_jit(KagariEngineBuilder* b, uint32_t jit_mode, KagariError** out_err);
KagariStatus kagari_engine_builder_enable_std(KagariEngineBuilder* b, uint32_t std_mask, KagariError** out_err);
KagariStatus kagari_engine_builder_set_limits(KagariEngineBuilder* b, const KagariRuntimeLimits* limits, KagariError** out_err);
KagariStatus kagari_engine_builder_require_patch_support(KagariEngineBuilder* b, bool required, KagariError** out_err);
KagariStatus kagari_engine_builder_add_module(KagariEngineBuilder* b, KagariModuleBuilder* module, KagariError** out_err);
KagariStatus kagari_engine_build(KagariEngineBuilder* b, KagariEngine** out_engine, KagariError** out_err);

// Cancellation token lifecycle
KagariCancel* kagari_cancel_new(void);
KagariCancel* kagari_cancel_clone(const KagariCancel* cancel);
void kagari_cancel_trigger(const KagariCancel* cancel);
bool kagari_cancel_is_cancelled(const KagariCancel* cancel);
void kagari_cancel_free(KagariCancel* cancel);

// Export declarations to `<dir>` (e.g. `.kagari-host/declarations`; requires `source` feature)
KagariStatus kagari_engine_export_declarations(
    const KagariEngine* engine,
    KagariSlice declarations_dir,
    KagariError** out_err
);

// Loading & compilation (`source` APIs return KAGARI_ERR_UNSUPPORTED when `source` is disabled)
// - `load_bytes` -> `Engine::load_bytes_with_cancel`
// - `load_package` -> `Engine::load_with_cancel(ArtifactInput::bytes(root).with_dependencies(...), cancel)`
// - `compile_source` -> `Engine::compile_with_cancel` (fixed virtual root `memory:///main.kgr`)
// - `compile_file` -> `Engine::compile_file_with_cancel`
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

// Hot reload & predecessor query
// - `reload_source` -> `Program::reload_source_with_cancel` (reuses committed source identity)
KagariStatus kagari_program_patch_predecessor(
    const KagariSharedProgram* program,
    KagariBytes** out_predecessor,
    KagariError** out_err
);
KagariStatus kagari_program_reload_source(
    const KagariSharedProgram* program,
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

// Binding, optional hook probing & signature inspection
// `call_kind`: KAGARI_CALL_SYNC = 0, KAGARI_CALL_ASYNC = 1, KAGARI_CALL_SCOPED = 2
// `expected_sig` may be NULL for dynamic bind or non-NULL for checked bind.
// `try_bind_func` sets `*out_func = NULL` with KAGARI_OK only when the path is absent;
// signature/kind/host mismatches still return KAGARI_ERR_BIND.
KagariStatus kagari_program_bind_func(
    const KagariSharedProgram* program,
    KagariSlice path,
    uint32_t call_kind,
    const KagariSignatureDesc* expected_sig,
    KagariFunc** out_func,
    KagariError** out_err
);
KagariStatus kagari_program_try_bind_func(
    const KagariSharedProgram* program,
    KagariSlice path,
    uint32_t call_kind,
    const KagariSignatureDesc* expected_sig,
    KagariFunc** out_func,
    KagariError** out_err
);
size_t kagari_func_param_count(const KagariFunc* func);
uint32_t kagari_func_param_type(const KagariFunc* func, size_t index);
uint32_t kagari_func_return_type(const KagariFunc* func);
void kagari_func_free(KagariFunc* func);

// Actor creation (`ForeignActorData` container is installed at construction via `actor_with_data`)
KagariRuntime* kagari_program_create_runtime(
    const KagariSharedProgram* program,
    const KagariRuntimeLimits* optional_limits,
    bool fixed_revision,
    void* optional_actor_data,
    KagariDropFn drop_actor_data
);
// Replace actor data outside active calls/borrows; drops previous data immediately.
KagariStatus kagari_runtime_set_actor_data(
    KagariRuntime* rt,
    void* actor_data,
    KagariDropFn drop_actor_data,
    KagariError** out_err
);
void kagari_runtime_free(KagariRuntime* rt);

// Synchronous execution & entrypoints
// `run_entry` populates `out_ret` with the `EntryValue` and sets `out_script_err`
// when `main` completes normally with a script `Result::Err` value.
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
    KagariVal* out_ret,
    bool* out_is_script_err,
    KagariError** out_err
);
```

### Installation versus patch publication

Follow [Rust installation](../../spec/embedding-api.md#artifact-api) and
[patch publication](../../spec/embedding-api.md#incremental-update-target).
A complete application or package starts a **new** installation; supply
required companion packages via `kagari_engine_load_package`. An application
(`.kapp`) cannot carry custom Host requirements. Check patch support via
`kagari_engine_builder_require_patch_support` when the foreign caller requires
live updates.

`KagariModuleIdentity` carries exact module identities authorized by Host
policy (`package_id` is opaque—never split on `::`—and `segment_count == 0`
represents the package root). Validate segment counts, total UTF-8 length
(<= 65,535 bytes), and authorization before conversion. A successful draft owns
its inputs and is bound to one installation and predecessor. Publication
consumes the draft once (including on conflict); failed preparation,
cancellation before commit, and stale or foreign drafts leave the prior
installation intact. Binary commits clear source replay. Cancellation after
commit cannot undo it.

[Transient scripts](transient-scripts.md) remain a separate binding decision.

## 4. Value Transport, Handle Safety, and Numeric Loans

Compare transport mechanisms by actual carrier support and measurement per
language (do not assume fixed cross-language costs before benchmarking):

| Tier | Mechanism | Carrier Support | Best Used For |
| --- | --- | --- | --- |
| **Tier 1: Immediate Scalars** | 24-byte `KagariVal` with a 16-byte payload (`Unit`, 10 numeric widths, `Bool`, `Char`) | **FFI01** | Direct scalar arguments and returns without heap allocation |
| **Tier 2: Validated Actor-Local Roots** | 16-byte `KagariRoot` / `KagariCallbackRoot` (`actor_id`, `slot`, `generation`) backed by real SDK leases | **FFI01** (`String`, `StructRoot`), **FFI02b** (`ArrayRoot`, `HostRoot`, `CallbackRoot`) | Holding live script objects across ticks and passing the same root repeatedly (`f(player, player)`) |
| **Tier 3: Callback-Scoped Numeric Array Loans (`BX01`)** | Checked scoped borrow over fixed numeric `ArrayRoot<T>` (`f32`/`f64`/`i32`/`u8`...) | **FFI02b** | Pixel/audio/physics numeric buffers without element-by-element copying ([bulk exchange scope](../../spec/host-interop.md#bulk-exchange-scope)) |
| **Tier 4: Explicit Binary / Schema Codecs** | Single byte-slice crossing (Protobuf bytes, or a dedicated restricted JSON/MessagePack schema codec) | **FFI02+** (separate codec) | Coarse RPC/config messages without N per-field FFI crossings |

*(Note: per [host-interop.md](../../spec/host-interop.md#bulk-exchange-scope),
`BX01` covers fixed numeric array loans and array-backed packed exchange;
`BX02–04` are closed, and there is no generic arbitrary-record `BX01` or
`root_to_json` codec in the shipped SDK today. Any JSON/MessagePack bridge must
be designed explicitly as a bounded schema codec rather than assumed to exist.)*

```c
// Unit + 10 numeric scalar widths + Bool + Char + validated handle tags
typedef enum KagariValTag {
    KAGARI_VAL_UNIT = 0,
    KAGARI_VAL_BOOL = 1,       // Only 0 or 1 accepted
    KAGARI_VAL_I8 = 2,         // Range-checked; no silent truncation
    KAGARI_VAL_I16 = 3,        // Range-checked
    KAGARI_VAL_I32 = 4,        // Range-checked
    KAGARI_VAL_I64 = 5,
    KAGARI_VAL_U8 = 6,         // Range-checked
    KAGARI_VAL_U16 = 7,        // Range-checked
    KAGARI_VAL_U32 = 8,        // Range-checked
    KAGARI_VAL_U64 = 9,
    KAGARI_VAL_F32 = 10,       // Stored in `as.f32` (exact IEEE bits)
    KAGARI_VAL_F64 = 11,       // Stored in `as.f64` (exact IEEE bits)
    KAGARI_VAL_CHAR = 12,      // Validated Unicode scalar (rejects surrogates / > 0x10FFFF)
    KAGARI_VAL_ROOT = 13,      // Validated KagariRoot (actual kind/type checked in actor table)
    KAGARI_VAL_HOST_OBJ = 14,  // Validated HostRoot (checked against installed schema)
    KAGARI_VAL_CALLBACK = 15,  // Validated CallbackRoot
    KAGARI_VAL_BYTES = 19,     // Borrowed UTF-8 input during async provider startup
} KagariValTag;

typedef struct KagariRoot {
    uint64_t actor_id;
    uint32_t slot;
    uint32_t generation;
} KagariRoot;

typedef struct KagariVal {
    uint32_t tag;              // Validated KagariValTag
    uint32_t reserved;         // Must be 0
    union {
        int64_t i64;
        uint64_t u64;
        float f32;
        double f64;
        KagariRoot root;
        KagariSlice bytes;
    } as;
} KagariVal;
```

### Handle safety and cross-actor isolation

- **Cross-actor collision prevention:** Every `KagariRuntime` receives a unique,
  monotonically increasing `actor_id`. `KagariRoot` carries `(actor_id, slot,
  generation)` where slot reuse increments `generation` without wrapping (exhausted
  slots retire rather than recycling generation 0). Passing Actor A's `(slot 7,
  gen 1)` to Actor B fails deterministically on `actor_id` mismatch.
- **Layered verification:** Each actor's C handle table stores the real SDK
  lease (`StringRoot`, `StructRoot`, `ArrayRoot`, `HostRoot`, `CallbackRoot`)
  plus its carrier kind. `KagariValTag` alone never grants type authority, and
  C-table generation checks supplement—never replace—SDK layout/generation checks
  such as `StructRoot::checked_root`.
- **Ownership & repeated arguments:**
  - Arguments passed to `kagari_runtime_call` are **borrowed** for the call, so
    `f(player, player)` passes the same `KagariRoot` twice without moving it out
    of the table (powered by `FFI00`'s borrowed dynamic call path).
  - Returned roots are freshly allocated entries owned by the caller until
    `kagari_root_drop(rt, root)`. `kagari_root_clone(rt, root, &out_copy, &out_err)`
    creates an independent handle entry.
  - Double-dropping a root or using a handle after `kagari_runtime_free` fails
    cleanly (never UB).
  - `KagariHostFn` borrows argument roots only for the call. Use
    `kagari_ctx_root_retain` to keep one. The [callback capture check](../../spec/embedding-api.md#retained-script-callbacks)
    runs **before first delivery** to Rust or C, not on retain or clone. For a
    `CallbackRoot` or `DynamicCallbackRoot` passed to a synchronous provider or
    returned by a dynamic Script call, reject any scoped proxy reachable from
    the captures, even if the host never retains the callback. Revoked durable
    proxies may remain captured but cannot be used.
- **Callback-scoped array loans (`FFI02b`):** Prefer a callback-scoped API
  `kagari_array_with_slice(rt, root, kind, writable, visitor_fn, userdata, &out_err)`
  so Rust's borrow guard bounds the slice strictly inside the visitor. If a
  split `borrow`/`release` handle is later added for foreign `Span`/buffer
  ergonomics, the actor wrapper must lock out execution, GC, reload adoption,
  runtime destruction, and conflicting borrows (including zero-length array
  aliasing per `crates/kagari/src/module/tests/array_loans.rs`) until release.

## 5. Dynamic Providers, `CHostObject`, and Reentry (`FFI02a`–`FFI02b`)

### 5.1 Structured Dynamic Provider Registration (`FFI02a`)

`ModuleBuilder` currently derives signatures from Rust generic types
(`IntoCallback`), and `HostPackage::install` expects trusted `ExecutableModule`
records. Neither accepts arbitrary C signature strings, and runtime-only builds
must not pull in the source parser to register host functions.

Therefore `FFI02a` adds a **structured dynamic registration API in `crates/kagari`**:

- Foreign hosts construct typed descriptors (`KagariTypeDesc`,
  `KagariFnDesc`, `KagariHostTypeDesc`, `KagariFieldDesc`, access/effect
  policies) via `KagariModuleBuilder*`, usable in **both** `source` and
  source-free runtime-only builds.
- Optional string-signature convenience helpers (`kagari_module_add_fn_decl`)
  are gated behind the `source` feature and lower into the exact same validated
  descriptors.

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
```

- **Provider lifetime (`drop_userdata`):** Attach `drop_userdata` to an
  internal `Arc` owned by the installed provider, **not** directly to the outer
  `KagariEngine*` handle. Dropping `KagariEngine*` while a `Program`, `Runtime`,
  or retained pre-reload closure still references that provider keeps `userdata`
  alive until the last provider owner drops.
- **Reentry & sticky failures:**
  - Inside `KagariHostFn`, use `KagariNativeCtx*` exclusively (`kagari_ctx_actor_data`,
    `kagari_ctx_call_callback`, `kagari_ctx_string_new`, `kagari_ctx_is_cancelled`).
    `ctx` must never be saved across callbacks, threads, or suspensions.
  - Reentry is rejected while holding an `ActorData`, Host payload, or numeric
    array borrow.
  - Returning `KAGARI_OK` from a C callback **cannot swallow** sticky terminal
    failures (cancellation, stack exhaustion, allocation failure, resource
    limits) observed during nested execution, matching `NativeCtx::call_callback`
    and `crates/kagari/tests/callbacks/reentry.rs`.

### 5.2 Foreign Host Objects (`CHostObject`, `FFI02b`)

`HostBindings` indexes SDK schemas by Rust `TypeId`, so a single generic
`CHostObject` Rust struct with arbitrary integer `type_tag`s cannot represent
multiple distinct SDK `HostType`s without a dynamic schema path in `crates/kagari`.

The dynamic Host registration contract must enforce all six invariants from
[host-interop.md](../../spec/host-interop.md):

1. **Installation-bound nominal identity:** Registering a foreign Host type
   returns an opaque installation-bound `KagariHostTypeId` paired with its
   exact `DefinitionId`, `HostSchema`, and declared access rights. A raw foreign
   integer never grants type authority.
2. **Explicit `Send` safety contract:** Storing a foreign pointer in durable
   actor storage requires the host to guarantee the payload and destructor are
   safe to move between threads when the `Runtime` moves. Main-thread-affine
   objects (such as Unity `GameObject`s) should be represented by integer IDs or
   service handles rather than raw owning pointers.
3. **Durable registration lifecycle:** Expose explicit `kagari_runtime_register_host`,
   `kagari_runtime_root_host`, and `kagari_runtime_remove_host` operations.
   Dropping a `KagariRoot` proxy never revokes the underlying registration;
   removal revokes access through every alias. Before [direct export](../../spec/host-interop.md#external-host-access-and-scope)
   to C, check the owning actor, exact schema, live durable generation and absence
   of reservations in constant time. Preserve readonly restrictions. Exporting an
   opaque container does not validate its descendants.
4. **Scoped borrow lifecycle:** `kagari_runtime_call_scoped` lends a temporary
   foreign pointer for one synchronous call only, without an owning destructor.
   Script may store the proxy in fields, closures or Futures. Storage, capture,
   parking and resumption do not walk the graph for Host authority. The loan
   cannot suspend; after scope exit the proxy remains traceable but unusable.
5. **Two-phase field writes:** Follow
   [host field reads and writes](../../spec/host-interop.md#host-field-reads-and-writes):
   field write callbacks split into a fallible/cancellable `prepare` phase
   (converting and validating the value before unique borrow) and an infallible,
   non-reentrant `commit` phase after receiver revalidation.
6. **Clean shutdown:** Actor teardown runs remaining durable destructors once
   with reentry excluded and catches any Rust-side unwinds.

## 6. Cross-Language Async and Cancellation Model (`FFI02c`)

Align `kagari-capi` strictly to the shipped Runtime async driver
(`crates/kagari-runtime/src/vm/driver.rs`, `api/runtime/completion.rs`):

```mermaid
sequenceDiagram
    participant Host as Host Thread (C++/C#/Go/Java)
    participant RT as KagariRuntime (Actor)
    participant IO as Host Async Pool (Goroutine / Task / CompletableFuture)

    Host->>RT: kagari_runtime_submit(rt, async_fn, args, admit_cancel, &task)
    Host->>RT: kagari_runtime_set_waker(rt, wake_cb, actor_ud, drop_ud) [one-shot]
    Host->>RT: kagari_runtime_drive_ready(rt, &status)
    RT->>Host: KagariAsyncHostFn(userdata, args, producer_cancel, completer)
    Host->>IO: Start RPC / DB query (retains completer)
    RT-->>Host: KAGARI_DRIVE_WAITING (or RUNNABLE -> drive again)
    IO->>RT: kagari_completer_resolve_val(completer, val, &outcome) [any thread]
    RT-->>Host: wake_cb(actor_ud) [one-shot notification]
    Host->>RT: kagari_runtime_drive_ready(rt, &status) [on actor thread]
    Host->>RT: kagari_task_poll(rt, task, &ready) / kagari_task_take_result(...)
```

```c
typedef enum KagariDriveStatus {
    KAGARI_DRIVE_IDLE = 0,
    KAGARI_DRIVE_RUNNABLE = 1,   // More ready work remains; host should continue driving
    KAGARI_DRIVE_WAITING = 2,    // Parked on external completions; re-arm one-shot waker before sleeping
} KagariDriveStatus;

typedef enum KagariCompleteOutcome {
    KAGARI_COMPLETE_ACCEPTED = 0,
    KAGARI_COMPLETE_ALREADY_COMPLETED = 1,
    KAGARI_COMPLETE_RETIRED = 2, // Task cancelled or actor shut down
} KagariCompleteOutcome;

typedef void (*KagariWakeFn)(void* actor_userdata);

// Matches `ModuleBuilder::pending_func`: receives owned arguments, a producer
// cancellation token, and a ref-counted thread-safe completer (no long-lived VM ctx).
typedef KagariStatus (*KagariAsyncHostFn)(
    void* userdata,
    const KagariVal* args,
    size_t argc,
    const KagariCancel* producer_cancel,
    KagariCompleter* completer,
    KagariError** out_err
);

// One-shot waker registration: re-arm before sleeping and check readiness after arming.
// `drop_actor_userdata` runs only after any in-flight wake notification has finished.
KagariStatus kagari_runtime_set_waker(
    KagariRuntime* rt,
    KagariWakeFn wake_cb,
    void* actor_userdata,
    KagariDropFn drop_actor_userdata,
    KagariError** out_err
);

// `admit_cancel` governs factory creation and admission only; cancel a running
// task via `kagari_task_cancel(rt, task)`.
KagariStatus kagari_runtime_submit(
    KagariRuntime* rt,
    const KagariFunc* async_func,
    const KagariVal* args,
    size_t argc,
    const KagariCancel* admit_cancel,
    KagariTask** out_task,
    KagariError** out_err
);
KagariStatus kagari_runtime_drive_ready(
    KagariRuntime* rt,
    uint32_t* out_status,         // KagariDriveStatus
    KagariError** out_err
);

// Per-task lifecycle (poll/take independently; other tasks may remain Waiting)
KagariStatus kagari_task_poll(KagariRuntime* rt, const KagariTask* task, bool* out_ready, KagariError** out_err);
KagariStatus kagari_task_take_result(KagariRuntime* rt, KagariTask* task, KagariVal* out_ret, KagariError** out_err);
KagariStatus kagari_task_cancel(KagariRuntime* rt, KagariTask* task, KagariError** out_err);
void kagari_task_free(KagariRuntime* rt, KagariTask* task);

// Ref-counted, race-safe one-shot completion (accepts only detached thread-safe payloads—never KagariRoot)
KagariCompleter* kagari_completer_retain(const KagariCompleter* completer);
void kagari_completer_release(KagariCompleter* completer);
KagariStatus kagari_completer_resolve_val(KagariCompleter* completer, KagariVal val, uint32_t* out_outcome, KagariError** out_err);
KagariStatus kagari_completer_resolve_bytes(KagariCompleter* completer, KagariSlice bytes, uint32_t* out_outcome, KagariError** out_err);
KagariStatus kagari_completer_reject(KagariCompleter* completer, KagariSlice message, uint32_t* out_outcome, KagariError** out_err);
KagariStatus kagari_completer_cancel(KagariCompleter* completer, uint32_t* out_outcome, KagariError** out_err);
```

- **Eliminating completion/cancellation UAF:** Because `KagariCompleter*` is
  reference-counted (`retain`/`release`), an RPC thread and a cancellation
  watchdog can race on `resolve_*` vs `cancel` safely: the underlying atomic
  one-shot state arbitrates who wins (`ACCEPTED` vs `ALREADY_COMPLETED` /
  `RETIRED`) without either thread freeing the handle underneath the other.
- **Host result readback:** `kagari_task_take_result` consumes a terminal
  outcome through the owning actor. [Dynamic reads](../../spec/embedding-api.md#dynamic-async-embedding)
  revalidate Host transfer authority on every `read_dynamic_task`, just as
  `read_outcome` does for SDK `HostRoot<T>`. Completion alone grants no access.
- **No actor-local roots across threads:** `kagari_completer_resolve_*` accepts
  only thread-safe detached payloads (scalars or copied byte/UTF-8 slices),
  never `KagariRoot`.

## 7. Priority Language Binding Blueprints

C ABI bindings use a thin idiomatic wrapper over generated raw bindings
(`cbindgen`, `csbindgen`, `cgo`, `jextract`). Direct Rust bindings (`PyO3`,
`napi-rs`) sit directly on `crates/kagari` and its dynamic SDK layer. Every
binding must catch all host exceptions/panics at callback boundaries and never
unwind across the native ABI.

### 7.1 C and C++ (`bindings/cpp/`, `FFI03`)

- **C11:** Consume `include/kagari.h` and link `libkagari` (`cdylib` or
  `staticlib`) directly.
- **C++20 (`include/kagari.hpp`, header-only):**
  - Provide a C++20-compatible `kagari::Result<T>` (opting into `std::expected`
    only when `__cpp_lib_expected` is available under C++23).
  - Move-only RAII handles (`Engine`, `SharedProgram`, `Runtime`, `Root`,
    `CallbackRoot`, `CancelToken`); tie `Root` helpers explicitly to their
    owning `Runtime&` so handles cannot outlive the actor silently.
  - **Template lambda deduction + explicit escape hatch:** Non-generic lambdas
    deduce scalar/string descriptors automatically; generic lambdas, overloaded
    callables, and reference/view parameters use an explicit descriptor overload.
  - **Coroutines:** `kagari::TaskAwaiter` awaits a script `KagariTask*` driven
    by the actor executor; reverse async host callbacks receive a ref-counted
    `kagari::Completer<T>` wrapper.

```cpp
#include <kagari.hpp>

auto engine = kagari::EngineBuilder{}
    .set_jit(kagari::JitMode::Eager)
    .enable_std(kagari::Std::All)
    .add_module("game::host", [](kagari::ModuleBuilder& m) {
        m.add_fn("log_damage", [](int64_t uid, int32_t dmg) {
            spdlog::info("uid={} dmg={}", uid, dmg);
        });
        m.add_async_fn("fetch_price",
            [](int32_t id, kagari::CancelView cancel, kagari::Completer<int32_t> done) {
                rpc_pool.fetch_price(id, [d = std::move(done)](int32_t price) mutable {
                    d.resolve(price);
                });
            });
    })
    .build().value();

engine.export_declarations(".kagari-host/declarations").value();

auto program = engine.load_bytes(package_bytes).value();
auto on_tick = program.try_bind<int32_t(kagari::Root&, double)>("game::on_tick").value();
auto buy_item = program.bind_async<std::vector<uint8_t>(std::span<const uint8_t>)>("game::buy_item").value();

auto actor = program.create_runtime(&player_session);
auto cancel = kagari::CancelToken::with_timeout(50ms);

if (on_tick) {
    auto hp = actor.call(*on_tick, player_root, 0.016, cancel).value();
}
auto reply = co_await actor.call_async(buy_item, proto_bytes, cancel);

program.apply_patch(patch_bytes, writable_owners).value();
```

### 7.2 C# / .NET 8+ and Unity (`bindings/dotnet/`, `FFI04`)

- **Binding generation:** Use **`csbindgen`** to generate `NativeMethods.g.cs`
  from `crates/kagari-capi`.
- **Roslyn Source Generator (`Kagari.Generators`):** Annotate C# classes with
  `[KagariModule("game::host")]` and `[KagariFn]` / `[KagariAsyncFn]`. For
  instance methods, the generator emits **static** `[UnmanagedCallersOnly]`
  (blittable-only parameters) or Unity `[MonoPInvokeCallback]` trampolines that
  recover the target instance via `GCHandle.FromIntPtr(userdata)` and catch all
  managed exceptions into `KagariError`.
- **Finalizer & span safety:**
  - `KagariRoot` must **not** call into a non-`Sync` `KagariRuntime*` from a
    .NET GC finalizer thread. Prefer explicit `Dispose()` on the actor thread,
    with finalizers enqueueing orphaned handles into a thread-safe deferred
    drain queue emptied on the actor's next call/dispose.
  - Numeric array spans (`ReadOnlySpan<float>` / `Span<float>`) are exposed via
    callback-scoped visitors so they cannot cross `await` boundaries.
- **Verification target:** Explicitly verify Unity IL2CPP AOT compilation,
  managed code stripping, and .NET NativeAOT publishing in CI before claiming
  support.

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
    .SetJit(KagariJitMode.Eager)
    .EnableStd(KagariStd.All)
    .AddModule(new GameHost()) // Source-generated static trampolines
    .Build();

engine.ExportDeclarations(".kagari-host/declarations");

using var program = engine.LoadBytes(packageBytes);
using var onTick = program.TryBind<KagariRoot, double, int>("game::on_tick");
using var buyItem = program.BindAsync<ReadOnlyMemory<byte>, byte[]>("game::buy_item");

using var actor = program.CreateRuntime(actorData: playerSession);
using var cts = new CancellationTokenSource(TimeSpan.FromMilliseconds(50));

int hp = onTick is not null ? actor.Call(onTick, playerRoot, 0.016, cts.Token) : 0;
byte[] reply = await actor.CallAsync(buyItem, protoBytes, cts.Token);

program.ApplyPatch(patchBytes, writableOwners);
```

### 7.3 Python (`bindings/python/`, direct `PyO3` + `maturin`, `FFI05`)

- **Direct Rust SDK binding:** Built over `crates/kagari` + its dynamic SDK
  layer via `PyO3` and packaged with `maturin`. Note that full Stable ABI
  (`abi3`) Buffer Protocol slots require **Python 3.11+** (build per-version
  wheels if supporting Python 3.10 with buffer views).
- **Explicit numeric width typing:** Because Python `int` does not distinguish
  `i32`, `i64`, and `u64`, decorators use explicit width annotations
  (`kagari.I32`, `kagari.I64`, `kagari.U64`, `kagari.F32`, or `Annotated[int, ...]`)
  and bind dataclasses to explicit schemas rather than guessing widths.
- **GIL, buffers, and `asyncio`:**
  - Release the GIL (`py.allow_threads`) during script calls and `drive_ready()`.
  - Because NumPy views sliced from a `memoryview` can outlive a `with` block,
    tie underlying array loan lifetime to the actual Python buffer release
    (`bf_releasebuffer`) and reject actor re-entry while any view stays alive
    (or offer explicit copy helpers as the safe default).
  - Bridge one-shot actor wakers into `asyncio` via `loop.call_soon_threadsafe`.

```python
import asyncio
import kagari
from kagari import I32, I64

builder = kagari.EngineBuilder(jit="eager", std="all")

@builder.module("game::host")
class GameHost:
    @kagari.fn
    def log_damage(self, uid: I64, dmg: I32) -> None:
        print(f"uid={uid} dmg={dmg}")

    @kagari.async_fn
    async def fetch_price(self, item_id: I32) -> I32:
        return await rpc_client.fetch_price(item_id)

engine = builder.build()
engine.export_declarations(".kagari-host/declarations")

program = engine.compile_file("scripts/rules.kgr")
on_tick = program.try_bind("game::on_tick", params=(kagari.Root, kagari.F64), ret=I32)
buy_item = program.bind_async("game::buy_item", params=(bytes,), ret=bytes)

with program.create_runtime() as actor:
    if on_tick is not None:
        hp = actor.call(on_tick, player_root, 0.016, timeout_ms=50)
    reply = asyncio.run(actor.call_async(buy_item, proto_bytes, timeout_ms=50))
```

### 7.4 TypeScript / Node.js / Bun (`bindings/node/`, direct `napi-rs`, `FFI06`)

- **Direct Rust SDK binding:** Built over `crates/kagari` using `napi-rs`,
  generating `.d.ts` definitions and shipping per-platform prebuilt packages.
- **Runtime types, event loop, and buffers:**
  - TypeScript types erase at runtime, so host registration accepts explicit
    descriptor objects (`kagari.T.i64`, `kagari.T.i32`, etc.) or build-time
    generated descriptors. Map `i64`/`u64` to JS `bigint`.
  - Long-running synchronous scripts must not run on the JS main event-loop
    thread (otherwise `AbortSignal.timeout` timers cannot fire); expose an
    off-thread worker call mode for untrusted/bounded sync ticks alongside
    async `Promise` execution.
  - Handle `ThreadsafeFunction` queue-full, environment-shutdown, and wake
    coalescing explicitly; copy `TypedArray` slices by default to prevent
    escaped JS views from holding actor heap loans indefinitely.

```ts
import { EngineBuilder, T } from "kagari";

const engine = new EngineBuilder({ jit: "eager", std: "all" })
  .addModule("game::host", (m) => {
    m.addFn("log_damage", { params: [T.i64, T.i32], ret: T.unit }, (uid: bigint, dmg: number) => {
      console.log(`uid=${uid} dmg=${dmg}`);
    });
    m.addAsyncFn("fetch_price", { params: [T.i32], ret: T.i32 }, async (id: number) => {
      return await rpcClient.fetchPrice(id);
    });
  })
  .build();

engine.exportDeclarations(".kagari-host/declarations");

const program = engine.loadBytes(packageBytes);
const onTick = program.tryBind("game::on_tick", { params: [T.root, T.f64], ret: T.i32 });
const buyItem = program.bindAsync("game::buy_item", { params: [T.bytes], ret: T.bytes });

using actor = program.createRuntime();
const signal = AbortSignal.timeout(50);

const hp = onTick ? await actor.callOffThread(onTick, [playerRoot, 0.016], { signal }) : 0;
const reply: Uint8Array = await actor.callAsync(buyItem, [protoBytes], { signal });
```

### 7.5 Go (`bindings/go/`, `FFI07`)

- **Transport:** Primary package uses **`cgo`** against `include/kagari.h` +
  `libkagari` (with optional `purego` evaluated separately later).
- The C Host callbacks receive a receiver but no member userdata. Go uses
  indexed trampolines for up to 256 fields and 256 methods per Host type;
  registrations beyond that limit fail before installation.
- **Handle, cancellation, and waker safety:**
  - `cgo.Handle` is an integer (`uintptr`), **never** cast directly to a Go
    `unsafe.Pointer` for long-term storage; store it in a C-allocated
    userdata box or `uintptr_t` slot and free via `drop_userdata`.
  - Synchronize `context.Context` cancellation-watcher teardown with
    `kagari_cancel_free` before returning so the watcher never triggers a freed
    cancel handle.
  - Because `Runtime` is `Send`, Go does not need `runtime.LockOSThread()`,
    only single-goroutine ownership per actor.
  - Pair the one-shot `wake_cb` with a buffered `wakeCh` (cap 1) plus
    re-arming + readiness re-check so wake notifications are never lost.
  - Prefer coarse-grained script ticks over fine-grained per-field `cgo`
    roundtrips; measure overhead on representative workloads before choosing
    abstraction boundaries.

### 7.6 Java (`bindings/java/`, JDK 22+ FFM / Panama, `FFI08a`)

- **Binding generation:** `bindings/java/header.gradle` generates pure-Java
  `MemorySegment` / `MethodHandle` downcalls from `include/kagari.h` (zero JNI).
  `jextract` is an optional independent cross-check.
  `kagari-java` also serves as the `jvmMain` transport layer for
  Kotlin Multiplatform (`FFI08b`).
- **Arena, upcall, and executor rules:**
  - Do **not** use `Arena.ofConfined()` for actors scheduled on migratory
    executors (such as ForkJoinPool or Virtual Threads); use `Arena.ofShared()`
    (with explicit single-actor synchronization) or pin the actor to a
    dedicated single-threaded executor.
  - Tie `Linker.nativeLinker().upcallStub(...)` `Arena` lifetimes to the
    installed provider (via `drop_userdata`), not merely the `Engine` handle.
  - Do **not** pass `MemorySegment.ofArray(...)` heap segments directly to
    ordinary native-pointer downcalls (critical downcalls allowing heap
    segments prohibit upcalls and long execution); copy into off-heap arena
    buffers or use direct `ByteBuffer` segments.
  - Never call `CompletableFuture.join()` on the same actor executor thread
    responsible for driving `runtime.driveReady()`, or the actor will deadlock.

### 7.7 Kotlin Multiplatform — JVM, Android, and iOS/Desktop Native (`bindings/kotlin/`, `FFI08b`)

`kagari-kotlin` exposes one idiomatic Kotlin API in `commonMain` backed by
three platform transports that all consume the exact 89-function C11 ABI in
[include/kagari.h](../../../crates/kagari-capi/include/kagari.h):

#### Shared `commonMain` API (`kagari-kotlin`)

- **Deterministic ownership (`AutoCloseable`):** Wrap `KagariEngine`,
  `KagariProgram`, `KagariRuntime`, `KagariFunc`, `KagariHostType`,
  `KagariRegisteredHost`, `KagariRoot`, `KagariCallbackRoot`, and `KagariTask`
  as `AutoCloseable` resources for idiomatic `.use { ... }` scoping.
- **Idiomatic DSL & exact typing:**
  - Builder DSL (`KagariEngine.build { ... }`) for `jit`, `std`, limits,
    `requirePatchSupport`, and dynamic `module("...") { fn(...); pendingFn(...); hostType(...) }`
    declarations (lowering directly into `KagariFnDesc`, `KagariHostTypeDesc`,
    `KagariFieldDesc`, and `KagariHostMethodDesc`).
  - `inline fun <reified ...>` typed binding helpers, nullable `tryBind(...)`
    returning `KagariFunc?` (rather than `Optional`), and exact unsigned integer
    carriers (`UByte` -> `u8`, `UShort` -> `u16`, `UInt` -> `u32`, `ULong` -> `u64`).
- **First-class `kotlinx.coroutines` actor driver:**
  - Bind each `KagariRuntime` to a single-lane serialized `CoroutineDispatcher`
    (such as `Dispatchers.Default.limitedParallelism(1)`), guaranteeing
    exclusive actor access across `call`, `driveReady()`, and one-shot
    `kagari_runtime_set_waker` resumes without pinning a dedicated OS thread.
  - Bridge `kagari_runtime_submit` + `KagariTask` + `KagariCompleter` into
    `suspend fun` calls with structured concurrency: coroutine cancellation or
    `withTimeout` invokes `kagari_task_cancel` (or `kagari_cancel_trigger` for
    synchronous calls) and re-drives the actor cleanly before releasing handles.
  - Reverse `pendingFn` handlers launch inside a structured `CoroutineScope`,
    retain the `KagariCompleter` before returning, and resolve via
    `kagari_completer_resolve_val` (scalars/`Unit`) or
    `kagari_completer_resolve_bytes` (UTF-8 `String` replies), catching all
    Kotlin exceptions into `kagari_completer_reject`.

```kotlin
import kagari.*
import kotlinx.coroutines.*
import kotlin.time.Duration.Companion.milliseconds

class PlayerState(var hp: Int)

suspend fun runExample(packageBytes: ByteArray, patchBytes: ByteArray, owners: List<ModuleIdentity>) =
    coroutineScope {
        KagariEngine.build {
            jit = KagariJitMode.Eager // Ignored/Off on iOS interpreter builds
            std = KagariStd.All
            requirePatchSupport = true

            module("game::host") {
                hostType<PlayerState>("Player") {
                    field("hp", KagariType.I32, get = { it.hp }, set = { p, v -> p.hp = v })
                    method("heal", access = HostAccess.Unique, params = listOf(KagariType.I32), ret = KagariType.I32) { p, args ->
                        p.hp += args.i32(0)
                        p.hp
                    }
                }
                fn("log_damage", params = listOf(KagariType.U64, KagariType.I32), ret = KagariType.Unit) { ctx, args ->
                    val uid: ULong = args.u64(0)
                    val dmg: Int = args.i32(1)
                    println("uid=$uid dmg=$dmg")
                }
                pendingFn("fetch_label", params = listOf(KagariType.U32), ret = KagariType.String) { args, cancel, completer ->
                    val itemId: UInt = args.u32(0)
                    launch {
                        completer.completeWith { rpcClient.fetchLabel(itemId, cancel) } // -> resolve_bytes / reject
                    }
                }
            }
        }.use { engine ->
            engine.exportDeclarations(".kagari-host/declarations")

            engine.loadBytes(packageBytes).use { program ->
                val playerHostType = program.bindHostType("game::host::Player")
                val onTick: KagariFunc? = program.tryBind("game::on_tick", params = listOf(KagariType.Struct, KagariType.F64), ret = KagariType.I32)
                val buyItem = program.bindAsync("game::buy_item", params = listOf(KagariType.U32), ret = KagariType.String)

                val actorDispatcher = Dispatchers.Default.limitedParallelism(1)
                program.createRuntime(actorDispatcher).use { actor ->
                    val reg = actor.registerHost(playerHostType, PlayerState(hp = 100))
                    val playerProxy = actor.rootHost(reg)
                    val hpField: Int = actor.getStructField(scriptStructRoot, "hp")

                    // BX01 callback-scoped numeric array visitor (no pointer escapes the lambda)
                    actor.withFloatSlice(weightsRoot, writable = true) { slice ->
                        for (i in 0 until slice.size) slice[i] *= 1.1f
                    }

                    // Retained script callback & optional hook invocation
                    val cbResult: Int = actor.callCallback(onDamageCallback, 42)
                    val hp = onTick?.let { fn -> actor.call<Int>(fn, scriptStructRoot, 0.016) } ?: hpField

                    // Structured cancellation maps withTimeout / Job cancellation to kagari_task_cancel
                    val label: String = withTimeout(50.milliseconds) {
                        actor.callAsync<String>(buyItem, 7u)
                    }

                    actor.removeHost(reg)
                    playerProxy.close()
                    reg.close()
                }

                program.preparePatch(patchBytes, owners).use { draft ->
                    program.publish(draft)
                }
            }
        }
    }
```

#### Three platform transports over `crates/kagari-capi`

- **`jvmMain` (JDK 22+ server/desktop):** Thin Kotlin wrapper delegating to
  `FFI08a` (`kagari-java` FFM) with zero JNI. Supports
  `jit,stdlib,cancellation` (and optional `source` in dev artifacts) with
  per-platform native libraries packaged inside the JAR.
- **`nativeMain` (iOS, macOS, Linux, Windows Native):** Direct Kotlin/Native
  `cinterop` consuming `crates/kagari-capi/include/kagari.h` and statically
  linking `libkagari_capi.a` (distributed on Apple platforms as an
  XCFramework). Box Kotlin objects passed through `userdata` (providers,
  `ActorData`, `CHostObject`, wakers) with `StableRef.create(obj)` and free
  them in `drop_userdata` via `asStableRef<T>().dispose()`. Because iOS
  enforces W^X (no runtime JIT code pages), iOS builds **must** use
  `--no-default-features --features stdlib,cancellation` (interpreter-only,
  source-free).
- **`androidMain` (Android API 24+ / ART):** Android ART does not ship JDK 22
  FFM (`java.lang.foreign`). Provide a thin JNI shim (`crates/kagari-jni` or a
  minimal C11 JNI bridge forwarding strictly to `kagari.h` with zero runtime
  internals) packaged as an Android AAR (`jniLibs/{arm64-v8a,x86_64}`). Default
  to interpreter-only, source-free builds (`--no-default-features --features stdlib,cancellation`)
  to keep APK/AAB size small and comply with mobile W^X policies.
- Native and Android share a 64-bit transport. Like Go, they use indexed
  Host trampolines for up to 256 fields and 256 methods per receiver type.
- **Future `wasmJsMain` (deferred):** Once the Tier 1
  [WebAssembly backend](wasm-backend.md) ships, `kagari-kotlin` can add a
  `wasmJsMain` target over the browser Wasm runtime without changing the
  `commonMain` API.

### 7.8 Dart & Flutter (`bindings/dart/`, `FFI09`)

[The Dart package](../../../bindings/dart/) uses `dart:ffi` directly. Its
header generator and freshness test cover all 89 exports, 61 constants, 11
record layouts and 9 callback signatures. `KagariLibrary.open(path)` selects
an explicit library; otherwise `KAGARI_CAPI_LIB` overrides platform lookup.

```dart
import 'dart:typed_data';
import 'package:kagari/kagari.dart';

Future<int> fetch(Uint8List package, Future<int> Function(int) request) async {
  final integer = KagariSignature([KagariType.i32], KagariType.i32);
  final engine = KagariEngine.build((b) {
    b.module('game', (m) {
      m.pendingFn('request', integer, (args, cancel) => request(args.single as int));
    });
  });
  return engine.useAsync((e) => e.loadBytes(package).useAsync((program) {
    final fn = program.bindAsync('fetch', signature: integer);
    return fn.useAsync((f) => program.createRuntime().useAsync((actor) =>
        actor.callAsync<int>(f, args: [41], timeout: const Duration(seconds: 2))));
  }));
}
```

- Keep an installation and its actors on one Dart isolate. Synchronous
  providers, pending startup, individual Host members and array visitors use
  `NativeCallable.isolateLocal`. Engine disposal alone cannot close callbacks
  still owned by a program or actor. Userdata IDs are not Dart heap pointers.
- `NativeCallable.listener` posts wake and final-release notifications from
  native threads to the isolate. The driver polls tasks independently, drives
  runnable work and re-arms before sleeping. `callAsync` cancellation and its
  `timeout` request task cancellation and drive retirement; wrapping a Future
  in Dart's `Future.timeout` alone does not cancel native work. Pending providers
  copy arguments and retain the endpoint across `await`.
- Use `dispose`, `use` or `useAsync` for deterministic release. Retain borrowed
  callback arguments through `KagariContext.retain`. A `withSlice` BX01 loan
  expires on return or throw: later access raises `StateError`. Only the copy
  from `toTypedList()` can escape. Use `BigInt` or `KagariU64` for unsigned
  values above the signed Dart `int` range; `KagariU64.fromBits` reinterprets
  a signed bit pattern without clipping.
- Flutter mobile deployments use `--no-default-features --features stdlib,cancellation`.
  Package `libkagari_capi.so` for Android. On iOS statically link
  `libkagari_capi.a` and retain/export the C symbols for `DynamicLibrary.process()`.

## 8. Build Profiles, Packaging, and Symbol Hygiene

| Build Artifact | Cargo Features (`kagari-capi`) | Intended Host |
| --- | --- | --- |
| `libkagari-minimal` | `--no-default-features` | Minimal bytecode VM host with no stdlib or compiler |
| `libkagari` (default prod) | `--no-default-features --features jit,stdlib` | Production C++/C#/Go/Java/Kotlin JVM servers loading `.kapp` / `.kbc` |
| `libkagari-interp` (no JIT) | `--no-default-features --features stdlib,cancellation` | iOS (`libkagari_capi.a` in XCFramework for Kotlin/Native & Unity mobile), consoles, restricted W^X environments |
| `kagari-android.aar` (`jniLibs/{arm64-v8a,x86_64}`) | `--no-default-features --features stdlib,cancellation` | Android API 24+ / ART via thin JNI shim forwarding to `kagari.h` |
| Flutter Android `.so` / iOS `.a` | `--no-default-features --features stdlib,cancellation` | Interpreter-only, direct `dart:ffi` on 64-bit mobile targets |
| `libkagari-full` | `--features source,jit,stdlib` | Dev servers, tools, Python/Node wheels, JVM/desktop hosts compiling `.kgr` directly |
| `+ cancellation` | Optional `--features cancellation` | Hosts requiring cooperative loop/call interruption |

- `crates/kagari-capi` has **empty default features** and forwards features
  explicitly to `kagari`. Note that `stdlib` does not automatically include
  every optional service (e.g. `std-log` is configured separately).
- Extend `scripts/check_features.py` to check each distributed profile's
  resolved dependency closure independently (Cargo resolver 3 does not prevent
  all feature unification across normal workspace builds).
- Export **only** `kagari_*` symbols in `cdylib` builds (version script on
  Linux, `.def` / visibility hidden on macOS/Windows), and **separately** test
  `staticlib` link hygiene against host C/C++ binaries (a dynamic-library
  version script does not guarantee static-library symbol isolation).
- Never bundle `libLLVM` into default `libkagari` or foreign SDK packages; any
  optional LLVM AOT/JIT producer stays isolated behind opt-in features.
- Verify `cbindgen`-generated `include/kagari.h` freshness in CI.

## 9. Staged Implementation Plan (`FFI00`–`FFI09`)

| Phase | Scope | Primary Deliverables | Exit Verification |
| --- | --- | --- | --- |
| **FFI00** *(Shipped)* | Public Dynamic SDK Prep (`crates/kagari` & `kagari-runtime`) | Cloneable dynamic root leases (`f(player, player)`), fixed-actor `ActorData`, `EntryValue` dynamic inspection, `try_bind` signature inspection | Shipped Rust SDK tests in `crates/kagari` |
| **FFI01** *(Shipped)* | Core `crates/kagari-capi` + `cbindgen` | Engine/Program/Runtime lifecycle, `load_bytes`/`load_package`, `compile_source`/`compile_file`/`reload_source`, `export_declarations`, `prepare_patch`/`publish`/`patch_predecessor`, `kagari_capabilities`, full `KagariVal`, actor-tagged `KagariRoot`, checked/`try_bind`, `ActorData`, `run_entry`, `KagariCancel`, `KagariError`, `include/kagari.h` | Shipped pure C11 test harness + `scripts/check_capi.py` + `scripts/check_features.py` |
| **FFI02a** *(Shipped)* | Dynamic Provider Registration in Public SDK + CAPI | Descriptor-based dynamic provider registration (works without `source`), provider-lifetime `drop_userdata`, `KagariNativeCtx*` reentry + sticky terminal failure preservation | Shipped C11 + Rust dynamic callback & reentry suites |
| **FFI02b** *(Shipped)* | `CHostObject`, `CallbackRoot` & Callback-Scoped Array Loans | Installation-bound `KagariHostTypeId`, durable `register`/`root`/`remove`, `ScopedFunc` calls, two-phase field prepare/commit, `CallbackRoot` retention/reentry, callback-scoped `BX01` numeric array loans (`kagari_array_with_slice`) | Shipped C11 + Rust durable/scoped host, callback, and array-loan suites |
| **FFI02c** *(Shipped)* | Async Driver & Race-Safe `KagariCompleter` | `KagariDriveStatus` (`Idle`/`Runnable`/`Waiting`), one-shot waker re-arming, `submit` + `Task` (`poll`/`take_result`/`cancel`/`free`), ref-counted `KagariCompleter` (`retain`/`release`/`resolve_*`/`reject`/`cancel`); 89 total C11 exports | Shipped multi-threaded C11 async & completion-race suite |
| **FFI03** *(Implemented)* | C++20 Binding (**T1**) | Header-only `bindings/cpp/include/kagari.hpp` + CMake package (C++20 `Result<T>`, lambda deduction + escape hatch, scoped array visitor, coroutine `TaskAwaiter`) | C++20 test suite under ASan/UBSan: RAII cleanup, deduced + explicit callbacks, custom `HostType`, reload, coroutine awaiter |
| **FFI04** *(Implemented; Unity IL2CPP and stripping pending CI)* | C# / .NET / Unity Binding (**T1**) | `csbindgen` + `bindings/dotnet/Kagari.Net` + Roslyn Source Generator (`Kagari.Generators`) + deferred root-drop queue + NuGet/UPM layout | .NET 8 test suite with generated static trampolines, `GCHandle` leak check, `Task<T>` async RPC, scoped `Span<float>`, NativeAOT + Unity IL2CPP verification |
| **FFI05** *(Implemented)* | Python Binding (**T1**) | `bindings/python/` (`PyO3` + `maturin` wheels), width-annotated decorators, GIL release, buffer-lifetime-safe NumPy views, `asyncio` bridge | `pytest` suite: width checks, GIL-free concurrency, escaped NumPy view safety, `asyncio` timeout cancellation, reload & wheel install smoke test |
| **FFI06** *(Implemented)* | TypeScript / Node.js / Bun Binding (**T1**) | `bindings/node/` (`napi-rs`), `.d.ts`, explicit descriptors, `bigint`, off-thread sync & `Promise`/`AbortSignal`, safe `TypedArray` transfer, `Symbol.dispose` | Node + Bun test suite: async `Promise` callbacks, `AbortSignal.timeout`, TSFN shutdown safety, reload & prebuilt package smoke test |
| **FFI07** *(Implemented)* | Go Binding (**T2**) | `bindings/go/` (`cgo`, C-boxed `cgo.Handle`, synchronized cancel watcher, non-lossy `wakeCh`) | `go test -race` suite: multi-actor goroutine fan-out, handle teardown, `context.WithTimeout` cancellation, goroutine async RPC + Proto bytes |
| **FFI08a** *(Implemented)* | Java Binding (**T2**) | Header-generated `bindings/java/` (`kagari-java`) (JDK 22+ FFM, thread-safe `Arena`, provider-scoped upcall stubs, off-heap buffers, `CompletableFuture`) | JUnit 5 suite: executor thread safety (no `.join()` deadlock), upcall lifetime past `Engine.close()`, async RPC, hot reload across calls |
| **FFI08b** *(Implemented; Apple targets and Android device pending CI)* | Kotlin Multiplatform Binding (**T2**) | `bindings/kotlin/` (`kagari-kotlin`): shared `commonMain` `AutoCloseable` DSL + `kotlinx.coroutines` serialized-dispatcher actor bridge; `jvmMain` over `FFI08a`; `nativeMain` via Kotlin/Native `cinterop` + `StableRef` (`libkagari_capi.a` / iOS XCFramework, interpreter-only); `androidMain` via thin JNI AAR (`jniLibs/{arm64-v8a,x86_64}`) | JVM 22+ coroutine + structured-cancellation (`withTimeout` -> `kagari_task_cancel`) + reload tests; Kotlin/Native `cinterop` host suite (including `StableRef` teardown and `cinterop` header freshness); Android instrumented/Robolectric or ABI smoke verification for the JNI bridge |
| **FFI09** *(Implemented; non-Windows and Flutter device checks pending CI)* | Dart & Flutter Binding (**T2**) | `bindings/dart/` (`package:kagari`), generated `dart:ffi`, isolate-local providers, revocable BX01 slices and one-shot `Future` driver | Full/minimal `dart test`, header sync and Dart native AOT smoke; mobile packaging and device checks in CI |

### Cross-Cutting Negative & Soundness Verification Checklist

- **Memory & allocator safety:** Run C/C++ harness under AddressSanitizer /
  LeakSanitizer verifying zero leaks across `KagariBytes`, `KagariError`,
  `KagariRoot`, `CHostObject`, provider `drop_userdata` (including after
  `Engine` drop), and raced/cancelled `KagariCompleter` handles.
- **Cross-actor & handle soundness:** Explicitly test Actor A's `(slot, gen)`
  passed to Actor B, repeated root argument `f(player, player)`, stale and
  double-dropped handles, invalid `KagariValTag`/narrow-int/`Bool`/`Char`,
  `(NULL, 0)` vs `(NULL, non_zero)` slices, and reentrant calls on a saved
  `KagariRuntime*`.
- **GC + foreign callback stress:** Force GC inside a script function called
  reentrantly from a foreign callback while multiple `KagariRoot` handles and
  `ActorData` are active; verify sticky terminal failures cannot be swallowed.
- **Update continuity:** Hold a `KagariFunc*` across a compatible patch in
  every binding. Verify fresh calls adopt v2 without rebinding while an
  admitted invocation keeps its original body and its ordinary inner calls use
  adopted code. Test foreign/stale drafts, unauthorized `KagariModuleIdentity`
  owners, abandoned drafts, cancellation, and a complete artifact passed as a
  patch.
- **Cancellation & async race parity:** Test both `cancellation` off and on
  builds; race RPC completion against `kagari_task_cancel` and runtime
  teardown across threads without UAF or hung actors.
