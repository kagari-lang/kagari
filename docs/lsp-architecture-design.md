# Kagari LSP Architecture Design

**Status:** Active architecture blueprint (`LSP01`–`LSP05` locally implemented;
`LSP06`–`LSP08` queued for completion engine & interactive reactivity). Current
implemented behavior remains documented in
[architecture.md](architecture.md#language-server-foundation); activation and
scheduling remain governed by the [implementation roadmap](implementation-roadmap.md).
Formatter architecture is specified separately in
[formatter-architecture-design.md](formatter-architecture-design.md).

## 1. Goals, Workload Target, and Invariants

This document specifies the runtime architecture, crate/module responsibilities,
and core data structures for scaling `kagari-analyzer` from the current minimal
stdio foundation into a responsive, full-featured Language Server capable of
serving **300k–500k LOC workspaces (1,000–3,000 files)** alongside background
linting and whole-workspace verification (`kg check` / external host builders).

### Performance Targets (Illustrative Budgets for a 300k LOC Warm Session)

*(These are engineering targets to be measured—not claimed baseline numbers.
Actual baselines are captured incrementally starting in `LSP01`/`LSP02` and
completed in `LSP05`.)*

| Operation | Target Latency (p95) | Isolation Guarantee |
| :--- | :--- | :--- |
| Incremental `didChange` text ingestion (`TextState` update) | < 5 ms | Never blocks on parsing, typechecking, linting, or disk I/O |
| Interactive query (`hover`, `completion`, `definition`, `signatureHelp`) on body edit | < 30 ms | Runs on Lane 1; never waits behind Lane 2 diagnostics or Lane 3 workspace check |
| Open-file diagnostics + in-process lint | Compute (`task start → ready`) < 100 ms; end-to-end (`last edit → first current-version publish`) < `debounce_ms` + 100 ms (< 100 ms on `didOpen`/`didSave` where `debounce_ms = 0`) | Single-flight per `RunId`; immediately cancelled on the next edit |
| Two-stage `references` / `workspace/symbol` | < 100 ms | Pre-filtered lexically (sound over-approximation); never typechecks unrelated files |
| Heavy whole-workspace check / external check tool | Background (save-triggered) | Single-flight per `RunId`, CPU-throttled, validated against actual disk input and never overwrites dirty-buffer diagnostics |

### Architectural Invariants

1. **Frontend-only dependency boundary:** `kagari-analyzer` depends strictly on
   the source/frontend/tooling stack (`kagari-base`, `kagari-source`,
   `kagari-syntax`, `kagari-package`, `kagari-hir`, `kagari-sema`,
   `kagari-types`, `kagari-core-source`, `kagari-std-source`, and optionally
   `kagari-format` and `kagari-lint`). It must **never** depend on `kagari-mir`,
   `kagari-bytecode`, `kagari-exec`, `kagari-compiler`, `kagari-codegen*`,
   `kagari-runtime`, `kagari-stdlib`, or `crates/kagari`.
2. **Single semantic source of truth (key difference from `rust-analyzer`):**
   Unlike Rust—where `rust-analyzer` must shell out to `cargo check` because
   `rustc` owns borrow checking, proc-macros, and full coherence—`kagari-sema`
   **is** Kagari's sole compiler typechecker, and `kagari-lint` already consumes
   the exact same `ProjectView` ([architecture.md](architecture.md#source-tools)).
   Therefore, in-process checking and linting share one `ProjectView` and one
   cache without spawning duplicate compiler processes or doubling RSS.
   External/downstream checks (full MIR verification, `kg build`/`kg check`, or
   host declaration export) stay isolated in a low-priority save-triggered lane.
3. **No duplicate VFS, parser, or coordinate converter:** `kagari-source` remains
   the sole owner of file identities, base/overlay layers, revisions, and UTF-16
   `LineIndex` conversion. `kagari-sema` remains the sole owner of parsing, HIR
   lowering, and typechecking caches.
4. **Protocol-neutral query library:** `kagari-analyzer`'s library crate owns
   reusable editor queries and indexes without `lsp_types` dependencies in its
   core semantic projections; the binary owns CLI/transport, scheduling, and LSP
   JSON-RPC framing.
5. **Loopback-only TCP debugging:** TCP transport (`--listen` / `--connect`) is
   strictly restricted to loopback addresses (`127.0.0.1` / `::1`) and single
   session-per-connection lifecycles; LSP has no authentication layer.

### Reference Architectures and Differing Assumptions

- **`rust-analyzer` (MainLoop + immutable Snapshot + worker pool + flycheck):**
  Adopted for single-threaded event-loop ownership, lock-free immutable snapshot
  distribution to concurrent request workers, `$/cancelRequest` propagation, and
  multi-source diagnostic merging. *Differing assumption:* Kagari does not need
  Salsa-style proc-macro expansion or a mandatory external compiler subprocess
  for ordinary type diagnostics.
- **`clangd` (AST/Preamble separation + lightweight background index):**
  Adopted for the **Body-only Firewall** (isolating function-body edits from
  cross-file header/signature invalidation) and per-file lexical indexing.
- **`gopls` (versioned immutable snapshots + per-package memoization):**
  Adopted for package-context isolation (`ContextSnapshot` per package selection
  so editing one package does not rebuild unrelated workspace members).

---

## 2. Diagnosed Bottlenecks in the Current Implementation

The original server review identified five architectural bottlenecks
that are harmless on tiny test fixtures but cause severe stalls on 100k–500k LOC
workspaces:

1. **Synchronous single-threaded server loop ([server.rs](https://github.com/kagari-lang/kagari/blob/2c7e40663c8c5649461121b3f842579341f169ad/crates/kagari-analyzer/src/server.rs), [session.rs](https://github.com/kagari-lang/kagari/blob/2c7e40663c8c5649461121b3f842579341f169ad/crates/kagari-analyzer/src/session.rs)):**
   `drive()` processes each LSP message sequentially on one thread; every
   `didChange` synchronously runs `collect_diagnostics()` across all open files
   using `CancellationToken::default()`, so rapid typing queues back-to-back
   uncancellable full passes.
2. **Per-request snapshot reconstruction ([language.rs](../crates/kagari-analyzer/src/language.rs)):**
   `language::definition()` calls `workspace.analyze_files([file], ...)` fresh
   on every request instead of borrowing an already-published immutable snapshot.
3. **128-file FIFO thrashing cliff + re-projected `Arc<SourceFile>` misses ([source_cache.rs](../crates/kagari-sema/src/db/source_cache.rs), [source_database.rs](../crates/kagari-source/src/source_database.rs)):**
   `SourceCache` uses `DOCUMENT_CAPACITY = 128` with FIFO eviction (`VecDeque`),
   so any closure exceeding 128 files evicts earlier files during a single
   `prepare_declarations()` pass. In addition, `SourceCache::DocumentKey` compares
   `Arc::ptr_eq`, while `SourceSnapshot::project_modules()` allocates a fresh
   `Arc::new(file.with_module(module))` whenever a physical file's base module
   identity differs from its projected module—causing untouched files in real
   `DiskProject` snapshots to miss even with a larger cache unless projected
   `Arc<SourceFile>` views are reused across unchanged inputs.
4. **Workspace signature cache bypass on any body syntax error ([semantic_cache.rs](../crates/kagari-sema/src/db/semantic_cache.rs)):**
   `workspace_key()` returns `Ok(None)` if **any** file in the closure has a
   parser or lowering diagnostic. While editing live code, incomplete function
   bodies (e.g., `items.` right before completion) frequently carry temporary
   parse errors; this check bypasses `PureSignatures` across the entire closure
   even when item headers and imports are unchanged.
5. **Full-text sync and absent cross-file lexical pre-filter:**
   `TextDocumentSyncKind::FULL` re-transmits entire file bodies on every edit,
   and cross-file features (`references`, `rename`, `workspace/symbol`) lack a
   lightweight lexical pre-filter to avoid typechecking untouched files.

---

## 3. System Architecture & Three-Lane Concurrency Model

The server separates **authoritative text, `SourceDatabase`, and scheduling
state** (single-threaded Main Loop), **read-only background disk discovery**
(off-Main-Loop module discovery returning pure deltas committed only by Main
Loop), **mutable semantic snapshot building** (single dedicated
`SemanticCoordinator` owning `&mut SemanticDb` and projected-`Arc` caches), and
**concurrent read-only computation** (three priority-isolated worker lanes) via
lock-free `Arc<WorldSnapshot>` publication.

```text
                      ┌──────────────────────────────────────────┐
  stdio / TCP ───────►│   Main Loop (Single Thread, Sole Writer  │◄─── FS Watcher / Timers
  (lsp_server)        │   of SourceDatabase & LocalGraph)        │
                      │ - Owns TextState, PendingRequestQueue,   │
                      │   active RunId, CancelRegistry, DiagStore│
                      │ - Applies incremental didChange (<1ms)   │
                      │ - Commits verified DiscoveredGraphDeltas │
                      │ - Dispatches ready requests or replies   │
                      │   ContentModified (-32801) if shifted    │
                      └──────┬────────────────────────────┬──────┘
                             │ 1. Frozen discovery inputs │ 3. Dispatches ready tasks
                             ▼                            ▼
    ┌─────────────────────────────────────┐    ┌────────────────────────────────────────┐
    │ Background Discovery -> MainLoop    │    │ 3 Priority-Isolated Worker Lanes       │
    │ Commit -> SemanticCoordinator       │    │                                        │
    │ - Read-only disk discovery computes │    │ Lane 1: Interactive Pool (High)        │
    │   pure DiscoveredGraphDelta (gen N) │    │   Runs ONLY on exact-revision ready    │
    │ - MainLoop validates gen, commits   │───►│   snapshots (no worker threads parked  │
    │   new FileIds & preserves overlays  │    │   waiting on coordinator!)             │
    │ - SemanticCoordinator (&mut         │    │                                        │
    │   SemanticDb) builds ProjectViews   │    │ Lane 2: Open-File Diagnostics (Med)    │
    │   for invalidated input_files only  │    │   Debounced; Sema + Lint on same       │
    │ - Emits ContextOutcome(gen N)       │    │   ProjectView; single-flight RunId     │
    └─────────────────────────────────────┘    │                                        │
                                               │ Lane 3: Whole-Workspace / External     │
                                               │   Check (Low, On-Save Only, <=cores/2) │
                                               │   Single-flight RunId; context-checked │
                                               └────────────────────────────────────────┘
```

### Transport Layer (`stdio` + Loopback TCP + Trace)

`lsp_server::Connection` already abstracts I/O behind channels. Transport
selection lives strictly at process startup (`cli.rs` + `transport.rs`) and has
zero effect on `MainLoop` or semantic modules:

- **Default (`stdio`):** `Connection::stdio()`. Stdout carries only LSP frames;
  logs and trace output go strictly to `stderr` or a configured file.
- **TCP Listen (`--listen 127.0.0.1:<port>`):** `lsp_server 0.10.0`'s
  `Connection::listen` blocks on `accept()` internally without exposing the
  bound address and has no public `TcpStream` constructor. Therefore,
  `transport.rs` binds `std::net::TcpListener::bind(addr)` directly, prints and
  flushes the actual `listener.local_addr()` (`kagari-analyzer: listening on
  <addr>`) to `stderr` **before** calling `accept()`, accepts one client
  connection, and bridges the accepted `TcpStream` onto `Connection::memory()`'s
  channel pair via two thin I/O threads using `lsp_server::Message::read` and
  `Message::write` (zero extra dependencies, uniform `Connection` for
  `MainLoop`, single session per run). Supports port `0` for test harnesses and
  CLion/LLDB attach debugging.
- **TCP Connect (`--connect 127.0.0.1:<port>` or `--socket <port>`):**
  Connects to an editor-owned local TCP listener (matching
  `vscode-languageclient` socket conventions). `LSP01` uses the same owned bridge
  as listen: `lsp-server` 0.10.0 does not expose a way to interrupt its TCP reader
  during teardown, and its TCP I/O errors can panic instead of returning a failure.
- **Security rule:** Reject any non-loopback `SocketAddr` (including `0.0.0.0`
  and `::`) before binding or connecting.
- **Observability (`--trace <stderr|path>`):** Lightweight structured line
  logger recording per-request method, `WorldGeneration`, wall-clock latency,
  cache status (hit/miss/firewall), and cancellation outcome.

### Snapshot Lifecycle, Single-Writer Commit, Lane Scheduling & Cancellation Rules

1. **Three-step state pipeline ("Main Loop Text → Background Discover → Main Loop Commit → Semantic Build"):**
   - **Sole writer invariant for `SourceDatabase` and authoritative `LocalGraph`:**
     Existing `LocalGraph::refresh_file` takes `&mut SourceDatabase` to register
     newly discovered files and bind `FileId`s. Moving that call onto a
     background thread would violate single-writer ownership and leave mutated
     files/bindings behind when a late result is discarded. Therefore:
     - **Step A — `TextState` (Main Loop, synchronous, never blocks):** Main Loop
       is the **sole writer** of `SourceDatabase` and the authoritative module
       graph. On `didOpen`/`didChange`/`didClose`, Main Loop updates overlay text,
       increments `TextGeneration(u64)`, cancels superseded Lane 2 `RunId`s, and
       starts a read-only background discovery task against a frozen input
       snapshot (`generation`, affected roots, current overlays). Main Loop
       **never** reads disk trees, parses, or calls `SemanticDb::snapshot`.
     - **Step B — Background Discovery & Main Loop Commit (per-root `DiscoveryId` + explicit supersede & failure transitions):**
       Main Loop tracks a per-root `RootDiscoveryState` (`Committed(id)` |
       `InFlight(id)` | `Failed { id, message }`) with a monotonic
       `DiscoveryId(u64)` per refresh of that root.
       - **Supersede transition (`InFlight(id1) → InFlight(id2)`):** Whenever a
         new edit or reload on `root` starts `InFlight(id2)` while `id1` is
         still running, Main Loop **immediately removes every `PendingRequest`
         with `waiting_discovery == Some((root, id1))` and replies once with
         `ContentModified` (`-32801`)**—never waiting for `id1` to return and
         never forwarding `id1`'s request onto `id2`'s new graph. *(Editing an
         independent sibling root `B` does NOT advance root `A`'s
         `DiscoveryId`.)*
       The read-only discovery task scans `root` off-Main-Loop and returns
       `MainLoopEvent::GraphDiscovered { root, discovery_id, result:
       Result<DiscoveredGraphDelta, String> }` (same contract for
       `DiskReloadFinished { root, discovery_id, result }`) without mutating
       `SourceDatabase`. When Main Loop receives the event:
       - If `discovery_id` is not `root`'s current `InFlight(id)` (e.g., `G1`
         added `mod child;` on `root` and `G2` withdrew it on `root`, advancing
         `root` to `InFlight(id2)`), Main Loop **discards the superseded delta
         or error**—zero files registered, zero bindings mutated (any requests
         that waited on `(root, id1)` were already closed on the transition).
       - If `result` is `Ok(delta)` for `root`'s active `InFlight(id)`, first
         check the frozen overlays and whether a sibling root accepted conflicting
         disk bases after the scan began. Track base changes independently of
         effective overlay revisions; retry the whole scan on conflict rather than
         mixing old graph bindings and new bytes. For a valid delta, Main Loop
         atomically registers new base files in `SourceDatabase`
         (preserving active overlays!), updates the authoritative graph, marks
         `root` as `Committed(id)`, resolves `PendingRequest.required_contexts`
         for requests bound to `(root, id)`, captures an immutable consistent
         `SourceSnapshot` + module bindings, and sends it to
         `SemanticCoordinator`.
       - If `result` is `Err(message)` for `root`'s active `InFlight(id)` (e.g.,
         `PhysicalTree::discover` or manifest reload fails before semantic
         building starts), Main Loop **preserves previously committed
         `SourceDatabase` / `LocalGraph` inputs untouched** (no partial
         mutation), transitions `root` to `Failed { id, message }` (retained
         until `root`'s next refresh so requests arriving *after* the failure
         immediately receive `RequestFailed` instead of hanging!), refuses to
         treat the stale graph as the result of the new edit, and terminates
         every `PendingRequest` bound to `(root, id)` with **exactly one**
         `RequestFailed` reply—without affecting sibling roots.
     - **Step C — `SemanticCoordinator` (1 dedicated builder thread):**
       Exclusively owns `&mut SemanticDb` and the projected-`Arc<SourceFile>`
       cache (zero `&mut SourceDatabase` access!). It coalesces queued consistent
       inputs, rebuilds only `ContextKey`s whose **`ContextVersion`** changed,
       and emits an explicit terminal **`ContextOutcome`** (`Ready`,
       `RecoveryDiagnostics` e.g. on `AnalysisError::ModuleIdentity`, `Failed`,
       or `Superseded`) per affected `(ContextKey, WorldGeneration)`—so one
       broken context never blocks sibling contexts or strands pending requests.
2. **Lane 1 (Interactive Request Pool) & Exact-Context/Revision Request Binding:**
   - Sized to `max(2, available_parallelism - 1)` worker threads.
   - **Never interpret `G1` coordinates against `G2` text, never treat a pending-discovery graph as current, and guarantee every request receives exactly one reply:**
     - Pure text/syntax requests (`formatting`, `rangeFormatting`,
       `foldingRange`, `selectionRange`) read the exact `SourceSnapshot` from
       `TextState` at `req_generation` and dispatch immediately to Lane 1.
     - Semantic requests bind their exact **`(target_file, target_revision,
       required_contexts: Vec<(ContextKey, ContextVersion)>)`** (or a
       `PendingDiscovery` requirement if the affected root's graph discovery has
       not yet committed—never mistaking the previous `ContextVersion` for the
       current one!). If every required context already has a `Ready`
       `ContextSnapshot` matching that exact `ContextVersion`, Main Loop
       dispatches immediately to Lane 1.
     - Otherwise, Main Loop parks the request in `PendingRequestQueue` (zero
       Lane 1 worker threads occupied).
     - When `ContextOutcome` arrives (or when a newer edit mutates
       `target_file` or a required `ContextVersion` before dispatch):
       - All required contexts `Ready` at the exact bound versions → dispatch to
         Lane 1.
       - Any required context ends in `RecoveryDiagnostics` → Main Loop replies
         promptly (e.g., `Ok(None)` for `definition`) while publishing the
         recovered diagnostics through `DiagnosticStore` (no hang waiting for a
         future edit or cancellation!).
       - Any required context ends in `Failed` → reply `RequestFailed`.
       - Coalesced/`Superseded` with changed `target_revision` or
         `ContextVersion` → reply `ContentModified` (`-32801`).
       - `$/cancelRequest` → remove/cancel and reply `RequestCancelled` (`-32800`).
       Main Loop enforces **exactly-once reply** per `RequestId`.
3. **Lane 2 (Open-File Diagnostics & In-Process Lint):**
   - Triggered by a debounce timer (default **150 ms** after the last
     `didChange`, **0 ms** on `didOpen` / `didSave` / `refreshDeclarations`).
   - **Single-flight by `RunId(u64)`:** Every scheduled Lane 2 run receives a
     fresh monotonic `RunId` and cancels the prior `RunId`'s token. Main Loop
     rejects any `DiagnosticsReady` whose `run_id != active_lane2_run_id` or
     whose `ContextInputStamp` / live open-document `(revision, version)` no
     longer matches—even when no newer bucket has been created yet.
   - Processes the most recently edited / active open document first, streaming
     `publishDiagnostics` per file, and runs `kagari-lint::lint_files` on the
     **same `ProjectView`** produced by Sema.
4. **Lane 3 (Whole-Workspace Check & External Tool Runner):**
   - **Never triggered on `didChange`.** Triggered only on `didSave`, workspace
     manifest/lock reload, or an explicit `kagari/runCheck` request.
   - **Single-flight by `RunId(u64)` + throttled concurrency:** Consecutive
     `didSave` events on the exact same revision receive distinct `RunId`s so
     the newer run cleanly preempts the older one. Concurrency is capped at
     `max(1, available_parallelism / 2)` so Lane 1 always retains CPU headroom.
   - **Dependency-closure validation & verifiable external input provenance:**
     - In-process `WorkspaceCheck` stamps every bucket with its exact
       `ContextVersion` (covering `ContextKey`, `PackageEnvironment`—dependency
       aliases, prelude, selection fingerprint—effective module bindings, and
       revisions of **all** `input_files` in that context's closure, not just
       the single error-reporting file!). If a dependency `lib` or a manifest
       dependency alias changes while `app` stays untouched, `app`'s stale
       `WorkspaceCheck` bucket is immediately invalidated/suppressed during
       update, clear, AND re-merge.
     - External check tools (`ExternalCheck`, e.g., `kg check --message-format
       json`) are published as verified current-editor diagnostics **only** when
       the tool's exact read inputs are provable—either the tool reports
       verifiable input fingerprints/revisions in its output, or the runner
       executes the tool against a **frozen materialized snapshot** whose exact
       input fingerprints are verified against live `TextState` at merge time.
       If an arbitrary user-configured command cannot prove which bytes it read,
       its output is **not** published as verified live-editor diagnostics.

---

## 4. Crate & Module Responsibility Split

All new modules follow `AGENTS.md` code-structure rules (`foo.rs` + `foo/`
children, no `mod.rs`, strict < 1,200 effective LOC per file, explicit imports).

### Cross-Crate Ownership

| Crate | New / Updated Responsibility | Explicitly Out of Scope |
| :--- | :--- | :--- |
| `kagari-source` | Incremental UTF-16 `TextChange` application on open overlays reusing `LineIndex`; per-file `Revision` & `dirty` tracking | LSP JSON types, filesystem watching |
| `kagari-sema` | **Body-only Firewall** in `ParsedModule`/`LoweredModule`/`SemanticCache`; non-thrashing `SourceCache` (workspace-pinned + LRU); incremental `ProjectView` reuse; configurable cache budgets | Thread pools, LSP protocol, debouncing |
| `kagari-format` | Called read-only by `kagari-analyzer` binary for `textDocument/formatting` and scoped `textDocument/rangeFormatting` (`format_range` over enclosing complete AST items/statements, refusing malformed syntax per spec) | Formatting incomplete/error ASTs |
| `kagari-lint` | Called in-process on Lane 2's shared `ProjectView` for open-file lint diagnostics | Separate parsing or process spawning |
| `kagari-analyzer` (lib) | Protocol-neutral queries (`HoverInfo`, `CompletionList`, `SymbolOutline`, `ReferenceHit`, `RenamePlan`), `EditorWorkspace`, and `LexicalIndex` | `lsp_server`, `lsp_types`, CLI flags, threading |
| `kagari-analyzer` (bin) | CLI/transport (stdio + loopback TCP), `MainLoop`, 3-lane `Scheduler`, `DiagnosticStore`, `CancelRegistry`, LSP handler projections | Compiler lowering, MIR, runtime, SDK |
| `editors/{vscode,zed}` | Client process launch (stdio default, optional TCP debug setting), configuration schema, client-side tests | Duplicating semantic logic |

### `kagari-analyzer` Binary Module Layout

```text
crates/kagari-analyzer/src/
├── main.rs               # Thin entrypoint: parse CLI -> run transport -> ExitCode
├── cli.rs                # TransportMode (Stdio/Listen/Connect), loopback validation, TraceConfig
├── transport.rs          # lsp_server::Connection builder + TraceSink timing/cache logger
├── main_loop.rs          # Single-threaded event loop (sole SourceDatabase/LocalGraph writer, PendingRequestQueue)
├── coordinator.rs        # Read-only disk discovery + dedicated SemanticCoordinator (&mut SemanticDb + projected-Arc cache)
├── state.rs              # TextState, ServerConfig, WorldSnapshot, ContextSnapshot, CancelRegistry
├── scheduler.rs          # 3-lane worker pools (interactive, debounced diag, on-save check)
├── check_runner.rs       # Lane 3 whole-workspace Sema/Lint sweep & optional external check tool
├── diagnostics.rs        # DiagnosticStore, DiagnosticSource, dirty-buffer guard, merge/publish
├── protocol.rs           # URI validation, UTF-16 Span <-> Range, incremental edit decoding
├── watch.rs              # Debounced DeclarationWatch + kagari/refreshDeclarations
├── handlers.rs           # Request/notification router
└── handlers/
    ├── lifecycle.rs      # initialize, initialized, shutdown, exit, $/cancelRequest
    ├── workspace.rs      # didChangeConfiguration, didChangeWorkspaceFolders, willRenameFiles
    ├── sync.rs           # didOpen, didChange (incremental + full), didSave, didClose
    ├── navigation.rs     # definition, typeDefinition, implementation, documentHighlight
    ├── hover.rs          # textDocument/hover (type + signature + docs)
    ├── completion.rs     # textDocument/completion + completionItem/resolve (with auto-import)
    ├── signature.rs      # textDocument/signatureHelp
    ├── symbols.rs        # documentSymbol + workspace/symbol + foldingRange + selectionRange
    ├── formatting.rs     # textDocument/formatting + textDocument/rangeFormatting
    ├── references.rs     # two-stage textDocument/references
    ├── rename.rs         # prepareRename + rename
    ├── code_actions.rs   # textDocument/codeAction + codeAction/resolve (auto-import, quick fixes)
    ├── semantic_tokens.rs# semanticTokens/full, semanticTokens/full/delta, semanticTokens/range
    ├── inlay_hints.rs    # textDocument/inlayHint
    ├── hierarchy.rs      # callHierarchy (incoming/outgoing) + typeHierarchy (super/subtypes)
    └── code_lens.rs      # textDocument/codeLens + codeLens/resolve
```

*(Library crate modules stay under `lib.rs`: `workspace/`, `snapshot.rs`,
`file.rs`, `calls.rs`, `declarations.rs`, `documentation.rs`, `methods.rs`,
`navigation.rs`, plus new `lexical_index.rs` and `ide/` protocol-neutral
projections.)*

---

## 5. Core Data Structures & Contracts

### 5.1 Transport & Observability (`cli.rs`, `transport.rs`)

```rust
pub(crate) enum TransportMode {
    Stdio,
    /// Bind a loopback socket, accept one LSP client, run one session, exit.
    TcpListen(std::net::SocketAddr),
    /// Connect to an editor-owned loopback socket (e.g. --connect / --socket).
    TcpConnect(std::net::SocketAddr),
}

pub(crate) struct LaunchConfig {
    pub(crate) transport: TransportMode,
    pub(crate) trace: TraceTarget, // Off | Stderr | File(PathBuf)
    pub(crate) debounce_ms: u64,   // Default: 150
    pub(crate) max_check_threads: usize, // Default: max(1, cores / 2)
}
```

Invariant: `cli::parse` rejects any `SocketAddr` where `!addr.ip().is_loopback()`.

### 5.2 Immutable World Snapshot & Package-Context Isolation (`state.rs`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct WorldGeneration(pub(crate) u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct WorkspaceRootId(pub(crate) u32);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum ContextKey {
    /// Truly rootless local file outside all registered workspace roots, or a
    /// virtual/`untitled:` document (bundled foundation only; no root exports).
    Rootless,
    /// Loose (non-package) file under one workspace root (longest-prefix match),
    /// inheriting that root's Host declaration export environment (`aliases`/`prelude`).
    RootLoose {
        root: WorkspaceRootId,
    },
    /// One resolved workspace package selection under a multi-root folder.
    Package {
        root: WorkspaceRootId,
        selection: kagari_package::identity::PackageSelection,
    },
}

/// Live server configuration hot-reloaded via `workspace/didChangeConfiguration`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServerConfig {
    pub(crate) lint_enabled: bool,
    pub(crate) inlay_hints: InlayHintConfig,
    pub(crate) code_lens: CodeLensConfig, // references/implementations toggles
    pub(crate) check_on_save: CheckOnSaveMode, // InProcess | External(ExternalCheckCmd) | Off
    pub(crate) debounce_ms: u64,
    pub(crate) max_check_threads: usize,
}

/// Unified semantic-context version shared by requests, views, and diagnostics.
/// Canonical digest over: `ContextKey`, `PackageEnvironment` (dependency aliases,
/// prelude, selection fingerprint), effective `(FileId, Revision, ModuleIdentity)`
/// bindings for every file in `input_files`, and `AnalysisInputs` settings.
/// Changing a manifest alias invalidates `ContextVersion` even if zero `.kgr`
/// file revisions changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ContextVersion(pub(crate) [u8; 32]);

/// Live validity state of a context in Main Loop. While graph/manifest discovery
/// is in-flight for a root, affected contexts are `PendingDiscovery` so an older
/// `ContextVersion` is never mistaken for the current one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LiveContextState {
    Known(ContextVersion),
    PendingDiscovery,
}

