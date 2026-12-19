# Kagari Full LSP Implementation Plan (`LSP01`–`LSP08`)

**Status:** `LSP01`–`LSP05` passed local acceptance; **`LSP06`–`LSP08` queued**
for interactive reactivity, full-context completion, and completion UX/snippets.
Retain this plan until all phases and required CI/editor/platform checks pass.
See the [phase ledger](#9-progress--carried-errors-ledger) for local evidence and
limits, [formatter-architecture-design.md](formatter-architecture-design.md) for
the companion `FMT01`–`FMT04` lossless-CST formatter redesign, and the
[roadmap](implementation-roadmap.md#toolchain-distribution-and-modes) for
editor/CI scope.
**Design authority:** [lsp-architecture-design.md](lsp-architecture-design.md).
**Current baseline:** [architecture.md](architecture.md#language-server-foundation).
**Testing rules:** [testing.md](testing.md) and [AGENTS.md](../AGENTS.md).

---

## 0. Scope, Parallel Isolation & Cross-Phase Rules

### Full Capability Scope
This plan delivers a complete production LSP for Kagari across five incremental
phases (`LSP01`–`LSP05`), covering:
- **Transport & Observability:** `stdio` (default), loopback-only TCP
  (`--listen`, `--connect`, `--socket`), and structured `--trace` telemetry.
- **Concurrency & Workspace Management:** Non-blocking `MainLoop`, three-lane
  scheduler, immutable multi-root `WorldSnapshot`, `$/cancelRequest`,
  `$/progress`, `workspace/didChangeConfiguration`,
  `workspace/didChangeWorkspaceFolders`, and `kagari/refreshDeclarations`.
- **Large-Workspace Engine Performance:** Incremental UTF-16 `didChange`,
  workspace-pinned LRU `SourceCache`, `kagari-sema` Body-only Firewall,
  in-process open-file `kagari-lint::lint_files`, and two-stage `LexicalIndex`.
- **Complete Editing, Navigation, Refactoring & Presentation Suite:**
  `definition`, `typeDefinition`, `implementation`, `references`,
  `documentHighlight`, `hover`, `signatureHelp`, `completion` +
  `completionItem/resolve` (with auto-import), `documentSymbol`,
  `workspace/symbol`, `foldingRange`, `selectionRange`, `formatting`,
  `rangeFormatting`, `prepareRename` + `rename`, `workspace/willRenameFiles`,
  `codeAction` + `codeAction/resolve` (auto-import, missing trait members, lint
  quick fixes, import organization), `semanticTokens/full`,
  `semanticTokens/full/delta`, `semanticTokens/range`, `inlayHint`,
  `callHierarchy` (`incomingCalls`/`outgoingCalls`), `typeHierarchy`
  (`supertypes`/`subtypes`), `codeLens` + `codeLens/resolve`, and save-triggered
  Lane 3 whole-workspace / external check.

### Execution & Parallelism Rules
- **Safe to run in parallel with `RE03` / `RE04`:** Use a dedicated `git worktree`
  and branch so Cargo build locks, `target/`, and working-tree edits do not
  collide with backend work.
- **Strict crate dependency boundary:** `kagari-analyzer` may add workspace
  dependencies on `kagari-format` and `kagari-lint` (both frontend-only). It
  must **never** depend on `kagari-mir`, `kagari-bytecode`, `kagari-exec`,
  `kagari-compiler`, `kagari-codegen*`, `kagari-runtime`, `kagari-stdlib`,
  `kagari-gc`, or `crates/kagari`.
- **Zero root workspace churn:** Do not add or remove workspace members in root
  `Cargo.toml` (avoiding merge conflicts with `RE04` deleting `kagari-gc`).
- **Avoid Std signature coupling in tests:** LSP tests exercise general
  language semantics (local/cross-module definitions, generics, traits, imports,
  Host declaration exports, incomplete recovery) without hardcoding Std function
  signatures currently shifting in `RE03` (e.g., `scope.spawn`).
- **Code structure discipline:** Every Rust file stays strictly under 1,200
  effective LOC; use `foo.rs` + `foo/` (never `mod.rs`); no production glob
  imports; every `pub use` requires an explicit whitelist entry in
  `scripts/structure-exceptions.toml`.

### Explicit Non-Goals (Out of Scope for `LSP01`–`LSP05`)
- **Intra-file incremental parsing:** Not added unless `LSP05` benchmarks
  demonstrate single-file parse latency > 15 ms on realistic large files.
- **Persistent on-disk symbol cache:** Keep `LexicalIndex` in-memory first;
  measure cold startup in `LSP05` before adding disk persistence.
- **`kg test` runtime execution:** `codeLens` provides the reference/
  implementation lens and reserves a clean config-gated hook for `#[test]`
  lenses once `kg test` is implemented separately.
- **Pull diagnostics (`textDocument/diagnostic`) and marketplace publishing:**
  Push diagnostics (`publishDiagnostics`) fit the streaming 3-lane model cleanly
  and remain universally supported by VS Code / Zed.

### Local Quality Gate (Required at Every Phase Checkpoint)
```text
uv run --locked scripts/check_structure.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
git diff --check
```
*(Full workspace test runs and full editor/Linux CI matrices remain CI-only per
[AGENTS.md](../AGENTS.md).)*

---

## 1. Phase `LSP01` — Transport, Concurrent MainLoop, Multi-Root Config, Test Harness & Core Handlers

### Objective & Exit Condition
Replace the synchronous single-threaded stdio loop in `kagari-analyzer` with the
non-blocking `MainLoop` + immutable multi-root `WorldSnapshot` + Lane 1/Lane 2
concurrency architecture, add loopback TCP debugging transport and `--trace`,
support live configuration & multi-root workspace folders, build the fast
in-process `TestLspClient` (`Connection::memory()`), and expose the core
single-file and navigation LSP handlers.

*Exit condition:* Interactive requests never block on diagnostics, `$/cancelRequest`
cancels in-flight Lane 1 work, `--listen`/`--connect` loopback TCP works, live
config & multi-root folder updates work, and L1/L2/L3 tests pass in seconds
without launching VS Code.

### Internal Slices & Owned Files

#### Slice 1.1 — Transport CLI, Loopback TCP & Trace (`crates/kagari-analyzer/src/{main.rs,cli.rs,transport.rs}`)
1. Create `cli.rs` parsing `LaunchConfig` (`TransportMode::{Stdio, TcpListen(SocketAddr), TcpConnect(SocketAddr)}`, `--socket <port>` alias for `127.0.0.1:<port>`, `--trace <stderr|path>`, `--debounce-ms <u64>`, `--max-check-threads <usize>`).
   - Reject any non-loopback `SocketAddr` (`!addr.ip().is_loopback()`) with a
     clear error and non-zero exit code before binding or connecting.
2. Create `transport.rs` constructing `lsp_server::Connection`:
   - `Stdio` → `Connection::stdio()`
   - `TcpListen(addr)` → because locked `lsp-server 0.10.0`'s `Connection::listen`
     blocks on `accept()` internally without exposing `local_addr()` and has no
     public `TcpStream` constructor, `transport.rs` calls
     `TcpListener::bind(addr)`, flushes `kagari-analyzer: listening on <addr>`
     to `stderr` **before** calling `accept()`, accepts one client `TcpStream`,
     and bridges it onto `Connection::memory()`'s channel pair via two I/O
     threads using `lsp_server::Message::read` and `Message::write` (zero extra
     deps, single clean LSP session to `shutdown`/`exit`).
   - `TcpConnect(addr)` → connect a `TcpStream` and use the same owned bridge.
     The locked dependency does not expose cancellation of its TCP reader and
     may panic on I/O errors; one bridge gives both modes the same EOF, failure,
     and shutdown behavior.
   - Add `TraceSink` writing structured single-line request/lane telemetry
     (`method`, `generation`, `elapsed_ms`, `cache`, `status`) to `stderr` or
     the requested log file (never `stdout`).
3. Keep `main.rs` thin (< 50 LOC): parse CLI → open transport → run `MainLoop` →
   return LSP-mandated exit code (`0` after `shutdown` + `exit`, `1` otherwise).

#### Slice 1.2 — Core Concurrency Vertical Slice: `TextState`, `SemanticCoordinator`, `MainLoop`, `DiagnosticStore`, `TestLspClient` & `didChange → definition + diagnostics`
*Prove the hardest architectural invariants on the minimal existing feature surface (`didChange → definition + diagnostics`) before fanning out new handlers in Slice 1.3.*

Owners: `crates/kagari-analyzer/src/{main_loop.rs,coordinator.rs,state.rs,scheduler.rs,diagnostics.rs,handlers.rs,watch.rs}` and their child modules. `workspace/discovery.rs` owns detached discovery and projection; `language.rs` maps source/query results to UTF-16 protocol positions. The old `server.rs`, `session.rs`, and `documents.rs` are removed.
1. Implement `TextState` (Main Loop — **sole writer** of `SourceDatabase` and
   authoritative `LocalGraph`, tracking per-root `RootDiscoveryState::{Committed,
   InFlight, Failed}` by per-root `DiscoveryId`; transitioning `root` from
   `InFlight(id1) → InFlight(id2)` immediately drains every `PendingRequest`
   bound to `(root, id1)` and replies once with `ContentModified` (`-32801`)), read-only background discovery
   returning `GraphDiscovered { root, discovery_id, result:
   Result<DiscoveredGraphDelta, String> }` (same error-handling contract for
   `DiskReloadFinished { root, discovery_id, result }`: committed only by Main
   Loop when `discovery_id` matches `root`'s active `InFlight(id)`, preserving
   active overlays; on `Err`, preserves previously committed inputs untouched,
   retains `RootDiscoveryState::Failed` until `root`'s next refresh so later
   arrivals fail immediately, and terminates pending requests bound to
   `(root, discovery_id)` with `RequestFailed`), `SemanticCoordinator` (1
   dedicated builder thread owning `&mut SemanticDb` and projected-`Arc` caches,
   zero `&mut SourceDatabase` access, emitting terminal `ContextOutcome::{Ready,
   RecoveryDiagnostics, Failed, Superseded}` per `(ContextKey, WorldGeneration)`
   so one broken context never blocks siblings or strands requests),
   unified **`ContextVersion`** (covering `ContextKey`, `PackageEnvironment`
   aliases/prelude/selection fingerprint, effective module bindings, source
   revisions, and `AnalysisInputs`, paired with `LiveContextState::PendingDiscovery`
   while graph refresh is in-flight), `PendingRequest` queue (storing exact
   `(waiting_discovery: Option<(WorkspaceRootId, DiscoveryId)>, target_file,
   target_revision, required_contexts)` — bound to the target root's active
   `DiscoveryId`, NOT global `WorldGeneration`! — occupying zero Lane 1 worker
   threads, guaranteed **exactly-once reply**), `WorldGeneration`,
   `WorkspaceRootId`, `ContextKey::{Rootless, RootLoose { root }, Package { root,
   selection }}` (isolating per-root loose-file Host export environments from
   truly rootless/`untitled:` buffers), `ServerConfig`, `ContextSnapshot`,
   `WorldSnapshot`, `RunId`, `DiagnosticInputStamp`, and `CancelRegistry` per
   [lsp-architecture-design.md §5.2–§5.3](lsp-architecture-design.md#52-immutable-world-snapshot--package-context-isolation-staters).
   - Main Loop updates overlays + `TextGeneration` synchronously (< 1 ms) and
     **never** runs disk scans, parsing, or `SemanticDb::snapshot`.
   - Semantic requests bind exact `(target_file, target_revision,
     required_contexts)` (never mistaking an old `ContextVersion` for current
     while discovery is `PendingDiscovery`). On `ContextCompleted`: all required
     contexts `Ready` at exact versions → dispatch to Lane 1;
     `RecoveryDiagnostics` (e.g., `AnalysisError::ModuleIdentity`) → reply
     promptly while publishing recovered diagnostics; `Failed` → reply
     `RequestFailed`; superseded with changed revision or `ContextVersion` →
     reply `ContentModified` (`-32801`).
   - Shared-file importer-free navigation retains
     `ContextAnalysis::common_definition` agreement rules.
   - Support multi-root workspaces (`initialize.workspace_folders` +
     `workspace/didChangeWorkspaceFolders`), hot `didChangeConfiguration`, and
     standalone/untitled single-file diagnostics + navigation.
2. Implement `DiagnosticSource::{Sema, Lint, WorkspaceCheck, ExternalCheck}`,
   `SourceBucket`, and **`DiagnosticStore` keyed by `(FileId, DiagnosticSource,
   ContextKey)`** in `diagnostics.rs` per
   [lsp-architecture-design.md §5.4](lsp-architecture-design.md#54-multi-source-multi-context-diagnostic-store--stale-result-guard-diagnosticsrs):
   - Merge all valid `(source, context)` buckets on publish so shared physical
     files never suffer last-arrival-wins overwrites across importing contexts.
   - Validate publication, bucket clearing, AND re-merge of existing buckets
     against `active_run_id`, `LiveContextState::Known(context_version)`, and
     live open-document `(revision, client_version)` (dropping late `G1` results
     even before any `G2` bucket exists).
3. Implement `Scheduler` (`scheduler.rs`) with Lane 1 (interactive pool; pure
   syntax/text requests dispatch immediately without waiting behind queued
   semantic requests) and Lane 2 (single-flight debounced open-file diagnostics
   by `RunId`), plus `#[cfg(test)]` deterministic barrier hooks.
4. Build **`TestLspClient` (`crates/kagari-analyzer/src/tests/harness.rs`)** over
   `lsp_server::Connection::memory()` running the real `MainLoop` + discovery +
   `SemanticCoordinator` + `Scheduler` with `debounce_ms = 0`, caret-marker
   (`$0`, `$1`, ...) extraction via `kagari-source::LineIndex`
   (`PositionEncoding::Utf16`), and `wait_diagnostics(uri, version)` (defensive
   timeout, zero fixed sleeps).
5. **Slice 1.2 gate (before starting Slice 1.3):** pass deterministic L2 tests
   proving:
   - `G1` `definition` on `foo` → `G2` shifts characters so `G1`'s position now
     points at `bar` → coordinator coalesces `G1` and publishes only `G2` →
     `G1` request returns `ContentModified` (`-32801`), never `bar`'s
     definition;
   - previously unregistered `child.kgr` on disk: `G1` adds `mod child;` on
     `root.kgr` (`InFlight(id1)`) → enqueue `definition` on untouched `use.kgr`
     in the same root (bound to `(root, id1)`) → `G2` withdraws `mod child;`
     (`InFlight(id1) → InFlight(id2)`) before `id1` finishes → assert `use.kgr`'s
     request immediately receives `ContentModified` (`-32801`) AND late `id1`
     delta is discarded without registering or binding `child.kgr`;
   - `mod child;` retained → `definition` sees the newly committed module;
   - **shared physical file multi-context diagnostics:** file owned by context
     `A` (error) and context `B` (empty) arriving in both orders (`A` then `B`,
     and `B` then `A`) yields the exact same published diagnostics;
   - **graph discovery failure terminal reply (with interleaved sibling-root edit):**
     edit root `A` starting `InFlight(id_a)` → edit independent root `B`
     advancing global `WorldGeneration` → enqueue `definition` on `A` (bound to
     `(A, id_a)`) → `A`'s discovery fails (`GraphDiscovered(Err)` /
     `DiskReloadFinished(Err)`) with no further edit or cancel → assert `A`'s
     queued request receives **exactly one** `RequestFailed` reply, previously
     committed inputs remain unmodified, the old graph is not served as the new
     edit's result, AND a subsequent request arriving on `A` while `A` remains
     in `RootDiscoveryState::Failed` fails immediately without hanging;
   - **multi-root loose-file isolation (`RootLoose { root }` vs. `Rootless`):**
     workspace roots `A` and `B` with distinct Host export declarations each
     open a loose `.kgr` file → each jumps (`definition`) to its own root's
     exported declaration; refreshing or removing root `A` leaves root `B`'s
     loose-file result and `ContextSnapshot` unchanged (and `untitled:` buffers
     stay `Rootless` with bundled foundation only);
   - **snapshot failure / `AnalysisError::ModuleIdentity` terminal reply:**
     trigger `ModuleIdentity` failure → issue `definition` with no further edit
     or cancellation → assert both an immediate `definition` reply AND
     published recovery diagnostics (and sibling healthy contexts still serve);
   - **manifest-only dependency alias change:** change only a manifest
     dependency alias while `.kgr` files and revisions stay unchanged → assert
     `ContextVersion` changes, old view and old diagnostics are invalidated, and
     updated resolution is observed;
   - `app → lib` invalidates `app` while unrelated `tool` keeps `Arc::ptr_eq`
     (plus shared-file `common_definition` agreement);
   - late `G1` diagnostic arriving before any `G2` bucket exists is dropped;
   - `$/cancelRequest` cancels in-flight `definition` with `-32800`;
   - record an early local baseline of foreground `definition` p95 while
     background diagnostics are running.

#### Slice 1.3 — Core Single-File & Navigation LSP Handlers
Owned files:
- `crates/kagari-analyzer/Cargo.toml` (add `kagari-format.workspace = true`)
- `crates/kagari-analyzer/src/ide/{hover.rs,completion.rs,signature.rs,symbols.rs,highlight.rs,structure.rs}`
- `crates/kagari-analyzer/src/handlers/{navigation.rs,hover.rs,completion.rs,signature.rs,symbols.rs,formatting.rs}`

1. **`textDocument/typeDefinition` (`navigation.rs`):**
   - Jump from inferred `Ty` (`file.type_at(offset)`) to its nominal struct/enum/
     trait/Host declaration (building on Slice 1.2's `definition`).
2. **`textDocument/documentHighlight` (`ide/highlight.rs`, `handlers/navigation.rs`):**
   - Single-file read/write/text highlights for all occurrences of the resolved
     symbol at cursor within the active document (zero cross-file work).
3. **`textDocument/hover` (`ide/hover.rs`, `handlers/hover.rs`):**
   - Combine `type_at`, `definition_at`, `source_function_at`, and
     `documentation_at`/`module_documentation_at` into fenced-code Markdown +
     doc text with exact highlight `range`.
4. **`textDocument/signatureHelp` (`ide/signature.rs`, `handlers/signature.rs`):**
   - Split syntactic call-site recovery from semantic signature lookup: the
     syntax layer locates the active enclosing call expression—including
     incomplete typing states like `f(` and nested calls like
     `outer(inner(a, b), |`—and computes `activeParameter` across balanced
     nested delimiters; the semantic layer (`calls::call_signature_at` / callee
     signature resolution) supplies the signature, parameter label spans, and
     documentation. Trigger characters `(` and `,`.
5. **`textDocument/completion` & `completionItem/resolve` (`ide/completion.rs`, `handlers/completion.rs`):**
   - Fast completion returning lightweight items (members/fields via
     `method_completions` + receiver fields, lexical/scope bindings via
     `visible_bindings`, keywords, trigger characters `.` and `:`) with opaque
     `CompletionResolveData` in `item.data`.
   - `completionItem/resolve` lazily hydrates full Markdown documentation on
     demand (auto-import candidates plug into this same resolve pipeline in
     `LSP03`).
6. **`textDocument/documentSymbol`, `foldingRange` & `selectionRange` (`ide/{symbols,structure}.rs`, `handlers/symbols.rs`):**
   - Hierarchical `DocumentSymbol` outline (`range` + `selectionRange`).
   - Lossless AST `foldingRange` (functions, structs, enums, traits, impls,
     blocks, `match` arms, import groups, multi-line comments).
   - Enclosing AST span chain `selectionRange` from innermost token to module
     root.
7. **`textDocument/formatting` (`handlers/formatting.rs`):**
   - Call `kagari_format::format(&source, options, &cancel)` on the snapshot's
     exact `SourceFile`; return minimal edit on change, empty on no-op, clean
     non-fatal refusal on syntax errors, and `-32800` on cancellation.

### Local Acceptance (`LSP01`)
- **L1 (lib unit):** `ide::{hover,completion,signature,symbols,highlight,structure}`
  covering generics, traits, fields, doc comments, associated types, incomplete
  `items.` dot-completion, incomplete/nested `signatureHelp` (`f(|` and
  `outer(inner(a, b), |` asserting exact `activeParameter`), folding/selection
  nesting, and standalone files.
- **L2 (`TestLspClient` over `Connection::memory()`):**
  1. Lifecycle (`initialize`, `initialized`, `shutdown`, `exit`, rejections),
     `didChangeConfiguration`, and `didChangeWorkspaceFolders` (add/remove root).
  2. Round-trips for `definition`, `typeDefinition`, `documentHighlight`,
     `hover`, `signatureHelp` (including `f(|` and `outer(inner(a, b), |`),
     `completion` + `completionItem/resolve`, `documentSymbol`, `foldingRange`,
     `selectionRange`, `formatting`, and standalone diagnostics.
  3. UTF-16 coordinate witness tests with CJK + 4-byte emoji surrogate pairs.
  4. Deterministic barrier proofs (Slice 1.2 gate):
     - `G1` `definition` on `foo` → `G2` shifts characters so `G1`'s UTF-16
       position points at `bar` → coordinator coalesces `G1` and publishes only
       `G2` → `G1` request returns `ContentModified` (`-32801`), never `bar`'s
       definition (and queued requests never block Lane 1 `formatting`);
     - unregistered `child.kgr` on disk: `G1` adds `mod child;` (`InFlight(id1)`)
       → enqueue `definition` on untouched `use.kgr` in the same root → `G2`
       withdraws `mod child;` (`InFlight(id1) → InFlight(id2)`) before `id1`
       returns → `use.kgr`'s request immediately receives `ContentModified`
       (`-32801`) AND late `id1` delta is dropped without registering/binding
       `child.kgr`;
     - `mod child;` retained → `definition` resolves the committed module;
     - shared physical file owned by context `A` (error) and context `B`
       (empty) arriving in both orders (`A` then `B`, and `B` then `A`) yields
       identical published diagnostics;
     - graph discovery failure with interleaved sibling-root edit: edit root
       `A` (`InFlight(id_a)`), edit independent root `B` (advancing global
       generation), enqueue `definition` on `A`, then fail `A`'s discovery (no
       further edit or cancel) → `A`'s request receives exactly one
       `RequestFailed` reply, previously committed inputs remain unmodified,
       and a subsequent request arriving on `A` while `Failed` fails
       immediately;
     - multi-root loose-file isolation: loose `.kgr` files under roots `A` and
       `B` (`RootLoose { root }`) resolve their respective root's exported
       declarations; refreshing or removing `A` leaves `B` unchanged, while
       `untitled:` buffers remain `Rootless`;
     - `AnalysisError::ModuleIdentity` build failure: `definition` receives an
       immediate terminal reply AND recovery diagnostics are published with no
       further edit or cancellation (while sibling healthy contexts continue);
     - manifest-only dependency alias edit (`.kgr` files and revisions
       unchanged) changes `ContextVersion`, invalidates old views/diagnostics,
       and reflects the updated resolution;
     - 3-package graph (`app → lib` + independent `tool`): editing `lib`'s
       public signature invalidates `app` so `app` sees the new signature, while
       `tool` preserves `Arc::ptr_eq` (plus shared-file `common_definition`
       agreement test);
     - Late `G1` diagnostic arriving in the channel **before any `G2` bucket
       exists** is dropped and never published onto `G2`;
     - `$/cancelRequest` cancels in-flight Lane 1 work with `-32800`;
     - Early local baseline measuring foreground `definition` p95 while
       background diagnostics run.
- **L3 (real binary, 5 focused tests):** `stdio` clean framing, `--listen
  127.0.0.1:0` (strict order: read the bound port from `stderr` **before**
  connecting, then connect and complete `initialize → hover → shutdown → exit`),
  `--connect 127.0.0.1:<port>`, non-loopback rejection (`0.0.0.0` /
  non-loopback IP), and `--trace` output.
- Required local quality gates.

---

## 2. Phase `LSP02` — Incremental Sync, Large-Workspace Cache Hardening, In-Process Lint & Range Formatting

### Objective & Exit Condition
Eliminate the 100k–500k LOC thrashing and cache-invalidation cliffs in
`kagari-sema`, switch document sync to incremental UTF-16 edits via
`kagari-source`, add single-file `kagari-lint::lint_files` on Lane 2's shared
`ProjectView`, and add scoped `kagari-format::format_range` for
`textDocument/rangeFormatting`.

*Exit condition:* Editing a function body (including with temporary syntax
errors like `items.`) inside a >128-file workspace keeps 100% `SourceCache` hits
on untouched files and hits `PureSignatures` in `SemanticCache`, while Lane 2
publishes merged `Sema` + `Lint` diagnostics for open files only and
`rangeFormatting` formats selected AST ranges cleanly.

### Internal Slices & Owned Files

#### Slice 2.1 — Incremental UTF-16 Text Edits (`kagari-source`, `kagari-analyzer`)
Owned files: `crates/kagari-source/src/{line_index.rs,source.rs}` and the
analyzer binary's `state/text.rs`, `handlers/lifecycle.rs` and `main_loop/sync.rs`.
1. Add `apply_utf16_edits` in `kagari-source` applying ordered LSP
   incremental/full change batches reusing `LineIndex`:
   - Clamp `character` past line end to line end per LSP 3.17; reject
     out-of-range lines, reversed ranges, or mid-surrogate offsets cleanly.
   - Preserve CRLF/LF behavior across line-spanning replacements.
2. Advertise `TextDocumentSyncKind::INCREMENTAL` and apply incremental changes
   directly onto `SourceLayer::Overlay`.

#### Slice 2.2 — Projected `Arc<SourceFile>` Reuse, Non-Thrashing `SourceCache` & Narrowed Body-Only Firewall (`kagari-analyzer`, `kagari-sema`)
Owned files: `crates/kagari-analyzer/src/workspace/disk_project.rs`, `crates/kagari-sema/src/db/{source_cache.rs,semantic_cache.rs,declarations.rs,source_preparation.rs,views.rs}`, `crates/kagari-sema/src/db.rs`.
1. **Reuse projected `Arc<SourceFile>` views in `DiskProject` + upgrade `SourceCache` ([source_database.rs](../crates/kagari-source/src/source_database.rs), [source_cache.rs](../crates/kagari-sema/src/db/source_cache.rs)):**
   - Keep `SourceCache::DocumentKey`'s strict `Arc::ptr_eq` + `ParseLimits`
     provenance check (never weakening the key to a bare `FileId`).
   - The synchronous `DiskProject` and detached LSP `CommittedProjectGraph` both
     project through `SourceSnapshot::project_modules`. Keep the memo there on
     each physical `SourceFile` allocation. Its immutable revision owns one weak
     binding per `ModuleIdentity`, which can be upgraded as long as a consumer
     retains it. Another physical allocation, including a provenance-changing
     copy, starts with no memo entries.
   - Replace `SourceCache`'s fixed `DOCUMENT_CAPACITY = 128` FIFO with an **LRU
     cache** scaling to at least `max(4096, active_snapshot_files + 256)`
     (pinning active snapshot files during `prepare()`), exposing hit/miss
     counters for tests and `--trace`.
2. **Implement the Narrowed Body-Only Firewall ([semantic_cache.rs](../crates/kagari-sema/src/db/semantic_cache.rs), [declarations.rs](../crates/kagari-sema/src/db/declarations.rs)):**
   - Classify per-file parse and lowering diagnostics into **header-affecting**
     (`has_header_errors: bool`: any error outside balanced delimited
     **executable function/method bodies**, including `const`/`static`
     initializers, malformed headers, or unbalanced delimiters escaping a body)
     vs. **function-body-contained** (confined strictly within a balanced
     executable `{ ... }` function/method body whose `items_fingerprint()` and
     `participation_fingerprint()` remain intact).
   - Update `workspace_key()` to return `Ok(None)` when `has_header_errors` is
     true, allowing `PureSignatures` cache reuse when recovered declarations and
     participating packages are equivalent.
   - Preserve existing `BodyReuse::new` (`const` owner fingerprints +
     `ConstLimits`, keeping `constant_owner_changes_and_budget_invalidate_importing_bodies`)
     and `CachedBody.diagnostic_geometry` without loosening their keys.
3. **Configurable `SemanticCacheLimits` & per-file header digest reuse:**
   - Make signature/constant/body cache capacities configurable on `SemanticDb`
     with LRU eviction (LSP defaults: signatures `16`, constants `512`, bodies
     `4096`).

#### Slice 2.3 — Open-File In-Process `kagari-lint` & Scoped `rangeFormatting`
Owned files: `crates/kagari-lint/src/{lib.rs,policy.rs}`,
`crates/kagari-format/src/lib.rs` and its range/layout helpers, and analyzer
`Cargo.toml`, `main_loop/publication.rs`, `diagnostics.rs` and `handlers/formatting.rs`.
1. **`kagari_lint::lint_files(snapshot, files, cancel)` and `LintEvidence::replay(&policy, cancel)`**
   - Analyzes and lints **only** the requested authored files' bodies (never
     running whole-package body checking during Lane 2 typing), while still
     reading **ancestor module declaration policies** (e.g., parent
     `#[tool::allow("unused_parameter")] mod child;` overridden by child
     `warn`) from the shared `ProjectView` so effective lint policy matches
     full-package `lint`. Publishes into `DiagnosticSource::Lint`
     (`"kagari-lint"`), dynamically toggled by `ServerConfig.lint_enabled`.
2. **`kagari_format::format_range(source, byte_range, options, cancel)` & `textDocument/rangeFormatting`:**
   - Locate the minimal enclosing complete AST item or statement sequence
     covering `byte_range` on a valid parse, format that subtree with its
     existing enclosing indentation level while preserving trailing comments
     and comment attachment (e.g., `val x=1; // note` when selection ends at
     `;`), and return the exact replacement `TextEdit` (refusing malformed
     syntax cleanly without partial corruption).

### Local Acceptance (`LSP02`)
- **L1 (`kagari-source`):** Incremental UTF-16 edit suite (batched edits, mixed
  incremental+full, CRLF line-spanning, CJK + emoji surrogate pairs, line-end
  clamping, malformed-range rejection).
- **L1 (`kagari-sema` & real `DiskProject` projection):**
  1. **Real 200-file `DiskProject` two-projection witness:** project a real
     multi-module disk project (200 authored files + bundled foundation, where
     projected module identities differ from physical defaults), edit 1 project
     file, project again → assert **exactly 1 `SourceCache` miss (the edited
     file), 0 evictions, and cache hits on every other projected file in the
     snapshot** (equivalently 199/200 hits over the authored project set), and
     record an early real-projection baseline.
  2. **Body-only Firewall positive + fresh-DB equivalence oracle:** edit an
     executable function body to `val x = items.` → assert `workspace_key` is
     `Some(...)`, `PureSignatures` hits cache, AND assert full semantic &
     diagnostic equivalence against a **fresh cold `SemanticDb`** on the exact
     same recovered input (not just `CacheHits > 0`).
  3. **Body-only Firewall negative & `const` preservation:** break a top-level
     signature, `use` import, `const` initializer, or insert an unbalanced `{`
     escaping a function body → assert `has_header_errors == true` /
     `workspace_key == None` (or `const`-dependent body invalidation per
     existing `constant_owner_changes_and_budget_invalidate_importing_bodies`).
- **L1 (`kagari-lint` & `kagari-format`):**
  1. Reuse the existing `quiet`/`loud` ancestor-policy scenario opening only
     `child.kgr`: assert `lint_files` matches full-package `lint` filtered to
     `child.kgr` without analyzing sibling bodies.
  2. Apply `format_range`'s returned `TextEdit` back onto the original document
     (including selection ending at `;` before a trailing `// note`) and assert:
     trailing comment stays on the same line, bytes outside the edit range are
     unchanged, full-file reparse preserves token and typed AST equivalence,
     and malformed syntax is refused cleanly.
- **L2 (`TestLspClient`):** Incremental edit flow, merged `"kagari"` +
  `"kagari-lint"` diagnostics (and live toggle via `didChangeConfiguration`),
  and `textDocument/rangeFormatting` UTF-16 round-trip.
- **L3 (real binary):** In the warm 200-file disk project, send an incremental
  `didChange` directly before `definition` and verify the exact target. Report
  client round-trip latency, detached workspace discovery, projection assembly
  and coordinator semantic preparation separately, plus exact SourceCache deltas.
  Semantic preparation here ends at the `ProjectView` handoff. Lazy signature
  replay and selected-body checking are included in the request, as needed.
- Required local quality gates.

---

## 3. Phase `LSP03` — Two-Stage `LexicalIndex`, Cross-File Refactoring, Code Actions & Lane 3 Check

### Objective & Exit Condition
Build the lightweight per-file `LexicalIndex` for fast cross-file queries,
implement all cross-file navigation/refactoring (`references`, `implementation`,
`prepareRename`/`rename`, `workspace/symbol`, `workspace/willRenameFiles`),
add `codeAction` / `codeAction/resolve` (auto-import, missing trait members,
lint quick fixes, import organization), and implement save-triggered
single-flight Lane 3 whole-workspace and external check isolation.

*Exit condition:* Cross-file queries typecheck only lexically matched candidate
files; auto-import & trait-stub code actions produce valid edits; `didSave` runs
Lane 3 on capped CPU with `$/progress` and dirty-buffer protection without
blocking Lane 1.

### Internal Slices & Owned Files

#### Slice 3.1 — `LexicalIndex` & Cross-File Navigation / Refactoring
Owned files: `crates/kagari-analyzer/src/lexical_index.rs`,
`main_loop/indexing.rs`, `ide/references.rs` and its target/edit helpers, shared
occurrences in `ide/highlight/occurrences.rs`, and the binary's `handlers.rs`,
`handlers/{refactoring,workspace_symbols}.rs` and `main_loop/requests.rs`.
1. Implement `LexicalIndex` (`FileLexicalSummary` + persistent inverted
   `postings: HashMap<Box<str>, Arc<[FileId]>>` + `alias_names` reverse import-
   alias map + exported item index) per
   [lsp-architecture-design.md §5.5](lsp-architecture-design.md#55-two-stage-lexical-index--sound-rename-model-kagari-analyzersrclexical_indexrs).
   - Built lazily/in background using `kagari_syntax::lexer` + shallow item
     outline; updated incrementally per edited file.
   - Conservative fallback: if `lexical_index` is not yet ready for the current
     generation, scan all files across **every workspace package selection that
     may consume the declaring package** (declaring selection + all transitive
     reverse-dependent selections, e.g., both `lib` and `app`, never only `lib`)
     so cold-index and hot-index return identical results.
2. **`textDocument/references`:**
   - Compute candidate file scope strictly from **actual Kagari visibility**:
     - function-local bindings → enclosing function body only;
     - `private` module items → declaring module + entire descendant submodule
       file subtree (accessible via `super::`);
     - `pub(super)` items → parent module + parent's entire descendant
       submodule file subtree (including sibling modules such as `b.kgr`
       calling `super::a::tick()`);
     - `pub(crate)` items → all files of the owning package/crate;
     - `pub` items → all consumer workspace selections (declaring selection +
       transitive reverse dependents).
   - Expand `S.name` through `alias_names` transitively (covering
     `pub use ...::calculate as damage;`) before querying `postings`, and
     verify candidates in **each consumer selection's `ProjectView`** (honoring
     `includeDeclaration` and `CancellationToken`).
3. **`textDocument/implementation`:** Jump from a `trait` or trait method to
   all implementing `impl Trait for Type` blocks / methods across all consumer
   workspace selections via `ProjectView`'s trait catalog + `LexicalIndex`.
4. **`textDocument/prepareRename` & `textDocument/rename`:**
   - Reject keywords, bundled `core`/`std` items, read-only Host declarations,
     invalid/colliding target names, and **multi-selection conflicts** (where
     the same physical span resolves to conflicting declarations/meanings across
     two owning selections).
   - Strictly separate `ReferenceSite` from `RenameEdit`: renaming target
     `calculate` rewrites direct uses and the target segment of
     `use ...::calculate as damage;` without clobbering local alias `damage()`,
     while renaming `damage` rewrites only the alias binding and its uses.
5. **`workspace/symbol`:** Bounded fuzzy search (cap 200) over `LexicalIndex`
   outlines with zero Sema invocations.
6. **`workspace/willRenameFiles` (same-parent module renames):** Compute old
   vs. new `ModuleIdentity` for verified **same-parent** `.kgr` renames (e.g.,
   `math.kgr` → `calc.kgr`) and reuse the exact `ReferenceSite != RenameEdit`
   rule: generate `WorkspaceEdit`s for **direct module path segments** resolving
   to the old `ModuleIdentity` across `mod`, `use` target segments, expression
   paths (e.g., `crate::math::sum()` with no `use`), and type paths via
   `LexicalIndex` + `SnapshotQueries`, while **preserving explicit module alias
   spellings** (`use crate::math as m;` → `use crate::calc as m;`, leaving
   `m::sum()` untouched). Return no edit (`None`) for cross-parent file moves
   (e.g., `a/math.kgr` → `b/math.kgr`) rather than emitting partial/broken
   rewrites without `mod`-declaration migration.

#### Slice 3.2 — `textDocument/codeAction` & `codeAction/resolve` + Auto-Import Completion
Owned files: `crates/kagari-analyzer/src/{ide/{code_actions.rs,imports.rs},handlers/{code_actions.rs,completion.rs}}`.
1. **Shared import insertion, dual-namespace conflict check & organization helper (`ide/imports.rs`):**
   - Inserts or merges `use ...;` respecting module header comments/attributes
     and existing import groups; provides `source.organizeImports` (dedup + sort).
   - **Dual-namespace (`Type` + `Value`) conflict check (shared by Quick Fix
     and completion):** because a named `use ...::Token;` imports both available
     `Type` and `Value` namespaces in Kagari (checked independently for
     conflicts), verify importing the symbol introduces no collision in *either*
     namespace (e.g., existing local `fn Token()` collides when importing type
     `Token`); if unsafe, fall back to a qualified path or omit the `use` edit
     rather than breaking compilation.
2. **`codeAction` / `codeAction/resolve`:**
   - **Auto-import Quick Fix:** For unresolved-name diagnostics, query
     `LexicalIndex`'s exported items matching the name, filter by module
     visibility and the shared dual-namespace conflict checker, and offer
     `Import <path>` (or qualified-path replacement when `use` would collide).
   - **Implement Missing Trait Members:** For incomplete `impl Trait for Type`
     diagnostics, generate typed method/associated-type stubs inside the `impl`
     block.
   - **Lint Quick Fixes:** Prefix unused local bindings with `_` or insert
     targeted suppression attributes matching `kagari-lint`'s policy.
   - Compute full `WorkspaceEdit` lazily in `codeAction/resolve` when
     advertised by the client.
3. **Auto-import completion integration (strict non-overlapping LSP edits):**
   - Extend `ide/completion.rs` + `completionItem/resolve` so out-of-scope
     visible workspace symbols appear with lower sort priority using the shared
     dual-namespace conflict checker:
     - When `use ...;` is unsafe due to a namespace conflict, emit the qualified
       path (e.g., `crate::api::Token`) as the **primary `textEdit`** (replacing
       the prefix `Tok`) in the initial `completion` response—never in
       `additionalTextEdits` (which `lsp-types 0.97.0` forbids from overlapping
       the primary edit).
     - Only non-overlapping `use ...;` insertions go in `additionalTextEdits`,
       and are deferred to `completionItem/resolve` **only when the client
       advertises `additionalTextEdits` in `completionItem.resolveSupport.properties`**
       (otherwise populated in the initial `completion` response).

#### Slice 3.3 — Lane 3 Whole-Workspace Check & External Tool Runner (`check_runner.rs`, `scheduler.rs`, `diagnostics.rs`)
`main_loop/checks.rs` owns admission, progress, dispatch and preemption. The
existing scheduler supplies a separate pool, `check_runner.rs` owns checking
and child processes, and `main_loop/publication.rs` and `diagnostics.rs` admit
and merge stamped results.

1. Implement `check_runner.rs` triggered strictly on `didSave`, workspace
   manifest/lock reload, or `kagari/runCheck` (never on `didChange`):
   - **In-process whole-workspace check (default):** sweeps all workspace
     package contexts on `WorldSnapshot` with concurrency capped at
     `max_check_threads` (`<= cores / 2`), streaming per-file diagnostics into
     `DiagnosticSource::WorkspaceCheck`.
   - **Optional external check command (`CheckOnSaveMode::External`):** spawns
     configured command (e.g., `kg check --message-format json`) with
     process-group kill on preemption/cancellation. Publishes into
     `DiagnosticSource::ExternalCheck` as verified current-editor diagnostics
     **only** when input provenance is provable via
     `DiagnosticInputStamp::VerifiedExternal` (either tool-reported input
     digests or execution against a runner-frozen snapshot whose exact input
     digests are re-checked against live `TextState` on merge); commands without
     verifiable input provenance are not published as verified editor
     diagnostics.
2. Enforce single-flight preemption by `RunId` on repeated `didSave` (including
   consecutive saves of the exact same revision), `DiagnosticStore` active-
   `RunId` + `LiveContextState::Known(context_version)` validation per
   `(FileId, DiagnosticSource, ContextKey)` on update, clear, AND re-merge
   (so editing dependency `lib` or a manifest alias immediately invalidates/
   suppresses `app`'s stale Lane 3 bucket even when `app` itself was untouched),
   and `$/progress` reporting.

### Local Acceptance (`LSP03`)
- **L1 (`kagari-analyzer` lib):**
  1. `LexicalIndex` candidate-count & soundness witnesses:
     - `references` only resolves candidate files mentioning the symbol or its
       transitive import aliases;
     - `pub use ...::calculate as damage` includes `damage()` callers in
       `references`, while `rename(calculate)` rewrites `use ...::calculate as
       damage` without touching `damage()`;
     - private parent item accessed from a separate child module file via
       `super::`, `pub(super) fn tick()` in `a.kgr` called from sibling `b.kgr`
       via `super::a::tick()`, and `pub(crate)` cross-module items are all found
       and rewritten by `references` and `rename` (asserting after applying
       `rename` that sibling calls still resolve to the same declaration!);
     - on `app → lib`, initiating `references` and `rename` from `lib`'s public
       function returns the **exact same** reference set and `WorkspaceEdit` set
       under both cold-index (`lexical_index == None`) and hot-index
       (`lexical_index == Some(...)`), including downstream callers in `app`;
     - conflicting symbol meanings for the same physical span across two
       workspace selections cause `prepareRename`/`rename` to reject safely.
  2. `implementation` resolves multi-module trait impls (generic + concrete).
  3. `rename` negative tests rejecting `core`/`std`, Host declarations,
     keywords, and colliding identifiers; `willRenameFiles` renames `math.kgr`
     → `calc.kgr` (same parent), updates `mod math;`, `use crate::math as m;` →
     `use crate::calc as m;` (**leaving `m::sum()` untouched**), expression
     paths (`crate::math::sum()` with no `use`), and type paths, verifies after
     applying the `WorkspaceEdit` that all calls (including `m::sum()`) still
     resolve cleanly, and separately asserts cross-parent moves (`a/math.kgr` →
     `b/math.kgr`) return no partial edit (`None`).
  4. `code_actions` + completion auto-import tests covering visibility,
     **dual-namespace conflict** (`fn Token()` already in scope while resolving
     type `Token` → refuses unsafe `use ...::Token;`; completion returns
     `crate::api::Token` in the **primary `textEdit`** with no overlapping
     `additionalTextEdits`; apply the received edits to source and assert the
     exact resulting source and clean resolution), missing trait method stubs,
     lint quick fixes, and `organizeImports`.
- **L2 (`TestLspClient`):**
  1. End-to-end `references`, `implementation`, `prepareRename`/`rename`,
     `workspace/symbol`, `willRenameFiles`, `codeAction` + `codeAction/resolve`,
     and **safe-symbol auto-import completion** tested under **both** client
     capabilities: without `additionalTextEdits` in `resolveSupport.properties`
     (receives `use` in initial `completion` response) and with it (receives
     `use` only on `completionItem/resolve`), asserting applying the received
     edits yields the **exact same final source with exactly one `use`
     inserted** in both cases.
  2. **Deterministic Lane 3 dependency-drift & dirty-buffer race tests:**
     - Save `app` (`app → lib`) → pause Lane 3 at barrier → edit **`lib`'s
       signature** while leaving `app` untouched → release Lane 3's stale
       `app` diagnostic → assert it is suppressed via `ContextVersion`
       (and separately verify an already-stored `app` Lane 3 bucket is
       suppressed on re-merge as soon as `lib` or a manifest alias changes!);
     - Save `rev=1` → pause Lane 3 → edit to `rev=2` → release Lane 3 `rev=1`
       stale error (and verified-snapshot `ExternalCheck` stale result) → assert
       published diagnostics remain at `rev=2`.
  3. **Deterministic Lane 3 `RunId` preemption + Lane 1 isolation test:**
     Two consecutive `didSave` events on the exact same revision assign
     distinct `RunId`s so the second preempts the first; Lane 1 `hover`
     completes while Lane 3 is paused.
- **L3 (real binary):** Disk-project `didSave` workspace check and external
  command cancellation test.
- Required local quality gates.

---

## 4. Phase `LSP04` — Delta Semantic Tokens, Inlay Hints, Call/Type Hierarchies & Code Lens

### Objective & Exit Condition
Complete the remaining LSP 3.17 presentation and hierarchy capabilities—delta
and viewport-ranged semantic tokens, ranged inlay hints, call and type
hierarchies, and lazy CodeLens—while keeping large-file memory and latency
tightly bounded.

*Exit condition:* All remaining A + B LSP 3.17 methods pass L1/L2 tests with
compact delta token edits, cycle-safe hierarchies, and lazy CodeLens resolution.

### Internal Slices & Owned Files

#### Slice 4.1 — Full, Delta & Range Semantic Tokens + Ranged Inlay Hints
Owned files: `crates/kagari-analyzer/src/ide/{semantic_tokens,inlay_hints}.rs`,
`handlers/{semantic_tokens,inlay_hints}.rs`, `main_loop/requests/semantic_tokens.rs`,
and the main loop, text state and configuration wiring. HIR supplies expression
sites qualified by the selected body for ranged hint traversal.
1. **Semantic Tokens (`semanticTokens/full`, `semanticTokens/full/delta`, `semanticTokens/range`):**
   - Negotiate a **session-stable `SemanticTokensLegend`** during `initialize`
     against the client's advertised `token_types` and `token_modifiers`: map
     non-standard token types to supported standard types when absent (e.g.,
     `trait` → `interface` if the client does not advertise `trait`), and omit
     unsupported modifiers (e.g., `host`/`native`) rather than emitting unknown
     bits.
   - Classify resolved AST/Sema tokens into the negotiated legend (namespace,
     struct, enum, enumMember, trait/interface, typeParameter, function, method,
     parameter, variable, property, keyword, operator, string, number, comment,
     plus supported modifiers: declaration, definition, readonly, static, async,
     host/native).
   - The main loop owns the latest full token array per open file. Its request
     worker receives an immutable previous result, computes tokens and the JSON
     edit, then offers the new array for publication against the exact text,
     open epoch and context versions. Evict history on `didClose` and compute
     minimal `SemanticTokensEdit` slices in `semanticTokens/full/delta`
     strictly in LSP's **flat 5-`u32`-per-token wire index units**
     (`start = token_index * 5`, `delete_count = removed_tokens * 5`, falling
     back to full tokens when `previous_result_id` mismatches).
   - Restrict `semanticTokens/range` to tokens intersecting the requested
     viewport range.
2. **Inlay Hints (`textDocument/inlayHint`):**
   - Strictly bound traversal to AST nodes overlapping the requested `Range`.
   - Emit configurable (`ServerConfig.inlay_hints`) inferred local-binding
     type hints, closure parameter type hints, and chained-expression type hints
     with clickable `InlayHintLabelPart.location` targets.
   - Send `workspace/inlayHint/refresh` and `workspace/codeLens/refresh` on
     respective settings changes for clients that advertise refresh support.

#### Slice 4.2 — Call Hierarchy, Type Hierarchy & Lazy Code Lens
Owned files: `crates/kagari-analyzer/src/{ide/{hierarchy.rs,code_lens.rs},handlers/{hierarchy.rs,code_lens.rs}}`.
`handlers/lifecycle.rs` announces `typeHierarchyProvider` on the wire because
`lsp-types` 0.97 models the request payloads without the availability field.
1. **Call Hierarchy (`prepareCallHierarchy`, `incomingCalls`, `outgoingCalls`):**
   - Share one Sema **"checked call site → static callee target"** relation for
     both `outgoingCalls` and `incomingCalls` (never conflating `incomingCalls`
     with `references`!):
     - Value references such as `val cb = target;` are **excluded** (not a call).
     - Protocol calls such as `f(value)` dispatching to `Fn::call` are
       **included** even though the identifier `call` does not appear in source
       (so lexical pre-filtering for callable trait methods expands candidates
       beyond bare identifier `call`).
   - Collect distinct caller/callee items and exact call-site `fromRanges`
     across all consumer workspace selections.
2. **Type Hierarchy (`prepareTypeHierarchy`, `supertypes`, `subtypes`):**
   - `supertypes`: resolve trait supertraits and implemented traits for a
     struct/enum/Host type from `ProjectView`.
   - `subtypes`: resolve subtraits and implementing types via `ProjectView`'s
     trait catalog + `LexicalIndex` (guarded against cyclic trait bounds).
3. **Lazy Code Lens (`textDocument/codeLens`, `codeLens/resolve`):**
   - `codeLens` quickly returns unresolved lenses for top-level declarations
     gated by `ServerConfig.code_lens` (default off or configurable for
     references/implementations) carrying opaque resolve metadata.
   - `codeLens/resolve` computes exact reference/implementation counts via
     two-stage `LexicalIndex` and attaches standard editor peek commands;
     reserves a config-gated `#[test]` lens slot for future `kg test`
     integration without advertising unimplemented commands.

### Local Acceptance (`LSP04`)
- **L1 (query library and wire adapter):** Semantic token classification and
  flat-array delta correctness (insert/delete/replace middle lines), ranged inlay hint filtering, call
  hierarchy incoming/outgoing accuracy, type hierarchy super/subtypes (including
  trait cycle guard), and CodeLens counting.
- **L2 (`TestLspClient`):**
  1. `semanticTokens/full` → incremental `didChange` → `semanticTokens/full/delta`:
     apply the raw JSON `edits` (`start`, `deleteCount`, `data`) directly onto
     the previous raw JSON `data: Vec<u32>` wire array and assert **integer-by-
     integer equality** with the new `semanticTokens/full` JSON `data` (catching
     any 5-`u32` stride/index bug); verify mismatched `previous_result_id`
     falls back cleanly to full tokens; separately test a **standard-legend-only
     client** verifying `trait` maps to `interface` and unsupported modifiers
     (`host`/`native`) are omitted.
  2. `semanticTokens/range` and `inlayHint` return only items inside the
     requested UTF-16 viewport range (and respect `didChangeConfiguration`
     toggles).
  3. `prepareCallHierarchy` → `incomingCalls` / `outgoingCalls` (explicitly
     asserting `val cb = target;` is **excluded** as a caller while `f(value)`
     dispatching to `Fn::call` is **included**) and `prepareTypeHierarchy` →
     `supertypes` / `subtypes` across multiple files.
  4. `codeLens` + `codeLens/resolve` round-trip and config toggle test.
- Required local quality gates.

---

## 5. Phase `LSP05` — Editor Integration & 300k LOC Benchmark Acceptance

### Objective & Exit Condition
Wire the complete `kagari-analyzer` binary into the VS Code and Zed extensions
(default `stdio`, multi-root, configuration schema, TCP debug option,
CodeLens/CodeAction commands), resolve pre-existing editor oracle drift, and
run a reproducible synthetic 100k–300k LOC benchmark validating the
[lsp-architecture-design.md §1](lsp-architecture-design.md#1-goals-workload-target-and-invariants)
performance SLAs.

*Exit condition:* VS Code and Zed extensions launch and exercise the full LSP
cleanly with thin L4 smoke tests, and 100k–300k LOC benchmarks verify zero
cache thrashing and sub-50 ms warm body-edit latency (or diagnose any measured
bottleneck before further optimization).

### Internal Slices & Owned Files

#### Slice 5.1 — VS Code & Zed Client Integration (`editors/vscode/`, `editors/zed/`, `editors/tests/`)
1. **VS Code ([editors/vscode](../editors/vscode)):**
   - Wire `vscode-languageclient` launching `kagari-analyzer` over `stdio` by
     default, with full settings schema (`kagari.server.path`,
     `kagari.server.debugTcpAddress`, `kagari.server.trace`,
     `kagari.lint.enabled`, `kagari.inlayHints.*`, `kagari.codeLens.*`,
     `kagari.checkOnSave.*`), multi-root workspace folder forwarding, and
     commands (`kagari.refreshDeclarations`, `kagari.runCheck`, peek references
     for CodeLens).
   - Update `editors/scripts/package-vscode.mjs` (currently `--no-dependencies`)
     so the built **VSIX** bundles its required runtime dependencies (e.g.,
     `vscode-languageclient` or bundled JS entrypoint).
   - Reconcile the pre-existing single-quote oracle drift recorded in
     [implementation-roadmap.md](implementation-roadmap.md#L491-L499) across
     `editors/tests/vscode-host/index.cjs`, `editors/vscode/language-configuration.json`,
     and checklists.
   - Keep L4 host tests thin (**3–5 focused smoke tests**), including a
     **packaged-artifact delivery smoke test**: install/load from the packaged
     **VSIX** (not just the source directory) → launch `kagari-analyzer` →
     complete `initialize` → obtain a correct `definition` on a `.kgr` file.
2. **Zed ([editors/zed](../editors/zed)):**
   - Register `kagari-analyzer` in `extension.toml` / extension adapter and
     update `editors/scripts/stage-zed.mjs` so the staged Zed extension
     includes the language-server adapter alongside grammar/queries/manifest.
   - Add a **staged-extension delivery smoke test**: launch `kagari-analyzer`
     from the staged Zed extension → complete `initialize` → obtain a correct
     `definition` on a `.kgr` file.

#### Slice 5.2 — Synthetic 100k–300k LOC Benchmark Suite & Doc Graduation
Owned files: `crates/kagari-analyzer/benches/lsp_scale/`, analyzer trace and
Sema reuse reporting, `docs/frontend-benchmarks.md`, `docs/performance-baseline.md`,
and `docs/architecture.md`. A stdio client drives the release binary and asserts
the wire results. The HIR benchmark's direct API cannot measure editor dispatch,
notification ingestion, LSP progress or versioned publication.
1. Build a deterministic synthetic multi-package workspace generator (100k LOC /
   500 files and 300k LOC / 1,500 files across 12 packages with cross-module
   imports, structs, traits, impls, and doc comments).
2. Measure and report **1-to-1 against every §1 SLA target** (per
   [AGENTS.md](../AGENTS.md) rules: toolchain, machine, release profile, cache
   state, cold vs. warm separated; never claim an unmeasured target as passed):
   - Cold workspace open + `LexicalIndex` build time & peak RSS.
   - **Incremental `didChange` `TextState` ingestion** latency separately (< 5 ms
     target).
   - **Warm interactive queries** measured individually (< 30 ms target each):
     `completion` (after `items.` body edit + `SourceCache` & `PureSignatures`
     hit counts verifying **0** untouched-file re-parses and **>0** signature
     cache hits), `hover`, `definition`, and **`signatureHelp`**.
   - **Two-stage cross-file queries** measured individually (< 100 ms target
     each): `references`, `implementation`, and **`workspace/symbol`**.
   - **`semanticTokens/full/delta`** p95 latency.
   - **Open-file Lane 2 diagnostics** reported separately as `task start → ready`
     compute latency (< 100 ms target) AND `last edit → first current-version
     diagnostic` end-to-end latency.
   - **Save-triggered Lane 3** whole-workspace check duration + concurrent
     Lane 1 `hover` p95 latency while Lane 3 is active.
   - `$/cancelRequest` cancellation response latency.
3. Record baseline numbers in [performance-baseline.md](performance-baseline.md)
   (marking any skipped target explicitly as unverified), graduate current
   implemented LSP behavior into
   [architecture.md](architecture.md#language-server-foundation), and retire
   this plan once all phases and CI gates pass.

### Local Acceptance (`LSP05`)
- Installed-artifact delivery smoke tests pass for **both** packaged VS Code
  VSIX (`editors/scripts/test-vscode-host.mjs` where host is available) and
  staged Zed extension (launching `kagari-analyzer`, completing `initialize`,
  and returning a correct `definition` on a `.kgr` file).
- 100k–300k LOC synthetic benchmark runs cleanly and records explicit per-row
  results for every §1 SLA target (`didChange` ingestion, `completion`, `hover`,
  `definition`, `signatureHelp`, `references`, `workspace/symbol`, Lane 2
  compute/end-to-end, Lane 3 + concurrent Lane 1).
- Required local quality gates (`check_structure.py`, `cargo fmt --check`,
  workspace Clippy, `git diff --check`).

---

## 6. Phase `LSP06` — Interactive Reactivity & Incremental `didChange` Fast Path

### Objective & Exit Condition
Eliminate the measured per-keystroke latency cliff that causes interactive
`completion`, `hover`, and `definition` requests to stall behind full-root disk
discovery or recompute whole-module analysis while typing.

*Exit condition:* Body-only `didChange` skips full disk discovery when external
`mod` edges and manifests are unchanged; single-cursor queries inside function
bodies check only the enclosing body via `ModuleView::body()` and reuse cached
`SourceSites`; Lane 1 and Lane 2 no longer race on `signature_facts()`;
`CancellationToken` propagates end-to-end; `completionItem/resolve` performs
O(1) targeted lookup without re-running full completion.

### Owned Files & Concrete Changes
- `crates/kagari-analyzer/src/main_loop/{sync.rs,discovery.rs,contexts.rs}` &
  `crates/kagari-analyzer/src/workspace/discovery.rs`:
  1. Record each file's external `mod child;` declaration edges on
     `CommittedProjectGraph`.
  2. On `DidChangeTextDocument`, parse only the edited overlay's module-tree
     header edges; if the file is already owned by a committed root, its
     external `mod` edges are unchanged, and no manifest/lock/declaration file
     changed, **skip `begin_discovery`** and update `SemanticCoordinator`
     directly while keeping `RootDiscoveryState::Committed`.
  3. Trigger `begin_discovery` when `mod` edges change, an untracked file opens,
     `didChangeWatchedFiles` fires, or `kagari/refreshDeclarations` runs.
- `crates/kagari-sema/src/db/views.rs`:
  4. Replace the racing `OnceLock` initialization in
     `ProjectData::signature_facts()` with single-flight synchronization so
     concurrent Lane 1 and Lane 2 workers never duplicate `prepare_signatures()`.
- `crates/kagari-analyzer/src/{file.rs,methods.rs,sites.rs,snapshot.rs}`:
  5. Route body-contained `completion`, `hover`, `definition`, and
     `signatureHelp` queries to `ModuleView::body()` instead of forcing
     whole-module `module.analyze()`.
  6. Lazily cache `SourceSites` per analyzed body/module instead of rebuilding
     up to 3× per request.
  7. Thread the active `CancellationToken` through `FileQueries`,
     `method_completions`, and `SourceSites::build` (removing every internal
     `CancellationToken::default()`).
- `crates/kagari-analyzer/src/handlers/completion.rs`:
  8. Retire the 16-byte `RESOLVE_STAMPS` hash and `agreed_completion`
     multi-context intersection for completion: run completion on the primary
     active owning context (`O(1)`), and store `{ uri, file, revision, target }`
     (`DeclarationId` or `import_path`) directly in `CompletionResolveData` so
     `completionItem/resolve` validates `(file, revision)` and performs a direct
     O(1) documentation lookup or `use`-edit generation (~150 LOC deleted).
- `crates/kagari-analyzer/src/{workspace/{disk_project.rs,local.rs,discovery.rs},calls.rs,ide/signature/semantic.rs,staged.rs,handlers/*}`:
  9. **Internal structural consolidation (retire ~2–3k LOC duplication):**
     - Unify duplicated workspace discovery/loading logic between
       `workspace/disk_project.rs` / `workspace/local.rs` and
       `workspace/discovery.rs` behind one authoritative graph/projection path.
     - Merge duplicated call-signature projection in `calls.rs` and
       `ide/signature/semantic.rs` into a single owner.
     - Extract one shared multi-context agreement helper used by handlers that
       genuinely require strict cross-context consensus (`definition`, `hover`,
       `typeDefinition`, `highlight`, `rename`), removing repeated boilerplate.
     - Retire or confine `staged.rs` to `#[cfg(test)]` if no production
       consumer remains.

### Local Acceptance (`LSP06`)
- **L2 deterministic tests:**
  1. Body edit (`items.` inside a function) does **not** trigger
     `workspaceDiscovery` (asserted via `Hooks::discover` / trace counter) and
     preserves committed root state across rapid keystrokes.
  2. Adding or removing `mod child;` **does** trigger discovery and updates
     module ownership identically to before.
  3. `completionItem/resolve` returns identical Markdown documentation and
     `additionalTextEdits`, rejects stale document revisions cleanly, and runs
     in O(1) without re-running full completion enumeration.
  4. `$/cancelRequest` cancels in-flight `method_completions` promptly.
- **Measured before/after control:** Re-run the 200-file (and 500-file) stdio
  `didChange → definition/completion` probe and confirm `workspaceDiscovery`
  drops to 0 on body edits with measurable end-to-end p95 reduction.
- Required local quality gates.

---

## 7. Phase `LSP07` — Full-Context Completion Engine (`ide/completion/*`)

### Objective & Exit Condition
Replace the minimal `visible_bindings` + `member_candidates` + `KEYWORDS`
skeleton with a complete, context-aware completion engine covering every
ordinary Kagari coding position (aligned with
[lsp-architecture-design.md §5.7](lsp-architecture-design.md#57-full-context-completion-engine--interactive-reactivity-lsp06lsp08)).

*Exit condition:* Typing in expressions, statements, `::` paths, `.` member
accesses, type annotations, `where`/`impl` bounds, struct literals/patterns,
`use` statements, `#[...]` attributes, and `impl Trait` blocks returns accurate,
visibility-checked candidates—including same-file items, `use` imports,
prelude/Core/Std symbols, primitive types, generic parameters, and recovery
fallback candidates when syntax is incomplete.

### Owned Files & Concrete Changes
Split `crates/kagari-analyzer/src/ide/completion/` cleanly by responsibility
(each file < 1,200 effective LOC):
- `ide/completion.rs`: public types (`CompletionCandidate`, `CompletionKind`
  expanded to `Binding`, `Field`, `Function`, `Method`, `Struct`, `Enum`,
  `Variant`, `Trait`, `TypeAlias`, `Const`, `Static`, `Module`, `TypeParam`,
  `Primitive`, `Keyword`, `Attribute`, `Snippet`), orchestration, and
  deduplication.
- `ide/completion/context.rs` (replaces `cursor.rs`): classify cursor into a
  compact 6-variant `CompletionContextKind::{Dot, Path, StructField, Type, ExprOrStmt, Attribute}` (using enclosing-node inspection for module top-level
  and `impl Trait` bodies), capturing replacement span, typed prefix, lookahead
  (`has_following_paren`), enclosing item/body, and `expected_type: Option<Ty>`.
- `ide/completion/scope.rs`: full lexical & module-scope provider:
  - Local bindings (via `ScopeIndex`, preserving shadowing);
  - Current-module top-level declarations (`fn`, `const`, `static`, `struct`,
    `enum`, `trait`, `type`, `mod`);
  - Active `use` imports (including aliases and globs);
  - Prelude symbols (`Option`, `Some`, `None`, `Result`, `Ok`, `Err`, etc.);
  - In-scope generic type parameters (`T`) and `Self`;
  - Builtin primitive types (`i8`..`i64`, `u8`..`u64`, `f32`, `f64`, `bool`,
    `char`, `str`) in type contexts;
  - Context-filtered keywords (never dumping all 34 keywords into type/field
    positions).
- `ide/completion/path.rs`: full `::` qualified path completion:
  - Module navigation (`crate::`, `super::`, `self::`, `core::`, `std::`,
    dependency aliases, nested submodules) with visibility filtering;
  - Enum variants (`Option::`, `MyEnum::`);
  - Struct/enum/primitive associated functions (`new`, `with_capacity`),
    associated constants, and associated types;
  - `use` tree path & group completion (`use core::ops::{|}`).
- `ide/completion/dot.rs`: member completion after `.`:
  - Accessible struct/Host/Native fields, inherent `self` methods, and
    in-scope/prelude trait methods (global unimported-trait flyimport solving is
    intentionally deferred to keep `.` completion < 10 ms).
- `ide/completion/struct_fields.rs`: struct literal (`Point { | }`) and struct
  pattern (`Point { | }`) remaining accessible fields (omitting already-written
  fields).
- `ide/completion/impl_members.rs` & `ide/completion/attributes.rs`:
  - Unimplemented trait method/associated-type stubs inside `impl Trait for T`;
  - Builtin & `tool::allow/warn/deny` attribute completion inside `#[...]`.
- `ide/imports.rs`:
  - Remove the blanket exclusion of `kagari-core:` and `kagari-std:` so
    unimported Core/Std types, traits, and functions participate in bounded
    auto-import suggestions while respecting dual-namespace conflict rules.
- `ide/completion/fallback.rs`:
  - Recovery-grade syntactic fallback when semantic views hit
    `RecoveryDiagnostics` or unresolvable partial syntax: emit syntax-scanned
    same-file declarations, enclosing local names, and context-valid keywords
    so the completion popup never collapses to empty mid-edit.

### Local Acceptance (`LSP07`)
- **L1 unit matrix (`ide/completion/tests.rs` + `.kgr` fixtures):**
  1. Same-file top-level `fn`/`const`/`static`/`struct`/`enum`/`trait`/`mod`
     visible inside function bodies.
  2. `use`-imported symbols and prelude symbols (`Option`, `Some`, `None`,
     `Result`, `Ok`, `Err`) returned without duplication.
  3. `::` completion across `crate::`, `super::`, `core::`, `std::`, enum
     variants (`MyEnum::`), associated functions (`SomVector::new`), and `use`
     groups.
  4. Type-position completion (`val x: |`, `fn f() -> |`, `where T: |`) offers
     visible types, generics, `Self`, and primitives—and excludes value locals
     and statement keywords.
  5. Struct literal & pattern field completion excludes already-present fields
     and private foreign fields.
  6. `impl Trait` stub completion and `#[tool::|]` attribute completion.
  7. Auto-import suggests unimported `core`/`std` and workspace items with
     verified dual-namespace conflict handling.
  8. Malformed/incomplete recovery edit (`val x = ` / unclosed `{`) still
     returns fallback lexical + keyword candidates instead of empty.
- Required local quality gates.

---

## 8. Phase `LSP08` — Completion UX, Ranking, Snippets & Editor Ergonomics

### Objective & Exit Condition
Polish completion filtering, ranking, signatures, callable snippets, and editor
integration so completion feels fast, accurate, and idiomatic in VS Code and
Zed.

*Exit condition:* Fuzzy/case-insensitive matching works without stale empty
caches; expected-type relevance surfaces the best candidate first; `detail`
shows types/signatures on initial popup; `snippetSupport` inserts smart call
parentheses with `(` lookahead and user config; VS Code/Zed settings and smoke
tests pass.

### Owned Files & Concrete Changes
- `crates/kagari-analyzer/src/ide/completion.rs`:
  1. Assign 5 fixed relevance buckets (`sort_text` prefixes `0_`–`4_`:
     `0_` exact `expected_type` / struct-field shorthand match → `1_` local
     bindings/fields/inherent methods → `2_` current-module items/imports/in-scope
     trait methods → `3_` prelude/primitives/keywords → `4_` auto-imports)
     without a multi-dimensional scoring engine.
  2. Remove case-sensitive `starts_with` filtering on bounded local/member/path
     scopes (delegating fuzzy + MRU ranking to VS Code / Zed); apply simple
     case-insensitive substring filtering capped at 64 items for `auto_imports`,
     returning `CompletionList { is_incomplete: true, .. }` whenever truncated
     or when auto-imports were deferred on an empty prefix.
- `crates/kagari-analyzer/src/handlers/{lifecycle.rs,completion.rs}` &
  `crates/kagari-analyzer/src/state.rs`:
  3. Capture `ClientFeatures.completion_snippet_support` from client
     capabilities (`textDocument.completion.completionItem.snippetSupport`).
  4. Populate `CompletionItem.detail` eagerly (binding/field `Ty`, compact
     `fn(...) -> Ret` signature, or import path) while keeping Markdown
     `documentation` lazy in `completionItem/resolve`.
  5. Add `kagari.completion.callableSnippets` (`"addParentheses"` default |
     `"none"`). When enabled and supported by the client, render callable
     candidates with `InsertTextFormat::SNIPPET` (`name()$0` when zero
     non-`self` args, `name($1)$0` when args are required), suppressing
     parentheses when `has_following_paren` is true or inside `use` paths.
- `editors/vscode/package.json` & `editors/vscode/extension.cjs`:
  6. Expose `kagari.completion.callableSnippets` and `kagari.format.maxWidth`
     settings and forward them in `workspace/didChangeConfiguration`.

### Local Acceptance (`LSP08`)
- **L1 & L2 protocol tests:**
  1. Lowercase prefix `vec` matches `Vec`; empty prefix returns
     `is_incomplete: true` when auto-imports are deferred so typing `v` triggers
     fresh server results.
  2. Expected-type ranking: `val c: Color = |` ranks `Color` locals/variants
     above unrelated bindings and keywords.
  3. Eager `detail` carries field types and function signatures; `resolve`
     hydrates Markdown docs without losing `detail`.
  4. Snippet behavior verified across: client with `snippetSupport: true` (emits
     `foo($1)$0` / `bar()$0`), client with `snippetSupport: false` (plain text),
     config `"none"` (plain text), existing `(` after cursor (no duplicate
     parens), and `use` path (no parens).
- **Editor tests:** VS Code config schema / Node tests and Zed extension checks
  pass.
- Required local quality gates (`check_structure.py`, `cargo fmt --check`,
  workspace Clippy `-D warnings`, `git diff --check`).

---

## 9. Progress & Carried Errors Ledger

| Phase | Status | Summary / Validation | Carried Errors / Follow-Ups |
| :--- | :--- | :--- | :--- |
| `LSP01` | Implemented; local gates passed | Transport, versioned multi-root analysis and diagnostics, `TestLspClient`, core semantic and syntax handlers | Full-text sync, root rediscovery and projected-input cost carry to `LSP02`; broader editor/platform CI and `LSP05` editor launch remain pending. |
| `LSP02` | Implemented; local gates passed | Incremental UTF-16 sync, exact source reuse with both workspace adapters, cold-equivalent signature replay, selected-file lint and range formatting | Disk discovery and lazy type-surface construction still dominate parts of the edit path. Carry the measured latency gap into `LSP05`/`LSP06`. Full workspace and editor/platform matrices remain pending CI. |
| `LSP03` | Implemented; local gates passed | Lexical index, cross-file lookups and edits, lazy code actions and auto-import completion, save-triggered and verified external checking | Coordinated trait-method renames and constrained associated-type choices require additional language-aware edits. Full workspace and editor/platform matrices remain pending CI. |
| `LSP04` | Implemented; local gates passed | Negotiated semantic tokens (`full`/`delta`/`range`), ranged inlay hints, checked call and type hierarchies, lazy CodeLens and refresh | Editor command delivery and scale measurements carry to `LSP05`. Full workspace and editor/platform matrices remain pending CI. |
| `LSP05` | Implemented; local gates passed | Installed VSIX and staged Zed smoke tests, 500/1,500-file stdio benchmarks and rotation checks, active-context cache lifetime, documentation | Interactive and diagnostic budgets exceeded; completion gaps identified in hands-on testing. Carry reactivity, completion engine, and UX to `LSP06`–`LSP08`. Full workspace, editor workflow and broader platform matrices remain pending CI. |
| `LSP06` | Queued | Incremental `didChange` skipping redundant discovery, single-body `ModuleView::body()` + cached `SourceSites`, single-flight `signature_facts()`, cancellation propagation, primary-context completion & O(1) `completionItem/resolve`, and internal consolidation (workspace loaders, call signatures, agreement helper, `staged.rs`) | Unstarted. |
| `LSP07` | Queued | 6-variant `CompletionContext` (`Dot`, `Path` `::`, `StructField`, `Type`, `ExprOrStmt`, `Attribute`), module/import/prelude/primitive/generic scopes, `impl Trait` stubs, `core`/`std` auto-import, syntactic fallback | Unstarted. |
| `LSP08` | Queued | Client-delegated fuzzy filtering + capped `auto_imports` (`is_incomplete: true`), 5-bucket `sort_text` ranking (`0_`–`4_`), eager `detail` signatures, `snippetSupport`-gated callable snippets & editor config | Unstarted. |

### LSP01 implementation evidence

- `TextState` owns physical IDs, revisions, and client versions. Off-loop disk
  discovery commits through the active root discovery ID and optimistic overlay/base
  checks. For example, if two roots import one disk file, a later-arriving scan
  cannot restore an older base through an otherwise valid ID; retry the complete
  scan, including its graph. Requests pin already-known context versions and the
  discovery IDs of involved roots independently, so waiting on one root does not
  admit a newer view from another.
- Main publishes an immutable `WorldSnapshot` of captured physical sources and
  ready views. Interactive workers only retain the file and owning views they
  actually use. Context versions are monotonic IDs assigned against structural
  equality of revisions, bindings, and `PackageEnvironment`, rather than a digest;
  `LSP01` uses unchanged default Sema inputs. The coordinator owns bounded Sema
  reuse. Lane 2 prepares diagnostics once per context batch and emits stamped file
  results. Lint and whole-workspace/external sources are added with their producers
  in `LSP02` / `LSP03`, not as inactive variants.
- The in-memory gate covers stale UTF-16 coordinates while the coordinator is
  blocked, stale graph results and failures, sibling-root races, root isolation,
  context reuse, recovery, cancellation, both shared diagnostic arrival orders,
  stale-first diagnostic rejection, and independent syntax dispatch. Real process
  tests cover framing, loopback directions and trace, including taking the listen
  port from stderr before a hover round-trip. Local checks sampled these boundaries:
  `cargo test --locked -p kagari-analyzer --bin kagari-analyzer --test stdio --no-fail-fast`,
  analyzer library tests filtered to `ide::` and `workspace::`, `kagari-source`
  library tests filtered to `source_database::`, and SDK library tests filtered to
  `registration_sources`. `kg fmt --check` passed on 27 ordinary LSP fixtures
  after extracting test-only caret markers; four incomplete/unformatted witnesses
  retain their authored bytes. Structure, workspace fmt and Clippy, and diff
  checks passed. Full-workspace tests, full editor-host or cross-platform
  matrices, and the large-workspace benchmark phase did not run locally.

#### Early local definition latency

On Windows 11 Pro 26H2 (build 26300), Intel i9-12900K (16 cores/24 logical CPUs),
64 GiB RAM, Balanced power, no affinity or machine isolation: Rust/Cargo 1.100.0
(`x86_64-pc-windows-msvc`), default features and Cargo parallelism, warmed `release`
artifacts, 8 interactive workers, 1 diagnostics worker, 1 coordinator. Build with
`cargo build --locked --release -p kagari-analyzer --bin kagari-analyzer`; exclude
compile/startup time. Drive stdio with tracing off and `--debounce-ms 0`, opening
27 generated overlays (8,654 LOC / 225,045 UTF-8 bytes; cross-module imports,
structs, generic traits, enums and matches). Disk files supply module topology
and placeholders. Wait for initial diagnostics, warm and check exact URI/range
responses at 96 sites twice, then time one outstanding request per site in
rotation using client wall-clock time. No samples were removed.

| Scenario | Samples (run / repeat) | RTT p95 (run / repeat) |
| --- | ---: | ---: |
| Warm and quiet | 288 / 288 | 0.415 / 0.566 ms |
| Warm, identical-text `didChange` replaying diagnostics | 288 / 288 | 0.464 / 0.631 ms |
| First navigation after editing an unresolved name in a sibling module of the same package | 288 / 96 | 63.596 / 71.753 ms |

Windows `QueryThreadCycleTime` for `kagari-diagnostics-0` increased between
request flush and response body read in 576/576 replay and 384/384 real-edit
requests, and in 0/576 quiet requests. This establishes activity within the
client RTT, not simultaneous handler execution or the causal cost of diagnostics.
The real-edit sample starts the request after observing worker activity; it does
not include the edit-to-request wait. It varied across runs and is not a warm
latency target or a result for 300k LOC. Root discovery still rescans the selected
root, and Main still assembles committed context projections before testing exact
input equality (even when the ready view can be reused). A true edit can wait for
discovery and semantic preparation; reusing a ready view during diagnostics does
not measure those costs. Measure/invalidate these boundaries in `LSP02` before
claiming a large-workspace win. Full editor integration remains `LSP05`.

### LSP02 implementation evidence

- `TextState` applies ordered UTF-16 changes against the overlay. The previous
  line index handles the first ranged edit, and subsequent ranges use the
  intermediate text. A malformed position leaves the overlay and its client
  version unchanged. Closed buffers still reveal their retained disk base.
- The same physical allocation supplies projected views to the library's
  `DiskProject` and the server's committed graphs. The projection memo uses weak
  bindings, while each Sema database retains its own bounded LRU of parse and
  lowering products. The active-document sweep records recency before trimming.
- clangd 19.1.7 gives each active translation unit a worker with a reusable
  preamble and a separately built AST. Its reads may accept an older preamble.
  Kagari prepares the current graph and declaration sites, then replays detached
  signature facts with matching recovered item and participation fingerprints.
  For example, `val x = items.` can recover at a balanced function's closing
  brace while still reporting the parse error at the current site. A malformed
  import or constant initializer disables signature replay for that snapshot.
  [clangd TUScheduler ownership and read rules](https://github.com/llvm/llvm-project/blob/llvmorg-19.1.7/clang-tools-extra/clangd/TUScheduler.cpp#L8-L47)
- The open-file lane checks the selected physical files and their inline modules
  once in the shared `ProjectView`. The lint pass reads ancestor policies from
  HIR declarations and merges `kagari-lint` with `kagari` at the same version.
  Disabling `kagari.lintEnabled` immediately removes stored lint contributions.
- Real-server trace separates `textIngestion`, `workspaceDiscovery`,
  `discoveryCommit`, `projectionAssembly` and `semanticPreparation`. Detached
  discovery still reparses the selected disk root on a changed overlay. The
  SemanticDb hit counts describe its own cache; the disk discovery parser runs
  outside that cache.

Local checks covered ordered edits and failure atomicity (`kagari-source`,
2 targeted tests), parse provenance, capacity, signature replay and constant
owner invalidation (`kagari-sema` DB, 49), lint policy and partial-body facts
(`kagari-lint`, 21), scoped formatting (`kagari-format`, 66), both workspace
adapters (14), and the real LSP admission, diagnostic merge, formatter and
transport boundaries (78 in-memory/binary unit tests and 20 process tests).
On macOS the shared project witness uses a physical temp directory, because the
default spelling through `/var` passes through a system symlink. `kg fmt --check`
passed for the four ordinary new Sema/lint fixtures. Deliberately unformatted
range-format inputs retain their exact bytes. The final structure, workspace
formatting, Clippy and diff checks passed. Full workspace tests, the formatter's
50 ignored grammar-matrix tests and editor/platform matrices remain in CI.

#### DiskProject cache and real server latency

Apple M1 Max (10 logical CPUs, 32 GiB), macOS 26.6.2 (25G83), Rust/Cargo
1.100.0 (`aarch64-apple-darwin`), default features and Cargo parallelism. The
focused `workspace::` test in the optimized test profile (`opt-level = 1`)
measured 22.104 ms for first projection plus preparation and 7.041 ms after a
body edit. Both exclude reading the disk project and applying the edit. All 199
untouched authored files and all 16 foundation files retained the exact projected
allocation. The edited snapshot incurred **215 hits, 1 miss, 0 evictions**.

For the stdio run, build with
`cargo build --locked --release -p kagari-analyzer --bin kagari-analyzer`, launch
with `--stdio --debounce-ms 0 --trace <jsonl>`, and exclude compilation and startup.
The 200-file fixture declares 199 leaf modules from `main.kgr`, with 10,551 LOC
and 156,070 UTF-8 bytes before foundation inputs. Each leaf defines an `Entry`
struct, a public `answer` and eight arithmetic helpers. Open the root and the
first leaf. Send one ranged edit after `"中😀"` in the leaf's `edit` function,
immediately followed by `definition` at `crate::child_001::answer()` in the
root. Verify the target URI and identifier range before allowing another edit.
Use a separate warmed process per cohort, eight warmup edits and 40 measured
edits. The valid cohort alternates `items.a;` and `items.b;`. The recovery
cohort edits to `items.` and restores the valid body between samples. Wait for
the leaf's current-version diagnostics between edits. Timing uses client
wall-clock on a shared, non-isolated machine with tracing enabled and the
default worker counts. Both cohorts recorded 215 hits, one miss and no evictions
on every measured edit, and returned the exact declaration location.

| Phase | Valid p95 | Recovering p95 |
| --- | ---: | ---: |
| Client `didChange` to completed `definition` | 460.682 ms | 327.171 ms |
| Text ingestion | 0.044 ms | 0.032 ms |
| Detached workspace discovery | 27.167 ms | 16.335 ms |
| Accepted discovery commit | 1.618 ms | 0.568 ms |
| Context projection assembly | 0.329 ms | 0.148 ms |
| Semantic coordinator preparation | 11.720 ms | 7.871 ms |

The coordinator stops at `ProjectView`. Request latency includes lazy signature
preparation and selected-body work. In a separate optimized-debug profiling run
of the valid cohort, macOS `sample` (four seconds, 1 ms interval) placed 333–344
samples per active interactive worker under `TypeSurfaceData::bindings`. The
hot signature path still binds reachable type surfaces separately for every
declared module, and Lane 1 and Lane 2 can compute shared prerequisites before
the first completion publishes them. These observations locate an architectural
cost for `LSP05`; the p95 rows are independent distributions, with possible
worker overlap. The 200-file benchmark does not meet the proposed interactive
budget for a larger workspace.

The idle repeat (40 edits per cohort, same correctness checks) measured
329.709 / 330.579 ms client p95 for valid / recovering edits. The first run
overlapped workspace Clippy during part of the valid cohort. Per-phase p95 in
the repeat was 0.031 / 0.028 ms for text ingestion, 16.507 / 16.612 ms for
discovery, 0.555 / 0.628 ms for commit, 0.135 / 0.131 ms for projection, and
7.917 / 7.891 ms for coordinator preparation. All 80 edits again recorded
215 hits, one miss and no evictions.

### LSP03 implementation evidence

- rust-analyzer's 2025-01-06 `FindUsages` scans text for a superset and confirms
  each match by name resolution. Kagari indexes lexer identifiers and written
  alias edges for a physical revision, then uses its existing Sema occurrence
  projection in each eligible consumer view. Projected package binding stays
  separate from the shared physical index. A cold or incomplete index scans
  the eligible views conservatively. `workspace/symbol` uses only the index's
  syntax outlines, capped at 200, while an edits request pins source and views
  and rejects completion after the workspace rotates.
  [rust-analyzer search.rs at 2025-01-06](https://raw.githubusercontent.com/rust-lang/rust-analyzer/2025-01-06/crates/ide-db/src/search.rs)
- In `pub use crate::math::sum as damage`, references to `sum` include calls
  through `damage`, including transparent imports and downstream packages.
  The edit for `sum` changes the target path and direct uses. It preserves
  `damage` and consumers of that binding. A rename beginning at an explicit
  alias uses the selected import origin instead. Rename rejects conflicting
  projections, read-only origins, token ambiguities and detected collisions.
  Trait implementation navigation consumes checked aggregate contracts and
  block or method source sites. Same-parent flat `.kgr` moves rewrite the
  module header and matching path segments before the client moves the file.
  External module names use the file operation path. Method names that bind
  a trait contract require coordinated trait/implementation changes and are
  refused by identifier rename pending that relation.
- Auto-import and completion check both namespaces against the requester and
  verify candidate paths in the semantic view. A qualified replacement goes
  into the primary completion edit when importing would collide. The client
  capabilities control lazy resolution of extra completion edits and code
  action edits. Trait stubs use checked member signatures and generic
  substitution. Associated-type bounds that require the author to choose a
  satisfying type are not synthesized. Lint quick fixes and import ordering
  preserve the existing scope and comment rules.
- Every triggered workspace check takes a new run ID. Main pins discovery and
  context versions, can invalidate a provider-dependent consumer without a
  consumer edit, and only merges verified current snapshots. The worker pool
  applies the lower of the configured limit and half the host CPU count. A
  stale check cannot update editor diagnostics or end a newer progress run.

`kagari.checkOnSave.mode` accepts `inProcess` (default), `off`, and `external`.
`kagari/runCheck` explicitly runs an in-process pass when automatic checking is
off. External commands receive an argv and a registered root as their working
directory. They can return editor diagnostics only with `command.verifiedInput`
and the `kagari-check-v1` receipt. The input supplies exact package bindings and
each projected path, module and source text. The checker echoes the binding
receipt and returns BLAKE3 digests of all bytes it consumed, including dependencies
and foundation inputs. The runner validates the receipt and diagnostic byte
spans, and Main rechecks the immutable physical allocation and context. Plain
commands report lifecycle via logging and progress. The runner caps each
captured output stream at 16 MiB and uses a process group on Unix and a job
object on Windows. [process-wrap 10.0.2 source](https://docs.rs/crate/process-wrap/10.0.2/source/)

Local acceptance sampled the analyzer library's index, reference/rename and
code-action contracts, then the binary and stdio targets. The binary run passed
90 tests and invoked the ignored frozen-checker helper as a second process.
The focused rerun passed all three refactoring scenarios, including a new
read-only origin case. The 22 stdio cases passed across the broad run and the
focused TCP trace assertion rerun. Cases covered cold/hot equivalence across
`app → lib`, private/parent/crate visibility after applying edits, ambiguous
projection rejection, exact alias-preserving module moves, both completion
capabilities, workspace symbols independent from Sema, manifest/dependency
drift, dirty-buffer and same-revision preemption, and real descendant shutdown.
New authored fixtures passed `kg fmt --check`. Structure, workspace format,
workspace Clippy and diff checks passed. Full workspace testing, Windows job
object execution, and editor/platform matrices remain for CI.

### LSP04 implementation evidence

- The negotiated legend associates each supported category with a stable array
  index. The worker returns relative, UTF-16-positioned tokens. The server
  clips viewport output, splits multiline token runs at line breaks, and applies
  a contiguous delta in flat integer units. An unknown prior result ID falls
  back to a full result. The Main loop validates the lifetime, source revision,
  client version and context before accepting a replacement history entry.
  [LSP 3.17 semantic token encoding](https://raw.githubusercontent.com/microsoft/language-server-protocol/gh-pages/_specifications/lsp/3.17/language/semanticTokens.md)
- clangd 19.1.7 groups indexed references by caller container and includes
  address references as useful hints. Kagari groups authored checked call
  expressions by their caller and static callee. In `val cb = target;`,
  assignment contributes no call. When `f(value)` dispatches to the core
  `Fn::call` trait method, the checked call contributes even though `call`
  does not appear in the source. Type hierarchy uses direct authored
  supertrait and implementation relations and the existing bounded trait
  expansion to reject cyclic lookup.
  [clangd source for incoming calls](https://github.com/llvm/llvm-project/blob/llvmorg-19.1.7/clang-tools-extra/clangd/XRefs.cpp#L2098-L2145)
- Hints project exact positions and type labels from the selected bodies. The
  CodeLens list uses syntax alone, then resolves reference or implementation
  counts against current consumer views on request. A disabled relation or
  stale resolve identity cannot produce a command. Configuration changes
  trigger fresh counts and hints on clients that support the appropriate
  refresh requests.
- Local verification covered 21 analyzer IDE unit tests, three Sema aggregate
  candidate tests, five syntax module-loading regressions, and the analyzer's
  binary and stdio integration targets. Raw token delta equality, document
  reopen, viewport filtering, checked calls, hierarchy edges, lens counts and
  dynamic refresh were asserted on the LSP wire. All six new `.kgr` fixtures
  passed `kg fmt --check`. Structure (zero violations), workspace formatting,
  workspace Clippy with warnings denied, and `git diff --check` passed.

### LSP05 implementation evidence

- `PureSignatures` reuse counts successful type-surface restoration and
  functions that replayed at least one parameter or result type. The counters
  come from the published signature stage. A trace lookup reads the ready stage
  without triggering signature preparation.
- `openDiagnostics` records one open-file result's worker elapsed time through
  conversion, keyed by its captured client version. `workspaceCheck` records
  admission through completion or cancellation. The individual worker intervals
  and request timings share a monotonic clock, so a hover can be distinguished
  from one that merely occurred between progress notifications.
- A 500-file control edited all 12 packages in order twice and checked the same
  exact cross-file definition after each edit. The eight-entry coordinator LRU
  dropped the Sema database for every rotated package. The first edit in each
  package reparsed 56–98 unchanged projected files. The immediate second edit
  in every package reused all unchanged parses. The live context now retains
  its own database across revisions. Main cancels obsolete versions, the
  coordinator alone mutates the database, and removal retires the session once
  outstanding builds release it. Sema's per-session cache budgets still apply.
  The immutable package snapshots in gopls v0.21.1 also carry forward valid
  package inputs by lifecycle. Kagari selects by package and root, and needs
  independent identity and input validation for overlays and Host exports.
  [gopls snapshot update and invalidation](https://github.com/golang/tools/blob/gopls/v0.21.1/gopls/internal/cache/snapshot.go#L1382-L1438)
- After the cache change, the same control verified 48 edits at each workspace
  size across two cycles. Every edit missed only its edited file, recorded
  positive callable signature reuse, and returned the identical declaration
  location. Disk discovery still parses authored module trees independently of
  Sema's source cache.
  Context removal can reclaim the last database on Main when no build is
  outstanding. Its effect on latency is outside these edit cohorts.
- The VS Code 1.145.0 macOS arm64 host installed the packaged VSIX into an
  isolated profile. It resolved definitions in both roots, observed an unsaved
  edit and a disk-only change, and exercised live CodeLens counts and the peek
  command. The host checked quote pairing in both selected themes.
- Zed 1.31.0 (`d62d34e`) on macOS arm64 loaded the staged WASI SDK 34 grammar
  and Rust extension component. Its own clients initialized the analyzer in
  native PATH and explicit binary modes and opened the `.kgr` fixture. F12 sent
  the definition request, received the expected helper URI and exact range,
  and opened the helper in the editor. Native WASM loading and definition
  navigation are the evidence for this smoke. Broader Zed editing/theme
  coverage stays with the editor matrix.
- The [100k and 300k baseline](performance-baseline.md#lsp05-stdio-at-100k-and-300k-loc-on-macos-arm64)
  reports every requested operation. Edits met the text-ingestion budget and
  warmed references, implementation and workspace-symbol requests met their
  budgets. Interactive requests after edits and open-file diagnostics exceeded
  the targets. The plan's diagnosis path is satisfied by trace phase measurements
  and separate stack sampling: full-root discovery reads and parses untouched
  modules before requests can use the updated context, and lazy signatures
  assemble import visibility even when callable types replay. The roadmap owns
  the remaining latency work. Other compiler processes were observed during
  the measured cohorts.
- Final local validation passed 98 analyzer binary tests and 23 process tests.
  The separately filtered Sema database suite passed 49 tests for the reuse
  reporting change. The binary suite's one helper-only entry is invoked by its
  owning process test. All four local quality gates passed. The structure check
  covered 2,420 Rust files with zero violations and eight existing exceptions.
  The independent Zed crate passed formatting and WASM Clippy. Generated
  grammar consistency, six editor fixture format checks, 26 VS Code Node tests,
  34 Zed tests including the real WASM build, 19 shared classification tests and
  the installed-artifact probes passed.
- CI still owns `cargo test --workspace --no-fail-fast`, the full
  editor-tooling job with a clean dependency install and syntax-example
  inventory, and the broader editor, backend and platform matrix. Native
  editor evidence here covers macOS arm64. Linux and Windows host acceptance
  remains pending.
