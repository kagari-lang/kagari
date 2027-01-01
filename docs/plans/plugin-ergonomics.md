# Plugin and configuration ergonomics

## Status and links

Active multi-phase plan, audited against `main` (`70c782ac4`, after Topic 3
and `sdk-ergonomics` Phases 1–5b shipped durable `HostRoot<T>` and actor-data /
cancellation injection).

- **Authoritative contracts:** [Architecture](../architecture.md),
  [Embedding API](../spec/embedding-api.md),
  [Execution](../spec/execution.md),
  [Module activation](../spec/module-activation.md),
  [LSP architecture](../architecture/lsp.md).
- **Aligned plans:** [Plans index](README.md),
  [Roadmap](../implementation-roadmap.md),
  [Native providers](native-providers.md).

## Goal and non-goals

Deliver a drop-in plugin and configuration experience (Neovim- and game-mod-style
event hooks, zero-config IDE completion for loose `.kgr` plugins, fast cold start
for 50+ single-file plugins, and clean per-plugin Actor isolation) while keeping
Kagari's static typing, source-free `.kbc` admission, GC root/borrowing safety,
and hot-reload semantics intact.

### Explicit non-goals

- **No language syntax changes:** Kagari already supports struct update syntax
  (`Config { tabstop: 4, ..default_config() }`) end-to-end across syntax, Sema,
  and compiler lowering.
- **No Runtime-owned plugin manager:** plugin discovery, command routing, and
  reload policy stay on the host side (demonstrated in `examples/plugin_host`).
- **Deferred until measured need:** borrowed `ScriptRef<'call, A, R>`,
  `scope_host_callback`, loose-file `reload_changed()` disk polling, and
  synchronous cross-plugin reentrant dispatch.

## Key decisions and invariants

### 1. Minimal public surface

Expose one retained callback handle and seven ergonomic methods without adding a
parallel public conversion trait family:

- `CallbackRoot<A, R>` wrapping `TypedRoot` + `PhantomData<fn(A) -> R>`, with a
  manual `Clone` implementation (no `A: Clone` / `R: Clone` bounds). `Root`
  already wraps `Arc<Lease>` with generation/queue ownership checks and safe
  post-`GcHeap` drop ordering (including when stored inside `Vm.actor_data`).
  Add compile-time `Send + Sync` assertions; ownership across threads never
  grants execution authority on another actor (wrong actor fails with the
  existing `StaleHandle` / `GcError::InvalidSlot` taxonomy).
- Invocation entrypoints:
  - `Runtime::call_callback` and `Runtime::call_callback_with_cancel` (outer
    drive: adopts newly published revisions at entry, applies watchdog/cancel,
    and enters the resolved closure via normal synchronous execution rather than
    a synthetic named handle or recursive reentry).
  - `NativeCtx::call_callback` (reentrant drive: retains active execution view,
    shares the nested execution guard in `runtime/vm/reentry.rs`, and preserves
    sticky terminal failures such as cancellation, stack exhaustion, allocation
    failure, and resource limits so a host provider cannot swallow them).
- Optional hook probing on `kagari::Program`: `try_bind`, `try_bind_async`,
  `try_bind_scoped`, and `try_function`. Tighten `runtime/code/entry.rs` so
  only genuine `NotFound` maps to `BindError::Missing` -> `Ok(None)`; preserve
  `InvalidPath`, `WrongTargetKind`, `InvalidGraph`, `BindError::Signature`, and
  `BindError::Host` as explicit errors, without two-step lookup races.

### 2. Carrier unification, SDK validation and Host-bearing callbacks

- **Provider-time projection on existing sealed conversion traits:** extend the
  private `Input` / `Output` / `Invoke` machinery behind `CallArgument` /
  `CallParameters` / `CallResult` with `ProviderIndex` type resolution and
  `StorageUse` tracking. Support scalars, `()`, owned codecs (`String`, `Vec`,
  `Option`, `Result`), registered records, `StringRoot`, `ArrayRoot<T>`,
  supported `ValueRoot<T>`, `NativeRoot<T>` (preserving storage obligations),
  and durable `HostRoot<T>` (already shipped on `main` via `b3dbc7332` /
  `70c782ac4`). Defer `FutureRoot<R>` / `TaskScopeRoot`; reject arbitrary Rust
  references and untyped roots.
- **Shared conversion context (no duplicate codec matrix):** extract a private
  conversion context trait implemented by both `&mut Vm` and `&mut Execution` so
  outer `Runtime::call_callback` and reentrant `NativeCtx::call_callback` share
  one conversion pipeline and keep active scratch roots protected during
  reentrant allocations.