/// Immutable semantic state for one package selection at a known `ContextVersion`.
/// Tracks the exact transitive closure of physical files that fed `view`.
pub(crate) struct ContextSnapshot {
    pub(crate) key: ContextKey,
    pub(crate) version: ContextVersion,
    /// Owned member files of this package selection.
    pub(crate) owned_files: BTreeSet<FileId>,
    /// Exact transitive input closure (owned + dependency + host-export files)
    /// consumed when building `view`; any change in this set or its bindings/
    /// `PackageEnvironment` produces a new `ContextVersion`.
    pub(crate) input_files: BTreeSet<FileId>,
    pub(crate) view: kagari_sema::db::ProjectView,
}

/// Explicit terminal outcome for every `(ContextKey, WorldGeneration)` build.
pub(crate) enum ContextOutcome {
    Ready(Arc<ContextSnapshot>),
    /// e.g. `AnalysisError::ModuleIdentity`: no `ProjectView`, but recovered
    /// diagnostics are published and waiting requests terminate cleanly.
    RecoveryDiagnostics {
        key: ContextKey,
        version: ContextVersion,
        diagnostics: BTreeMap<FileId, Vec<kagari_source::diagnostic::Diagnostic>>,
    },
    Failed {
        key: ContextKey,
        version: ContextVersion,
        message: String,
    },
    Superseded {
        key: ContextKey,
        version: ContextVersion,
    },
}

