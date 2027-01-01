# Plugin and configuration ergonomics

## Status and links

Active multi-phase plan. See [optional hook lookup](../spec/embedding-api.md#installed-programs-and-public-paths) for the binding contract.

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

### Reentrant calls and Host policy

- **Shared conversion context (no duplicate codec matrix):** extract a private
  conversion context trait implemented by both `&mut Vm` and `&mut Execution` so
  outer `Runtime::call_callback` and reentrant `NativeCtx::call_callback` share
  one conversion pipeline and keep active scratch roots protected during
  reentrant allocations.
- Because `requires_host_policy()` recursively inspects `TyKind::Function`,
  callbacks containing `HostType` (e.g., `on_save(|buf: Buffer|)`) need a
  narrow Host-policy admission branch that validates nested Host types and
  storage, uses conservative `host_value_policy` effects (`may_allocate`,
  `may_trap`, `may_call_host_services`, `may_mutate_host_state`), grants no
  direct top-level Host payload loan, and keeps recursive Host detection
  strict. Keep callback-capable native calls on the opaque `NativeEffect::Runtime`
  barrier path so JIT never assumes purity or non-collection.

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

Phase **6** is independent and may proceed in parallel with Phases
**4–5**.

| Phase | Scope | Acceptance gate |
| --- | --- | --- |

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
