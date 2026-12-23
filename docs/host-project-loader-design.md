# Kagari Host Project Loader & Persistent Incremental Loading Design (`PL01`–`PL04`)

**Status:** queued design written on 2026-12-23; implementation not yet started.
This document specifies a high-level SDK project loading layer above
`crates/kagari`'s existing `Driver::build_package`, `QueryInputs`, `HostContract`,
and `with_tiered_jit()` primitives so embedded hosts (game engines, desktop apps,
servers, C++/C# editors) get **near-instant cached startup**, **persistent
incremental builds**, and **seamless hot reload** by pointing directly at a
script project directory (`Kagari.toml`).

See [Embedding API](spec/embedding-api.md#explicit-source-requests),
[Toolchain tools](spec/toolchain-tools.md),
[Incremental compilation model](incremental-compilation-model.md),
[JIT](spec/jit.md#optional-background-compilation), and
[C ABI and cross-language FFI](c-abi-and-ffi-design.md).

---

## 1. Problem Statement & Empirical Motivation

Today, embedded Rust hosts that load a multi-module Kagari script project via
`Engine::compile_package("scripts/Kagari.toml")` take an **in-memory cold
compilation path** (`engine/source/replay.rs`):
- Every restart re-runs full source parsing, HIR, Sema, MIR lowering, bytecode
  emission, verification, and synchronous Cranelift JIT—even when **zero `.kgr`
  files changed**.
- For medium demos (14–29 modules, ~4K–8K LOC), every launch pays `~240 ms`
  (VM) to `~750–1,000 ms` (eager JIT); for 100K+ LOC production game scripts,
  cold startup stretches into multiple seconds.

Meanwhile, Kagari **already implements all underlying building blocks**:
- `Driver::build_package` + `QueryInputs` (persistent `BodySession` & unoptimized
  `MIR` reuse across up to 2 prior generations).
- `Engine::registered_modules_fingerprint()` and `Engine::host_contract()`
  (32-byte digest of all registered Rust host modules and signatures).
- `Engine::load_bytes(...)` (millisecond verified `.kapp`/`.kbc` loading without
  running the compiler frontend).
- `EngineBuilder::with_tiered_jit()` (instant interpreter first-frame startup
  with background Cranelift promotion).

What is missing is a **first-class Host SDK facade (`Engine::open_project`)**
that wires these pieces together safely, manages the local disk cache
automatically, handles workspace member selection, and integrates with live
`SharedProgram` hot reload.

---

## 2. Three Standard Host Deployment Topologies

Hosts should use one thin bootstrap boundary across development and production:

```mermaid
flowchart TD
    subgraph DevA["Topology A: In-Process Dev Loader (default local dev)"]
        DIR["scripts/ (Kagari.toml + src/*.kgr)"] --> OPEN["engine.open_project(dir, opts)"]
        CACHE[".kagari-cache/<br/>delivery.kapp + gen-0/1.qbin"] <--> OPEN
        OPEN -->|"L0 Exact Hit (~5-15ms)<br/>or L1 Incremental (~30-90ms)"| SP["SharedProgram<br/>(Tiered JIT + Live Reload)"]
    end

    subgraph DevB["Topology B: Out-of-Process Compiler (large teams / no compiler in host)"]
        HC["host.contract<br/>(exported once)"] --> KGW["kg build --watch<br/>--host-contract host.contract"]
        KGW -->|"emits .kapp / .kpat"| HOSTB["Thin Host (no `source` feature)<br/>load_bytes() + reload_patch()"]
    end

    subgraph Rel["Topology C: Release / Production"]
        PACK["Sealed .kapp or AOT Bundle"] --> HOSTR["Production Host<br/>(no `source` feature, no .kgr files)"]
    end
```

| Topology | `source` Feature | Startup Latency | Hot Reload | Best For |
| --- | --- | --- | --- | --- |
| **A. In-Process Dev Loader** (`open_project`) | Enabled | **L0: ~5–15 ms** + Tiered JIT; **L1: ~30–90 ms** | Built-in `reload_project()` / `reload_files()` | Local game/app dev, single-binary workflow, indie & mid-sized projects |
| **B. External `kg --watch`** | Disabled in host | **~5–15 ms** (`.kapp` load only) | Watch `.kpat` / `.kapp` on disk | 300K+ LOC projects, faster Rust host rebuilds, strict compiler/runtime process isolation |
| **C. Production Artifact / AOT** | Disabled | **~1–10 ms** | Optional signed `.kpat` live-ops | Shipped client/server binaries (no plaintext `.kgr` source shipped) |

---

## 3. Core Architecture: 3-Tier Cache Fast Path (Topology A)

When a host calls `engine.open_project(path, options)`, the loader executes a
strictly deterministic **L0 → L1 → L2** cascade:

### L0 — Exact Delivery Hit (Zero-Compile Startup)
1. Acquire the manifest/package graph via `ProjectDiscovery` (reading `Kagari.toml`,
   workspace members, and physical `.kgr` bytes once under cooperative
   cancellation).
2. Compute the **Composite Delivery Key** (`BLAKE3`, 32 bytes) over:
   - Canonical sorted list of `(logical_module_path, file_blake3)` for all
     discovered `.kgr` files and manifests in the selected dependency closure.
   - `COMPILER_FINGERPRINT` (compiler version + target).
   - `engine.registered_modules_fingerprint()` (all host modules, signatures,
     DTO schemas, and `HostContract` policies).
   - Active `StdModule` selection mask, `overflow_checks()`, `profile`
     (`Dev` / `Release`), `require_patch_support()`, and `retain_source`.
3. Look up `<cache_dir>/<root_key>/delivery.kapp` + `delivery.meta`:
   - If the stored `delivery_key` matches **and** `CompactArtifact::from_bytes`
     passes normal verification:
     - **Skip Parser / HIR / Sema / MIR / Bytecode completely!**
     - Load directly through `Engine::load_bytes(...)` and return `LoadedProject`.
   - **Security invariant:** Cache files are treated as untrusted local files;
     `CompactArtifact` decoding and bytecode verification ALWAYS run on load,
     and any corrupted or incompatible cache entry silently falls back to L1/cold
     compilation (never failing host startup).

### L1 — Persistent Incremental Rebuild (`Driver::build_package`)
If L0 misses (e.g., 1–3 `.kgr` files were edited since the last run):
1. Read up to two prior local compiler generations (`gen-0.qbin`, `gen-1.qbin`,
   newest first) from `<cache_dir>/<root_key>/`.
2. Invoke `Driver::build_package` with `QueryInputs { toolchain, previous }` and
   configured `jobs`.
   - Unchanged modules and concrete MIR instances are rebound from disk rather
     than re-checked from scratch.
   - Rejected/stale query records automatically fall back to ordinary compilation.
3. Atomically publish the new `delivery.kapp`, `delivery.meta`, and rotated
   `gen-0.qbin` / `gen-1.qbin` (write to `.tmp.<pid>` + rename).
4. Load the verified artifact into `Program` / `SharedProgram`.

### L2 — In-Process Live Hot Reload + Cache Sync
While the host is running, the returned `LoadedProject` (or `SharedProgram`)
supports fast live reloads:
- **Explicit edit**: `project.reload_files([("src/world_rules.kgr", new_src)])`
- **Disk rescan**: `project.reload_changed()` (rescans physical files under the
  manifest tree, skips unchanged files via fast `mtime`+`len`+`BLAKE3`, emits an
  incremental patch if anything changed, and publishes atomically to all live
  actors).
- **Lazy baseline bootstrap on L0 hit**:
  - Note that an L0 `.kapp` hit intentionally skipped running `SourceSession`, so
    an in-memory `Replay` baseline does not yet exist at startup!
  - Two clean strategies:
    1. **Lazy on first edit (recommended default)**: Keep startup zero-cost; on
       the *first* `reload_files()` / `reload_changed()` call in a session,
       hydrate the `Replay` baseline once using the cached `gen-0.qbin`
       incremental records, then emit the patch (~15–40 ms first reload, ~5 ms
       for all subsequent reloads).
    2. **Optional background warm-up**: `ProjectOptions::warm_reload_baseline(true)`
       hydrates the `Replay` session on a background thread after L0 loads so
       even the very first edit reloads in ~5 ms.
- **Async cache write-back**: After a successful live reload, optionally persist
  the refreshed `.kapp` + `gen-0.qbin` in the background so the **next restart**
  immediately hits L0 again!

---

## 4. Proposed Public Rust SDK API (`crates/kagari`)

### 4.1 `ProjectOptions` & `Engine::open_project`

```rust
use kagari::{Engine, ProjectOptions, ProjectLoadReport, CacheHitKind};
use std::num::NonZeroUsize;

let engine = Engine::builder()
    .with_std_modules([StdModule::Collections, StdModule::Math, StdModule::Json])
    .with_tiered_jit()          // Instant first frame + background Cranelift promotion!
    .require_patch_support()    // Ensure loaded .kapp supports live hot reload
    .module("host::mesh", register_mesh_module)?
    .build()?;

let mut project = engine.open_project(
    "voxel-craft/scripts",      // Accepts either directory containing Kagari.toml OR direct Kagari.toml path
    ProjectOptions::dev()
        .package("voxel-craft") // Optional for single-package dir; required for multi-member workspace
        .cache_dir("target/kagari-cache") // Default: <manifest_dir>/.kagari-cache
        .jobs(NonZeroUsize::new(4).unwrap())
        .persist_cache(true)
        .warm_reload_baseline(false),
)?;

let report: &ProjectLoadReport = project.load_report();
eprintln!(
    "loaded `{}` via {:?} in {:.1} ms (reused {} bodies, {} MIR)",
    report.package_name,
    report.hit_kind,
    report.total_ms,
    report.reused_bodies,
    report.reused_mir,
);

let shared = project.shared_program(); // Arc-backed SharedProgram for actors!
```

### 4.2 `LoadedProject` Lifecycle & Reload API

```rust
pub struct LoadedProject { /* owns SharedProgram + manifest location + cache store + lazy Replay */ }

impl LoadedProject {
    /// Access the live `SharedProgram` to spawn actors and bind typed functions.
    pub fn shared_program(&self) -> SharedProgram;

    /// Telemetry from the initial open (L0 / L1 / Cold timings & reuse counts).
    pub fn load_report(&self) -> &ProjectLoadReport;

    /// Rescan disk files under the project root; if any changed, compile & atomically publish a patch.
    /// Returns `Ok(None)` if nothing changed on disk, or `Ok(Some(ReloadReport))` on publication.
    pub fn reload_changed(&mut self) -> Result<Option<ReloadReport>>;

    /// Apply explicit in-memory file overrides (e.g. from an embedded editor) and publish atomically.
    pub fn reload_files<'a>(
        &mut self,
        updates: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<ReloadReport>;

    /// Persist the latest live state back to the disk cache so the next restart hits L0.
    pub fn flush_cache(&self) -> Result<()>;
}
```

### 4.3 `ProjectLoadReport` Telemetry

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheHitKind {
    /// Exact `.kapp` artifact matched composite key; compiler frontend skipped completely.
    L0ExactArtifact,
    /// Rebuilt using persisted `QueryInputs` (BodySession / MIR) from disk.
    L1Incremental,
    /// Cold build (no cache, cache disabled, or cache invalidated/corrupted).
    ColdCompile,
}

#[derive(Clone, Debug)]
pub struct ProjectLoadReport {
    pub package_name: String,
    pub hit_kind: CacheHitKind,
    pub total_ms: f64,
    pub acquire_ms: f64,
    pub compile_ms: f64,
    pub link_ms: f64,
    pub reused_bodies: usize,
    pub reused_mir: usize,
}
```

### 4.4 Thin Dev/Release Unified Host Pattern

```rust
// Typical game / app host bootstrap:
pub fn load_game_scripts(engine: &Engine, dev_dir: Option<&Path>) -> kagari::Result<SharedProgram> {
    #[cfg(feature = "source")]
    if let Some(dir) = dev_dir {
        let project = engine.open_project(dir, ProjectOptions::dev())?;
        return Ok(project.shared_program());
    }
    // Release / production: zero compiler overhead, instant verified load!
    Ok(engine.load_bytes(EMBEDDED_GAME_KAPP)?.into_shared())
}
```

---

## 5. On-Disk Cache Layout & Concurrency Safety

```text
<cache_dir>/
  v1/
    <root_hash_16hex>/               # hash(canonical_manifest_path, package_name, host_contract_fp, profile)
      lock                           # advisory lock for concurrent host/tool processes
      delivery.meta                  # magic + format_version + composite_delivery_key + timestamps
      delivery.kapp                  # verified CompactArtifact ready for Engine::load_bytes()
      gen-0.qbin                     # newest serialized Generation (BodySession + unoptimized MIR)
      gen-1.qbin                     # prior Generation (up to 2, matching Driver::build_package)
```

### Safety & Robustness Rules
1. **Atomic replacement**: Every file write goes to `<file>.tmp.<pid>.<nonce>` and
   finishes with an atomic rename; crashed processes never leave half-written
   `.kapp` or `.qbin` files.
2. **Zero fatal cache errors**: Missing permissions, corrupt bytes, version
   mismatch, or lock contention NEVER fail `open_project()`—the loader logs a
   diagnostic notice (via `CompileObserver` if attached) and falls back cleanly
   to in-memory compilation.
3. **Cache key isolation by `HostContract`**: Changing any Rust host callback
   signature, `StdModule` set, or `overflow_checks` changes `root_hash` /
   `composite_delivery_key`, preventing stale artifact collisions between debug,
   test, and custom host builds sharing the same `cache_dir`.
4. **Optional cache size pruning**: Keep at most the latest `N` (default `2`)
   generations per root and prune stale `.tmp.*` files older than 1 hour.

---

## 6. Interaction with JIT Startup Latency

Empirical measurement on `voxel-craft` (14 modules):
- VM cold compile: `~238 ms`
- Eager JIT cold compile: `~751 ms` (`~513 ms` spent in synchronous Cranelift codegen)

Even with an **L0 Exact Artifact Hit** (cutting frontend compile from `238 ms` →
`~8 ms`), eager synchronous `with_jit()` would still stall startup by `~513 ms`.

### Recommended Strategy
1. **Immediate (already supported today)**: Pair `open_project(...)` with
   `EngineBuilder::with_tiered_jit()`.
   - Startup executes frame 1 on the interpreter in **<15 ms**, while background
     workers compile hot functions to Cranelift JIT transparently.
2. **Optional future phase (`PL04` — Cached Native Code / Dev AOT)**:
   - Reuse Kagari's existing AOT infrastructure (`spec/aot.md`) or Cranelift
     object cache keyed by `(delivery_key, target_triple, cpu_features)` for
     hosts that require instant peak JIT throughput on frame 1 without a warmup
     window.

---

## 7. C ABI Projection (`crates/kagari-capi`)

For C++ / Unity / Unreal / Go dev-mode editors:

```c
typedef struct KagariProjectOptions {
    uint32_t struct_size;
    const char* package_name;   // NULL = auto-select sole package
    const char* cache_dir;      // NULL = <manifest_dir>/.kagari-cache
    uint32_t jobs;              // 0 = auto
    bool persist_cache;
    bool warm_reload_baseline;
} KagariProjectOptions;

KagariStatus kagari_engine_open_project(
    const KagariEngine* engine,
    const char* manifest_or_dir,
    const KagariProjectOptions* options,
    const KagariCancel* cancel,
    KagariProject** out_project,
    KagariError** out_err
);

KagariStatus kagari_project_reload_changed(
    KagariProject* project,
    const KagariCancel* cancel,
    bool* out_reloaded,
    KagariError** out_err
);
```

---

## 8. Phased Implementation Roadmap & Acceptance Criteria

| Phase | Deliverable | Scope | Acceptance Gate |
| --- | --- | --- | --- |
| **`PL01`** | `ProjectOptions`, `Engine::open_project`, L0 `.kapp` exact-hit cache + `HostContract` keying + workspace member selection | `crates/kagari` | Second launch of 29-module `retro-nes` / 14-module `voxel-craft` hits `L0ExactArtifact` in `<20 ms` (with VM / Tiered JIT); changing a Rust host callback signature invalidates L0 cleanly; corrupted cache falls back without error. |
| **`PL02`** | L1 persistent `QueryInputs` (`gen-0/1.qbin`) wiring into `Driver::build_package` + atomic cache rotation | `crates/kagari` | Editing 1 leaf `.kgr` file (e.g. `world_rules.kgr`) hits `L1Incremental` with `reused_bodies > 0` and measurably faster compile than cold build. |
| **`PL03`** | `LoadedProject::reload_changed()`, lazy `Replay` baseline hydration after L0 hit, and optional async `flush_cache()` | `crates/kagari` | Boot via L0 → edit `.kgr` on disk → `reload_changed()` succeeds with zero actor state loss → next restart immediately hits L0 again. |
| **`PL04`** | External `kg build --watch --host-contract` workflow integration + optional `kagari-capi` `kagari_engine_open_project` + optional cached native JIT/AOT dev artifacts | `crates/kagari-cli`, `crates/kagari-capi`, `crates/kagari` | Thin host built without `source` feature boots `.kapp` and live-reloads `.kpat` emitted by external `kg build --watch`. |

---

## 9. Open Design Questions for Review

1. **Default cache directory location**: Should `ProjectOptions::dev()` default
   to `<manifest_dir>/.kagari-cache` (next to `Kagari.toml`, easy to `.gitignore`)
   or require the host to pass an explicit `cache_dir` so the SDK never writes
   files into a user's source tree unexpectedly?
2. **Built-in file watcher vs. poll/callback**: Should `LoadedProject` stay
   strictly pull-based (`reload_changed()` called by the host's own loop or
   `notify` watcher—zero extra crate dependencies in `crates/kagari`), or
   provide an opt-in background watcher behind a Cargo feature?
3. **Cache sharing between `kg build` and `Engine::open_project`**: Should
   `open_project` reuse the exact same on-disk cache layout/keying as `kg build`
   (when a matching `HostContract` is supplied) so CLI checks and host launches
   warm each other's incremental store?