/// Cached previous semantic-token encoding for `textDocument/semanticTokens/full/delta`.
#[derive(Debug, Clone)]
pub(crate) struct SemanticTokenEntry {
    pub(crate) result_id: Box<str>,
    pub(crate) tokens: Arc<[lsp_types::SemanticToken]>,
}

/// Complete read-only semantic world published by `SemanticCoordinator` for a
/// specific `TextGeneration`, shared lock-free across all three worker lanes.
pub(crate) struct WorldSnapshot {
    pub(crate) generation: WorldGeneration,
    pub(crate) config: Arc<ServerConfig>,
    pub(crate) sources: kagari_source::source_database::SourceSnapshot,
    pub(crate) open_files: Arc<BTreeSet<FileId>>,
    /// Exact client document versions at this generation (for publishDiagnostics).
    pub(crate) open_versions: Arc<HashMap<FileId, (lsp_types::Uri, i32)>>,
    /// Per-package semantic contexts; rebuilt for every selection whose
    /// `input_files` closure contains a changed file (or whose graph changed).
    pub(crate) contexts: Arc<HashMap<ContextKey, Arc<ContextSnapshot>>>,
    /// Lightweight per-file outline + identifier/alias index for two-stage search.
    /// `None` only while initial cold-start indexing is still in progress.
    pub(crate) lexical_index: Option<Arc<crate::lexical_index::LexicalIndex>>,
    /// Previous full semantic tokens per open file for delta encoding.
    pub(crate) semantic_tokens: Arc<HashMap<FileId, SemanticTokenEntry>>,
}
```

**Dependency-closure invalidation & multi-owner file semantics:**
In a multi-package workspace (e.g., `app → lib` plus an independent `tool`),
modifying `lib` invalidates **every** `ContextSnapshot` whose `input_files`
closure contains the edited file—so **both `lib` and `app`** are rebuilt and
`app` immediately observes `lib`'s updated signatures, while independent `tool`
(whose `input_files` excludes `lib`) retains the exact same `Arc<ContextSnapshot>`
(`Arc::ptr_eq`). When a physical file is owned by multiple package contexts,
importer-free navigation continues to enforce
`ContextAnalysis::common_definition` agreement semantics (returning a target
only when all owning contexts agree).

### 5.3 Main Loop State, Events, and Cancellation Registry (`state.rs`, `main_loop.rs`)

```rust
/// Monotonic identifier distinguishing every scheduled Lane 2 or Lane 3 run,
/// including consecutive `didSave` events on the exact same document revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct RunId(pub(crate) u64);