- **SDK function-type support:** add recursive `TyKind::Function` branches to
  `crates/kagari/src/module/resolve.rs` (`Types::validate`) and
  `crates/kagari/src/module/source.rs` (canonical Kagari declaration rendering)
  so callbacks work across source compilation, `export_declarations`, Host
  contracts, and source-free `.kbc` loading.
- **Retention & Host policy safety:**
  - Receiving `CallbackRoot` in `ModuleBuilder::func_with_ctx` must stage the
    branded reference, then root through `NativeCtx::root_argument` so
    `check_parkable` recursively rejects closures capturing scoped Host
    capabilities (even when the public closure signature mentions no Host type).
  - Because `requires_host_policy()` recursively inspects `TyKind::Function`,
    callbacks containing `HostType` (e.g., `on_save(|buf: Buffer|)`) need a
    narrow Host-policy admission branch that validates nested Host types and
    storage, uses conservative `host_value_policy` effects (`may_allocate`,
    `may_trap`, `may_call_host_services`, `may_mutate_host_state`), grants no
    direct top-level Host payload loan, and keeps recursive Host detection
    strict. Keep callback-capable native calls on the opaque `NativeEffect::Runtime`
    barrier path so JIT never assumes purity or non-collection.
  - Reject `CallbackRoot` in `async_func` and `pending_func` at both the Rust
    adapter boundary and detached-shape provider validation.
- **Reload call selection:** `CallbackRoot` preserves exact closure vs named
  function value semantics per [Module activation](../spec/module-activation.md#live-installations-and-call-selection).
  Retained generated closures keep their body and captures while inner ordinary
  calls select newly published code; named function values select current code;
  hosts independently choose `KeepCallbacks` vs `Reregister` on reload.

### 3. Explicit-directory loose-file cache

- Enable disk caching in `Engine::compile_file_with_cancel` **only** when
  `Policy::Directory(dir)` is configured via `with_compile_cache_dir` and
  `debug_server.is_none()`. Never write `target/kagari` next to loose files
  under `Policy::Workspace`. Update [Embedding API](../spec/embedding-api.md)
  to reflect explicit-directory loose caching.
- Capture source bytes once and share that capture between cache identity and
  compilation (never hash then re-read). Reuse standalone/package identity
  factors (`COMPILER_FINGERPRINT`, provider fingerprint, overflow/artifact
  policy, logical file identity in cache scope so 50 loose plugins do not collide
  on one delivery lineage) and reuse `cache/store.rs` locking, ownership, and
  independent `AdmissionMode::Tooling` verification on hits.
- Generalize private `SourceState::Captured` to hold captured loose source
  `(name, Arc<str>)` alongside providers so the first `reload_source(...)`
  after a cache hit recovers its baseline from the captured text rather than
  re-reading potentially broken disk files. Keep `reload_changed()` restricted
  to disk packages.

### 4. Standalone `.kagari-host` discovery in Analyzer and live LSP

- Reuse `Engine::export_declarations(dir.join(".kagari-host/declarations"))`
  whose sibling `profile::path` writes `.kagari-host/std-profile.toml` inside
  the same self-contained directory.
- Implement one shared standalone discovery helper used by **both**
  `EditorWorkspace` and the live LSP pipeline (`main_loop/discovery.rs`,
  `workspace/discovery.rs`, `main_loop/contexts.rs`). Never probe disk on the
  semantic coordinator or request handlers.
- Discovery rules for local loose `.kgr` files (no `Kagari.toml`):
  - Walk ancestors from the file's physical parent directory (bounded depth,
    stopping at any `Kagari.toml` boundary or workspace/filesystem root; ignore
    virtual/remote URIs; reject symlinks and Windows reparse points via
    `declaration_tree/filesystem.rs`; enforce bounded profile reads).
  - Require a complete SDK publication (`declarations/` + valid `std-profile.toml`);
    preserve an explicit empty Std selection; on malformed/stale profiles report
    a diagnostic on that context instead of silently falling back to default Std,
    while keeping syntax editing and unrelated contexts functional.
  - **Consumer import aliases:** supply exported host package aliases
    (`use app::...`) and provider import edges to loose consumer `PackageScope`s
    so resolution and `host_checks` match `Engine::compile_file`.
  - **Profile-scoped rootless isolation:** key loose/rootless analysis contexts
    by their selected declaration publication so two independent apps exporting
    different `app::Buffer` definitions never collide in one global `Rootless`
    context.
  - **Watch coverage:** watch creation/removal of `.kagari-host`, declaration
    tree/profile changes, appearance of a nearer `.kagari-host`, and creation or
    removal of `Kagari.toml` boundaries. Keep generated declarations read-only.

### 5. Reference host (`examples/plugin_host`) and 50-plugin workload

- Organize `crates/kagari/examples/plugin_host/` with fixed `.kgr` sample
  fixtures (`init.kgr` using `..default_config()`, single-file plugins, and a
  package plugin) keeping generated declarations and caches under ignored
  output directories.
