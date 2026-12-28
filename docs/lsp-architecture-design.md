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
2. **One source of checked facts.** `kagari-sema` owns typechecking. The
   analyzer and `kagari-lint` consume the same [ProjectView](architecture.md#source-tools).
   Ordinary type diagnostics need no separate compiler process. Optional
   external checks run on the workspace check lane with independent input
   validation.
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
  Adopted for package-context isolation (a view per package selection
  so editing one package does not rebuild unrelated workspace members).

---

## 2. Editing decisions

The interactive reference is [rust-analyzer at 35f0e07](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide-completion/src/context.rs).
Kagari has a shared compiler frontend, installed language interfaces and files
that can participate in several package selections. These differences affect
how the same editing gestures work.

| Reference | Kagari ownership and constraint |
| --- | --- |
| [Completion context](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide-completion/src/context.rs#L812-L818) and [relevance](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide-completion/src/item.rs#L161-L200) | Use the recovered tree and the real cursor. Scope starts at introduction. Checked destinations and names refine the existing sort order. All edits address the original text. |
| [List refresh](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/rust-analyzer/src/handlers/request.rs#L1194-L1200) and [import search](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide-completion/src/completions/flyimport.rs#L433-L452) | A client may accept a filtered item without another request. Include its import immediately. Refresh short prefixes to discover longer subsequences. Agree across owners before applying a display limit. |
| [Diagnostics collection](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/rust-analyzer/src/diagnostics.rs#L201-L235) | Invalidate by context, run and document. The main loop alone decides when to publish a replacement or clear. |
| [Signature help](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide/src/signature_help.rs#L219-L235) and [parameter labels](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide/src/inlay_hints/param_name.rs#L185-L206) | Project the checked caller and tuple constructor facts once. An unnamed payload supplies a type without a parameter label. |
| [Typing assists](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide/src/typing.rs#L37-L92) | Pairing, indentation and comment continuation live in the adapters. Formatting uses the shared formatter only on verified ranges. |
| [Rename conflicts](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide-db/src/rename.rs#L684-L694) | Reuse resolved import routes, pattern sites and receiver facts. Check both slots of a named import and decline edits with conflicting interpretations. |
| [Call hierarchy](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide/src/call_hierarchy.rs#L32-L131) and [type selection](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide/src/goto_type_definition.rs#L81-L105) | Restrict a call target to its authored callee. Resolve a binding's type through its checked site, including applied aliases. |

## 3. System Architecture & Three-Lane Concurrency Model

The [main loop](../crates/kagari-analyzer/src/main_loop.rs) is the only
writer of physical source and live request state. Workers return results
over channels. The three lanes below describe workloads. The implementation
also separates syntax, discovery, indexing and semantic preparation so a
queued request need not occupy a worker.

```text
editor events → MainLoop → exact text ─────────────→ syntax worker
                  │             └──────────────────→ lexical index
                  ├─ frozen inputs → discovery ────→ MainLoop commit
                  ├─ projections → coordinator ────→ ready views
                  └─ admitted work on those inputs
                      1. interactive queries
                      2. open diagnostics and lint
                      3. workspace or external checks
worker replies → MainLoop checks live inputs → editor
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

### Snapshot lifecycle and scheduling

1. **Commit inputs.** Apply a notification as one UTF-16 batch. Freeze
   the affected roots and overlays for [inspection](#reusing-a-committed-root-lsp06)
   or [discovery](../crates/kagari-analyzer/src/main_loop/discovery.rs).
   Each root advances its own discovery ID. A late result for a superseded
   ID cannot register a file, replace a binding or report a failure for a
   newer scan. For example, adding and then withdrawing `mod child;` can
   supersede a scan while requests for another file in that root wait.
   End those requests with `ContentModified` when their discovery is
   superseded. Leave independent roots alone.

   A worker returns path-keyed observations. Before committing them,
   check the captured overlays and any competing disk observations from
   other roots, including those hidden by open overlays. A conflict
   requires a fresh scan. Only Main assigns physical file IDs, updates
   bases beneath overlays and publishes new projections. A failed active
   scan leaves committed inputs intact and terminates waiting requests
   with `RequestFailed`. Do not serve the old graph for a failed refresh.

2. **Interactive work.** Pure text queries use captured sources. Syntax
   requests such as folding and selection ranges can run independently
   of semantic preparation. A semantic request waits in Main for the
   exact owning views. Newer text or a changed binding invalidates the
   pending request. Recovery diagnostics do not supply a semantic view.
   A failed owner cannot strand a request. Check cancellation during
   expensive queries and before publishing. Preserve an explicit
   `RequestCancelled` reply for client cancellation.

3. **Open files.** Superseding edits cancel old diagnostic runs.
   Debounce admission independently of interactive work. Analyze the
   focused file first in ready contexts. Run lint on the same view.
   Keep valid completed contributions from unaffected owners. Check
   [publication](#edit-invalidation-and-outgoing-clears) separately from
   the validity of stored facts.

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
     the newer run cleanly preempts the older one. Concurrency defaults to
     `max(1, available_parallelism / 2)`. The CLI accepts an explicit
     `--max-check-threads` value.
   - In-process workers analyze closed files separately from the focused
     file and the remaining open files. Callers on the same view share
     completed work. A surviving caller can retry cancelled analysis.
     A context sweep and a fixed program-root verdict have different scopes.
   - Main retains the expected context versions until all workers return.
     Pending discovery or a version change cancels only the affected targets.
     A late worker releases its capacity on exit but contributes no progress
     or verdict. Unaffected roots can still publish. A run that lost any
     target ends with `Workspace check superseded`.
   - [Publication checks](#54-diagnostic-sources-and-stale-results)
     include the whole context, even for a diagnostic about one file.

## 4. Crate & Module Responsibility Split

All new modules follow `AGENTS.md` code-structure rules (`foo.rs` + `foo/`
children, no `mod.rs`, strict < 1,200 effective LOC per file, explicit imports).

### Cross-Crate Ownership

| Crate | Owns | Outside this boundary |
| :--- | :--- | :--- |
| `kagari-source` | File identity, layers, revisions, UTF-16 positions and projection reuse | LSP JSON types, filesystem watching |
| `kagari-sema` | Semantic snapshots, selected-body checking and cache validity | Thread pools, LSP protocol, debouncing |
| `kagari-format` | Verified document and range edits, including a complete item before a damaged sibling | Unverified edits to incomplete syntax |
| `kagari-lint` | In-process lint on selected files of the shared view | Separate parsing or process spawning |
| `kagari-analyzer` library | Protocol-neutral queries, workspace projections and lexical index | Transport and editor settings |
| `kagari-analyzer` binary | Transport, scheduling, negotiation, cancellation and publication | Compiler lowering, runtime and SDK |

### Query and protocol boundaries

| Owner | Responsibility |
| --- | --- |
| [Main loop](../crates/kagari-analyzer/src/main_loop.rs) and [state](../crates/kagari-analyzer/src/state.rs) | Order notifications, publish snapshots, track requests and publish live diagnostics. |
| [Workspace](../crates/kagari-analyzer/src/workspace.rs), [coordinator](../crates/kagari-analyzer/src/coordinator.rs) and [scheduler](../crates/kagari-analyzer/src/scheduler.rs) | Discover inputs, prepare immutable semantic views and schedule cancellable work. |
| [Snapshot queries](../crates/kagari-analyzer/src/snapshot.rs), [source sites](../crates/kagari-analyzer/src/sites.rs) and [IDE projections](../crates/kagari-analyzer/src/ide.rs) | Select a physical document and logical module, then query checked facts in byte coordinates. |
| [Handlers](../crates/kagari-analyzer/src/handlers.rs) and [protocol](../crates/kagari-analyzer/src/protocol.rs) | Negotiate capabilities, reconcile owners, convert ranges and validate returned client data. |
| [VS Code](../editors/vscode/README.md) and [Zed](../editors/zed/README.md) | Launch the server, apply settings and edits, handle keyboard gestures and display the results. |

## 5. Core Data Structures & Contracts

### 5.1 Transport and observability

[CLI parsing](../crates/kagari-analyzer/src/cli.rs) validates transport,
trace target, diagnostic debounce and check parallelism. Both TCP modes
require a loopback address. The [transport](../crates/kagari-analyzer/src/transport.rs)
keeps trace output separate from protocol frames. See the
[transport and trace fields](#transport-layer-stdio--loopback-tcp--trace).

### 5.2 Published views and package selections

[State](../crates/kagari-analyzer/src/state.rs) distinguishes a physical
snapshot from its projections. A context key is rootless, a loose file
environment under a particular root, or a package selection under a root.
Each live slot owns its projection, file set, version, cancellation token,
semantic cache and preparation outcome. Replacing the slot cancels its
outstanding preparation. [The coordinator](../crates/kagari-analyzer/src/coordinator.rs)
can return a ready view, recovery diagnostics, failure or supersession.
Only ready views enter the published world, alongside the physical sources,
generation and optional lexical index. Interactive work retains only the
file and views it needs.

For example, suppose `app` imports `lib`, alongside an independent `tool`.
Changing a signature in `lib` changes the inputs of both `lib` and `app`.
[Context selection](../crates/kagari-analyzer/src/main_loop/contexts.rs)
can keep the unchanged `tool` slot. A manifest alias change can replace
a slot even if the text under the cursor never changed. At a shared site,
derive answers in each owner. A single definition requires agreement.
A missing or conflicting owner cannot authorize an edit.

### 5.3 Request lifetime

[Requests](../crates/kagari-analyzer/src/main_loop/requests.rs) tracks an
active ID, serial, trace and cancellation token. Pending document requests
pin a source, required context versions and any outstanding discovery IDs.
A deferred request for workspace symbols can wait for lexical inputs
independently. File rename and refresh keep the required root discoveries.
Dispatch releases the pending input while the active entry remains cancellable.
Only the matching active request can publish its reply. Dropping the entry
cancels its token. A late worker cannot answer a later use of the same ID.

Do not reinterpret old coordinates on new text. Recheck the captured
owners and revision before publishing a completion, the document epoch
and revision for formatting and the workspace generation for workspace
edits. Resolve data must identify an item or action the server issued.

Code actions, their resolve requests and both rename paths capture open
URI, lifetime and version at dispatch. For rename, validate touched sources
and ownership before publishing. A same-text change can advance the client
version without changing the workspace generation. With `documentChanges`
keep the captured version (`null` for closed files); the client must check it.
For legacy `changes` reject a version mismatch. Never carry edits across a
close and reopen, even if the client reuses the same version.

On Windows, route possible aliases conservatively. Only the acquisition
worker can bind a disk route to the open source ID: verify approved paths,
entry names and identities through each parent and leaf. Keep distinct
entries, package identities, overlay revisions and disk bases separate.
Reject ambiguous input rather than publishing disk offsets for an overlay.

### 5.4 Diagnostic sources and stale results

The [diagnostic store](../crates/kagari-analyzer/src/diagnostics.rs)
partitions each physical file by source and context. The four producers
are Sema, lint, in-process workspace checking and verified external checking.
One owner's empty result replaces only that contribution.

Before publication, [Sema](../crates/kagari-sema/src/db/full.rs) keeps
the parser's range when a missing expression also has a zero-width
checker error of the same kind at the same starting offset in that
module. For `Point { x: , y: v }` this reports the missing value once at
the comma. The body retains the checker error for validity and reuse.

- Admit an incoming update only from the expected run and producer.
  Retain and merge only live context versions with the current document
  input. A root awaiting discovery cannot vouch for an old answer.
  A workspace contribution must still belong to the active check.
- For open analysis compare the source revision and client version.
  In-process workspace analysis also covers closed files, with no open
  client version. The [external runner](../crates/kagari-analyzer/src/check_runner/external.rs)
  verifies a receipt for the whole frozen input, including dependencies,
  before admitting file evidence. An unverified command can report its
  execution status without publishing diagnostics.
- Merge in range, source, code and message order. Remove identical
  diagnostics only. Distinct related locations or tags can matter even
  when the primary text and range agree.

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
for partially covered variants. Missing field values still use unresolved
`__todo` expressions only when that name is free. [Match arms](#explicit-match-arm-completion)
use checked Core calls. Require versioned edits even for a completed field list.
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
     Because each package selection builds a `ProjectView` along the dependency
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
      For a [range pattern](spec/syntax.md#expression-notes), preserve both
      endpoint positions. A bare name selects a module-local scalar
      constant or its import alias even if a parameter shadows ordinary
      reads. A trait reference in an impl, bound or projection keeps all
      path segments, so renaming the qualifier or alias updates its uses.
    - Decline preparation and rename for associated types and trait
      constants. A partial edit could leave implementations, projections
      or equality constraints pointing to the old name. A constant in an
      inherent impl can be renamed after checking its receiver.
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
      patterns only where the variant could enter scope. For an inherent
      constant, search the proposed spelling separately across consumers,
      even without edits or access to the old constant. Check candidate
      trait reads against the implementation before visibility filtering;
      explicit qualification and disjoint receivers are safe. Reuse index
      coverage for both searches and demand body facts only for potential
      reads. Unresolved overlap can suppress a safe edit.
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

### 5.6 Reusing unchanged source and semantic facts

[Projection](../crates/kagari-source/src/source_database/projection.rs)
selects a source's logical owner. The physical [SourceFile](../crates/kagari-source/src/source.rs)
can return its own allocation or reuse a live projected allocation via
a weak reference keyed by module identity. The file owns this association.
Closing the last snapshot and releasing cached products can free the view.
A changed revision cannot borrow the old allocation as proof of identity.

In Sema's [source cache](../crates/kagari-sema/src/db/source_cache.rs)
a physical file ID selects a slot. A hit requires the exact source
allocation and parse limits. Replace an old entry only after successful
preparation. Full preparations evict the least recently used documents
after the pass, retaining up to `max(4096, snapshot_files + 256)` entries.
This is a cache budget. Incremental edits may skip unchanged documents.
[Measured workloads](frontend-benchmarks.md#lsp-synthetic-multi-package-workspace-over-stdio)
therefore distinguish the projected document count from actual cache
accesses.

The [semantic cache](../crates/kagari-sema/src/db/semantic_cache.rs)
admits reuse of pure signatures across a body edit only with equivalent
declarations and participation. Parse or lowering errors must stay within
balanced executable function or method bodies. Broken headers, unbalanced
delimiters and constant initializers cannot rely on that exemption.
Dependent bodies retain constant-owner fingerprints and limits.
Diagnostic-bearing bodies also require compatible source geometry.
Compare recovered signatures, body types and diagnostic locations and
messages with a fresh database on the same input.

### 5.7 Interactive queries and completion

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

Route repairs using the latest failed attempt's observations as well as the
committed graph. Failed observations never supply semantic data. Compare
intake events with pending captures before accepting success or failure.
A superseded request cannot inherit a later attempt's results.

A source `Changed` may echo a save. For affected roots compare the approved
entry, bytes and overlay binding on a worker. While uncertain, gate affected
answers and outward diagnostics, not receipt validation. An equal echo can
release current contributions without a second check. A real change or
failed inspection invalidates stale results before releasing waiters.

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
   path owner and next non-trivia token. At a word start insert without
   consuming the word; a typed prefix replaces the touched name, including
   its suffix. Separate adjacent tokens without duplicating trivia. Classify
   siblings and continuations in the recovered list, not by line breaks.
   Preserve the next named constructor field after reporting a missing
   comma so completion cannot offer it twice. Completion follows a direct
   destination through parentheses, block tails, `if` branches and `match`
   results, including an empty final slot after a completed block.
   [Expected types](../crates/kagari-analyzer/src/ide/completion/expected.rs)
   follow tuple and array elements, closure results and explicit returns
   to the nearest callable. Only the canonical `Future<T>` supplies an
   async closure or block's result. Drop the enclosing argument name when
   selecting a component. Stop at a receiver, repeat count, unrelated
   binding, unresolved call or mismatched type. Assignment places, field
   substitutions and written types come from Sema. Conditions, guards
   and short-circuit operands require `bool` by language rule.

   In `pair(n::, x)`, the [missing terminal](architecture/hir.md#missing-path-segments-and-fields)
   keeps the argument's expected type. In `Shelf::Shelf::`, navigation
   resolves the two written prefixes independently, even when an import
   alias and the enum have the same spelling. A missing terminal has no
   rename range. A field with a colon awaits its value or pattern. Completing
   the label preserves the colon, the next field and any existing operand.

   [Signature help](../crates/kagari-analyzer/src/ide/signature.rs) and
   argument ranking project the same checked call in the selected body.
   Signature help selects the innermost active [call or generic list](#generic-signatures-are-read-only);
   argument ranking remains call-only. Calls and tuples use the
   parser's ordered separator positions, including missing separators.
   Signature help uses the cursor and completion uses the start of the
   word being replaced. A named call whose argument diverges can still
   display the declared signature even though the call is never entered.
   Omit the receiver for method syntax and unpack callable interfaces for
   ordinary calls. Tuple variants use the checked constructor target,
   substituting the known enum arguments into the declared payload and
   retaining unbound parameter names for unresolved positions. Signature
   help and hover share applied labels. Hover restores the authored
   function or method visibility on the applied label. Signature help
   keeps the call shape, without the visibility prefix. Recover missing
   names as anonymous parameter slots. Read documentation from the original declaration.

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
   tests or rebinding a sibling anywhere in the enclosing pattern. The
   closest common pattern parent distinguishes siblings from separate
   alternatives of `|`, which can require matching bindings. Keep existing
   colons and stop at a rest or update.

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
   - Resolve explicit `use` paths from the import root, not ordinary local
     scope. Check both namespace slots, including absence. Retain common
     routes across owners before selecting a spelling. Order agreed routes
     by import rank with stable label, path and target ties. Project in
     order; rejected items do not count toward the 64 auto-imports. Stop
     at the first qualifying overflow. Larger projects remain valid. Set `isIncomplete` on truncation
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
     can change the set of implementations. For automatic imports and
     fixes, check effects on existing receiver uses, including the trait
     introduced alongside a value. Qualify only through an independently
     verified route, or decline when preservation cannot be established.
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
       or anonymous slots. Drop an implicit receiver. Choose insertion and
       rank per candidate using the negotiated syntax and checked destination.
       A compatible callback value stays bare; a factory returning that
       callback needs a call. Do not add calls in `none` mode, without
       snippets, in a constant, import or pattern, on an assignment target,
       before `::` or at existing calls, including through parentheses.
       Suppress choices that would denote a different field or method.
     - At a terminal type use, derive arity from the selected declaration,
       not its label or the expansion of an alias. Snippet clients receive
       `Vec<$1>$0` or `Result<$1, $2>$0` independently of callable settings.
       Keep existing arguments, qualified continuations and plain spelling
       for clients without snippet support. For associated types use the
       enclosing declaration's applied bounds. Ambiguous projections require
       qualification by the declaring trait. For empty and partial positional
       patterns, validate the whole slot layout and count suffixes after rest
       from the end, including the proposed slot.
     - [Templates](../crates/kagari-analyzer/src/ide/completion/templates.rs)
       extend legal keyword entries at open slots. Retain surrounding
       punctuation and line endings. Leave base indentation to clients
       that adjust it. `if val` and `while val` share their ordinary head's
       continuation checks. Offer `val else` only for a new local binding;
       preserve an existing semicolon. Leave the last stop inside the block
       rather than guessing a valid return, break or other diverging expression.
       Plain clients receive the keyword only. Postfix
       `.await` keeps the receiver intact and uses Sema's installed
       `Future` or `Task` result in the nearest async context.
     - VS Code attaches its own parameter-hint command on the initial list
       for nonempty calls when enabled. Exclude the adapter command during
       resolve. Zed can request hints before applying a separate import.
       A manual request after acceptance sees the imported function.

#### Progressive editing

An initializer can start with a value or a type qualifier. Check the suffix
before choosing the edit: `Ha¦` can import `HashMap`, `Hash¦::new()` needs a
head supporting `new`, and `HashMap::ne¦` edits the member plus the import,
not both path segments. Use the same binding, access, arity and participation
checks for import actions. A following statement absorbed by parser recovery
does not own the new call's parentheses. Real continuations still do.

For a first `Token::ma¦` in a package, [import safety](../crates/kagari-analyzer/src/ide/imports/effects.rs)
protects other uses, not the exact unbound path being repaired. A receiver
with no selected call or field and no known type may depend directly on that
path or its unannotated `val` result. Unrelated unresolved calls still block
conflicting imports. After route checks, completion and fixes may consult the
canonical owner's checked implementation scope if it has not yet joined the
caller's scope. Keep visibility relative to the caller. Reject refuted closed
alias bounds and scalar constants in call position. Never use unrestricted
project membership as evidence of applicability.

For `val m = HashMap::new(); m.¦`, the receiver's declaration is known even
when neither argument is. [Member lookup](../crates/kagari-sema/src/typeck/members.rs)
uses rigid owner parameters and their declared requirements for discovery.
Check known arguments, retain competing specializations and in-scope traits
that could become applicable, then restore the actual partial arguments for
display. Unknowns cannot establish an extra bound, authorize an import or
prove a match to an expected type. Never select `Vec<_>.sort` by assuming
`Ord`. Unknown receivers have no such surface.

[Body checking](../crates/kagari-sema/src/typeck/body/methods.rs) checks
independent argument and arity errors even when lookup is deferred. A unique
applicable declaration on a recovered receiver can supply a partial signature
in the [existing call slot](../crates/kagari-sema/src/typeck/table.rs), instead
of a selected call. This retains explicit or inferred method arguments and
tracks definition dependencies in that body revision. Only signature help
reads that template. It cannot supply dispatch, argument ranking, navigation,
persistent compiler facts or executable code. `m.insert(1, ¦)` shows
`key: i32, value: V`; the local shows `HashMap<i32, _>`. Hide inaccessible
components and avoid conflating unrelated same-spelled binders. Restoring
or deleting a constraint uses the new revision's facts, never prior labels.

[Body-local bound reporting](../crates/kagari-sema/src/typeck/body/bounds.rs)
tracks failed applications by the declared parameter and predicate before
substitution. Forward failures only on established annotation, result and
binding edges. For `val m: HashMap<f32, _> = HashMap::new(); m.¦`, report
`Eq` and `Hash` once each at the annotation. Different bindings or independent
argument predicates still fail separately. All proofs still run; neither
LSP message deduplication nor diagnostic state supplies type evidence.

#### Navigation and trait fixes

[Go to Definition](../crates/kagari-analyzer/src/snapshot.rs) on `mod node;`
follows the parent’s unique module binding to the start of the child file.
A resolved module path segment uses the same source destination, including
through an alias. For inline modules select the name in the parent’s `mod`
header. Do not probe paths on disk, pick a namesake for a missing child or
redirect references and rename edits away from their declaration sites.

Definition can follow a checked concrete dispatch to its implementation;
references and hierarchy keep the trait identity. Dynamic and generic
calls still navigate to the contract. Constructor and pattern labels use
the field owner's applied arguments for hover and type navigation, while
reads retain expression types and destructured locals remain separate.

Generate missing trait members in the destination scope, not the trait's
scope. Require an absent, renderable member for a diagnostic-driven fix,
then group by implementation. Withhold unsafe spellings, including builtin
names captured by type parameters. Both completion and quick fixes use
`todo()` only when it resolves to Core's placeholder and is not captured
by a new parameter. Otherwise use a verified `core::panic::todo()` or
withhold that method if neither spelling is safe. Independent constants
and associated types remain eligible.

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

Consider an open leaf `calc.kgr` in a multi-package workspace.

| Event | Work and publication |
| --- | --- |
| Type `items.` in `fn total()` | Apply the UTF-16 batch once. Check the leaf against each committed graph. Reuse only proven unchanged topology. Queue semantic work for the new overlay. |
| Request completion | Wait for exact views without occupying an interactive worker. Query the receiver with its body prerequisites. Reject a superseded version. |
| Pause typing | Open-file diagnostics reuse available signatures and publish only for the current run, context and client version. |
| Complete `items.len()` and save | Recheck the final overlay and retain save-triggered discovery and workspace checks. Discard stale diagnostic results. |

---

## 7. Testing and verification

Choose the smallest layer that can observe the failure. Keep separate
oracles for the meaning of an edit, its protocol representation and the
text the user ends up with. Follow the [fixture rules](testing.md).

| Boundary | Evidence |
| --- | --- |
| [Query library](../crates/kagari-analyzer/src/ide.rs) and semantic owners | Use recovered text and precise cursor positions. Assert ranking, checked identity, source ranges and edits. Apply a fix and query both the repaired site and an unrelated control. A clean diagnostic list alone cannot rule out silent capture. |
| [In-memory LSP](../crates/kagari-analyzer/src/tests/harness.rs) | Exercise the production loop with negotiated features, versioned edits, UTF-16 positions, changed owners, stale or altered resolve data, cancellation and publication order. |
| [Real process](frontend-benchmarks.md) | Check framing, clean stdout, file watching, external tools, cold discovery and warm costs. Confirm the returned identity and the current analysis on both broken and repaired versions. |
| [Zed](../editors/zed/README.md#isolated-native-editor-smoke) and [VS Code](../editors/tests/vscode-host/README.md) | Use isolated profiles. Verify launch, filtering, cursor movement, tab stops, pairing, undo and saved text. A correct wire response can still leave the wrong edit in the host. |

### Editing sequences

These are scenarios, not a list of required editor launches. For the
[editor experience audit](implementation-roadmap.md#reproduce-and-challenge-findings)
and its acceptance, default to zero launches. Cover variants with focused
query, in-memory protocol and adapter tests. Reserve a single batched spot
check per necessary host for unresolved client behavior only.

1. **Call and import.** In a package with a public `fetch_user` in a
   sibling module, type `fe`, add `t`, accept, enter the argument and
   follow the call to its definition. Check one import and one call,
   return navigation, undo and redo. Compare an explicit request with a
   rapidly filtered list. A late documentation request can legitimately
   expire. The two edits must remain usable without it.
2. **Member and diagnostics.** Keep an independent type error while typing
   `user.`, `user.n`, `user.name`. Delete, repair and save. Compare
   settled answers with a fresh open. Record cursor, versions, first
   current publication and any transient clear separately. The client
   controls letter and backspace requests and when signature help closes.
3. **Activation.** Open a package and a loose file separately. Check the
   executable, workspace root, initialization options and first exchange.
   Distinguish an inactive server, no request, an empty reply and a
   filtered list. Repeat after correcting an invalid launch path.
4. **Insert between siblings.** Type `va` and accept `val` in an empty
   function, then on the line before `val other = 2;`. Enter `count`, Tab,
   `42` and finish. Compare the resulting `val count = 42;`, caret and
   unchanged sibling. Repeat the boundary with `fo` before a call and `fn`
   before another function. Contrast an existing signature, a multiline
   `if val` condition and `impl Trait for Type`: do not insert a second head
   or body. Check punctuation already present and undo the accepted edit.
5. **Compose completions.** In `struct Bag {}` start a field with `val`,
   name it `items`, move to the type and accept `Ve`. Record whether `i32`
   can be entered inside the type arguments without manually adding `<` or
   `>`. Compare with the hand-written `val items: Vec<i32>` and verify the
   resolved field type. Try `Op` inside `Vec<…>` and track the return to the
   outer snippet. Contrast a user-defined generic alias, a non-generic type,
   `Ve` before `<i32>` and `Ve` before `::new()`. Preserve existing arguments,
   separators and the following field. These are audit probes, not claims
   about shipped generic snippets.

For any host sample, record what automatic typing offered before requesting
suggestions explicitly. Distinguish the first visible item from the one
accepted. Record the initial selection, subsequent input positions, final
text and current diagnostics. A manually repaired result is a control, not
a successful completion. Do not infer visible order or actual cursor movement
from server sort keys or snippet markers.

### Ordering controls

Use the test harness's gates and versioned notifications to distinguish
completion from invalidation. Include a multibyte character and a surrogate
pair before edited ranges. Hold a request across a superseding edit and
check for exactly one `ContentModified` response. Explicit cancellation
gets `RequestCancelled`. A failed required discovery terminates its waiting
request with `RequestFailed` and leaves committed inputs intact. A newer
discovery cannot adopt a request bound to an older one.

Reverse the two completion orders of a shared file with one healthy owner
and one reporting an error. Save the same revision twice and edit a
dependency or rebind a manifest alias before the older check returns.
Verify that old results cannot reappear when a later bucket is cleared.
For clean edits, require current open analysis from every selected owner
in addition to observing an empty publication.

## 8. Editing invariants and regression controls

The [audit](architecture-audit/editor-experience.md) supplies the original
counterexamples. The [roadmap](implementation-roadmap.md#editor-experience-audit)
records local implementation evidence and limits, not a package release. The unit of correctness is a user operation on a captured
revision, not a label, a diagnostic count or a successful RPC. For a selected
symbol the edit must denote the offered target; for a refactor, unrelated
uses must retain their meaning. Partial input may remain incomplete. A
snippet does not promise that arbitrary text the user enters will typecheck.

```text
physical source + overlay + selected owners (one admitted request)
  -> original syntax: edit range, slot, continuation, existing delimiters
  -> each owner: checked target, applicable type, allowed spelling and edits
  -> intersect choices -> render negotiated edit -> publish if still current
```

This is a dependency order, **not** a new transaction object. Keep
`SourceSnapshot`, `ProjectView`, `CompletionSite`, the existing semantic
query owners, `CompletionCandidate`, `ImportSuggestion`, `RenamePlan` and
`EditPlan`. Do not add a second VFS, resolver, universal symbol record,
per-candidate speculative typecheck or a persistent completion cache. A
single request may borrow facts only for the captured owners and revision.
Existing freshness, visibility, cancellation, checked range conversion,
allocation and Host editability checks remain mandatory. Sections 5.3–5.7 own current behavior as each checkpoint lands.

### Source identity and publication

**G1.** Keep client URI spelling, source database key and package selection
separate. `kagari-source` retains lexical normalization and owns live
`FileId` and overlay lifetime. The workspace acquisition worker, not a
request handler, resolves local paths under the existing filesystem policy.
Use the [approved canonical route](../crates/kagari-package/src/filesystem.rs#L181-L202)
for existing files. A Windows case alias requires evidence of the same
entry through **each** parent and the leaf, not just matching basenames or
canonical strings. Verify the approved route and actual entry identity during
acquisition. Treat reparse ambiguity as unproven. For absent overlay-only
files keep exact names. Opaque URIs, library and Host declarations keep
their own rules.
Do not use equality of contents or a file ID alone to merge hard links,
symlinks, two independently edited URIs or different package bindings.

Separate **routing a possible alias** from proving one. Exact membership
alone misses an external dependency opened after graph commit. On Windows
index candidate spellings alongside the graph's path and missing-lookup
membership, including manifest routes. Use conservative case-insensitive
buckets only for routing; if comparison is uncertain include all plausible
roots. A bucket hit grants no access or identity. Consider all overlays in
worker capture and route a new open, close or third-spelling notification to
every matching root. Gate dependent requests and publication until resolved.
Include newly opened paths in the race check even on first discovery.

Carry a proven alternate spelling in the discovery delta only where needed.
Bind the graph to the **open** source's ID and URI, not a disk twin. Use
that decision for effective reads, base restoration, module/root reservation,
topology, shared ownership, stale Host checks and edit locations. Preserve
separate disk observations even with an overlay. Replace bindings with the
graph, remove obsolete ones on detach and restore the current base on close.
Check event order and overlay revisions for all involved routes before
commit. Revalidate observed entry identity on a replacement event even
when bytes match. No guarantee against unreported filesystem races. For
conflicting open aliases block dependent edits and report ambiguous input
until resolved; never silently pick disk or the last writer. No main-loop
I/O or per-keystroke filesystem work. Test both open orders, shared roots,
parent-only case differences, distinct case-sensitive entries, same-content
replacement and close during capture.

For both rename paths [request admission](../crates/kagari-analyzer/src/main_loop/requests.rs)
captures the open URI, epoch and client version for edit requests;
share this input with code actions. Carry touched targets to the publication
check rather than re-decoding JSON. Reject changed open lifetimes (including
closed-to-open), changed owners, ambiguous aliases or stale revisions. Use
the captured URI, not a reconstructed path. Emit `documentChanges` with the
captured version when negotiated (`null` for closed files); on a same-text
version advance never upgrade it to a later version. For `changes` clients
reject a version mismatch before sending. This cannot guarantee atomic client
application. File rename admission and rendering must use the same binding
for old path and destination conflicts; retain same-parent restrictions.
Test same-text advance, same-version reopen and both client capabilities.
Do not relax the stricter open-version and capability requirements for
compiler-backed code actions when sharing the input.

**G2.** `ManifestInputs` already records attempted reads. Return the paths
on failure as well as success. The root retains only the latest failed
attempt's paths for notification routing alongside any last committed graph;
never use them as semantic inputs. On matching manifest/lock repair retry
that root even outside its directory. Replace on the next admitted failure,
clear on success or removal, ignore superseded reports. A change racing a
failed read must not be lost: record the newest path event at **notification
intake**, not only after successful graph commits. Include the root manifest
before its first read. Compare each successful or failed attempt's read set
with events since its capture, including missing inputs. Coalesce a raced
repair into one new attempt; never install a superseded report. Keep event
entries only while an older in-flight capture can need them. No retry loop
without a newer event. Never transfer an old request to the new attempt:
report failure or supersession under the existing request contract.

**G3.** Preserve event kind through `main_loop/sync.rs`. For a known
source-only `Changed` that may echo a save, first inspect the affected path
on the discovery worker. This narrows invalidation, not the set of checks
required for an actual change. Coalesce by path through the latest observed
event. Compare approved entry, exact bytes and binding under the **affected
root's** capture and overlay, never a global generation or file size.

- **Save capture pending:** compare with that capture's new disk observation,
  not the previous base. Hold its commit for a post-event read if needed.
  Equality satisfies the event conflict check only for that path, capture
  and observed event sequence. Recheck newer events before committing:
  `equal echo -> real change -> commit` must not admit the old capture.
  Only if still equal finish the original discovery and pending save check.
- **Committed or check running:** do not withdraw the root on suspicion
  alone. Gate affected semantic answers and outward publication while the
  observation is uncertain. Continue normal receipt and run/version checks
  into the existing diagnostic store, including before `CheckFinished`.
  Defer only the outward merge for affected files; on equality flush the
  latest live contributions. No replay, rebinding or second diagnostic store.
- **Real change, unknown, create/delete or mixed event:** invalidate before
  releasing the gate, prune obsolete contributions, discover normally and
  release or fail waiting work. Neither a failed inspection nor cancellation
  may strand a gate. Discard late probes on supersession, edit, close or
  removal. Repeated saves still start new runs; never redispatch cancelled
  workers under the same run and context, run external commands on echoes
  or revive cancelled checks. Keep `off`, manual and external receipt rules.

A watcher arriving first is ordinary discovery; the later save owns its
check. Scope pending state to affected roots and the outstanding inspection;
share immutable bytes. Test both orders, a check finishing while gated,
cancellation, differing bytes, replacement and independent roots using
existing gates rather than sleeps.

### Rename admission

**F1.** Keep the old-name search for actual edits. For a real inherent
constant rename, also use the existing [lexical index](../crates/kagari-analyzer/src/lexical_index.rs#L95-L129)
for the proposed spelling in all consumer views that can see the receiver,
including files with no old-name edits. Use its alias closure and conservative
fallback on incomplete coverage. Check index coverage once for both lookups.
This second set is **read-only**. Do not reuse the old member's visibility
filter or `matches.is_empty()` exit: even a private inherent constant can
block trait lookup. Reject the entire edit if any consumer's unqualified
trait constant would be shadowed or made inaccessible. Explicit trait
qualification and provably unrelated receivers remain valid. Reuse Sema's
receiver and applicability facts; unresolved overlap means refuse, not a
new solver. Test private and shared-owner conflicts. Keep existing
variant, visibility, import, scope and cross-owner checks. `prepareRename`
cannot decide new-name conflicts. No change to trait-member rename support.

### Cursor and syntax ownership

**A1–A3, B1 and keyword seeds.** Compute the original edit range separately
from the tokens inspected for context. A nonempty left prefix replaces the
whole touched name, including its suffix. At the start of a right word with
no prefix, insert at the cursor. Do not consume that word as a convenience.
The right token remains the first unconsumed token for the grammar and
separator decision, not just for the LSP range. At `¦inc(1)` and `¦fn`,
insert `return ` and `pub ` respectively, without an extra space when
trivia already separates tokens. Do not add one before punctuation. Preserve special
attribute and literal ranges. Keep one original byte range per list.

Let the owning recovered list distinguish a new sibling, an existing
continuation and undetermined input. A recognized continuation wins over
newline layout. For an ambiguous gap inspect balanced children of the smallest enclosing list
once, with cancellation; share those observations across candidates. Ignore
recovery ownership caused solely by the word being replaced. Test proposed
heads against the right fragment: `fo¦` and `for¦` before `work();` both
permit a new loop even if the parser absorbed `work()` as a pattern. Before
`x in xs {}` only finish the keyword. Before `name = 1;`, `va¦` continues
the binding; before `val other = 2;` insert a new one. A semicolon scan or
a newline cannot decide this. Keep
an existing signature, `impl Trait for Type`, `if val`, guards, multiline
calls and `async { ... }.await` intact. A closing token must actually belong
to every required enclosing operand before offering an outer continuation;
`next(inner() ¦;` still has an open call. Suppress a
second `else` even across trivia. On unresolved boundaries prefer a safe
spelling over manufacturing a body. Do not infer siblings from a newline,
a semicolon scan or an unconditional list of following keywords. If syntax
lost a sibling, repair recovery at the narrow owning grammar production:
for adjacent named fields retain the next unambiguous field after reporting
a missing comma. Do not consume a call, update tail or closing delimiter.
Ensure parser progress and preserve rejection of malformed source.
Do not reparse the whole file for each request. Check spans and diagnostics
in `kagari-syntax` as well as the surviving field in the analyzer.

For snippet clients use empty stops in the grammar slot, e.g. `fn $1($2)`
with a body or signature terminator, `val $1 = $2;$0`, `val $1: $2$0` for a
field, `for $1 in $2` with a body. Mirror `var` where legal. Own a comma or
semicolon exactly once, adding a missing comma before an existing field.
Preserve indentation, CRLF, existing delimiters and comments. Apply the same
boundary rules to existing control-flow templates, including legal expression
uses, not to keywords inside comments or strings. No global `<` pairing.

### Semantic choices and rendering

**D1–D3.** Classify `use` paths, ordinary paths and literal heads before
enumeration. `use` follows the HIR import resolver's absolute route including
`self`, `super`, `crate`, groups and aliases. Share both-namespace leaf
admission with [import suggestions](../crates/kagari-analyzer/src/ide/imports.rs#L319-L354);
keep module traversal separate from terminal eligibility. Preserve missing
versus private or ambiguous categories and the identities of both bindings.
Ordinary paths retain local shadowing. A parsed struct literal head requires
Type, not a Value call. A brace alone does not establish a literal. Retain
valid enum forms. Auto-import may qualify only if that route resolves to the
intended declaration and cannot alter existing bindings. An introduced
trait (including the other slot of a function import or an anonymous import)
can change method resolution without a lexical conflict. For **automatic**
edits, share this decision between fixes and completions: check new trait
and package participation against affected receiver uses using existing
scope and lookup facts. If safety cannot be established, qualify only when
that qualification itself is safe, otherwise decline. Do not scan all bodies
per suggestion. Test an already bound `h.read()` alongside a proposed import
of a function with a same-named trait. An explicit user-authored `use` is
not a promise that the user wants the old scope preserved.

**C1–C3.** Retain the checked type and identity for display and resolve.
Each candidate has one insertion choice: plain spelling, structural template,
invocation with `CallParameters`, or type application with required arity. Suppression means no item. Derive
ranking from the same choice, not a second call heuristic. Keep parameter
names and arity in one place, including callable detail when inserting a
value. Assert actual item edits and ranking. Keep shared `ImportSuggestion` free of
snippet policy; project each agreed import through the same IDE decision.

For the destination, project any known callable constraint from the checked
call parameter. Compare the offered value and result using Sema's existing
substitution and bound rules. [Named function inference](../crates/kagari-sema/src/typeck/body/function_values.rs)
also writes type tables and diagnostics. Share only the side-effect-free
calculation; never run the mutating path on hypothetical names. If constraints
are missing, keep an unknown distinct from a proven match. Test local and
imported `id<T>(x:T) -> T` against `F: Fn(bool) -> bool` and a failing bound.

| Situation | Decision |
| --- | --- |
| Existing call, explicit type arguments, qualifier, assignment place, constant restriction or import | No new call delimiters. Respect grouped calls. Do not offer a field as the callee when method resolution wins. |
| Direct function value fits a callable destination | Insert the value; use the checked callable constraint for `F: Fn(...)` and closure stops as well as `fn(...)`. |
| Only the invocation result fits | Offer the call, including a factory method or associated function. Never claim a bare associated function is a function value. |
| Both fit or type not determined | Prefer a compatible direct value when known. Otherwise retain ordinary invocation behavior where legal. Do not infer a match from arity alone. |
| Neither fits a known destination | Keep otherwise legal, correctly bound scope items at ordinary rank for continued editing, without an expected-type boost or an invented conversion. This is not missing evidence. |
| Duplicate member spelling | Use the checked receiver lookup and final syntax, including any trait import. Suppress an alternative that cannot denote its advertised target. Do not try Rust parentheses as a workaround. |

**B2–B3 and generics.** Resolve bounds from the enclosing declaration,
including aliases and structures, not just `function_at`. For a positional
pattern with rest, project a known suffix from the end, a prefix from the
start. Count the proposed empty slot in the completed pattern: `Pair(.., ¦)`
selects the last payload, `Pair(.., ¦, _)` the penultimate. Do not guess on
ambiguous, overfull or rest slots. Obtain type parameters from
the selected type or alias declaration, not its expanded result or label.
At a terminal type use with no existing arguments, insert `Vec<$1>$0` or
`Result<$1, $2>$0`. Use the same rule for renamed, qualified, imported and
nested types. Exclude `use`, `::` continuations, existing lists, constructors,
inference sites and comparisons. Kagari uses one stop per required
argument plus an exit stop; it is not Rust's single `$0`. `callableSnippets`
controls calls, not type arguments. [Generic signature help](#generic-signatures-are-read-only)
uses the parsed argument list independently of snippet support.

**Agreement and client negotiation.** Apply these steps in order:

1. The label is a search key, not an identity. Keep viable source routes
   until intersection rather than picking each owner's first path for a
   `(label, target)` pair. Use the established source-origin comparison for
   shared declarations, retaining each logical ID for its own view and docs.
   Compare both namespace slots (including absence), alias, path and actual
   edits, not the first owner's module copied N times. Do not relax stronger
   trait-import or non-source identity checks. Distinct targets, different
   edits or ambiguity within a view cannot be resolved by choosing a winner.
2. Map negotiated options to a protocol-neutral insertion style. The IDE
   checks the syntax the user would **actually receive** in every owner.
   Plain clients get no markers or snippet-only items. A spelling may need
   further typing, but must not bind a different declaration. If `s.make`
   is a field and `s.make()` a method returning a callback, do not degrade
   the method to the field with disabled snippets. With `s.ma¦()` suppress
   the misleading field instead. Keep the same target, span, spelling,
   chosen form, import effect and compatible stops across owners. Use
   anonymous stops on parameter-name disagreement. Do not rescue semantic
   disagreement with bare text. Rank the negotiated result for in-scope
   candidates using the weakest agreed relevance.
3. For imports, intersect structural routes before semantic enrichment.
   Order by `ImportRank` then stable label, path and target ties **before**
   projection. Projection affects admission only, never this order. In order,
   project eligible targets per owner, deduplicate agreed alternatives and
   stop expensive enrichment at the first qualifying overflow item (currently
   65 for a limit of 64). A rejected item must not occupy a slot. Keep the
   existing separate method and module limits. Do not multiply existing
   index/module scans by the number of import routes. Measure visits, peak
   retained routes and signature projections on the existing import-limit
   fixture and an alias-heavy control before accepting the migration.
4. The protocol renderer only escapes, numbers stops, applies the agreed
   argument style and adjusts line endings. Preserve `filterText`, refresh,
   immediate non-overlapping imports, owner and revision checks, and
   documentation-only resolve. The final initial item must stand alone.

### Shared projections and adapters

- **E1–E3.** Definition selects the unique checked implementation for a
  concrete receiver with an accessible source body. Use the checked applied
  interface and `receiver` / `protocol_receiver`, never the first argument
  of a static call. Prefer a retained chosen target; otherwise reuse Sema's
  [implementation lookup and authored default mapping](../crates/kagari-sema/src/aggregates/implementations.rs#L610-L656).
  Keep the contract for generic or dynamic dispatch and the original identity
  for trait references and hierarchy. Check `MapIterator.next`, static
  conversions and default methods. Project `pattern_fields` using the same
  recovered field matching as occurrences, not a positional zip. Distinguish
  applied reads from **labels**: `field_at` alone cannot imply a read. For
  constructor and pattern labels apply `FieldOwner` substitution once, then
  share it between hover and nominal type lookup (including hierarchy). Keep
  destructured bindings distinct. Test generic and Host field labels.
- **F2–F3.** Render required members in the destination's scope, including
  method and impl binders. Use the existing declaration-aware type spelling
  policy for `String`; qualify only an authorized route or decline. Share
  missing-member detection between completion and code actions. An E0209
  action needs an actually absent required constant and a supported stub;
  do not edit a present but invalid member. Preserve TODO and preference
  rules. Apply the same destination spelling check to constant stubs: a
  binder can shadow `i32`. Group missing evidence by checked impl before
  generating the member set, not once per diagnostic. Check the generated
  declaration identities and that multiple missing members produce one action.
- **H1.** VS Code owns settings. Register a client-local static feature before
  `start()`, not via the global variable assigned afterwards. The bundled
  language client enters Running **before** sending `initialized`. Use its
  subsequent feature initialization hook to send the latest snapshot once
  per connection, including automatic recovery; remove the one-off startup
  send. Assert notification order, not just a state enum. Scope listeners and queued updates to that client,
  discard retired work, coalesce changes while disconnected and dispose on
  failure or replacement. Keep explicit restart and live updates distinct.
- **H2–H3.** Tree-sitter owns Zed syntax. Match optional function returns
  and contain malformed interpolation at the surviving quote. Preserve raw
  strings, escapes and unterminated strings. Test incremental and fresh
  parses against independent neighboring captures; the damaged interpolation
  must still be erroneous. Regenerate affected tracked grammar products
  together; no compiler grammar relaxation.

### Design acceptance

Use the [editing sequences](#editing-sequences) and the [host budget](implementation-roadmap.md#reproduce-and-challenge-findings).
At the owner, start with a minimized failing witness and a control. For edit
families apply the actual edits including imports to original text, fill stops
with concrete values, re-query the changed and unchanged sites and compare
with independently written valid source. Assert rejected cases produce no
partial edits. Use in-memory protocol tests for UTF-16, stale versions,
plain negotiation, owner disagreement and cancellation. Use deterministic
ordering gates and host-free adapter tests. Do not build a mock editor or
replay a complete matrix at every layer. Each implementation checkpoint
must build with its consumers migrated and the repository checks applied.
Evidence and remaining limits belong in the roadmap; no package upgrade
is implied.

## 9. Proposed expression editing and generic help

**Generic signatures, explicit arm completion and local refactors implemented;
postfix blocked.** [Checkpoints and baseline](implementation-roadmap.md#expression-editing-and-generic-help)
track approval and validation. Distinguish three user intents:

| Gesture | Promise | Route |
| --- | --- | --- |
| `Result<i32, ¦>` | Describe the declared slot without changing text. | Signature help |
| `ready.if¦` | Deliberately add control flow. Preserve the selected operand once and untouched neighbors; the user supplies the body. | Blocked; [delivery options](#postfix-delivery-decision) |
| Select `price * count` in `return price * count + fee;` | Introduce a binding without changing what runs, in which order, or which declarations are read. | Versioned code action |

Only the last two need a rewrite. Share the **authored expression and its
context**, not a syntax tree printer, a generic edit engine, an effect flag
or a new transaction. Section 8 still applies. Ordinary completion items
keep their original ranges.

### Evidence and ownership

Source comparison, not Rust execution: rust-analyzer at `7a25ec2` separates
[active arguments](https://github.com/rust-lang/rust-analyzer/blob/7a25ec2e3a7927483fe7a61937c6dbc4c47ed87c/crates/ide/src/signature_help.rs#L78-L105)
from [generic labels](https://github.com/rust-lang/rust-analyzer/blob/7a25ec2e3a7927483fe7a61937c6dbc4c47ed87c/crates/ide/src/signature_help.rs#L309-L403).
Its [postfix builder](https://github.com/rust-lang/rust-analyzer/blob/7a25ec2e3a7927483fe7a61937c6dbc4c47ed87c/crates/ide-completion/src/completions/postfix.rs#L474-L516)
distinguishes the filter word from the rewritten expression. Its
[protocol conversion](https://github.com/rust-lang/rust-analyzer/blob/7a25ec2e3a7927483fe7a61937c6dbc4c47ed87c/crates/rust-analyzer/src/lsp/to_proto.rs#L320-L352)
can delete the prefix separately. Kagari should not require a receiver
removal to land independently of the replacement. Compare its
[anchor selection](https://github.com/rust-lang/rust-analyzer/blob/7a25ec2e3a7927483fe7a61937c6dbc4c47ed87c/crates/ide-assists/src/handlers/extract_variable.rs#L418-L450),
[inline precedence](https://github.com/rust-lang/rust-analyzer/blob/7a25ec2e3a7927483fe7a61937c6dbc4c47ed87c/crates/ide-assists/src/handlers/inline_local_variable.rs#L36-L115)
and [function inputs](https://github.com/rust-lang/rust-analyzer/blob/7a25ec2e3a7927483fe7a61937c6dbc4c47ed87c/crates/ide-assists/src/handlers/extract_function.rs#L1069-L1107).
Use structural anchors and resolved uses, not Rust borrowing, `Copy`, macro
mapping or a presumption that all transformations are equivalent here.

1. **Physical syntax once.** For a dot take the actual `FieldExpr` receiver
   at that dot; for extraction require an exact complete expression after
   trimming only exterior whitespace. Preserve written parentheses, source
   slice, parent role, delimiter ownership and enclosing statement or tail.
   A selection is not a request for the nearest enclosing expression.
   Reject ambiguous recovery, selections splitting tokens or comments and
   edits crossing callable boundaries. Keep syntax separate from HIR:
   parentheses can have no independent expression ID.
2. **Checked facts per owner.** In the existing analyzer IDE layer pair the
   source site with the matching [selected body](../crates/kagari-sema/src/db/body.rs#L175-L226)
   and operand identity. Extend the [member lookup](../crates/kagari-analyzer/src/file.rs#L829-L864)
   to retain which field and expression or place supplied the type; a
   smallest containing span or a successful hover alone is insufficient.
   Match the written dot and receiver, not just the cursor. Keep current
   member and `.await` callers on the same lookup. Never compare bare
   arena IDs across owners. Read substitutions, places, coercions and
   capture facts from Sema, not from label strings or a second resolver.
3. **Decide at the feature.** Introduce borrowed helpers with their first
   consumers, e.g. in `ide/rewrite.rs`, not a new crate. Share only proven
   common operations (source extent, parent role, fresh name). A dot site
   need not compute free variables. A refactor need not construct snippet
   stops. Intersect each proposed operation, ranges, binding origins,
   relevant applied types and edits across all admitted owners before
   publishing. Missing evidence means no transformation, not a fallback
   that edits less. Keep unrelated completion items and actions.
4. **Publish on the existing routes.** No disk reads, full-file speculative
   reparses, workspace rebuilds or per-candidate typechecks. Reuse the
   captured revision and cancellation path. Inspect the selected subtree
   and ancestor path once; collect uses or names once per affected scope
   only for actions that need them. Honor checked byte arithmetic, parser
   headroom and cancellation during walks and output construction. Release
   scratch at request end. No persistent refactoring cache.

### Generic signatures are read-only

[Active list selection](../crates/kagari-analyzer/src/ide/signature/syntax.rs)
serves signature requests, not the call-only expected-argument query. Select
by innermost active opener in the original syntax. Use direct separators
and missing slots of [GenericArgList](../crates/kagari-syntax/src/ast/misc.rs#L117-L144),
not angle characters, declaration parameter lists or a filtered type iterator.
Factor the [syntax slot calculation](../crates/kagari-syntax/src/ast/access/expr.rs#L386-L396)
for both list kinds. A present comma advances at its end, a missing one at
its recovery anchor. An empty element occupies a slot. Test `Result<, ¦bool>`,
`Result<i32 ¦bool>` and trailing trivia before a missing close. Retain the
owning name span, not just `<`: `pair::<i32, ¦bool>` can be an
[applied path](../crates/kagari-syntax/src/parser/grammar/expr.rs#L633-L651)
then become a call application when `(1,true)` is appended. Require the
same declared slots across the transition and test unfinished `>`.
Inside `pair::<Result<i32, ¦>, bool>(a, b)` show `Result`; after its `>`
return to `pair`'s type parameters, then to its value parameters inside `()`.
The gap immediately before a closer is inside; after it the list is
inactive. Stop at a missing close's recovery anchor, never in a sibling.
Do not show an outer signature for an unresolved inner list. Comparisons
are not lists. [Associated bindings](spec/traits.md#ordinary-associated-types)
follow positionals: withhold that list's help from the first binding onward,
including malformed later positionals. Nested applications still win when
resolved. If lowering drops an illegal binding's RHS, return no help there;
never look up its spelling independently or fall back to the outer list.
Suppress excess generic slots rather than letting an omitted active index
[default to zero](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#signatureHelp).
Do not change the established extra **value** argument behavior.

Keep syntax slots independent of substitutions. Both `pair::<, ¦bool>(1,true)`
and `pair::<_, ¦bool>(1,true)` select the second declared binder. Only `_`
provides an inference hole; [call lowering](../crates/kagari-hir/src/lower/expr.rs)
can omit a missing element. Never index the surviving arguments to recover
written positions or show a substitution whose correspondence is uncertain.

Use declaration signature facts outside bodies and the selected call or
path inside one. Include the Type or Value role in that evidence. In the
[split import](../crates/kagari-analyzer/tests/fixtures/unit-lookup.kgr),
`T::<¦i32>` selects the generic Value constructor, while the Type `T` is a
non-generic record. Never borrow slots between them. When a unit value is
callable, its explicit arguments belong to the constructor, not the outer
`Fn` operation. Test `Tag::<¦i32>()` → `Tag::<i32>(¦)` on a callable
constructor, hiding the Value and retargeting only that import.
Resolve the applied declaration even before every argument
is valid; if recovery loses the target, first test retaining the checked
path at its Sema owner. Reuse the [declared parameter order](../crates/kagari-analyzer/src/ide/completion/choice.rs#L164-L184),
not alias expansion, receiver binders or a substituted result. Cover types,
aliases and explicit function applications first. Only include method or
associated applications with an unambiguous declaring target. Display
bounds only with accessible, correctly spelled evidence. Keep call typing
in [the call contract](../crates/kagari-analyzer/src/ide/signature.rs#L93-L152);
separate common label spans and documentation from call-only evidence
instead of manufacturing a generic return `Ty`. Require owner agreement
including physical origin and applied target, not just printed text.
Use [UTF-16 label projection](../crates/kagari-analyzer/src/handlers/signature.rs)
when `labelOffsetSupport` is negotiated; otherwise emit the matching label
substring. Migrate existing call projection tests for both capabilities.
[Capture and revalidate](../crates/kagari-analyzer/src/main_loop/requests.rs#L485-L502)
signature owners like read-only hover, not via an editability requirement.
Invalidate a pending answer when the declaring dependency changes without
an edit to the caller. Preserve library input handling.
The server advertises `<` alongside `(` and `,`. The [generic projection](../crates/kagari-analyzer/src/ide/signature/generic.rs)
shows declared names in order, not inferred arguments or guessed bounds.
No global bracket pairing, snippet change or fake typing commands.

### Postfix delivery decision

**Proposed, not approved or enabled.** Keep LSP27–29 postfix blocked.
Neither completion shape passes the [client gate](implementation-roadmap.md#postfix-client-gate).
Independent review also found a [counterexample](#why-the-common-action-fails)
to the proposed common action. For the existing two-editor requirement,
keep ordinary completions and prefix templates. If asymmetric delivery is
acceptable, the smallest next experiment is a dedicated **VS Code command**
for `.if` only. Do not ship a weaker Zed fallback or infer approval to relax
confirmation, lifetime or stale-write requirements.

Target interaction, not current behavior: in a unit function type `v.for¦;`
with `v: Vec<i32>` and invoke “Expand postfix” at `¦`. Replace `v.for` once:

```text
for _ in v {

};
```

The `;` belongs to the original source. `_` is an actual discard pattern;
replace it manually to use the item. No Tab expansion, linked placeholders,
automatic cursor placement or promised undo grouping. A dedicated command
would take one invocation after typing (one keystroke only if bound). A
common action would require opening Code Actions and choosing the entry.
`v.iter().for¦` still offers ordinary `for_each` where applicable;
continuing with `_` must not turn that completion into a loop. `.match`
creates an empty match; move inside its braces and request the separate
arm action after analysis. That action can be absent, e.g. if Core `todo()`
cannot be named safely. Until expansion the suffix can have diagnostics.

#### What can actually be guaranteed

1. **Meaning.** Analyzer proves the [operand and operation](#postfix-operand-and-operation)
   per owner on the captured inputs. A syntax match is not type evidence.
2. **Publication.** The server must check those inputs before publishing
   and replay the original selector for any deferred resolve. This covers
   changes known to the server, not edits still in flight. Resolve is not a
   user gesture.
3. **Commit.** Only the writer can compare the live model and version with
   the intended snapshot at the instant it edits. A version in
   [documentChanges](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#textdocumentedit)
   communicates the intended input; it is not proof of that comparison.
   Even a successful local compare cannot freeze dependencies or the caret.

For example, resolve `ready.if` at version 7, insert `Not` **inside** the
receiver at version 8, then deliver the old edit. Replaying the action on
the server before step two cannot protect `reaNotdy`. Appending `x` to the
end is a different test: an inward end anchor may preserve `x` while still
losing an interior insertion. This is a source-derived risk, not a reported
incident with the shipped arm or local actions.

| Route | Decision and distinguishing evidence |
| --- | --- |
| Wide snippet completion | Reject. The [held-response replay](implementation-roadmap.md#postfix-client-gate) consumes new input. Neither `isIncomplete`, `sortText` nor failed resolve revokes a delivered edit. |
| Short completion plus prefix deletion | Reject. rust-analyzer uses a short lookup, a word edit and `additionalTextEdits` to remove the receiver and dot. Its [resolve matching](https://github.com/rust-lang/rust-analyzer/blob/7a25ec2e3a7927483fe7a61937c6dbc4c47ed87c/crates/rust-analyzer/src/handlers/request.rs#L1203-L1303) is not a compare at commit. Better filtering still leaves the pending window and introduces a second edit. |
| Deferred `refactor.rewrite` | Fails the common gate. Avoids completion competition but can run without menu confirmation; no guaranteed rejection after resolve. |
| Dedicated editor command | Separate decision if VS Code alone is acceptable. Not a completion command: [completion acceptance](https://github.com/microsoft/vscode/blob/5333c1dd678257d8b3d71cbd683e0923ad2d3d0d/src/vs/editor/contrib/suggest/browser/suggestController.ts#L573-L589) can edit before a command runs. |
| Strict parity | Keep disabled until both hosts demonstrate confirmation and an all-or-nothing edit conditional on the same live document lifetime and version. No server-only workaround established. |

#### Client evidence and limits

- **Zed 1.33.0.** The [extension surface](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/extension_api/src/extension_api.rs#L69-L284)
  has no completion-commit veto in the [adapter](../editors/zed/Cargo.toml). The client can [prefetch actions](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/editor/src/code_actions.rs#L379-L419)
  on selection changes and [resolve on confirmation](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/project/src/lsp_store.rs#L7070-L7089).
  [Range translation](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/project/src/lsp_store.rs#L3723-L3800)
  can map a historical snapshot into live anchors before an asynchronous
  [write](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/project/src/lsp_store.rs#L3959-L4060).
  [Registration starts at zero](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/project/src/lsp_store.rs#L3320-L3341);
  [version lookup](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/project/src/lsp_store.rs#L3486-L3521)
  cannot distinguish a reopened buffer's zero from its previous lifetime.
  Check [batch paths](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/project/src/lsp_store.rs#L2176-L2265)
  separately from the menu.
- **VS Code 1.151.1.** The [9.0.1 converter](https://github.com/microsoft/vscode-languageserver-node/blob/release/client/9.0.1/client/src/common/protocolConverter.ts#L1069-L1078)
  maps text edits to `WorkspaceEdit.replace` without forwarding the LSP
  version. [Resolved edits](https://github.com/microsoft/vscode/blob/5333c1dd678257d8b3d71cbd683e0923ad2d3d0d/src/vs/workbench/api/common/extHostLanguageFeatures.ts#L595-L613)
  need not regain it; the [bulk writer](https://github.com/microsoft/vscode/blob/5333c1dd678257d8b3d71cbd683e0923ad2d3d0d/src/vs/workbench/contrib/bulkEdit/browser/bulkTextEdits.ts#L87-L92)
  allows an absent version. [Pre-resolution](https://github.com/microsoft/vscode/blob/5333c1dd678257d8b3d71cbd683e0923ad2d3d0d/src/vs/editor/contrib/codeAction/browser/codeAction.ts#L376-L386)
  and [automatic application](https://github.com/microsoft/vscode/blob/5333c1dd678257d8b3d71cbd683e0923ad2d3d0d/src/vs/editor/contrib/codeAction/browser/codeActionController.ts#L304-L315)
  mean the menu need not be the last validation point.

#### Dedicated command experiment

Only if approved for VS Code:

- Capture the active editor, open Kagari
  document object, exact URI, version and single empty selection. Invalidate
  the pending request on document close (including a [language switch](https://github.com/microsoft/vscode/blob/5333c1dd678257d8b3d71cbd683e0923ad2d3d0d/src/vs/workbench/api/common/extHostDocuments.ts#L119-L130)
  on the same object), client restart, edits or selection/editor changes.
  Release listeners on completion or cancellation.
- Request a fresh Analyzer
  plan for this invocation, not an edit cached in a menu. A private request
  would carry URI, document version and UTF-16 point. Require synchronized
  open inputs, bind the response to this request and return the same URI
  and version, one range ending at the point, original slice and plain
  replacement or no plan. Reject invalid or clipped coordinates.
- Recheck identity, version, selection and exact slice after the last
  await; reject mismatch, cancellation or invalidation. Immediately use one
  [TextEditor.edit](https://github.com/microsoft/vscode/blob/5333c1dd678257d8b3d71cbd683e0923ad2d3d0d/src/vs/workbench/api/common/extHostTextEditor.ts#L63-L78)
  on that editor; require the [main-thread version check](https://github.com/microsoft/vscode/blob/5333c1dd678257d8b3d71cbd683e0923ad2d3d0d/src/vs/workbench/api/browser/mainThreadEditor.ts#L479-L510)
  and [model identity](https://github.com/microsoft/vscode/blob/5333c1dd678257d8b3d71cbd683e0923ad2d3d0d/src/vs/workbench/api/browser/mainThreadDocumentsAndEditors.ts#L43-L49).
  Do not retry. Check actual text in acceptance: the return value alone
  does not establish insertion.

A programmatic invocation is possible. This separates the command from
code-action automation but does not prove a human gesture. Focus, language
and selection can still change after dispatch. No equivalent hook was
identified for the Zed extension.

#### Why the common action fails

The proposed non-preferred `refactor.rewrite` required a full suffix at a
point, absent `only`, no explicitly automatic trigger, and [data, deferred
edit and documentChanges](../crates/kagari-analyzer/src/handlers/lifecycle.rs#L87-L94).
Neither an initial edit nor a command would be sent. Both clients support
these capabilities, but neither `resolve` nor one point proves user intent
or a single cursor.

- Zed can [prefetch at a point](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/editor/src/code_actions.rs#L535-L548)
  with [neither field](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/project/src/lsp_command.rs#L3745-L3755)
  and reuse the result. Requiring `Invoked` would lose this path.
- VS Code's [manual Quick Fix and unfiltered code-action commands](https://github.com/microsoft/vscode/blob/5333c1dd678257d8b3d71cbd683e0923ad2d3d0d/src/vs/editor/contrib/codeAction/browser/codeActionCommands.ts#L92-L130)
  can produce **the same request**. An empty kind object can enable
  [automatic choice](https://github.com/microsoft/vscode/blob/5333c1dd678257d8b3d71cbd683e0923ad2d3d0d/src/vs/editor/contrib/codeAction/browser/codeActionController.ts#L240-L252)
  but its empty string [disappears before conversion](https://github.com/microsoft/vscode/blob/5333c1dd678257d8b3d71cbd683e0923ad2d3d0d/src/vs/workbench/api/common/extHostLanguageFeatures.ts#L532-L536).
  With a sole valid item, `ifSingle` can resolve and apply it without a
  picker. `first` can do the same for the first item. Filtering automatic
  requests instead loses prefetched lightbulb results; excluding `only`
  also loses the filtered Refactor menu. Neither fixes the collision.

If revisited with new evidence, distinguish absent `only` before request
normalization. Use an operation-and-point [selector](../crates/kagari-analyzer/src/handlers/code_actions.rs),
not the kind shared with annotations, for admission, [owner capture](../crates/kagari-analyzer/src/handlers.rs#L364-L373)
and [evidence replay](../crates/kagari-analyzer/src/handlers/code_actions/edits.rs#L273-L284).
Reject injected edits or commands and changed selector, title, kind, owners,
evidence or bytes. No fallback to an eager edit or unversioned `changes`.
This path is not needed by a dedicated command.

### Postfix operand and operation

Keep `textDocument/completion`, `.await` and member ranking unchanged.
Use one Analyzer IDE `EditPlan` with operation-specific `EditTarget`
evidence. Intersect across all admitted owners; validate exact open URI,
editable file, lifetime, version, revision, generation and owners before
sending. Return one plain replacement. Use the file's line endings and
indentation; copy source verbatim, including `$` and backslashes. No
adapter parser, analysis cache, extra edit or completion command.

For `    ready.if¦;` replace `ready.if` only and leave `;` once. The
[parser](../crates/kagari-syntax/src/parser/grammar/expr.rs#L365-L385)
recognizes `.await` specially; a complete `.if` can leave a missing field
name followed by a separate keyword. Admit that precise suffix recovery
only when the receiver is complete, the dot and adjacent replacement word
match, and the right boundary is proven independently of recovered
keyword ownership. Retain dot-side ancestry alongside the word from the
[existing cursor walk](../crates/kagari-analyzer/src/ide/completion/context.rs#L249-L275).
Require a physical `;` or the owning `}` next across trivia; `x.return`
followed by a newline and `work();` is ambiguous even if the recovered
return contains the call. In `fn f(x: E) { x.match¦ }`, [match recovery](../crates/kagari-syntax/src/parser/grammar/expr.rs#L803-L820)
can consume the outer `}` without a matching `{`. Require independently
established delimiter ownership or decline. Do not legalize reserved field
names in the compiler.

- Require a single physical line through the full word and the caret at
  word end. Use the authored receiver start and physical word end. No
  prefix, fuzzy receiver match, snippet interpolation or additional edit.
- Allow only recovery attributable to the exact suffix. Prove a valid
  operand and its dependencies, not just a [recovered type](../crates/kagari-sema/src/db/body.rs#L211-L215).
  With `fn pred(n: i32) -> bool { true }`, reject `pred(false).if;` even
  if a [signature survives](../crates/kagari-sema/src/typeck/body/calls.rs#L350-L359).
  Do not require a clean function (the suffix itself can fail), or infer
  success from absent diagnostics. Decline on incomplete evidence including
  truncated diagnostics needed for that proof. If necessary start with
  fewer proven operand forms; no speculative second checker.
- Extend agreement with the evidence the operation actually uses.
  Compare source origins and applied types for operands, plus the selected
  iteration interfaces, implementations and item or the enum and variant
  identities as applicable. Identical text and `None` declarations do not
  prove agreement. In `check(source()).if;`, compare the inner `source`
  target too, even when `check` and `bool` agree. Use logical identities
  for non-source targets. Release request scratch after publication.
- Start with a whole statement or a proven unit tail, except for the
  explicit final-return conversion below. Existing continuations,
  assignments, arguments, guards, value tails, hidden trivia
  between receiver and word, `a + b.val` and `!ready.if` are not invitations
  to widen selection. `(a + b).val` and `(!ready).if` select written groups.
  Check the physical left neighbor and outer destination as well: reject
  `if a {} else tick().if;` even if recovery separates the call.
  Do not steal the following statement or its comment. Preserve one existing
  terminator; add one only where the new grammar requires it. Reject
  structurally ambiguous condition heads rather than changing literal parsing.
  A binding condition's RHS is not a statement. Inside its success block use
  actual bindings, not pattern spellings: `if val Token = x` can match a
  constructor without introducing a local. Avoid visible pattern constructors
  in suggested names, including unit structs as well as enum variants.

| Operation | Required positive evidence and first output |
| --- | --- |
| `.if` | Checked `bool`, not divergence or a contextual conversion. Keep a side-effecting condition once. |
| `.val`, `.var` | Independently typed initializer and a fresh simple binding; write a deterministic ordinary name. Reserve it against later reads. This is not extraction from a larger expression. |
| `.return` | Only the direct final statement or tail of a synchronous named function with a matching declared result. No nested branch (`if ready { x.return; } audit();`), closure, async or inferred destination. |
| `.for` | Factor the closed, read-only selection from [iteration checking](../crates/kagari-sema/src/typeck/body/iteration.rs#L15-L45). Require `Iterable`, its iterator and matching item. `Iterator` alone is insufficient. Do not run the mutating checker or assume an existing `for` record. For `v: Vec<i32>`, expand `v.for` directly to `for _ in v { ... }`, never inject `.iter()`. Use `_` rather than `item`, which could be a unit variant. Keep `for_each` independently selectable on `v.iter().for`, including when the client filters the initial dot list. |
| `.match` | Start with a closed enum and `match expr { }`. Leave arm expansion to the existing explicit [missing arms action](../crates/kagari-analyzer/src/ide/code_actions/missing.rs#L206-L273) after reanalysis. Do not invent a diagnostic, silently insert a catch-all or multiply a long qualified path by every variant on discovery. |

For `.for`, the [checked iteration record](../crates/kagari-sema/src/typeck/table.rs)
contains applied interfaces, iterator and item, not implementation IDs. Use
Sema's selection evidence for both steps when comparing owners, including
implementation identities and substitutions from the same selection. Start
with closed concrete types and two static selections only. Defer `Vec<T>`
with open `T` and dynamic dispatch even with known associated types. If the
necessary identity is unavailable, withhold the rewrite. Do not store an IDE
proof on every checked loop. Check `(0i32..4).for` against `(0i32..).for`,
`(..).for` and `('a'..='z').for` with current [Core impls](../library/core/core/ops.kgr).
Only the first qualifies. `0..n.for` must not select the whole range.

#### Explicit match arm completion

**Implemented independently of postfix.** Offer the same explicit,
non-preferred “Add missing match arms with TODOs” action inside
`match x { ¦ }` and at E0301 on `x`. When the caret selects an intact
empty list, do not fall back to an enclosing E0301, even if the selected
list has no safe repair. Keep E0301 on the scrutinee and
retain the [diagnostic route](../crates/kagari-analyzer/src/handlers/code_actions.rs)
for partially covered matches too.

For the caret route, require a cursor inside the exact, intact empty arm
list. Use its checked match and current Sema coverage even when the client
sends no intersecting diagnostic. Do not widen unrelated quick fixes or
select a neighboring match. Both routes share one arm planner, preserve
comments, existing arms, guards and terminators, and issue at most one
versioned action for the same edit. Revalidate the original selection and
semantic evidence on resolve. Withhold on stale or conflicting owners.

For new arms on either route, share the [trait stub's Core function identity
check](../crates/kagari-analyzer/src/ide/placeholder.rs) and account for the
actual lexical scope at the insertion point. Prefer `todo()` when it denotes
Core's function; otherwise use `core::panic::todo()` only if that path is
proven too. If neither spelling is safe, withhold the action. Never call a
user-defined namesake. Budget parser depth for the generated calls. Unlike
`__todo`, these placeholders can compile and fail at runtime if reached;
never apply them automatically. Missing field repairs are unchanged.

### Local refactors must preserve evaluation

[Extract variable](../crates/kagari-analyzer/src/ide/code_actions/local.rs)
requires a nonempty expression selection. [Inline variable](../crates/kagari-analyzer/src/ide/code_actions/local/inline.rs)
accepts a caret on, or an exact selection of, the binding or its only read.
Both require a named function or method's root block and a versioned,
editable open document. They check physical parameter origins, concrete
scalar applications and the first operand path. A request may reuse intrinsic exclusivity for the same
receiver and complete interface application, never across snapshots.

For `fn cost(price: i32, count: i32, fee: i32) -> i32` selecting the
product in `return price * count + fee;` can yield:

```text
val extracted = price * count;
return extracted + fee;
```

The product remains first and occurs once, including checked overflow.
Initially allow only independently fixed primitive computations over
immutable, concretely typed parameters, simple fixed literals and proven
builtin operations. Reject inferred operands dependent on later uses,
interface or callable coercion, implicit conversions, overloaded operations,
statics, captures, projections, Host access, calls, suspension, propagation
and transfers inside the selection. [Annotation independence](../crates/kagari-analyzer/src/ide/annotations.rs#L227-L297)
can accept a call or a static read and is **not** a movement proof.

Require positive Sema evidence per operator, including the selected operation,
concrete inputs and result. [Primitive arithmetic](../crates/kagari-sema/src/typeck/body/operators.rs)
can record a trait call; absence of a call does not prove an intrinsic either.
Use checked selection, not just a possible [intrinsic output](../crates/kagari-types/src/language/operation.rs).
Distinguish `i32` multiplication from user `Mul` and `PartialEq`. Never split
`-128i8` into an independently evaluated positive literal.

- Require a valid selected body. Exclude constant contexts and the entire
  [static initializer region](spec/module-activation.md#local-initializer-comparison-and-body-provenance),
  including nested bodies. Even inserting a local around `1i32 + 2i32`
  changes the frozen recipe. Walk outward from the expression to the
  immediately enclosing statement or block tail. Accept only an explicit
  set of first, unconditional operand edges (parentheses, left operand of
  an eager builtin operation, direct return operand, ordinary simple
  initializer or tail). No intervening branch, loop header, guard, argument,
  place, closure, `async`, short circuit or earlier evaluation. Never move
  `g()` before `h()` in `f(h(), g())`, out of `enabled && g()` or ahead of
  a projected assignment's root/index. [Commit order](spec/value-semantics.md#evaluation-and-assignment)
  includes traps and completed effects, not just the final type. Exclude
  assignment paths, including the RHS of `bag[key()] += n * n`: overflow
  must not move before `key()`.
- Insert at a clean statement boundary inside the same block. Keep original
  bytes, comments, line endings and indentation. If insertion and replacement
  share a start, compose one edit. Reject attached comments or ambiguous
  trivia that cannot stay with their owner. Generate a deterministic valid
  `extracted` or suffixed name absent from visible bindings, module names,
  patterns and all written uses in its visibility region, including nested
  scopes. Avoid visible variants and unit struct constructors:
  [plain `val` resolves constructors before binding](spec/syntax.md#blocks-and-statements).
  A fresh declaration must not capture even an unedited later read,
  including interpolation holes.
- Inline only a simple unannotated immutable `val` with exactly one semantic
  read in the immediately following statement or tail. Apply the same
  operand and independent-type proof in reverse; restore parentheses for
  precedence. Verify all initializer names still denote their original
  bindings. Do not substitute into shorthand, patterns, captures or places.
  Count uses for the entire lifetime, including interpolation and nested
  captures, places and index expressions. A later `|| { bag[i] += 1; }`
  still uses `i` even if the next statement contains its only ordinary read.
  Reject `val x = next(); f(x,x);` and contextual precision such
  `val x = 16777217.0; x == 16777216.0f32` without independent typing
  evidence. This is conservative: both forms inferred `f32` in the probe,
  not an observed rounding change. Never infer safety from count alone.
- Require a real binding, not just a name-shaped pattern. With a visible
  `struct Token;`, `val Token = n;` is an error, not an inline candidate.
  Reject recovery conflicts and replay the binding proof after scope edits.
  In particular, the following valid program changes meaning if an edit
  introduces `use self::api::Token;`:

  ```text
  mod api { pub struct Token; }
  fn pick(t: api::Token) -> api::Token {
      match t { Token => Token, }
  }
  ```

  Without the import the arm binds and returns `t`. With the import it
  matches a constructor and returns a fresh object. Both type-check. Preserve
  the [constructor checks](../crates/kagari-analyzer/src/ide/imports/conflicts.rs)
  on edits to Value scope; do not infer identity from type equality.
- Preserve tokenization at **both** edges of each splice, including the
  join exposed after removing a declaration. `return(a * b);` must become
  `return extracted;`, not `returnextracted;`. Preserve statement ownership
  as well as precedence: in `{ 1i32 } val x = -n; x` deleting the declaration
  can turn the neighbor into `{ 1i32 } - n`. Keep `(-n)` as a distinct tail
  under the [block rule](spec/syntax.md#blocks-and-statements) or decline.
  Test `n = -2147483647`: an unintended subtraction can overflow. Require
  a proven safe boundary before and after the changed statement; a newline
  alone never proves one.
- The [action selectors](../crates/kagari-analyzer/src/handlers/code_actions.rs)
  and [advertised kinds](../crates/kagari-analyzer/src/handlers/lifecycle.rs)
  include `refactor.extract` and `refactor.inline`. Preserve parent, exact and
  unrelated `only` filters. Use a deterministic ordinary name, not snippet
  syntax in a `WorkspaceEdit`. Reuse `EditPlan` with operation-specific
  semantic evidence for intersection and [resolve replay](../crates/kagari-analyzer/src/handlers/code_actions/edits.rs#L180-L255).
  Require one editable open file, `documentChanges` and the captured URI,
  lifetime and version; never fall through to legacy `changes`. Compare
  selection, operation, evidence, owners and actual edits; reject stale or
  altered selectors. Bind replay to the exact captured open URI, not just
  its normalized path, including an equivalent alternate spelling. Test
  same-text version advances and same-version reopen. Do not have the
  server initiate application. Validate owners at publication and again on
  deferred resolve. The [client boundary](#client-evidence-and-limits) also
  applies here: sending a version cannot guarantee a client-side rejection,
  explicit confirmation or an atomic workspace snapshot.

### Extract function is a separate decision

A new function is not a larger `val`. A [named local function](spec/syntax.md#blocks-and-statements)
is visible throughout its block, cannot capture outer locals or generics,
and must take explicit inputs. A new call can add a [cancellation point](spec/execution.md#opt-in-execution-cancellation),
change stack and trap frames and introduce a [published reload key](spec/module-activation.md#L174-L180).
Returning mutated locals as a tuple can delay writes past a trap. Rust
borrowing is not a substitute for Kagari's shared objects or Host loans.

**Default: withhold this action.** If an explicit call-boundary change is
approved, first consider `!ready` → `inverted(ready)` with a block-local
`fn inverted(ready: bool) -> bool { !ready }`. Require a fresh block-wide
name unused even by earlier calls and descendant functions, one total
primitive expression, immutable scalar parameters in first-use order, one
result and verified type spellings. No live-out declarations,
mutations, outer binders, `Self`, Host values, calls, captures or nonlocal
control flow. Prove destination bindings from scope and fresh names; if
any target would require speculative reanalysis to establish, decline.
Independently apply and recheck the output in tests. Do not claim
transparency under cancellation, resource exhaustion or reload.