/// Exact input provenance for validating diagnostic publication, clearing, and re-merge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DiagnosticInputStamp {
    /// In-memory snapshot input (Lane 2 Sema/Lint and in-process Lane 3 WorkspaceCheck).
    /// Binds both the reporting file's live revision and the full participating
    /// context's `ContextVersion` (source revisions + module bindings + `PackageEnvironment`).
    InProcess {
        context: ContextKey,
        context_version: ContextVersion,
        file_revision: kagari_source::identity::Revision,
        client_version: Option<i32>,
    },
    /// Verifiable input set observed by an external tool (either tool-reported input
    /// digests or a runner-frozen snapshot whose exact context & file inputs were captured).
    VerifiedExternal {
        context: ContextKey,
        context_version: ContextVersion,
        file_content_digest: [u8; 32],
    },
}

/// Monotonic identifier for one discovery/reload task of a specific workspace root.
/// Independent of edits to sibling roots so interleaved multi-root edits never
/// strand requests waiting on an unrelated root's active discovery task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct DiscoveryId(pub(crate) u64);

/// Per-root discovery lifecycle owned exclusively by Main Loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RootDiscoveryState {
    Committed(DiscoveryId),
    InFlight(DiscoveryId),
    /// Retained until this root's next refresh so subsequent requests fail immediately.
    Failed { id: DiscoveryId, message: String },
}

/// Interactive semantic request parked in Main Loop while awaiting its exact
/// required contexts (occupies zero Lane 1 worker threads).
pub(crate) struct PendingRequest {
    pub(crate) id: lsp_server::RequestId,
    /// When the target root has an `InFlight(discovery_id)` task at request
    /// arrival, bind to that exact per-root discovery task (NOT global
    /// `WorldGeneration`!). If the root is already `Failed`, Main Loop replies
    /// `RequestFailed` immediately without parking.
    pub(crate) waiting_discovery: Option<(WorkspaceRootId, DiscoveryId)>,
    pub(crate) target_file: FileId,
    pub(crate) target_revision: kagari_source::identity::Revision,
    /// Exact owning/required context versions bound when the request arrived
    /// (or populated when `waiting_discovery` commits `Ok(delta)`).
    pub(crate) required_contexts: Option<Vec<(ContextKey, ContextVersion)>>,
    pub(crate) request: lsp_server::Request,
}

pub(crate) struct CancelRegistry {
    /// Active interactive LSP requests (pending or running on Lane 1).
    requests: HashMap<lsp_server::RequestId, CancellationToken>,
    /// Active Lane 2 open-file diagnostic run (single-flight by RunId).
    open_diagnostics: Option<(RunId, WorldGeneration, CancellationToken)>,
    /// Active Lane 3 whole-workspace / external check run (single-flight by RunId).
    workspace_check: Option<(RunId, WorldGeneration, CancellationToken)>,
}

pub(crate) enum MainLoopEvent {
    Lsp(lsp_server::Message),
    /// Pure read-only disk discovery outcome awaiting Main Loop `DiscoveryId` check & commit.
    /// `Err` preserves previously committed inputs, records `RootDiscoveryState::Failed`,
    /// and terminates pending requests bound to `(root, discovery_id)` with `RequestFailed`.
    GraphDiscovered {
        root: WorkspaceRootId,
        discovery_id: DiscoveryId,
        result: Result<DiscoveredGraphDelta, String>,
    },
    /// Terminal outcome for one `(ContextKey, WorldGeneration)` build.
    ContextCompleted {
        generation: WorldGeneration,
        outcome: ContextOutcome,
    },
    InteractiveReply {
        id: lsp_server::RequestId,
        response: lsp_server::Response,
        trace: RequestTrace,
    },
    DiagnosticsReady {
        run_id: RunId,
        source: DiagnosticSource,
        context: ContextKey,
        file: FileId,
        stamp: DiagnosticInputStamp,
        diagnostics: Vec<lsp_types::Diagnostic>,
    },
    WorkspaceCheckFinished {
        run_id: RunId,
        source: DiagnosticSource,
        context: ContextKey,
        context_version: ContextVersion,
        completed_files: BTreeSet<FileId>,
    },
    DebounceTick {
        generation: WorldGeneration,
    },
    DiskReloadFinished {
        root: WorkspaceRootId,
        discovery_id: DiscoveryId,
        result: Result<DiskReloadDelta, String>,
    },
}
```

Zero locks cross thread boundaries for Main Loop state: background discovery,
`SemanticCoordinator`, and worker lanes communicate strictly by sending
`MainLoopEvent` variants back to the Main Loop channel. Main Loop wakes
`PendingRequestQueue` entries on `ContextCompleted` and guarantees
**exactly-once reply** for every `RequestId` (dispatching on exact match,
replying cleanly on `RecoveryDiagnostics`/`Failed`, or returning
`ContentModified` (`-32801`) if the target file or required `ContextVersion`
changed).

### 5.4 Multi-Source, Multi-Context Diagnostic Store & Stale-Result Guard (`diagnostics.rs`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum DiagnosticSource {
    /// Lane 2: Fast syntax + HIR + Sema diagnostics for open files.
    Sema,
    /// Lane 2: In-process kagari-lint diagnostics over the same ProjectView.
    Lint,
    /// Lane 3: Background whole-workspace Sema/Lint sweep.
    WorkspaceCheck,
    /// Lane 3: External check tool with verifiable input provenance (e.g. frozen snapshot).
    ExternalCheck,
}

pub(crate) struct SourceBucket {
    pub(crate) run_id: RunId,
    pub(crate) stamp: DiagnosticInputStamp,
    pub(crate) items: Vec<lsp_types::Diagnostic>,
}

pub(crate) struct DiagnosticStore {
    /// Keyed by `(FileId, (DiagnosticSource, ContextKey))` so a shared physical
    /// file owned by multiple package contexts merges all valid contexts rather
    /// than letting a later empty context overwrite an earlier error context.
    buckets: BTreeMap<FileId, BTreeMap<(DiagnosticSource, ContextKey), SourceBucket>>,
    /// Live open-document `(revision, client_version, content_digest)` state.
    live_documents: HashMap<FileId, LiveDocumentState>,
    /// Current live `ContextVersion` per `ContextKey` (`PendingDiscovery` while
    /// graph/manifest refresh is in-flight).
    live_contexts: HashMap<ContextKey, LiveContextState>,
}
```