- Each plugin owns one independent `Program`, `Runtime` (with `RuntimeLimits`
  and watchdog), and `ActorData<PluginHooks>`; global `CommandRegistry` stores
  routing IDs (`PluginId`, generation, `CommandId`) without moving roots across
  actors; cross-plugin `run_command` queues an owned request dispatched after
  the current actor returns.
- Demonstrate error isolation, both reload policies (`KeepCallbacks` and staged
  `Reregister`), clean unload (including failing `teardown`), and a separate
  50-plugin benchmark/memory harness under `target/` (fresh processes: engine
  baseline, 1 plugin, 50 uncached / cold-cache / warm-cache, idle residency,
  `collect_idle()`, repeated reload, and unload).

## Remaining steps and acceptance

Phases **1, 2, and 6** are independent and may proceed in parallel with Phases
**3–5**.

| Phase | Scope | Acceptance gate |
| --- | --- | --- |
| **Phase 1 · Optional hook probing** | Tighten `runtime/code/entry.rs` `NotFound` vs malformed/wrong-kind errors; add `Program::try_bind`, `try_bind_async`, `try_bind_scoped`, `try_function`. | Missing exports return `Ok(None)`; signature mismatch, Host mismatch, invalid path, and wrong target kind return `Err(...)`. |
| **Phase 2 · Loose-file disk cache** | Explicit `Policy::Directory` caching in `Engine::compile_file_with_cancel`; generalized loose `SourceState::Captured`; update `docs/spec/embedding-api.md`. | Cross-engine hit; source/provider/overflow/policy invalidation; `Policy::Workspace` writes nothing beside loose files; debug-server bypass; corrupt entry rebuilds; post-hit `reload_source` succeeds even after disk file & cache deletion; loose `reload_changed` still rejects. |
| **Phase 3 · `CallbackRoot` & outer calls** | `CallbackRoot<A, R>` (`Clone`, `Send + Sync`), `ProviderIndex` type/storage projection on sealed call traits, SDK `TyKind::Function` validation & rendering, `func_with_ctx` rooting via `root_argument` (`check_parkable`), `Runtime::call_callback*`. | Clone/drop/post-actor-drop & cross-actor (`StaleHandle`) tests; mixed arg ordinals; owned record/array/`Option`/`Result` round-trip; scoped-Host capture escape rejected; `async_func`/`pending_func` rejected; source-free `.kbc` delivery; reload `11 -> 12 -> 22` + named-fn current selection. |
| **Phase 4 · Reentrant `NativeCtx::call_callback`** | Private shared conversion context for `&mut Vm` and `&mut Execution`; `NativeCtx::call_callback` reusing nested guard & sticky terminal failure rules. | Nested callbacks across scratch growth, GC relocation, and recoverable inner traps; provider cannot swallow cancellation/stack exhaustion; VM & JIT parity with aliased object mutation + GC. |
| **Phase 5 · Host-bearing callbacks** | Narrow Host-policy admission for callback signatures containing durable `HostRoot<T>` (building on shipped `b3dbc7332`/`70c782ac4`), preserving recursive `requires_host_policy` & storage checks. | `on_save(|buf: Buffer|)` works in source, exported declarations, and source-free `.kbc`; revoked Host handle rejected; scoped escape through closure capture rejected. |
| **Phase 6 · Standalone `.kagari-host` LSP discovery** | Shared ancestor discovery for `EditorWorkspace` and live LSP; loose consumer aliases; profile-scoped rootless contexts; full watch/refresh & error isolation. | Workspace & LSP tests: `use app::...` completion/hover/goto/signature help; explicit empty Std; malformed/partial recovery; two conflicting rootless apps isolated; nearer export & `Kagari.toml` boundary rules; symlink/reparse rejection; unsaved overlays preserved on refresh. |
| **Phase 7 · `examples/plugin_host` & 50-plugin check** | Reference host with fixed `.kgr` fixtures (`init.kgr`, loose & package plugins), both reload policies, queued cross-plugin commands, unload, and 50-plugin startup/memory measurement. | Example compiles & passes end-to-end assertions; 50-plugin cold/warm/idle/`collect_idle`/reload/unload measurements recorded under `docs/performance/` (raw dumps under `target/`). |

### Local verification gates

Run standard local gates (`check_structure.py`, `check_docs.py`,
`check_features.py`, `cargo fmt --all -- --check`,
`cargo clippy --workspace --all-targets -- -D warnings`, `git diff --check`)
plus focused crate tests per phase (`kagari-runtime`, `kagari`, `kagari-analyzer`,
`kagari-source`, `kagari-codegen-cranelift` for VM/JIT callback parity, and
`kagari-runtime --features gc-stress`). Leave full-workspace and cross-platform
CI matrices to CI.
