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

### Reference host (`examples/plugin_host`) and 50-plugin workload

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

| Phase | Scope | Acceptance gate |
| --- | --- | --- |
| **Phase 7 · `examples/plugin_host` & 50-plugin check** | Reference host with fixed `.kgr` fixtures (`init.kgr`, loose & package plugins), both reload policies, queued cross-plugin commands, unload, and 50-plugin startup/memory measurement. | Example compiles & passes end-to-end assertions; 50-plugin cold/warm/idle/`collect_idle`/reload/unload measurements recorded under `docs/performance/` (raw dumps under `target/`). |

### Local verification gates

Run standard local gates (`check_structure.py`, `check_docs.py`,
`check_features.py`, `cargo fmt --all -- --check`,
`cargo clippy --workspace --all-targets -- -D warnings`, `git diff --check`)
plus focused crate tests per phase (`kagari-runtime`, `kagari`, `kagari-analyzer`,
`kagari-source`, `kagari-codegen-cranelift` for VM/JIT callback parity, and
`kagari-runtime --features gc-stress`). Leave full-workspace and cross-platform
CI matrices to CI.