**Merge, clear & publish invariants:**
1. **Per-context bucketing (no last-arrival-wins on shared files):**
   - Buckets are stored and cleared per `(FileId, DiagnosticSource, ContextKey)`.
     If a shared physical file has a type error in selection `A` and zero errors
     in selection `B`, publishing merges all still-valid `(source, context)`
     buckets—producing identical diagnostics regardless of whether `A` or `B`
     completes first.
2. **Active `RunId`, `ContextVersion` & live-document admission (blocks stale-first arrivals & dependency/alias drift):**
   - On **update (`DiagnosticsReady`)**, **clear (`WorkspaceCheckFinished`)**,
     **and re-merge of existing buckets** (e.g., after editing dependency `lib`
     or changing a manifest dependency alias without touching any `.kgr` file),
     Main Loop verifies:
     - `run_id == active_run_id` for that lane (for incoming events);
     - `live_contexts[context] == LiveContextState::Known(stamp.context_version)`
       (suppressing/evicting any bucket whose `ContextVersion` is stale or
       whose root is `PendingDiscovery`);
     - For open files, `file_revision` / `client_version` matches
       `live_documents[f]` (blocking late `G1` results even before any `G2`
       bucket exists).
3. **Verifiable external input provenance (`ExternalCheck`):**
   - `ExternalCheck` buckets are keyed by `(ExternalCheck, context)` and
     admitted **only** with `DiagnosticInputStamp::VerifiedExternal` produced
     from either tool-reported input digests or a runner-frozen snapshot, and
     are suppressed on merge whenever `file_content_digest` or `context_version`
     no longer matches live `TextState`. Arbitrary external commands that cannot
     prove which bytes they read are never published as verified live-editor
     diagnostics.
4. **Deterministic ordering:** Merged diagnostics across all valid
   `(source, context)` buckets are sorted by
   `(start.line, start.character, end.line, end.character, source, code, message)`
   and deduplicated before emitting `textDocument/publishDiagnostics`.

#### Compiler evidence and document versions

The open-file worker and the in-process workspace checker share
[one projection](../crates/kagari-analyzer/src/check_runner.rs) from a
physical batch of checked diagnostics. Inline modules share byte offsets
with their containing document. The [LSP adapter](../crates/kagari-analyzer/src/language/diagnostics.rs)
converts each [detached record](spec/error-reporting.md#source-tool-diagnostics)
to UTF-16 using the matching source revision for each location. Only a real
primary location can identify a document diagnostic. The primary label,
notes, help and suggested changes remain readable in the diagnostic.
Valid secondary locations become `relatedInformation`. A missing secondary
location retains its explanation. Lints use the same projection with the
`kagari-lint` source. External diagnostics still require their input receipts.

The [code action handler](../crates/kagari-analyzer/src/handlers/code_actions.rs)
checks selected diagnostics against each owning context. It combines
compiler alternatives with the existing import, trait and lint plans.
Compare evidence across owners before deduplicating identical edits.
A fix proposed for one root alone cannot change a file shared with a
disagreeing root. Each request pins the physical snapshot, open document
versions and committed ownership graphs. Workers check editability only
for actual targets. A code action does not wait for unrelated roots.

Compiler fixes require `workspace.workspaceEdit.documentChanges` and an
open editable document with a known client version for every edit. An
alternative is one group. One stale, overlapping or invalid edit withholds
the entire group. `MaybeIncorrect` requires a choice and is never preferred.
Templates and advice remain text. Existing single-file IDE actions can
still use `changes` on clients without versioned edits.

With `dataSupport` and `resolveSupport.properties` containing `edit`, the
server returns a deferred action. On resolution it recomputes the plan and
checks its identity against current inputs, including related locations.
An unchanged source revision can have a new document version after an
identical text change. Only the actual LSP version belongs in each
`TextDocumentEdit`. The client uses those versions when applying the group.

### 5.5 Two-Stage Lexical Index & Sound Rename Model (`kagari-analyzer/src/lexical_index.rs`)

```rust
#[derive(Debug, Clone)]
pub(crate) struct OutlineSymbol {
    pub(crate) name: Box<str>,
    pub(crate) kind: OutlineKind, // Function | Struct | Enum | Trait | Impl | Const | Static | Module
    pub(crate) span: kagari_base::span::Span,
    pub(crate) container: Option<Box<str>>,
}

/// Recorded import/re-export alias edge (`use ...::target as alias;`) in a file.
#[derive(Debug, Clone)]
pub(crate) struct AliasEdge {
    pub(crate) target_name: Box<str>,
    pub(crate) alias_name: Box<str>,
}

#[derive(Debug, Clone)]
pub(crate) struct FileLexicalSummary {
    pub(crate) revision: kagari_source::identity::Revision,
    pub(crate) outline: Arc<[OutlineSymbol]>,
    /// Sorted, deduplicated identifiers appearing in this file (lexer-only).
    pub(crate) identifiers: Arc<[Box<str>]>,
    /// Import/re-export alias edges used to expand lexical candidates soundly.
    pub(crate) aliases: Arc<[AliasEdge]>,
}

/// Persistent immutable index updated per-file on edit (Copy-on-Write / structural sharing).
#[derive(Debug, Clone, Default)]
pub(crate) struct LexicalIndex {
    files: BTreeMap<FileId, Arc<FileLexicalSummary>>,
    /// Inverted index: identifier -> sorted FileIds mentioning that token.
    postings: HashMap<Box<str>, Arc<[FileId]>>,
    /// Reverse alias graph: target_name -> local alias names introduced anywhere.
    alias_names: HashMap<Box<str>, Arc<[Box<str>]>>,
}
```

- **Soundness rule — may over-select, must NEVER under-select:**
  1. **Workspace-wide consumer-selection expansion (critical for `app → lib`):**
     Because each `ContextSnapshot` builds `ProjectView` along the dependency
     direction (`lib`'s closure does **not** include downstream consumer `app`),
     every cross-file query (`references`, `rename`, `implementation`,
     `incomingCalls`) MUST first determine **all workspace package selections
     that may consume the declaring package** (the declaring selection itself
     plus all transitive reverse-dependent selections, e.g., both `lib` and
     `app`), and verify candidates in **each consumer selection's `ProjectView`**.
  2. **Alias transitive closure:** Before querying `postings`, expand `S.name`
     through `alias_names` transitively (e.g., if `pub use math::calculate as damage;`
     exists, files containing `damage` are included in the candidate set even if
     they never mention `calculate`).
  3. **Exact Kagari visibility scopes (never narrower than language visibility):**
     Candidate scope is computed from the symbol's **actual visibility**:
     - Function-local bindings: enclosing function body only.
     - `private` module items: declaring module + its entire descendant
       submodule file subtree (accessible via `super::`).
     - `pub(super)` items: parent module + the parent's entire descendant
       submodule file subtree (including sibling modules such as `b.kgr`
       calling `super::a::tick()`!).
     - `pub(crate)` items: all files of the owning package/crate.
     - `pub` items: all consumer workspace selections (item 1 above).
  4. **Conservative fallback when index is warming up:** If
     `WorldSnapshot.lexical_index` is `None` (initial cold-start scan still
     running) or missing a file revision, fall back conservatively to scanning
     **all files across every consumer selection's `ProjectView`** (e.g., both
     `lib` and `app`, not just `lib`!) so cold-index and hot-index return
     identical reference and rename sets.
  5. **Call edges are distinct from references (`callHierarchy`):**
     `incomingCalls` and `outgoingCalls` share a dedicated Sema **"checked call
     site → static callee target"** relation—never blindly reusing `references`
     (a value reference like `val cb = target;` is NOT a call, while a protocol
     call `f(value)` dispatching to `Fn::call` IS a call even with no `call`
     token in source, so lexical pre-filtering must not drop protocol-call
     candidates solely for lacking the token `call`).
- **Explicit separation of `ReferenceSite` vs. `RenameEdit`, module renames, & dual-namespace import safety:**
  - `references` returns **all** semantic reference sites resolving to the
    canonical `DeclarationId` across all consumer selections, including calls
    made through explicit aliases (`damage()`).
  - `rename` distinguishes direct spellings from explicit `as alias` rebindings:
    - Renaming the target declaration `calculate` rewrites direct references and
      the target segment of `use math::calculate as damage;`, while **preserving**
      the local alias identifier `damage` and calls to `damage()`.
    - Renaming the local alias `damage` rewrites only the alias binding and its
      uses, leaving `calculate` untouched.
  - **`workspace/willRenameFiles`:** Scoped to verified **same-parent module
    renames** (e.g., `math.kgr` → `calc.kgr`), reusing `ReferenceSite !=
    RenameEdit`: rewrites `mod`, `use` target segments, expression paths (e.g.,
    `crate::math::sum()` with no `use`), and type paths resolving to the old
    `ModuleIdentity`, while **preserving** explicit module alias spellings
    (`use crate::math as m;` → `use crate::calc as m;` with `m::sum()`
    untouched). Cross-parent file moves (which would require migrating `mod`
    declarations across parent modules) return no edit (`None`) rather than
    emitting partial/broken rewrites.
  - **Dual-namespace (`Type` + `Value`) auto-import conflict check & LSP edit discipline:**
    Because a single named `use ...::Token;` imports both available `Type` and
    `Value` namespaces in Kagari (checked independently for conflicts), both
    `codeAction` auto-import and completion auto-import share one conflict
    checker: if importing `Token` would collide in *either* namespace (e.g.,
    local `fn Token()` already exists when resolving type `Token`), return a
    qualified-path insertion as the completion item's **primary `textEdit`**
    (never in `additionalTextEdits`, which `lsp-types 0.97.0` forbids from
    overlapping the primary edit), or omit the unsafe `use` edit. Non-overlapping
    `use` insertions go in `additionalTextEdits` (deferred to
    `completionItem/resolve` only when the client advertises `additionalTextEdits`
    in `resolveSupport.properties`).
  - **Multi-selection conflict rejection:** If the same physical span resolves
    to conflicting declarations or incompatible meanings across two owning
    workspace selections, `prepareRename` / `rename` rejects the unsafe rename
    rather than producing a corrupt `WorkspaceEdit`.

### 5.6 `kagari-sema` & `DiskProject` Cache Hardening

To eliminate cache misses on 100k–500k LOC real disk projects, **three targeted
upgrades** work together:

1. **Projected `Arc<SourceFile>` reuse in `DiskProject` + non-thrashing LRU `SourceCache` ([source_database.rs](../crates/kagari-source/src/source_database.rs), [source_cache.rs](../crates/kagari-sema/src/db/source_cache.rs)):**
   - Keep `SourceCache::DocumentKey`'s strict provenance check (`Arc::ptr_eq` on
     `Arc<SourceFile>` + `ParseLimits`)—do **not** weaken `DocumentKey` to a bare
     `FileId` (which would hide revision, module-binding, or copied-source
     changes).
   - Inside `DiskProject`, cache projected `Arc<SourceFile>` views keyed by
     exact `(physical_source_ptr_and_revision, ModuleIdentity)` so
     `project_modules()` reuses the exact same `Arc<SourceFile>` allocation for
     unchanged files across consecutive projections instead of calling
     `Arc::new(file.with_module(module))` every time.
   - Replace `SourceCache`'s fixed `DOCUMENT_CAPACITY = 128` FIFO queue with an
     **LRU cache** whose capacity scales to at least
     `max(4096, active_snapshot_files + 256)` (pinning active snapshot files
     during `prepare()`), and verify hit rates on the **real `DiskProject`
     two-projection path** (not only synthetic shared-`Arc` snapshots).

