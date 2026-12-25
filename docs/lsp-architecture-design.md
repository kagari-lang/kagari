# Kagari LSP Architecture Design

The [language server architecture](architecture.md#language-server-foundation)
owns the current implementation contracts. This guide supplies their design
context, workload and acceptance methods. The
[implementation roadmap](implementation-roadmap.md#toolchain-distribution-and-modes)
tracks deferred work and broader CI acceptance.
The [formatter architecture](architecture/syntax.md#formatting) owns typed layout
and preservation. The [tool contract](spec/toolchain-tools.md#formatting-guarantees-and-writeback)
owns the editor and CLI formatting guarantees.

## 1. Goals, Workload Target, and Invariants

`kagari-analyzer` serves interactive source queries alongside background linting
and whole-workspace verification (`kg check` or an external Host builder).
The large-workspace workload represents **300k–500k LOC (1,000–3,000 files)**.

### Performance Targets (Illustrative Budgets for a 300k LOC Warm Session)

These engineering targets apply after workspace acquisition and initial analysis
have completed. Measure initial indexing and first-open publication separately
at each workload size.
Report disk acquisition, semantic preparation and diagnostic computation
individually. The complete first-open path has no fixed latency threshold.

| Operation | Target Latency (p95) | Isolation Guarantee |
| :--- | :--- | :--- |
| Incremental `didChange` text ingestion (`TextState` update) | < 5 ms | Never blocks on parsing, typechecking, linting, or disk I/O |
| Interactive query (`hover`, `completion`, `definition`, `signatureHelp`) on body edit | < 30 ms | Dedicated Lane 1 queue. Include any wait for shared signature facts in the latency budget. |
| Open-file diagnostics + in-process lint | With inputs ready, compute (`task start → ready`) < 100 ms. For a body edit, `last edit → first current-version publish` < `debounce_ms` + 100 ms. After a save refresh makes new inputs ready, publication uses zero debounce and keeps the 100 ms budget. | Single-flight per `RunId`; immediately cancelled on the next edit |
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

## 2. Historical baseline before LSP01

These five problems motivated `LSP01`–`LSP05`. See section 5.7 for the
remaining work measured on the implemented server. The original problems
affected large workspaces:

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
  `semanticPreparation`, `openDiagnostics` and context-bound
  `workspaceCheckWorker` events retain the dispatch generation, root,
  package name, session-unique `context_version` and worker `queued_ms`.
  The first two also report `source_revision` for the projected snapshot
  and physical document respectively. `openDiagnostics` records admission
  for one file and context with `document_version`, `file_id` and
  `diagnostic_count` (including lint). Only `ready` counts as current.
  An empty invalidation notification alone provides no completion evidence.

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
       currently starts read-only discovery against a frozen input snapshot
       (`generation`, affected roots, current overlays). Under [LSP06](#reusing-a-committed-root-lsp06),
       an ordinary edit can retain a committed graph after worker inspection
       of the changed overlay. Step B applies when discovery runs. Main Loop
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
   - Dispatch as soon as inputs are ready by default (**0 ms**). An explicit
     `--debounce-ms` or `kagari.debounceMs` delays dispatch after the last
     `didChange`. Open, save and declaration refresh use zero delay.
     Main retains the current selection while the single worker is busy.
     Superseding edits replace pending work before it captures another view.
   - **Single-flight by `RunId(u64)`:** Every scheduled Lane 2 run receives a
     fresh monotonic `RunId` and cancels the prior `RunId`'s token. Main Loop
     rejects any `DiagnosticsReady` whose `run_id != active_lane2_run_id` or
     whose `ContextInputStamp` / live open-document `(revision, version)` no
     longer matches—even when no newer bucket has been created yet.
   - Process the edited or saved file first in every ready owning context,
     streaming `publishDiagnostics` per file. Run `kagari-lint::lint_files` on
     the **same `ProjectView`** produced by Sema. A clean contribution from
     one context cannot clear another context's errors. For edits and saves,
     keep the admitted open results of unaffected roots after invalidation
     when all enabled sources have contributed.
   - For a fixed semantic scope, send `kagari/checkRoot` with a
     `TextDocumentIdentifier` for its root module. A successful verdict
     contains `{uri, revision, generation, errors}`. Revision identifies the
     captured source snapshot and generation the dispatch world. Only a
     current verdict with zero errors certifies semantic completion. This
     includes uncalled bodies and blocking errors without a publishable
     location. Lint, export checks, MIR and packaging are outside this
     result. An empty diagnostic notification, null result, cancellation
     or failed request cannot certify a clean root.
   - Require one owning project view. Reject ambiguous selection. An edit
     to that view invalidates the request, including a dependency change
     while the root document is closed. Other roots can keep running.
     Root requests use the workspace check allowance below. Prepare open
     modules first so foreground diagnostics can reuse their completed
     cells. Unopened modules contribute to the count without retaining
     their typed bodies for the life of the view.
4. **Lane 3 (Whole-Workspace Check & External Tool Runner):**
   - **Never triggered on `didChange`.** Triggered only on `didSave`, workspace
     manifest/lock reload, or an explicit `kagari/runCheck` request.
   - **Single-flight by `RunId(u64)` + throttled concurrency:** Consecutive
     `didSave` events on the exact same revision receive distinct `RunId`s so
     the newer run cleanly preempts the older one. Concurrency is capped at
     `max(1, available_parallelism / 2)` so Lane 1 always retains CPU headroom.
   - In-process workers analyze closed files separately from the focused
     file and the remaining open files. Callers on the same view share
     completed work. A surviving caller can retry cancelled analysis.
     A context sweep and a fixed program-root verdict have different scopes.
   - Main retains the expected context versions until all workers return.
     Pending discovery or a version change cancels only the affected targets.
     A late worker releases its capacity on exit but contributes no progress
     or verdict. Unaffected roots can still publish. A run that lost any
     target ends with `Workspace check superseded`.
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
| `kagari-format` | Called read-only by `kagari-analyzer` binary for `textDocument/formatting` and scoped `textDocument/rangeFormatting` (`format_range` currently requires a clean parse, with isolated recovery planned in `FMT03`) | Formatting incomplete/error ASTs |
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
    pub(crate) debounce_ms: u64,   // Default: 0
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
    /// virtual/`untitled:` document (all embedded libraries, no root exports).
    Rootless,
    /// Loose (non-package) file under one workspace root (longest-prefix match),
    /// using that root's custom exports and embedded library profile.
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

#### Edit invalidation and outgoing clears

A member edit can invalidate a previously nonempty file while an unrelated
error still exists there. Clearing the editor immediately and restoring the
error one worker turn later makes its underline blink. Evict invalid facts
immediately, including during the workspace overlay inspection. For a direct
`didChange` only, coalesce the **outgoing empty notification** for the
focused file while a replacement is possible. The publication owner needs
only a file ID and the first deadline. Do not extend it on successive edits,
reuse the previous diagnostic payload, or block requests, worker dispatch
or other files. The event loop wakes at the earlier of diagnostic debounce
and that deadline and checks after every turn.

Use 40 ms from the first invalidation. This covers the observed 22 ms edit
in the 300k-line workload with room for scheduling while remaining below
the 100 ms diagnostics budget. Longer analysis or user debounce can still
produce a visible clear. Never defer a current nonempty merge. Publish a
confirmed clean file as soon as every current owner has supplied open
Sema and any enabled lint. One healthy owner cannot settle a shared file.
A pending inspection of that same overlay can lead directly to a new
check. Full discovery, dependency or ownership changes, switching files,
save, disabling lint and close end the wait. Recompute the live merge
on expiry or failure without a successor. An empty invalidation remains
distinct from a current verdict in the trace.

Lint presentation belongs to the analyzer's publication worker. Attach
`Unnecessary` only to `unused_parameter` and `unused_binding` when the
client lists it under `publishDiagnostics.tagSupport`. HIR provides the
name span, including on annotated closures. Initializers and types stay
visible. External tool messages cannot opt into this treatment by reusing
a lint code.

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

[Local repairs](../crates/kagari-analyzer/src/ide/code_actions/bindings.rs)
precede ordinary refactors. Unused names can be prefixed with an underscore
only when local rename admission agrees across all sites and owners.
One request shares each module's binding occurrences and written names,
discarding them at the end. Preserve side effects and leave suppression
as a separate choice. A verified unnecessary `var` can change to `val`
on a simple initialized name. In the other direction, E0217 alone is
insufficient. Check the exact local target, types of all its assignments
and compound operators. Captures, including async blocks, exclude the
edit because it could change a copied value into shared mutable storage.

[Constructor repairs](../crates/kagari-analyzer/src/ide/code_actions/missing.rs)
group the missing labels of one literal by code and range. They share
[checked fields and variant payloads](../crates/kagari-analyzer/src/ide/constructors.rs)
with completion. Preserve written expressions, guards, comments and order.
Use an exactly typed visible parameter or local for shorthand. Local statics
can run an initializer on read. For E0301 use Sema's uncovered variants
and a path confirmed in the active module. Append catch-all payload patterns
for partially covered variants. If any value is missing, explicitly offer
a non-preferred action with unresolved `__todo` expressions only when that
name is free. Require versioned edits even for a completed field list.
Repair and replay use the same owner checks and parser depth limits.

[Annotation rewrites](../crates/kagari-analyzer/src/ide/annotations.rs)
accept a selection on a single `val` or `var` binding header or its whole
statement. Use checked, valid bodies and independently typed initializers.
Keep explicit conversions, contextual literals, destructuring and commented
annotations intact. Compare declarations when spelling types, including
generic binders and trait names. Check parser headroom in the enclosing
syntax before expanding an alias, and keep the following `=` separate.
For removal require the checked spelling and preserve initializer bytes.
A qualified replacement can be essential. If `Item` names a trait and
`m::make()` returns the struct `m::Item`, adding `: Item` can silently
change which method executes.

Each visible type hint retains its semantic type for cross-owner comparison.
[Type rendering](../crates/kagari-types/src/ty/display.rs) identifies names
in output order. Link accessible components only and send a plain label
when none have source targets. Prepare eligible insertions in one pass over
the selected body's bindings if the client offers `textEdits` resolution.
When only the edits disagree, keep the agreed read-only hint. On resolution
check the issued label, insertion, position, physical revision, open lifetime,
client version, live owners and edit permissions. Token results and inlay
edits share the same document identity. Neither resolution nor replay needs
a new body check. Do not offer edits to installed libraries or unowned Host
declarations. Declaration directory comparisons account for possible ASCII
case aliases on Windows and macOS while preserving source identities.

Compiler fixes require `workspace.workspaceEdit.documentChanges` and an
open editable document with a known client version for every edit. An
alternative is one group. One stale, overlapping or invalid edit withholds
the entire group. `MaybeIncorrect` requires a choice and is never preferred.
Compiler templates and advice remain text. Single-file IDE actions that
allow unversioned edits can use `changes` on older clients.

With `dataSupport` and `resolveSupport.properties` containing `edit`, the
server returns a deferred action. The resolve payload carries one
diagnostic selector, the annotation range or the organize operation.
The selector contributes to the edit stamp. Resolution recomputes its plan and
checks its identity against current inputs, including related locations.
An unchanged source revision can have a new document version after an
identical text change. Only the actual LSP version belongs in each
`TextDocumentEdit`. The client uses those versions when applying the group.

### 5.5 Two-Stage Lexical Index & Sound Rename Model (`kagari-analyzer/src/lexical_index.rs`)

[Document symbols](../crates/kagari-analyzer/src/ide/symbols.rs) come from
the requested overlay, including incomplete declarations with a real name.
Keep the name and selection separate from the detail. Only the document
outline needs the authored signature, generics or field type. Omit comments
and bodies. The lexical index and code lenses skip this formatting.

[Import folds](../crates/kagari-analyzer/src/ide/structure/folding.rs)
group consecutive complete declarations of equal visibility across one
line break. Comments between declarations, blank lines, attributes and
syntax errors interrupt the group. Delimited syntax ranges leave braces
outside. For `lineFoldingOnly`, the [adapter](../crates/kagari-analyzer/src/handlers/symbols.rs)
omits columns and leaves a final line visible when it contains text after
the range. For example, folding `use a;` and `use b; fn start() {}` must
keep `start` visible. Suppress an empty fold after this adjustment.

[Workspace search](../crates/kagari-analyzer/src/handlers/workspace_symbols.rs)
scores each distinct project spelling once in the [lexical index](../crates/kagari-analyzer/src/lexical_index.rs).
Its file summaries, declaration groups, identifier postings and counted
alias edges share unchanged contents across physical snapshots. A query
uses the committed graphs and open documents of that generation. Match
the package and module bindings, then the inline declarations and written
impl receiver path. Share path components across siblings. A qualifier
is a case-insensitive suffix of that path. For example, `right::Item::ln`
can find `len` on `impl crate::right::Item` without selecting
`left::Item`. Only the final segment is fuzzy. A manifest alias can
name the exact selected package. Opening an external file preserves its
dependency rank.

Rank members and loose documents first, then external dependencies and
finally the selected libraries. Choose the best matching owner of a
shared physical site once. Keep the best 200 locations. A blank picker
does not load libraries. Unqualified library matches require a name or
prefix. The [embedded catalog](../crates/kagari-analyzer/src/library.rs)
retains an outline per immutable file identity after its first successful
query. Check the active profile on each request, including after a
manifest or profile change. Only materialize selected locations, once
per file per request. An editor can reorder the results.

Search includes private and recovered declarations even while semantic
analysis is pending. A result does not establish visibility or a legal
import spelling. Before following a semantic reference or making an
edit, verify the symbol in the relevant consumer views.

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
     - Function-local bindings belong to one body. Select the physical
       file directly and match that binding's checked identity, including
       uses in closures.
     - `private` module items: declaring module + its entire descendant
       submodule file subtree (accessible via `super::`).
     - `pub(super)` items: parent module + the parent's entire descendant
       submodule file subtree (including sibling modules such as `b.kgr`
       calling `super::a::tick()`!).
     - `pub(crate)` items: all files of the owning package/crate.
     - `pub` items: all consumer workspace selections (item 1 above).
  4. **Selecting physical files.** For a file-local scope the file is
     already known. Otherwise a complete lexical index selects candidates.
     With an absent or incomplete index scan the visible scope of every
     consumer. Use `ProjectView::modules_for_files` for selected files,
     including their inline modules. A single document uses the same
     [origin index](../crates/kagari-sema/src/db/views.rs) without sorting
     a batch. Hint, token, highlight and import queries borrow the physical
     module when present and each inline module. Cursor lookup requires
     the exact requested module first, then picks the narrowest containing
     inline range. A separately supplied extent can have an absent parent.
     Project the physical binding declaration
     to the consumer's own local ID once per module. All occurrences in that
     module compare against this ID. Cold and warm sets must agree.
  5. **Call edges are distinct from references (`callHierarchy`):**
     `incomingCalls` and `outgoingCalls` share a dedicated Sema **"checked call
     site → static callee target"** relation—never blindly reusing `references`
     (a value reference like `val cb = target;` is NOT a call, while a protocol
     call `f(value)` dispatching to `Fn::call` IS a call even with no `call`
     token in source, so lexical pre-filtering must not drop protocol-call
     candidates solely for lacking the token `call`). Only a written callee
     name selects the call target. In `choose(f, aliased)(42)` the reference
     `aliased` keeps its own definition. The outgoing calls belong to the
     selected function body and include both `choose` and the checked call
     on its result, with distinct full expression ranges in the caller.
  6. **Nominal navigation.** [Type definition](../crates/kagari-analyzer/src/ide/type_definition.rs)
     and type hierarchy start from the same resolved name. Follow a
     qualifier's declaration through transparent aliases before considering
     the result of a surrounding call. Use the applied field type for a
     constructor label and the checked binding or pattern type for a local.
     Nested signatures, even those missing bodies, belong to the declaration
     arena. A missing name has no target. A named variant's label has no
     independent field declaration.
  7. **Go to implementation.** Resolve only the selected name in each
     owning projection. Require the same physical declaration and selected
     identity. A transparent alias can have a local package ID in each
     projection. Compare its expanded receiver and use the actual argument
     of an identity alias. The trait and method paths retain their
     contracts. For a named struct, enum, Host or Native type, return
     written blocks and derive sites across consumers. The visible
     [receiver bucket](../crates/kagari-sema/src/aggregates/candidates.rs)
     gives the declared trait headers for that nominal type. This includes
     generic and specialized heads and excludes blanket parameters, without
     solving a concrete call. Inspect typed inherent headers separately to
     cover empty blocks and blocks containing only associated constants.
     Deduplicate exact source locations. No reference collection is needed.
- **Explicit separation of `ReferenceSite` vs. `RenameEdit`, module renames, & dual-namespace import safety:**
  - `references` returns **all** semantic reference sites resolving to the
    canonical `DeclarationId` across all consumer selections, including calls
    made through explicit aliases (`damage()`).
  - An OR pattern can have several declaration locations for one local.
    The resolver publishes the first alternative's identity. For navigation,
    references, highlights and rename, [the declaration projection](../crates/kagari-analyzer/src/declarations.rs)
    associates further leaves by spelling within each alternative group.
    Nested groups lead back to the outer canonical binding. A rename
    covers every declaration and use. Reject a collision within one pattern
    or parameter list and reject edits that also name shorthand fields.
  - `rename` distinguishes direct spellings from explicit `as alias` rebindings:
    - Renaming the target declaration `calculate` rewrites direct references and
      the target segment of `use math::calculate as damage;`, while **preserving**
      the local alias identifier `damage` and calls to `damage()`.
    - Renaming the local alias `damage` rewrites only the alias binding and its
      uses, leaving `calculate` untouched. Determine the alias's visibility
      in each consumer's own projection of a shared file.
    - On a bare type path, a generic binder or a scalar type can take
      precedence over the edited declaration. Check the whole path
      against each edit. Share [generic scope boundaries](../crates/kagari-analyzer/src/sites/generics.rs)
      with completion. Keep the enclosing trait or impl for a method.
      A named local function starts afresh. Do not treat the terminal of
      `crate::User` as a bare type or a value call as a type reference.
      In `T::Output`, `T::LIMIT` and `T::make()`, a two-part path may
      select a generic receiver. Verify the checked associated type,
      constant receiver or static trait call before assigning the prefix
      to its binder. This survives a projection normalized to a concrete
      type. An ordinary module with the same name retains its own uses.
      A type rename can be declined when an existing static method would
      still resolve despite a same-named generic parameter.
    - [Body provenance](../crates/kagari-analyzer/src/navigation.rs)
      checks value paths against the resolver at expressions, assignment
      roots and variant patterns. A bare pattern can be a variant or
      introduce a binding. Reject a variant rename that could turn an
      existing pattern into a constructor test. Globs can introduce a
      new spelling even if an intermediate re-export hid the old one.
    - [Rename admission](../crates/kagari-analyzer/src/ide/references/edit/imports.rs)
      checks the module receiving the new spelling, each edited unaliased
      import leaf and the actual glob routes out of those scopes. A strong
      import can take over an existing call without a diagnostic. Two
      globs can conflict in a file spelling neither name. Follow resolved
      glob namespaces and visibility through the existing reverse graph.
      Check both categories, since an untouched type import can also
      acquire a value. For variants and inherent constants, use the
      [receiver index](../crates/kagari-sema/src/aggregates/candidates.rs)
      to check associated names, including methods. Inspect lowered
      patterns only where the variant could enter scope. No additional
      body analysis is needed. A potential conflict can suppress a safe
      edit, including a plain `val` matching a new variant.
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
    `use` insertions go in the initial item's `additionalTextEdits`. A client
    filtering a cached list can accept the primary edit after the original
    revision expires for resolve.

    A private named import can also reach a child through `use super::*`.
    [Import and rename checks](../crates/kagari-analyzer/src/ide/imports/conflicts.rs)
    follow the same resolved glob routes. For example, importing a type
    `_active` can also import a variant re-exported under that name. A
    pre-existing `match x { _active if c => 1, _ => 2 }` would then test
    that variant instead of binding every value, with no diagnostic.
    Qualify the new reference if a downstream scope already has the
    name, either imported slot brings a variant matching a pattern, or
    the graph cannot identify affected scopes. Reuse those scopes within
    the request. Collect lowered pattern names only for the first variant
    candidate. An anonymous trait import introduces neither spelling.
  - **Multi-selection conflict rejection:** If the same physical span resolves
    to conflicting declarations or incompatible meanings across two owning
    workspace selections, `prepareRename` / `rename` rejects the unsafe rename
    rather than producing a corrupt `WorkspaceEdit`.

### 5.6 `kagari-sema` & `DiskProject` Cache Hardening

To eliminate cache misses on 100k–500k LOC real disk projects, **three targeted
upgrades** work together:

1. **Projected `Arc<SourceFile>` reuse in `DiskProject` + non-thrashing LRU `SourceCache` ([source_database.rs](../crates/kagari-source/src/source_database.rs), [source_cache.rs](../crates/kagari-sema/src/db/source_cache.rs)):**
   - In `SourceCache` a physical ID selects one slot. A hit requires the
     same `Arc<SourceFile>` allocation and `ParseLimits`. Replace a stale
     slot only after parsing succeeds. A different revision, logical
     binding, extent or copied-source view must miss. Previously issued
     snapshots retain their own products.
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

#### Work observed before LSP06

The [LSP05 stdio baseline](performance-baseline.md#lsp05-stdio-at-100k-and-300k-loc-on-macos-arm64)
measured edit-to-completion p95 of 298 and 868 ms at 100k and 300k LOC.
Text ingestion took less than 0.2 ms at p95. Full-root discovery took 241
and 405 ms at p95 despite one Sema parse miss per edit. These are independent
distributions. The stack samples also show lazy import and type-surface work
on both lanes. Measure each change before attributing the remaining latency.

At that checkpoint, changed text started detached discovery for relevant roots.
Cursor queries could force whole-module analysis and rebuild source sites.
Concurrent requests could prepare signatures before one published to the same
`OnceLock`. Resolve repeated candidate enumeration and import search.
The [matched measurements](performance-baseline.md#lsp06-stdio-at-40k-100k-and-300k-loc-on-windows)
follow these mechanisms through the new ownership boundaries.

#### Reusing a committed root (LSP06)

Interactive analysis uses the latest committed disk observations
plus the final overlay batch. [Rust 1.88.0's rust-analyzer](https://github.com/rust-lang/rust/blob/1.88.0/src/tools/rust-analyzer/crates/rust-analyzer/src/global_state.rs#L267-L359)
applies VFS changes to its analysis host and [takes an analysis snapshot](https://github.com/rust-lang/rust/blob/1.88.0/src/tools/rust-analyzer/crates/rust-analyzer/src/global_state.rs#L478-L490).
Kagari also projects one physical snapshot into several owning package
selections. Keep the existing physical database and per-root graph.
The database chooses the effective text. The graph owns bindings and
keeps each module outline with the immutable bytes from its last capture.
A refresh reads current inputs even after an overlay-only edit. Discovery
can replay a valid outline after full byte equality. It resolves children
again, including missing and ambiguous paths. Syntax errors require fresh
diagnostics. Neither a timestamp nor a matching length proves equality.

This changes when an external edit can become visible. A silent disk edit
may remain invisible while typing until a relevant notification or refresh.
[Dynamic registration](../crates/kagari-analyzer/src/watch.rs) covers Host
exports. Ordinary source notifications depend on the client. A save of an
affected document refreshes its roots even without watcher support. Preserve
open, close, folder changes, watched paths, declaration refresh and registration
handoff. A refresh reads actual inputs on workers and retains the existing
commit and failure rules. This contract applies only to interactive snapshots.
CLI acquisition, external check receipts and writeback retain their own checks.

[Kagari package discovery](../crates/kagari-package/src/modules.rs) owns
module traversal. Derive the reusable facts there from the same parse and
rules used on a cold load. Include the logical parent path of each external
declaration, inline nesting, declaration order and multiplicity, recovery
state affecting child discovery, and applicable resource checks. Moving
`mod child;` from `mod a { ... }` to `mod b { ... }` changes the lookup
directory even though the child name stays the same.

For example, editing `mod child; fn f() { items.len() }` to end the body
with `items.` leaves the declaration text intact. A parse diagnostic stops
the current package loader from visiting that file's children. Retaining
`child` would expose a module a fresh discovery cannot see. Use the recorded
lookup outcomes, including missing or ambiguous paths, when comparing the
effective child edges for that binding. A leaf with no
children may still qualify during recovery if those results are demonstrably
unchanged. Signature replay for balanced bodies has its own eligibility
rules and cannot authorize graph reuse.

- For a body edit, inspect the changed file once per distinct parse input
  on a worker. Compare its effective module declarations under each owning
  binding with the [committed graph](../crates/kagari-analyzer/src/workspace/discovery.rs).
  Reuse observed lookups, manifests, aliases, exports and limits in that
  snapshot. Update affected byte totals with checked arithmetic. Unchanged
  bindings need no disk probes, rehashing or traversal of unrelated files.
- If an observed base changes, including through another root, invalidate
  affected consumers. Changed module edges, uncertain ownership or missing
  observations require discovery for affected roots. An in-flight refresh
  must finish or be superseded under the existing rules. Never revive a stale
  graph after failure. A late worker cannot commit over newer inputs.
- Main remains the sole writer. Advance the text generation, invalidate
  affected semantic views and diagnostic runs and publish only for matching
  inputs even when topology survives. A request cannot silently switch
  revisions or owning contexts. Fresh discovery over the same captured inputs
  is a test oracle. Keep it off the successful reuse path.

#### Interactive semantic queries (LSP06)

Choose the cheapest sufficient query through the existing
[staged projections](../crates/kagari-analyzer/src/staged.rs). Use declarations
or signatures for headers. [ModuleView::body](../crates/kagari-sema/src/db/body.rs)
checks the selected owner with its prerequisites, which may include constants,
runtime initializers and lexical ancestors. Reuse already checked facts for
the same view. Keep whole-module checks for requests that need them.
A local static's name and explicit type are header sites. Within the
item, the initializer owns the gap after its annotation, including the
`=` token and an empty expression. The static can see earlier statics
and its own binding. It cannot capture an enclosing function parameter.

[SourceSites](../crates/kagari-analyzer/src/sites.rs) borrows a lowering and
walks its logical module. Share one lazy build within the request for that
lowering and syntax. A longer lifetime needs measured repeat work and an
owner that releases the index with the exact snapshot. Keep analyzer types
out of Sema. Propagate the request token through site traversal, member
eligibility and import lookup.

[ProjectData](../crates/kagari-sema/src/db/views.rs) already publishes
completed signature facts through `OnceLock`. Read them directly within
the same immutable view. Keep replay checks when crossing revisions.
Concurrent misses can duplicate preparation. Measure actual overlap and
cost after graph reuse and query selection. Keep the current publication
path unless duplicate work materially affects the workload. If justified,
coordinate only that view's misses, prepare outside the lock and let waiters
cancel independently. Publish complete results after a cancellation check.
Release the claim on failure or cancellation so another request can retry.
Include wait time in interactive latency.

#### Resolving the issued candidate (LSP06)

In [rust-analyzer as shipped with Rust 1.88.0](https://github.com/rust-lang/rust/blob/1.88.0/src/tools/rust-analyzer/crates/rust-analyzer/src/handlers/request.rs#L1052-L1118),
resolve recomputes candidates, matches the issued identity and checks edit
overlap. Kagari can target one candidate using its retained semantic views.
It must also account for a file shared between package selections.

1. At completion, the server establishes agreement across all owners on the
   target, replacement and insertion. The import provider checks visibility,
   aliases, shadowing and both namespaces. Omit conflicts between contexts.
   Identify locals by authored sites. Use qualified insertion on an import
   conflict. Reuse the ordered context identities for the request.
2. At resolve, the client supplies independent input. Validate the item
   against the normalized document, revision, cursor, all live owner versions
   and the process-local stamp covering the issued target, origin, label, kind
   and edits. Treat returned IDs and paths as lookup hints. Reject stale or
   altered data. An unchanged file with `dep` rebound from `left` to `right`
   has different owners or semantic inputs.
3. For a matching view, read the selected declaration and agreed documentation
   directly. Reuse already established visibility and insertion decisions
   wherever the issued identity and retained facts establish them. The
   import provider establishes disjoint edits before issuance. Keep those
   exact edits covered by the stamp. Avoid a second candidate search,
   blanket name checks and a server-side list cache.
4. Follow [LSP 3.17 completion](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#textDocument_completion)
   for deferred properties. Resolve documentation only, respecting explicit
   property lists and the preferred documentation format. Include label
   details, commands, insertion modes, sort and filter keys, presentation
   flags, commit characters and edits in the stamp. Treat an omitted
   plain-text format the same as its explicit default.

#### Completion providers and presentation

[Completion](../crates/kagari-analyzer/src/ide/completion.rs) uses typed cursor
roles and the selected module's checked facts. [Import search](../crates/kagari-analyzer/src/ide/imports.rs)
uses the same access rules for reachable workspace, Core and Std declarations.

1. **Cursor classification and candidate providers (`LSP07`):**
   The physical parse supplies the replacement span, typed prefix, selected
   path owner and next non-trivia token. Completion follows a direct
   destination through parentheses, block tails, `if` branches and `match`
   results, including an empty final slot after a completed block. It stops at unrelated expressions,
   bindings, closure boundaries and unresolved calls. Assignment places,
   field substitutions and written types come from Sema. Conditions, guards
   and short-circuit operands require `bool` by language rule.

   [Signature help](../crates/kagari-analyzer/src/ide/signature.rs) and
   argument ranking project the same checked call in the selected body.
   Syntax picks the innermost open call and explicit argument index.
   Omit the receiver for method syntax and unpack callable interfaces for
   ordinary calls. Tuple variants use the checked constructor target,
   substituting the known enum arguments into the declared payload and
   retaining unbound parameter names for unresolved positions. Signature
   help and hover share applied labels. Recover missing names as anonymous
   parameter slots. Read documentation from the original declaration.

   [Argument hints](../crates/kagari-analyzer/src/ide/inlay_hints.rs)
   collect visible argument starts from syntax, including parentheses.
   A single pass over the selected body's expression sites supplies call
   identities for both argument and chain hints. Skip damaged argument
   lists and suppress redundant, anonymous or intentionally unused names.
   The client can independently toggle `inlayHints.parameterNames`.

   [Hover](../crates/kagari-analyzer/src/ide/hover.rs) keeps the enclosing
   declaration and bounds aggregate previews. Read folded constants only
   when evaluation has already produced them. For `?`, `.await` and overloaded
   operators, match the direct syntax token to checked propagation, suspension
   or dispatch. Do not borrow the type of an enclosing expression on recovery.

   A `mod` declaration requests an advisory list of
   [external source names](../crates/kagari-analyzer/src/workspace/module_files.rs).
   Only a package owner can supply this input. Intersect the directory and
   edit across owners and take the union of conflicts. On the request
   worker, inspect names in that directory and metadata for possible
   `name/mod.kgr` entries. Include open paths, exclude previously bound
   sources, ambiguous layouts, strong Type bindings and directory links.
   Permit reselecting the declaration being edited. No file content is
   opened and no new source identity is assigned. These names can reflect
   disk changes before the next semantic refresh. Accepting the edit goes
   through ordinary package discovery. Apply the import match classes and
   refresh behavior before limiting displayed module choices.

   [Pattern completion](../crates/kagari-analyzer/src/ide/completion/patterns.rs)
   takes the selected pattern, scrutinee, initializer or payload type from
   Sema. Only a vacant new arm can use its scrutinee's checked coverage.
   A prefix can itself cover a variant. Preserve existing qualifiers,
   guards, delimiters, arrows and payloads. Prefer an accessible alias or
   a checked qualified path. Use an arm snippet only for a missing body.
   A known callable destination also permits a closure snippet with the
   corresponding arity.

   [Braced fields](../crates/kagari-analyzer/src/ide/completion/struct_fields.rs)
   use the selected declaration and its applied arguments. Incomplete
   named slots can retain a target without proving a legal constructor
   or contributing to checked pattern coverage. Literal shorthand requires
   an exact in-scope local. Pattern shorthand must avoid accidental variant
   tests or rebinding a sibling in that pattern. Preserve existing colons
   and stop at a rest or update.

   | Context Kind | Trigger / Position | Candidate Providers |
   | :--- | :--- | :--- |
   | **`Dot`** | `receiver.\|` or `receiver.pre\|` | Accessible struct/host/native fields, inherent `self` methods, in-scope trait methods, checked trait imports and `.await` in async contexts. |
   | **`Path`** | `path::\|` or `path::pre\|` (expressions, types, patterns, `use` trees) | Module children & re-exports (`crate::`, `super::`, `self::`, `core::`, `std::`, dependency aliases); enum variants; struct/enum/primitive associated functions (`new`, `with_capacity`), associated constants, and associated types; `use` group entries. |
   | **`StructField`** | `Point { \| }` / `match p { Point { \| } }` | Accessible fields of the target struct or named variant **excluding already-specified fields**; shorthand local bindings matching field name + type ranked highest. |
   | **`Type`** | `: \|`, `-> \|`, `impl \|`, `where T: \|`, generic type args | Visible types in current module, `use` imports, prelude types, in-scope generic params (`T`), `Self`, and primitive types (`i8`..`i64`, `u8`..`u64`, `f32`, `f64`, `bool`, `char`, `String`); trait-bound positions prioritize visible traits. Never suggests value locals or statement keywords. |
   | **`ExprOrStmt`** | Expressions, statements, module top-level, and `impl Trait` bodies | Local bindings (preserving shadowing), current-module top-level items (`fn`, `const`, `static`, `struct`, `enum`, `trait`, `type`, `mod`), `use`-imported items, prelude items (`Option`, `Some`, `None`, `Result`, `Ok`, `Err`, etc.), context-valid keywords, unimplemented trait-member stubs inside `impl Trait` blocks, and bounded auto-imports (including `core` and `std`). |
   | **`Attribute`** | `#[ \| ]` or `#[tool::\|]` | Builtin compiler attributes and `kagari-lint` policy attributes (`tool::allow`, `tool::warn`, `tool::deny` + rule names). |

   Derive builtin spellings from [the type surface](../crates/kagari-types/src/surface.rs)
   and filter by grammar position. Offer Core and Std only when reachable
   through the selected package environment. Recovery can expose lexical
   names and keywords appropriate to the position. Never invent members,
   imports or types for an unresolved receiver. Keep comments and literal
   text suppressed. Cancellation yields no partial list.

2. **Matching and rendering (`LSP08`).**
   - Let the client filter ordinary local and in-scope member lists.
     For import completion, use the same case-insensitive predicate on
     lexical postings and semantic names. Match exact names, prefixes,
     substrings and, from three identifier characters, ordered subsequences
     in that order. Within subsequences prefer the earliest end of
     the matched characters, so `fus` ranks `fetch_user` ahead of `fail_bounds`.
     Both `vec` and `ec` can select `Vec`. `fusr` can select
     `fetch_user`. A shortlist must cover every possible match, including
     aliases, re-exports and visible foundation modules. Search uncovered
     sources conservatively. Keep exact repairs and resolution case-sensitive.
   - Check access, deduplicate and require agreement across owners before
     ranking and displaying up to 64 auto-imports. Use stable label and
     path ties. Larger projects remain valid. Set `isIncomplete` on truncation
     and for eligible prefixes shorter than three characters, including an
     empty list at `fu`. Extending the query to `fus` can reveal new names.
     An empty prefix still defers named imports. Keep a selected import on
     the original item even when the client requests another list.
   - A missing method starts at [the checked receiver](../crates/kagari-analyzer/src/methods.rs).
     Reuse applicable interfaces, including their generic substitutions.
     Exclude inherent and in-scope conflicts and count ambiguous applications
     before filtering method bounds, just as call selection does. For a
     required trait prefer its accessible declaration. For private modules
     or transitive suppliers use existing binding readers to find re-exports.
     Check absolute import resolution in both namespaces. Insert `as _` to
     enable the method without binding a name. Keep different required
     traits as separate choices and require agreement on method, trait,
     path and edit before display. Limit the trait and every intermediary
     package to the caller's current participation scope. A new package
     can change the set of implementations. A name import only requires
     an accessible path and can introduce a new package. Method selection
     covers the completion site. Check other calls through ordinary analysis
     of the resulting module.
   - [Import layout](../crates/kagari-analyzer/src/ide/imports/layout.rs)
     is local to one request and logical owner. Capture usable groups and
     fallback line once at the first needed insertion. Keep existing
     indentation, comments and line endings. A qualified fallback must also
     resolve from the expression's scope. A dot has no qualified fallback.
   - **5-bucket `sort_text` ordering (no multi-dimensional scorer):**
     - `0_` groups checked matches in order of matching parameter or
       field name, other locals, values including expected enum variants
       and field shorthand, then calls returning the expected type.
       Distinct numeric prefixes preserve this order when clients compare
       labels case-insensitively. Use the weakest agreed rank across owners.
     - `1_`: Local bindings & parameters / direct fields & inherent methods;
     - `2_`: Current-module items, `use` imports & in-scope trait methods;
     - `3_`: Prelude symbols, primitive types & context-valid keywords;
     - `4_`: Cross-module / `core` / `std` auto-import candidates.
   - **Rich `CompletionItem` rendering & callable snippets:**
     - Populate `detail` eagerly on initial completion (binding/field `Ty`,
       compact function/method signature `fn(self, x: f64) -> Self`, or
       auto-import module path).
     - When the client supports label details, show the agreed signature or
       import path next to the label. Keep the spelling as the filter key.
     - For snippets, `kagari.completion.callableSnippets` defaults to
       `addParentheses`. Functions, methods, function-valued locals and tuple
       constructors insert `foo()$0` for no explicit arguments and
       `foo($1)$0` otherwise. `fillArguments` requires agreed arity and
       supplies a tab stop per argument. Use escaped, agreed parameter names
       or anonymous slots. Drop an implicit receiver. Keep bare spellings in
       `none` mode, without snippet support, at a function-value destination,
       in a constant, import or pattern, on an assignment target, before
       `::` or when a call already exists, including through parentheses.
     - [Templates](../crates/kagari-analyzer/src/ide/completion/templates.rs)
       extend legal keyword entries at open slots. Retain surrounding
       punctuation and line endings. Leave base indentation to clients
       that adjust it. Plain clients receive the keyword only. Postfix
       `.await` keeps the receiver intact and uses Sema's installed
       `Future` or `Task` result in the nearest async context.
     - VS Code attaches its own parameter-hint command on the initial list
       for nonempty calls when enabled. Exclude the adapter command during
       resolve. Zed can request hints before applying a separate import.
       A manual request after acceptance sees the imported function.

#### Semantic highlighting

[Token classification](../crates/kagari-analyzer/src/ide/semantic_tokens.rs)
shares resolved occurrences with highlights. A write is a `modification`.
Mark references and declarations of `var` bindings, statics and fields as
`mutable` when the client knows that modifier. A receiver read or the value
in a shorthand field initialization remains a read. Classify
`defaultLibrary` using the declaring module's physical file in the embedded
[catalog](../crates/kagari-analyzer/src/library.rs), including through aliases.
Use common properties across logical owners. Full, range and delta responses
use the same negotiated legend.

### 5.8 Built-in Standard Library Sources & Optional Host Declaration Export

**LSP09 · before 04.** A new script resolves `String`, `Vec` and `std::json`
without a Rust build. [Embedded sources](../library/std/src/profile.rs)
own reserved declarations. A [project profile](spec/packages.md#editor-declaration-exports)
can restrict the available groups. Host installation still determines what
can run.

```mermaid
flowchart LR
    Groups[Std group inventory] --> Install[Engine selection]
    Groups --> Select[Editor selection]
    Install --> Export[Custom Host tree and profile]
    Export --> Scan[Capture one publication]
    Scan --> Select
    Scan --> Host[Host documents and evidence]
    Select --> Embedded[Shared library sources]
    Embedded --> View[ProjectView]
    Host --> View
    User[Project files or loose buffers] --> View
    View --> Location[Definition and source range]
    Location --> Cache[Read-only file URI]
    Cache -->|Look up original FileId| View
```

#### A. Share the source projection

[One inventory](../library/std-profile/src/lib.rs) owns group names and transitive dependencies, including Json
and Random requiring Collections. Keep this information independent of
images and runtime code. The source-only Std library owns document selection,
the common re-exports and the four Collections/Math prelude variants. Reuse
immutable files, including each variant, across snapshots. Cargo feature
unification can expose more files than a given installation selected. Preserve
the SDK's gated selection and the six-group `stdlib` default. The analyzer can
read all seven authored groups including separate IO and Log without installing
a sink, importing the runtime or embedding executable images. Conversely an
artifact-only host must never link the source tree.

#### B. Choose defaults per analysis context

Use the same selection for standalone files, untitled buffers, project members
and loose files under a root in both workspace APIs. An absent profile means
the complete editor inventory. Explicit `modules = []` means Core and Alloc
alone. `modules = ["json"]` includes Collections and `Vec` but omits Math,
`FloatMath` and Log. Only consumers receive Std defaults. Provider imports
keep their own scopes. Preserve explicit user bindings and package identity.
A profile affects analysis and navigation only. It grants no execution
authority and cannot change a compiler's installed providers.

#### C. Publish custom declarations with an optional profile

`Engine::export_declarations` exports custom Host documents and their existing
evidence, plus a small profile reflecting the actual installation. Keep
the raw declaration exporter available for custom-only authoring. No export
is required to edit pure Kagari. The default location is
`target/kagari/std-profile.toml` beside `declarations/`. Keep metadata outside
the strict declaration-only tree. Preserve custom directory resolution and
avoid collisions between sibling exports. Do not overwrite unrelated files.
Reserve Core, Alloc and Std owners. Regenerate old exports instead of mounting
two providers for the same identity.

[Publication capture](../crates/kagari-source/src/declaration_tree/profile.rs)
reads the profile on both sides of the tree scan. A generated digest covers
the group names and exact path and byte pairs. It detects interrupted
publication independently of the semantic Host digest. Discovery reports
the resolved watch target before reading either input so the first bad
profile can also be repaired in place. Unknown groups and malformed profiles
must report an actionable configuration error. A failed rescan must not
silently widen a restricted profile. Watch creation, replacement and removal.
Publish accepted changes through existing graph and context versions. Retire
stale requests only for affected roots. Keep the existing Host digest,
alias validation and source access checks.

#### D. Navigate without installing editor extensions

[The URI adapter](../crates/kagari-analyzer/src/library.rs) indexes only
embedded identities. Its reverse lookup distinguishes prelude variants
with the same virtual origin by content. Provider scopes are independent
of project imports, so a shared library document can reuse a live view
containing its exact ID. A rootless projection can outlive the caller's tab.
Use immutable embedded source for semantic queries. Materialize a requested
document lazily in an OS user cache outside the workspace, keyed by its
actual content and canonical origin. Return standard file URIs to clients.
Use safe complete writes, reuse identical files, repair damaged cache entries,
and fail visibly or retain a virtual location when the cache is unavailable.
Opening a cached document must resolve to its original source and context for
hover and further navigation. Never read that copy as a project source, apply
editor changes to it, or target it with formatting, rename or other edits.
Do not include it in project discovery, save-triggered checks or publication.

A [reference search](../crates/kagari-analyzer/src/ide/references.rs)
can start on a library declaration. Resolve its identity in the retained
owner's source snapshot and find project uses in the physical input index.
Do not add library tabs to that editable index. A hierarchy item keeps its
canonical declaration and physical selection, including the revision.
On replay compare validated source keys and the current selection, since
a client can re-encode a drive colon or filename. Display the manifest
package or installed alias and module path. Omit synthetic package names.
Only code actions need to capture the map of open document versions.

[The rust-analyzer architecture](https://rust-analyzer.github.io/book/contributing/architecture.html)
(living guide reviewed for LSP09) separates library roots from editable
files. Kagari already owns the embedded text and has no required installed
sysroot. Use the [LSP 3.17 document URI and text synchronization contracts](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/)
with ordinary files as a presentation layer. The semantic snapshot still
owns the original identity, text and ranges.

#### E. Local validation and remaining scope

Windows checks cover independent roots, explicit and missing selections,
JSON dependency closure, alias shadowing, malformed input, Host evidence
and publication consistency. The protocol scenario follows `Vec.len` to its
authored file, ignores edits to the cached tab and closes the caller. It
checks semantic highlighting, navigation to `Option` in Core, hover and
the refusal to format the cache file. The process test
[exercises real exports and watches](../scripts/test_declaration_export.py),
including recovery from an invalid initial profile. Dependency checks cover
the analyzer, a source-only SDK and an artifact-only JSON installation.
The structure checker, workspace Clippy, formatting and diff checks passed locally.
Full workspace tests, other platforms and the exhaustive feature matrix
remain CI work. The user cache is disposable. Entries from older source
revisions are not automatically pruned.

---

## 6. Illustrative Walkthrough: Typing & Saving in a Large Workspace

Consider an open leaf `calc.kgr` in a multi-package workspace. This is a
proposed execution path for `LSP06`.

| Event | Work and publication |
| --- | --- |
| Type `items.` in `fn total()` | Apply the UTF-16 batch once. Check the leaf against each committed graph. Reuse only proven unchanged topology. Queue semantic work for the new overlay. |
| Request completion | Wait for exact views without occupying an interactive worker. Query the receiver with its body prerequisites. Reject a superseded version. |
| Pause typing | Open-file diagnostics reuse available signatures and publish only for the current run, context and client version. |
| Complete `items.len()` and save | Recheck the final overlay and retain save-triggered discovery and workspace checks. Discard stale diagnostic results. |

---

## 7. Testing & Verification Architecture (Four-Layer Pyramid)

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