2. **Narrowed Body-Only Firewall in `workspace_key` ([semantic_cache.rs](../crates/kagari-sema/src/db/semantic_cache.rs)):**
   - Partition per-file parse/lowering diagnostics into:
     - **Header-affecting diagnostics** (`has_header_errors: bool`): syntax or
       lowering errors outside balanced delimited **executable function/method
       bodies** (including malformed `use`, `struct`, `enum`, `trait`, `impl`,
       `const`, `static`, `fn` signatures, or unbalanced braces escaping a body).
     - **Function-body-contained diagnostics**: syntax/recovery errors strictly
       confined inside a balanced executable `{ ... }` function/method body
       whose item signature skeleton (`items_fingerprint`) and import graph
       (`participation_fingerprint`) were cleanly recovered.
   - Update `workspace_key()` to return `Ok(None)` when `has_header_errors` is
     true, while allowing `PureSignatures` cache reuse when only function-body-
     contained errors exist and recovered declarations + participating packages
     are equivalent.
   - **Explicitly preserve existing `const` & per-body invalidation contracts:**
     `const` initializers are **excluded** from the body-only bypass—`BodyReuse::new`
     continues to hash required `const` owner fingerprints and `ConstLimits`
     (preserving `constant_owner_changes_and_budget_invalidate_importing_bodies`),
     and diagnostic-bearing bodies continue to enforce
     `CachedBody.diagnostic_geometry`.
   - Also make `SemanticCache` budgets (`BODY_CAPACITY`, `SIGNATURE_CAPACITY`,
     `CONSTANT_OWNER_CAPACITY`) configurable via `SemanticCacheLimits` with LRU
     eviction.

**Correctness oracle for the Body-Only Firewall:**
Every Body-only Firewall acceptance test must compare the hot-cached
`SemanticDb` result against a **fresh cold `SemanticDb`** on the exact same
recovered input (verifying identical signatures, body types, and diagnostic
locations/messages)—never asserting `CacheHits > 0` alone.

### 5.7 Full-Context Completion Engine & Interactive Reactivity (`LSP06`–`LSP08`)

Hands-on editor testing and the [toolchain/LSP architecture review](toolchain-and-frontend-architecture-review.md#5-lsp-kagari-analyzer-architecture--reactivity)
showed that `LSP01`–`LSP05` delivered the concurrent server shell, navigation,
and refactoring infrastructure, while leaving two critical editing gaps:

1. **Per-keystroke latency stall:**
   - [main_loop/sync.rs](../crates/kagari-analyzer/src/main_loop/sync.rs#L141-L146)
     triggers a full-root disk `begin_discovery()` on every `didChange`,
     clearing `world.ready` for that root and costing 241–405 ms at 100k–300k
     LOC before semantic building even starts. During normal typing, pending
     `completion` requests either block on discovery or abort with
     `ContentModified`.
   - Single-cursor queries (`completion`, `hover`, `definition`, `signatureHelp`)
     call whole-module `module.analyze()` instead of `ModuleView::body()`,
     rebuild `SourceSites` repeatedly per request, drop `CancellationToken` in
     `methods.rs:55` and `file.rs:66,121,231`, and race on `OnceLock`-guarded
     `signature_facts()`.
   - `completionItem/resolve` ([handlers/completion.rs](../crates/kagari-analyzer/src/handlers/completion.rs#L140-L197))
     re-runs the entire `agreed_completion` + `auto_imports` pipeline from
     scratch just to fetch Markdown docs or additional edits.
2. **Minimal skeleton completion ([ide/completion.rs](../crates/kagari-analyzer/src/ide/completion.rs)):**
   - `ScopeIndex::visible_bindings` has no module scope, so lexical completion
     returns **only** local variables/parameters plus 34 raw keywords—missing
     same-file top-level functions/consts/statics, same-file & imported types,
     `use` imports, prelude/Core/Std items, primitive types, and generic params.
   - `ide/imports.rs` skips the current module, already-bound names, and
     `kagari-core:`/`kagari-std:`.
   - `ide/completion/cursor.rs:82` explicitly returns `Ok(None)` after `::`
     despite `:` being advertised in `trigger_characters`.
   - Struct literal/pattern field completion, type-position filtering, trait
     method override stubs, expected-type ranking, `detail` signatures, and
     callable snippets are absent.
   - Case-sensitive `starts_with` filtering paired with `is_incomplete: false`
     causes editors to cache empty or incomplete lists across keystrokes.
3. **Internal analyzer duplications (~2–3k LOC technical debt):**
   - Two parallel workspace-loading paths exist side by side:
     [workspace/disk_project.rs](../crates/kagari-analyzer/src/workspace/disk_project.rs) /
     [workspace/local.rs](../crates/kagari-analyzer/src/workspace/local.rs) vs.
     [workspace/discovery.rs](../crates/kagari-analyzer/src/workspace/discovery.rs).
   - Call-signature projection is duplicated between
     [calls.rs](../crates/kagari-analyzer/src/calls.rs) and
     [ide/signature/semantic.rs](../crates/kagari-analyzer/src/ide/signature/semantic.rs).
   - Multi-context agreement loops (`definition`, `hover`, `signature`,
     `typeDefinition`, `highlight`, etc.) are copy-pasted across handlers, and
     [staged.rs](../crates/kagari-analyzer/src/staged.rs) remains test-only
     production scaffolding.

#### Reference Architecture: `rust-analyzer` (`ide-completion`)

Modeled on `rust-analyzer`'s `ide-completion` pipeline (**Context Classification
→ Focused Providers → Relevance Ranking → Lightweight Rendering & Targeted
Resolve**), adapted to Kagari's single-source-of-truth `kagari-sema` model (no
proc-macro expansion or separate compiler process required):

1. **Incremental `didChange` & Single-Body Fast Path (`LSP06`):**
   - **Skip redundant disk discovery on body/internal edits:** On `didChange`,
     Main Loop compares the edited file's parsed external module-declaration
     edges (`mod child;` list) against the committed graph's recorded edges for
     that file. When module edges and manifest files (`Kagari.toml`/`Kagari.lock`)
     are unchanged, Main Loop **skips `begin_discovery`**, preserves the
     committed root state, and submits the updated overlay directly to
     `SemanticCoordinator`. Full discovery runs only on `didOpen` of unknown
     paths, `mod` edge changes, `didChangeWatchedFiles`, or explicit
     `kagari/refreshDeclarations`.
   - **Single-body checking & cached `SourceSites`:** Interactive queries
     inside a function/method/const/static body evaluate only the enclosing
     body via `ModuleView::body()` (falling back to module-level facts outside
     bodies) and share a per-`AnalyzedModule`/`CheckedBody` lazily cached
     `SourceSites` index.
   - **Single-flight `signature_facts()` & end-to-end cancellation:** Guard
     `ProjectData::signature_facts()` with a single-flight mutex/condvar (or
     `OnceLock` over a single-flight slot) so Lane 1 and Lane 2 never duplicate
     `prepare_signatures()`; thread the request `CancellationToken` through
     `FileQueries`, `method_completions`, and `SourceSites::build`.
   - **Direct O(1) `completionItem/resolve` & primary-context completion:**
     Retire the existing 16-byte process-random `RESOLVE_STAMPS` anti-tamper
     hash and full-completion recomputation (~150 LOC deleted in
     `handlers/completion.rs`): local LSP editors are not adversarial callers,
     so `CompletionResolveData` stores `{ uri, file, revision, target }`
     (`DeclarationId` or `import_path`), validates `(file, revision)`, and
     performs a direct O(1) documentation lookup or `use`-edit generation.
     Likewise, completion selects the **primary active owning context**
     (`O(1)`) instead of re-running and intersecting every sharing
     `ProjectView` (retaining strict multi-context agreement only for unsafe
     navigation/refactoring operations like `definition` and `rename`).
   - **Internal structural consolidation (`LSP06`):**
     Unify workspace discovery/projection onto one shared owner (retiring
     duplicated `DiskProject`/`LocalGraph` vs. `workspace/discovery.rs` logic
     where callers overlap), consolidate call-signature projection in
     `calls.rs` vs. `ide/signature/semantic.rs` into one owner, extract one
     shared multi-context agreement helper for handlers that genuinely require
     strict cross-context consensus (`definition`, `hover`, `rename`, etc.),
     and move or retire test-only `staged.rs`.

2. **Structured `CompletionContext` & Provider Matrix (`LSP07`):**
   Replace the binary `Lexical | Member` enum in `ide/completion/cursor.rs`
   with a compact 6-variant `CompletionContext` (`Dot`, `Path`, `StructField`,
   `Type`, `ExprOrStmt`, `Attribute`—handling top-level declarations and
   `impl Trait` override stubs via enclosing-node inspection) carrying the
   replacement span, prefix, lookahead (`has_following_paren`), and
   `expected_type: Option<Ty>`:

   | Context Kind | Trigger / Position | Candidate Providers |
   | :--- | :--- | :--- |
   | **`Dot`** | `receiver.\|` or `receiver.pre\|` | Accessible struct/host/native fields, inherent `self` methods, and **in-scope / prelude trait methods** (global unimported-trait flyimport solving is intentionally omitted to keep `.` completion < 10 ms). |
   | **`Path`** | `path::\|` or `path::pre\|` (expressions, types, patterns, `use` trees) | Module children & re-exports (`crate::`, `super::`, `self::`, `core::`, `std::`, dependency aliases); enum variants; struct/enum/primitive associated functions (`new`, `with_capacity`), associated constants, and associated types; `use` group entries. |
   | **`StructField`** | `Point { \| }` / `match p { Point { \| } }` | Accessible fields of the target struct **excluding already-specified fields**; shorthand local bindings matching field name + type ranked highest. |
   | **`Type`** | `: \|`, `-> \|`, `impl \|`, `where T: \|`, generic type args | Visible types in current module, `use` imports, prelude types, in-scope generic params (`T`), `Self`, and primitive types (`i8`..`i64`, `u8`..`u64`, `f32`, `f64`, `bool`, `char`, `str`); trait-bound positions prioritize visible traits. Never suggests value locals or statement keywords. |
   | **`ExprOrStmt`** | Expressions, statements, module top-level, and `impl Trait` bodies | Local bindings (preserving shadowing), current-module top-level items (`fn`, `const`, `static`, `struct`, `enum`, `trait`, `type`, `mod`), `use`-imported items, prelude items (`Option`, `Some`, `None`, `Result`, `Ok`, `Err`, etc.), context-valid keywords, unimplemented trait-member stubs inside `impl Trait` blocks, and bounded auto-imports (including `core` and `std`). |
   | **`Attribute`** | `#[ \| ]` or `#[tool::\|]` | Builtin compiler attributes and `kagari-lint` policy attributes (`tool::allow`, `tool::warn`, `tool::deny` + rule names). |

   **Recovery-grade fallback:** When an in-progress edit leaves the enclosing
   context temporarily unanalyzable (e.g., `RecoveryDiagnostics` or unresolved
   receiver), completion still serves syntax-derived local/same-file symbols
   and context-appropriate keywords rather than returning an empty list.

3. **Simple Buckets, Client-Delegated Fuzzy Matching, Signatures & Snippets (`LSP08`):**
   - **Matching & `is_incomplete` contract:** Remove strict case-sensitive
     `starts_with` filtering on bounded local/member/path scopes so VS Code and
     Zed perform native fuzzy + MRU ranking. For cross-workspace + `core`/`std`
     `auto_imports`, apply lightweight case-insensitive substring matching
     capped at 64 items and set **`is_incomplete: true`** whenever results are
     truncated or auto-imports were deferred on an empty prefix so editors
     always re-query as the user types.
   - **5-bucket `sort_text` ordering (no multi-dimensional scorer):**
     - `0_`: Exact `expected_type` match (locals, enum variants of expected
       enum, functions returning expected type, struct-field shorthand match);
     - `1_`: Local bindings & parameters / direct fields & inherent methods;
     - `2_`: Current-module items, `use` imports & in-scope trait methods;
     - `3_`: Prelude symbols, primitive types & context-valid keywords;
     - `4_`: Cross-module / `core` / `std` auto-import candidates.
   - **Rich `CompletionItem` rendering & callable snippets:**
     - Populate `detail` eagerly on initial completion (binding/field `Ty`,
       compact function/method signature `fn(self, x: f64) -> Self`, or
       auto-import module path).
     - Track `ClientFeatures.completion_snippet_support` from
       `initialize.capabilities.textDocument.completion.completionItem.snippetSupport`.
     - When enabled (default `kagari.completion.callableSnippets = "addParentheses"`,
       configurable to `"none"`), functions and methods emit
       `InsertTextFormat::SNIPPET` (`foo()$0` for zero-arg or `self`-only calls,
       `foo($1)$0` when parameters are required), **suppressing parentheses**
       when the next non-trivia token is already `(` or when completing inside a
       `use` path or function-value position without call syntax.
     - Keep `documentation` lazy in `completionItem/resolve` so initial lists
       remain small and fast.

---

## 6. Illustrative Walkthrough: Typing & Saving in a Large Workspace

*(Hypothetical architectural sketch illustrating data flow—not measured
benchmark numbers.)*

Consider a large multi-package workspace (e.g., 1,500 `.kgr` files across 12
packages, including `app → lib` and an independent `tool`). The user has
`app/src/calc.kgr` open, types `items.` inside `fn total()` (creating a
temporary syntax error inside the function body), requests completion, fixes the
expression to `items.len()`, and saves (`Ctrl+S`).

| Step | Current Architecture | Proposed Architecture |
| :--- | :--- | :--- |
| **1. `didChange` (`items.`)** | Full file text sent; Main Loop synchronously refreshes disk graph and diagnostics; `SourceCache` (128 FIFO) + fresh re-projected `Arc<SourceFile>`s miss untouched files; `workspace_key` returns `None` due to body syntax error, recomputing signatures synchronously on the main thread. | Incremental UTF-16 edit applied to `TextState` on Main Loop; `TextGeneration` advances; old Lane 2 `RunId` cancelled; `SemanticCoordinator` reuses projected `Arc<SourceFile>`s + LRU `SourceCache` (only `calc.kgr` re-parses); `has_header_errors == false` → `workspace_key` hits cached `PureSignatures` while `tool`'s `ContextSnapshot` stays `Arc::ptr_eq`. |
| **2. `textDocument/completion`** | Waits behind synchronous diagnostics, then calls `analyze_files` from scratch again. | Main Loop parks the request in `PendingRequestQueue` (zero Lane 1 workers blocked) until `ContextCompleted(Ready)` arrives for the exact `ContextVersion`, then dispatches to Lane 1 to typecheck only `fn total()` body and resolve `items` receiver + `method_completions` (or replies `ContentModified` if a newer edit shifted the text first). |
| **3. After `debounce_ms` pause** | Already ran eagerly on every keystroke. | Debounce tick schedules a fresh Lane 2 `RunId`; checks open files via shared `ProjectView` + `kagari_lint::lint_files`; publishes into `Sema` & `Lint` buckets only if `run_id` and `(revision, version)` still match live state. |
| **4. User finishes `items.len()` & presses `Ctrl+S`** | No distinction between edit and whole-workspace check; external tools would fight open-file diagnostics. | Lane 2 clears `calc.kgr` errors immediately (`debounce_ms = 0`); `didSave` starts a fresh single-flight Lane 3 `RunId` on capped threads; if the user edits again before Lane 3 finishes, `run_id` + disk-digest validation suppresses stale Lane 3 diagnostics. |

---

## 7. Phased Implementation Roadmap (Seed for Future Plan)

The complete implementation plan lives in [lsp-implementation-plan.md](lsp-implementation-plan.md)
and executes in five incremental, independently testable phases covering the full
LSP 3.17 feature set:

1. **`LSP01` — Transport, Concurrent MainLoop, Multi-Root Config & Core IDE Handlers:**
   - `stdio` + loopback `--listen`/`--connect`/`--socket` + `--trace`, non-blocking
     `MainLoop` + `WorldSnapshot` + `ServerConfig` (`didChangeConfiguration`,
     `didChangeWorkspaceFolders`), `TestLspClient` (`Connection::memory()`), and
     core single-file/navigation handlers (`definition`, `typeDefinition`, `hover`,
     `signatureHelp`, `completion` + `completionItem/resolve`, `documentSymbol`,
     `documentHighlight`, `foldingRange`, `selectionRange`, `formatting`).
2. **`LSP02` — Incremental Sync, Large-Workspace Cache Hardening, In-Process Lint & Range Formatting:**
   - Incremental UTF-16 `didChange` via `kagari-source`, workspace-pinned LRU
     `SourceCache`, **Body-only Firewall** + configurable `SemanticCacheLimits`
     in `kagari-sema`, open-file `kagari_lint::lint_files` on Lane 2, and scoped
     `kagari_format::format_range` (`textDocument/rangeFormatting`).
3. **`LSP03` — Two-Stage `LexicalIndex`, Cross-File Refactoring, Code Actions & Lane 3 Check:**
   - `LexicalIndex` (outline + identifier postings), two-stage `references`,
     `implementation`, `prepareRename`/`rename`, `workspace/symbol`,
     `workspace/willRenameFiles`, `codeAction` / `codeAction/resolve`
     (auto-import, missing trait members, lint quick fixes, import organization),
     and save-triggered single-flight Lane 3 (`WorkspaceCheck` + optional
     external check with dirty-buffer guard and `$/progress`).
4. **`LSP04` — Delta Semantic Tokens, Inlay Hints, Call/Type Hierarchies & Code Lens:**
   - `semanticTokens/full`, `semanticTokens/full/delta` (`SemanticTokenCache`),
     `semanticTokens/range`, ranged `inlayHint`, `callHierarchy`
     (`incomingCalls`/`outgoingCalls`), `typeHierarchy`
     (`supertypes`/`subtypes`), and lazy `codeLens` / `codeLens/resolve`.
5. **`LSP05` — Editor Integration & 300k LOC Benchmark Acceptance:**
   - Full [editors/vscode](../editors/vscode) and [editors/zed](../editors/zed)
     integration (multi-root, settings, TCP debug config, L4 smoke suite,
     single-quote oracle cleanup) and synthetic 100k–300k LOC benchmarks under
     [kagari-analyzer/benches](../crates/kagari-analyzer/benches/hir_baseline/main.rs).
6. **`LSP06` — Interactive Reactivity, Incremental `didChange` & Internal Consolidation:**
   - Skip full-root disk discovery on `didChange` when external `mod` edges and
     manifests are unchanged; single-body `ModuleView::body()` + cached
     `SourceSites` for interactive queries; single-flight `signature_facts()`
     lock; end-to-end `CancellationToken` propagation; primary-context
     completion and direct O(1) `completionItem/resolve` (retiring
     `RESOLVE_STAMPS` & full-completion recomputation); consolidate duplicated
     workspace loading, call-signature projection, multi-context agreement
     boilerplate, and test-only `staged.rs`.
7. **`LSP07` — Full-Context Completion Engine (`ide/completion/*`):**
   - 6-variant `CompletionContext` (`Dot`, `Path` `::`, `StructField`, `Type`,
     `ExprOrStmt`, `Attribute`); module-level items, `use` imports,
     prelude/Core/Std, primitives, generic params, `::` path members/variants/
     associated items, struct literal & pattern fields, `impl Trait` stubs,
     auto-imports covering `core`/`std`, and syntactic recovery fallback.
8. **`LSP08` — Completion UX, 5-Bucket Ranking, Snippets & Editor Ergonomics:**
   - Client-delegated fuzzy filtering on bounded scopes + capped case-insensitive
     substring `auto_imports` with `is_incomplete: true`, 5-bucket `sort_text`
     ranking (`0_`–`4_`, including `expected_type` match), eager `detail`
     signatures/types, `snippetSupport`-gated callable snippets with `(`
     lookahead and `kagari.completion.callableSnippets` configuration, plus
     end-to-end L1/L2/L3/editor acceptance.

---

## 8. Testing & Verification Architecture (Four-Layer Pyramid)

Driving full LSP feature matrices through automated VS Code launches turns
seconds of verification into 20–40 minute flaky runs. To test **every LSP
capability, edge case, concurrency race, and UTF-16 coordinate contract in a few
seconds** while honoring [testing.md](testing.md), testing is structured into
four strict layers:

| Layer | Share | Target Runtime | Scope & Ownership | Harness |
| :--- | :---: | :--- | :--- | :--- |
| **L1 — Semantic & Cache Unit Layer** | ~70% | < 1 s | Full language/IDE matrix (generics, traits, completions, hover types/docs, references, rename conflicts, incomplete-body recovery `items.`, Body-only Firewall, >128-file LRU `SourceCache`, `LexicalIndex` pre-filter) | Direct in-process calls to `kagari-analyzer` library & `kagari-sema` (zero threads, zero JSON) |
| **L2 — In-Process Full-Protocol LSP Layer** | ~25% | 1–3 s | Every LSP method's JSON-RPC framing, capabilities, incremental `didChange`, UTF-16 coordinates (including CJK & surrogate-pair emoji), `$/cancelRequest`, 3-lane concurrency, `DiagnosticStore` multi-source merging, dirty-buffer guard | **`lsp_server::Connection::memory()`** wired directly to the real `MainLoop` + `Scheduler` + `handlers/*` |
| **L3 — Real Process & Transport Layer** | ~4% | < 2 s | Real binary boundaries: `stdio` clean stdout framing, `--listen 127.0.0.1:0` (ephemeral port printed to stderr), `--connect` / `--socket`, non-loopback rejection (`0.0.0.0`), real disk watch & external check cancellation | Spawns the compiled `kagari-analyzer` binary (5–8 focused tests only) |
| **L4 — Real Editor Host Smoke Layer** | ~1% | CI / editor-change only | Editor glue only: extension activation, server binary launch & settings, 1 end-to-end diagnostic + definition + completion smoke check, grammar/pairing checks | [editors/tests/vscode-host](../editors/tests/vscode-host/README.md) (3–5 smoke tests; never duplicates LSP matrices) |

### L2 Harness Blueprint: `TestLspClient` over `Connection::memory()`

`lsp_server::Connection::memory()` returns an in-memory `(client_conn,
server_conn)` pair with zero process spawn or Electron overhead. A small
test-only `TestLspClient` helper inside `kagari-analyzer` runs the production
`MainLoop` + `Scheduler` on `server_conn` and exposes typed, deterministic
helpers over `client_conn`:

- **Caret-marker fixtures (aligned with [testing.md](testing.md)):**
  - Complete fixed multi-file test programs live as formatted `.kgr` fixtures
    under `crates/kagari-analyzer/tests/fixtures/`.
  - Compact incomplete/recovery snippets and cursor-position helpers extract
    markers (e.g., `$0`, `$1`) and convert byte offsets via `kagari-source`'s
    `LineIndex` (`PositionEncoding::Utf16`) so tests never hardcode brittle
    line/column numbers.
  - Dedicated UTF-16 witness cases include multi-byte UTF-8 characters (CJK) and
    UTF-16 surrogate pairs (emoji) before the cursor and inside edited ranges.
- **Deterministic synchronization (zero fixed `sleep` calls):**
  - L2 configures `debounce_ms = 0` (or explicit manual tick injection) and
    waits for specific `(uri, version)` `publishDiagnostics` notifications with
    a defensive timeout, eliminating flaky timer sleeps.
  - Concurrency & race tests use `#[cfg(test)]` synchronization hooks/barriers
    inside `Scheduler` lanes to deterministically prove:
    1. `$/cancelRequest` cancels an in-flight Lane 1 request and returns LSP
       `RequestCancelled` (`-32800`).
    2. A late `G1` diagnostic already queued in the channel when Main Loop
       processes a `G2` edit—**before any `G2` bucket exists**—is dropped via
       `run_id` / live-document validation and never published onto `G2`.
    3. A slow Lane 3 `WorkspaceCheck` completing for `app` after the user edited
       either `app`, its dependency `lib`, or a manifest dependency alias (even
       with `app` untouched!) is suppressed by `DiagnosticStore`'s
       `ContextVersion` guard on update, clear, and re-merge.
    4. Two back-to-back `didSave` events on the exact same revision receive
       distinct `RunId`s so the second cleanly preempts the first.
    5. `G1` `definition` on `foo` → `G2` inserts characters shifting `foo` to
       `bar` → coordinator coalesces `G1` and publishes only `G2` → `G1`
       request returns `ContentModified` (`-32801`) rather than jumping to `bar`
       (and queued requests never occupy Lane 1 worker threads).
    6. Unregistered `child.kgr` on disk: `G1` adds `mod child;` on `root.kgr`
       (`InFlight(id1)`) → enqueue `definition` on untouched `use.kgr` in the
       same root (bound to `(root, id1)`) → `G2` withdraws `mod child;`
       (`InFlight(id1) → InFlight(id2)`) before `id1` finishes → `use.kgr`'s
       request immediately receives `ContentModified` (`-32801`) AND late `id1`
       `DiscoveredGraphDelta` is dropped without binding `child.kgr` into
       `SourceDatabase` or `LocalGraph`.
    7. Shared physical file in contexts `A` (error) and `B` (empty) arriving in
       either order yields identical merged diagnostics; `AnalysisError::ModuleIdentity`
       terminates waiting `definition` requests promptly while publishing
       recovery diagnostics; manifest-only alias changes invalidate old views
       and diagnostics via `ContextVersion`.
    8. Discovery failure (`GraphDiscovered(Err)` / `DiskReloadFinished(Err)`)
       while a request is parked at `required_contexts == None` terminates that
       request with exactly one `RequestFailed` reply (with no further edit or
       cancel) and leaves previously committed inputs unmodified; loose files
       under distinct roots `A` and `B` (`RootLoose { root }`) isolate their
       export environments independently of `Rootless` / `untitled:` buffers.
