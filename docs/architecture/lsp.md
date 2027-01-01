# Language server: editing and replay guide

The [architecture](../architecture.md#language-server-foundation) owns the
server's implementation boundaries. This guide follows one edit from source
capture to application and gives counterexamples for testing it. See also
[formatter preservation](syntax.md#formatting) and the
[tool contract](../spec/toolchain-tools.md#formatting-guarantees-and-writeback).

**In source:** progressive completion and inference recovery, checked
async `.await`, generic signature help (LSP26), the explicit missing-arm
action (part of LSP29), and versioned extract/inline **variable** actions
(LSP30–31). **Blocked:** postfix LSP27, LSP28 and the rest of LSP29.
[Source changes](#9-proposed-expression-editing-and-generic-help) do not
upgrade an installed package or prove host behavior. `¦` marks the caret;
remove it before making a request.

## 1. Workload and boundaries

Use the [multi-package stdio workload](../../benchmarks/frontend.md#lsp-synthetic-multi-package-workspace-over-stdio)
(300k–500k lines, 1,000–3,000 files as design sizes, not input limits).

### Performance Targets (Illustrative Budgets for a 300k LOC Warm Session)

These engineering targets apply after workspace acquisition and initial analysis
have completed. Measure initial indexing and first-open publication separately
at each workload size.
Report disk acquisition, semantic preparation and diagnostic computation
individually. The complete first-open path has no fixed latency threshold.

| Warm operation | Illustrative p95 target |
| --- | --- |
| Apply one `didChange` batch | <5 ms without parsing, checking or disk I/O on the intake path |
| Hover, completion, definition, signature help | <30 ms including waits for shared prerequisites |
| Open diagnostics and lint | <100 ms from ready inputs; last edit to current publication < debounce + 100 ms; zero debounce after save refresh |
| References, workspace symbols | <100 ms with lexical narrowing |

These are budgets, not measurements. Separate queue time, computation and
publication. `--trace` writes to stderr or a file, never protocol stdout.
Correlate generation, root, package, context version and worker queue time;
for `openDiagnostics` also match file, source revision and document version.
Only `ready` counts as current. [Transport](../../crates/kagari-analyzer/src/transport.rs)
defaults to stdio; TCP listen/connect is single-session, loopback only,
not authenticated. Check port-zero reporting on stderr before connecting.

## 2. Editing decisions

Like [rust-analyzer's snapshot model](https://github.com/rust-lang/rust/blob/1.88.0/src/tools/rust-analyzer/crates/rust-analyzer/src/global_state.rs),
Main owns updates and workers read captured views. Unlike a single project
lookup, one physical span can have several package meanings. Analyzer uses
source, package, syntax, HIR, Sema and tooling facts, never Runtime or code
generation. The query library produces candidates and plans; protocol handlers
negotiate rendering. Adapters own pairing, indentation and comment continuation.

```text
UTF-16 batch → physical snapshot → owning package views
  → original cursor/slot + per-owner target, type, visibility and edits
  → intersect choices → negotiate rendering → revalidate → publish
```

The [completion context](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide-completion/src/context.rs)
comparison motivates retaining original syntax during recovery. Never infer
an edit from a label, a clean diagnostic list or coincidence of local IDs.

## 3. Snapshot lifecycle and scheduling

1. [Main](../../crates/kagari-analyzer/src/main_loop.rs) applies a batch once
   using `kagari-source` coordinates, bases and overlays. A discovery worker
   returns path observations, not new file IDs. Compare the root's discovery
   ID, overlays, competing disk observations (even under open buffers) and
   intervening notifications before committing. Retry conflicts. Failure
   retains committed inputs but cannot answer the failed refresh from them.
   Retain failed observations for routing repairs, not semantic use.
2. Interactive edits inspect the final overlay against committed inputs.
   Reuse topology only if package discovery agrees on logical parent paths,
   order, multiplicity, nested modules, controls, recovery and limits.
   Moving `mod child;` between inline parents changes the directory. On
   refresh reread disk and resolve children including ambiguity; outline reuse
   needs identical bytes, not a timestamp or length. Silent disk edits can
   wait until a notification or save. This is not a CLI writeback rule.
3. [Contexts](../../crates/kagari-analyzer/src/main_loop/contexts.rs) distinguish
   rootless, loose and package selections. Changing `lib` can invalidate both
   `lib` and `app` while `tool` survives. Rebinding an alias can change the
   answer without changing the buffer. Cancel replaced preparation. Only
   ready `ProjectView`s enter a published world; recovery diagnostics are
   not semantic views. Text and syntax requests need not wait for them.
4. [Requests](../../crates/kagari-analyzer/src/main_loop/requests.rs) wait in
   Main, not on interactive workers. Pin the required discovery IDs, source
   and context versions. An active ID has a serial and cancellation token;
   late workers cannot answer a reused ID. Release failed or cancelled
   preparation claims so surviving callers can retry. See [ordering controls](#ordering-controls).
5. Debounce open diagnostics separately, focus first, lint the same view.
   Background workspace checks run on save, manifest/lock refresh or
   `kagari/runCheck`, not every edit. Two saves of one revision are distinct
   runs. Honor `--max-check-threads`; stale workers release capacity but
   cannot contribute results. Unaffected owners can still publish.

For a fixed verdict send `kagari/checkRoot` with a `TextDocumentIdentifier`
for the unique owning root. Only a current `{uri, revision, generation,
errors}` with zero errors certifies that semantic scope, including uncalled
bodies and errors without locations. It says nothing about lint, exports,
MIR or packaging. Dependency edits invalidate the answer even for a closed
root. A null reply, failed request or empty publication is not a verdict.

## 4. Publication and edit lifetime

[Diagnostic contributions](../../crates/kagari-analyzer/src/diagnostics.rs)
are keyed by file, producer and context. Check run and context before
admission and again before publication. An empty Sema, lint, workspace or
external result replaces only its own contribution. Match source revision
and open client version; closed files have no client version. Require a
[receipt](../../crates/kagari-analyzer/src/check_runner/external.rs) for the
whole external input including dependencies. Without one, report command
status only. Sort by range, source, code and message and remove identical
records only; tags and related locations can distinguish them.

### Edit invalidation and outgoing clears

Evict stale facts immediately. On direct `didChange` only, defer an outgoing
empty notification for the focused file while replacement is possible:
40 ms from **first** invalidation, never extended by typing. Retain the file
ID and deadline, not the previous payload. A nonempty merge goes out at once;
a clean answer requires current open Sema and enabled lint from every owner.
End the wait on full discovery, ownership/dependency changes, focus change,
save, lint disable or close. Recompute the live merge on expiry or failure
without a successor. Record a transient clear separately from completion.

A `Changed` echo of a save requires comparing entry identity, bytes and
overlay binding on a worker against the relevant save capture. Gate affected
answers while uncertain. Equality can release existing contributions;
real changes or failed inspection invalidate stale ones. Never use this
shortcut for external receipts.

### Compiler evidence and document versions

Map [detached diagnostics](../spec/error-reporting.md#source-tool-diagnostics)
to UTF-16 on each location's physical revision, including inline modules.
Require a real primary site; keep notes and unavailable secondary explanations
readable. Valid secondary sites become related information. Tag only unused
bindings/parameters as `Unnecessary` when negotiated, not matching external
codes. Report the name, not the initializer.

Check selected diagnostics, editability and alternative groups across owners
before deduplication. Compiler fixes need `documentChanges` and known open
versions for every target. One stale, overlapping or invalid edit withholds
the group. `MaybeIncorrect` is never preferred. With deferred edits replay
the exact issued operation, selector and evidence on resolve; reject altered
or stale data. Keep a read-only hint when only its insertion disagrees.
A suggested annotation must name the checked type: `Item` can denote a trait
where `m::Item` denotes a struct. An E0217 repair cannot blindly turn a
captured `val` into shared mutable storage. Field repairs can leave a free
`__todo`; [arm repairs](#explicit-match-arm-completion) use checked calls.

Capture open URI, lifetime and client version for edits. Check actual owners
and revisions at publication, document epoch for formatting and generation
for workspace edits. A same-text change can advance the client version.
For rename with `documentChanges`, retain captured versions (`null` when
closed); refuse legacy `changes` on mismatch. Never carry an edit through
close/reopen, even with identical bytes and version. A sent version is not
a [client-side commit guarantee](#postfix-delivery-decision).

## 5. Search, rename and completion

### Rename admission

The [lexical index](../../crates/kagari-analyzer/src/lexical_index.rs) narrows
work, not authority. For workspace symbols match a qualifier against the
path suffix and fuzzy-match only the last component. Rank project and loose
sites before external dependencies and libraries. Deduplicate physical sites;
the picker's display limit is not a reference-search limit.

For references, include transitive alias spellings and every visible consumer:
a local's body including closures, a private module item's descendants,
the parent's entire subtree for `pub(super)`, the package for `pub(crate)`
and all consumers for `pub`. If coverage is incomplete, scan that scope.
Include inline modules and compare checked identities in each projection.
A reference need not be a call (`val cb = target`); `f(value)` can dispatch
`Fn::call` without a `call` token. Use Sema's call edges for hierarchy.

- Renaming `calculate` updates the target in `use math::calculate as damage`
  but not `damage()`; renaming the alias does the opposite. Verify same-parent
  module file renames across `mod`, import, type and expression paths. Do not
  partially rewrite cross-parent moves.
- [Check admission](../../crates/kagari-analyzer/src/ide/references/edit/imports.rs)
  in both namespaces through actual glob routes, including downstream scopes
  that spell neither old nor new name. Compare generic receivers and bare
  binders separately from qualified paths. Preserve both range endpoints,
  all OR-pattern declarations and their shared binding. Refuse collisions,
  ambiguous shorthand and conflicting owners. A newly visible variant can
  silently turn a binding into a constructor test.
- Decline trait constants and associated types. For an inherent constant,
  search **the new name too**, including consumers with no edits. Check
  potential trait reads before filtering on old visibility. An explicit
  qualification or disjoint receiver can survive; unresolved overlap cannot
  authorize the edit. See [F1](#f1-untouched-consumer).

### Completion and resolve

Determine insertion versus replacement, slot and continuation on the original
text. Keep the first item independently usable: non-overlapping imports go in
`additionalTextEdits`, qualification in the primary edit. A named `use` can
bring both Type and Value into scope, including through `super::*`. Check both
and downstream captures. A conflict calls for qualification or refusal.

Agree on origin, applied target, replacement, call form and import effect
before display limits. Parameter-name disagreement can use anonymous stops;
semantic disagreement cannot degrade to plain text. Order import routes by
rank and stable ties, then enrich until the first eligible overflow item.
Rejected candidates do not consume slots. Refresh short prefixes; a client
can filter locally without sending a new request. Resolve documentation only:
validate the issued item stamp including label, origin, edits, presentation,
position, revision and owners. A failed resolve cannot retract the initial edit.

#### Progressive editing

An initializer can start with a value or a type qualifier. Check the suffix
before choosing the edit: `Ha¦` can import `HashMap`, `Hash¦::new()` needs a
head supporting `new`, and `HashMap::ne¦` edits the member plus the import,
not both path segments. Use the same binding, access, arity and participation
checks for import actions. A following statement absorbed by parser recovery
does not own the new call's parentheses. Real continuations still do.

For a first `Token::ma¦` in a package, [import safety](../../crates/kagari-analyzer/src/ide/imports/effects.rs)
protects other uses, not the exact unbound path being repaired. A receiver
with no selected call or field and no known type may depend directly on that
path or its unannotated `val` result. Unrelated unresolved calls still block
conflicting imports. After route checks, completion and fixes may consult the
canonical owner's checked implementation scope if it has not yet joined the
caller's scope. Keep visibility relative to the caller. Reject refuted closed
alias bounds and scalar constants in call position. Never use unrestricted
project membership as evidence of applicability.

For `val m = HashMap::new(); m.¦`, the receiver's declaration is known even
when neither argument is. [Member lookup](../../crates/kagari-sema/src/typeck/members.rs)
uses rigid owner parameters and their declared requirements for discovery.
Check known arguments, retain competing specializations and in-scope traits
that could become applicable, then restore the actual partial arguments for
display. Unknowns cannot establish an extra bound, authorize an import or
prove a match to an expected type. Never select `Vec<_>.sort` by assuming
`Ord`. Unknown receivers have no such surface.

[Body checking](../../crates/kagari-sema/src/typeck/body/methods.rs) checks
independent argument and arity errors even when lookup is deferred. A unique
applicable declaration on a recovered receiver can supply a partial signature
in the [existing call slot](../../crates/kagari-sema/src/typeck/table.rs), instead
of a selected call. This retains explicit or inferred method arguments and
tracks definition dependencies in that body revision. Only signature help
reads that template. It cannot supply dispatch, argument ranking, navigation,
persistent compiler facts or executable code. `m.insert(1, ¦)` shows
`key: i32, value: V`; the local shows `HashMap<i32, _>`. Hide inaccessible
components and avoid conflating unrelated same-spelled binders. Restoring
or deleting a constraint uses the new revision's facts, never prior labels.

[Body-local bound reporting](../../crates/kagari-sema/src/typeck/body/bounds.rs)
tracks failed applications by the declared parameter and predicate before
substitution. Forward failures only on established annotation, result and
binding edges. For `val m: HashMap<f32, _> = HashMap::new(); m.¦`, report
`Eq` and `Hash` once each at the annotation. Different bindings or independent
argument predicates still fail separately. All proofs still run; neither
LSP message deduplication nor diagnostic state supplies type evidence.

#### Navigation and trait fixes

[Go to Definition](../../crates/kagari-analyzer/src/snapshot.rs) on `mod node;`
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

### 5.8 Built-in Standard Library Sources & Optional Host Declaration Export

The [group inventory](../../library/std-profile/src/lib.rs) supplies editor
defaults without a Runtime dependency. Outside a standalone publication,
an absent profile selects all authored groups, not the SDK feature default.
`modules = []` leaves Core and Alloc; `["json"]` includes Collections but
not Math or Log. Preserve explicit
bindings and provider scopes. [Host export](../spec/packages.md#editor-declaration-exports)
is an optional input, not installation authority. Capture the profile on both
sides of the tree scan and verify the publication digest separately from Host
evidence. Watch failed inputs too. A malformed refresh must not widen access.

[Library navigation](../../crates/kagari-analyzer/src/library.rs) maps an
embedded identity and exact content (including prelude variant) to a lazy,
read-only file URI outside the workspace. Repair a damaged cache entry;
never treat the copy as authority. Reopen against the original ID and view,
even after closing the caller. Refuse edits, formatting, discovery and save
checks on the copy. References can still find uses in editable files. Old
cache entries are disposable but not automatically pruned. Contrast ordinary
editable manifest-exported Host files; editing their overlay does not install code.

#### Standalone Host discovery

[Standalone editor publications](../spec/packages.md#standalone-editor-publications)
use one [scanner](../../crates/kagari-analyzer/src/workspace/standalone.rs)
for synchronous workspaces and discovery workers. Unfoldered parents own
cancellable discovery and watch lifetimes, not package acquisition, formatting
options or external checks. Snapshots select a physical publication within
that lifetime. Two copies of `app::Buffer` can share a package spelling but
not a binding or semantic cache. Commit neutral physical bases before
projecting only the selected provider modules and consumer scopes.

Record missing candidates and failures as repair routes. A failed projection
publishes a stamped error on its open consumers without a ready semantic
view. Reacquire on save, explicit refresh, watcher handoff or a relevant
notification. A text-only edit reuses established selection facts; a profile
change can replace the semantic version without a client edit. Reject old
workers and requests using the same discovery and context checks as packages.

## 6. From keystroke to saved text

For `items.` inside `total`, apply the UTF-16 batch once. Save the exact
receiver binding and competing owners. Request completion before diagnostics
settle, accept `len()` without resolve and follow the inserted call. Save,
echo the watched change and compare the final definition and diagnostics
with a fresh open. Repeat with a dependency changing mid-request: a stale
answer must not replace the new one. This separates query correctness,
publication order and the client's eventual write.

## 7. Testing and verification

Choose the smallest layer that can observe the failure. Keep separate
oracles for the meaning of an edit, its protocol representation and the
text the user ends up with. Follow the [fixture rules](../testing.md).

| Boundary | Evidence |
| --- | --- |
| [Query library](../../crates/kagari-analyzer/src/ide.rs) and semantic owners | Use recovered text and precise cursor positions. Assert ranking, checked identity, source ranges and edits. Apply a fix and query both the repaired site and an unrelated control. A clean diagnostic list alone cannot rule out silent capture. |
| [In-memory LSP](../../crates/kagari-analyzer/src/tests/harness.rs) | Exercise the production loop with negotiated features, versioned edits, UTF-16 positions, changed owners, stale or altered resolve data, cancellation and publication order. |
| [Real process](../../benchmarks/frontend.md) | Check framing, clean stdout, file watching, external tools, cold discovery and warm costs. Confirm the returned identity and the current analysis on both broken and repaired versions. |
| [Zed](../../editors/zed/README.md#isolated-native-editor-smoke) and [VS Code](../../editors/tests/vscode-host/README.md) | Use isolated profiles. Verify launch, filtering, cursor movement, tab stops, pairing, undo and saved text. A correct wire response can still leave the wrong edit in the host. |

### Editing sequences

Default to zero editor launches. Use query tests, the in-memory protocol
harness and host-free adapter tests. Only the lead may use the [host exception](../implementation-roadmap.md#reproduce-and-challenge-findings)
for an unresolved client question: one bounded isolated session per necessary
editor across the review, Zed first if either suffices. No installation changes,
global input, user sessions or retries. Verify starting text and caret; stop on
unexpected input or timeout. Distinguish commands from physical keys.

**Historical Windows seeds** (Zed 1.33.0 and VS Code 1.151.1, package with
the sibling `fn` change): `val` worked in an empty body but inserted only
`val` before another binding. `fo` before `work();` gave only `for`. `Op`
in a field inserted bare `Option`. In VS Code accepting `Ve` and typing
`i32` yielded `Veci32`; handwritten `Vec<i32>` cleared the error. Challenge
the separate unshipped next-line heuristic with `if async { true }.await {}`
inside an async function. Do not attribute that draft to the package.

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
   separators and the following field. These probes check client composition, not
   just the server's snippet text.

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

### Evidence boundary

**Historical failures, not current capability claims.** A–H and I used
different server bytes. Keep the two baselines separate from the source
controls and from any later package or GUI run.

- Windows x64, Kagari checkout `2e89dc209` with local completion context,
  templates, tests and documentation changes. The installed Zed analyzer,
  Zed ZIP, VSIX and platform release executable matched SHA-256
  `52093b17d117cf101ebdcec5ffcecee1d41cd1c1adffacee26a832b86bf14f63`.
  This is the sampled package, not a clean build of HEAD. It contains the
  sibling `fn` change. The ordinary release artifact (`e4a5e5189b0a`) lacks
  it; debug (`1b8f2176cc0c`) includes an unshipped keyword heuristic.
  All A–G sections have package evidence. B was discovered on the older
  binary and all three cases were replayed on the package.
- Real stdio, UTF-16, default callable settings and snippet support unless
  noted. Single-file examples use independent documents; package examples
  specify their dependencies. Test the initial item without requiring resolve.
  A1, B1–B3, C1–C3, D1, E1–E2, F1 and G1 had a second reviewer replay the
  relevant result. H used host-free adapter checks; H2–H3 also had independent
  native parser/query replays. No editor was launched for that review.

For comparisons pin source and local changes separately from the executable.
The [rust-analyzer reference](https://github.com/rust-lang/rust-analyzer/tree/7a25ec2e3a7927483fe7a61937c6dbc4c47ed87c/crates)
is source evidence unless a run is specified. Compare like gestures, not
language-specific features. For example, its marker reparse differs from
Kagari's retained recovery tree; a single generic stop differs from one per
required parameter. Neither proves physical Tab behavior.

For every replay record server hash, client revision or harness, root graph,
capabilities, trigger, URI, open lifetime, document version and selected
identity. Positions are zero-based UTF-16, end exclusive. Apply the **initial**
primary and additional edits to the same original bytes before resolve, fill
stops and check the resulting file. Query definition, signature, hover,
checked value and unaffected neighbors as relevant; compare with hand-written
source and a fresh open. For refusals assert no partial edit. Compare snippet
and plain clients and disagreeing owners. The following witnesses summarize
what failed and which independent control distinguishes it.

### F1: untouched consumer

In `m.kgr` declare `pub trait Limit { const MAX: i32 = 9; }`, `pub struct H {}`,
`impl Limit for H {}` and `impl H { pub const BASE: i32 = 1; }`. In a separate
root import `H` and `Limit` and read `H::MAX`. Renaming `BASE` to `MAX`
changed **only** the producer but silently retargeted the consumer from 9
to 1. Both files checked. Verify identity or refusal; `ALT` and an explicitly
qualified `<H as Limit>::MAX` preserve 9. Include a private collision.

### G: identity, recovery and save order

- **G1.** On Windows first prove manifest `root.kgr` and disk `Root.kgr`
  name one file. Disk line 0 is `pub fn answer() -> i32 { 42 }`. Open the
  actual spelling unsaved at version 7, insert `pub fn helper() -> i32 { 7 }`
  above it and change `answer` to return `bool`. In `app`, `lib::answer()`
  still showed `i32`; rename addressed `0:7–0:13` (now `helper`), not
  `1:7–1:13`. Matching manifest case restored `bool` and the correct range.
  The old unversioned response was not an observed disk write. Require worker
  proof along approved parent and leaf entries, not case folding. Check hover,
  definition, check and rename together; keep distinct files distinct.
- **G2.** Open `app` depending on sibling `../lib` with `[package` in the
  latter manifest. Repair it and notify `Changed`. `lib` recovered but `app`
  retained `-32803` on definition and root check until save or fresh open.
  Test without touching `app`; contrast breaking a previously valid graph.
- **G3.** Open only `lib`, change `answer` from `i32` to `bool`, save and
  await workspace completion. Closed `app` expects `i32`. Echo identical
  bytes through `Changed`: E0229 cleared without replacement in the sample,
  despite a fresh root error. Reverse notification order and hold the save
  capture separately. Check settled publication, not the first empty reply.

### A–D: completion witnesses

| Case | Input and distinguishing check |
| --- | --- |
| A1 | Accept `return` at `¦inc(1)` vs `¦ inc(1)`. The former lost `inc`, producing `return(1)`. `pub` before `¦fn next()` consumed `fn`. Preserve the right token and separator; replace an actual typed prefix. |
| A2–A3 | `if true { 1 } el¦ /* keep */ else { 2 }` duplicated `else`; contrast `/* keep */ { 2 }`. In `val Some(x) = next(1 ¦;` an outer `else` leaked into an unfinished call. Compare `next(1 ¦);` and `next(1) ¦;`. |
| B1 | Shorthand in `S { be¦ beta: true }` duplicated `beta` (E0222). Compare `be¦, beta: true` and `be¦` alone; repeat on a named variant. |
| B2 | With `trait Read { type Item; }`, `T::It¦` worked in a bounded function but not a `struct S<T: Read>` field or alias. Include `<T as Read>::It¦` and an unbounded negative. |
| B3 | For `Pair(bool, i32, Option<i32>)`, `Pair(.., ¦)` lost `Some`/`None` unlike `Pair(.., So¦)` and `Pair(_, _, ¦)`. Project the suffix from the end. |
| C1 | Give `S` a field `run: fn()` and method `run(self)`. Both choices at `s.ru¦()` navigated to the method without error. Even `(s.run)()` did not distinguish them. Remove the impl, then try a trait method. Suppress an unrepresentable field choice. |
| C2–C3 | `take<F: Fn()>(cb:F)` turned `take(wo¦)` into `take(work())` (E0225) instead of passing `work`. For `cb: fn()` and `S::make() -> fn()`, `take(S::ma¦)` omitted required parentheses (E0205). Compare existing `ma¦()`, a trait factory and a direct callback. |
| D1 | Dependency alias `api` exports `fetch() -> i32`; local `mod api` exports `fetch() -> bool`. `use api::fe¦;` showed `bool` but imported `i32`. Compare `self::api`, rename local `fetch` to `feature`, then share the file across roots with different dependencies. Check import and call targets. |
| D2–D3 | A public `struct Token {}` beside private `fn Token()` made `use crate::data::To¦;` fail E0103. Make both public: `val t = To¦ {};` could become `Token() {}` (E0058). Remove the function and compare the literal head with `To¦()`. |

### E–F: navigation and repairs

- **E1.** Definition on `[1, 2].iter().map(|x| x + 1).next()` went to the
  trait despite a concrete `MapIterator`. Preserve the contract on generic
  `I: Iterator`, but verify the implementation for concrete dispatch.
- **E2–E3.** For `Boxed<T> { val item: T }` applied to `Counter`, pattern
  `Boxed { it¦em: x }` had references but no navigation. Constructor hover
  showed `Boxed<Counter>` instead of `Counter`. Compare declaration, type
  definition, hierarchy, highlights, `x` and `b.item`, including a Host type.
- **F2–F3.** Implement `api::Read` requiring `read(self) -> String` beside
  a local `struct String {}`. E0228 generated the wrong type (`expected
  String, found String`); qualify `std::string::String` or decline. A missing
  trait constant alone (E0209) lacked an action although adding a required
  method generated both. Distinguish an absent member from an invalid one.

### H: host-free adapter controls

1. **H1.** In the packaged VS Code JS client set `completion.callableSnippets=none`
   and `checkOnSave.mode=off`. Use an in-memory connection, unexpected close,
   automatic restart and live update. The second connection lacked the first
   configuration notification and initialization options. Verify both starts;
   a GUI reset was not observed.
2. **H2.** Append `fn next() {}` on a new line after `fn consume(f: fn(i32)) { f(42); }`.
   Native Tree-sitter plus Zed queries lost **both** function nodes; explicit
   `-> ()` restored them. Check captures, indentation and brackets.
3. **H3.** Append the same neighbor to `fn f(x: i32) { val s = "hello {x} world!"; val n = 1; }`.
   Delete only the interpolation `}`. Despite the closing quote, `val n`
   became string text and `next` lost its capture. Compare fresh, incremental
   and restored parses. TextMate preserved neighbors in both cases. Native
   queries are not evidence for the WASM host.

### Progressive editing follow-up

**I1–I4 baseline.** Windows x64, installed Zed and VS Code analyzer SHA-256
`b10c1f8bbe6f5160b7957344776e8f63b1bff60473171e4ac1100a0ebe6784b2`
versus debug `20880c25…` with a local dot fix. Source review at `9f9559c18`
plus local changes, not a clean rebuild. Use real stdio, one loose file per
server, default callable snippets, explicit requests and `:`/`.` triggers.
Keep one URI, advancing versions by incremental UTF-16 insertion, replacement
and deletion. Capture the corresponding publications. The two servers agreed
on requested features across 77 states; three initial diagnostic publications
differed. Thirteen focused states agreed after allowing 320 ms for subsequent
messages. Use publication gates in tests, **not** that delay as a guarantee.

### I1 — From an empty initializer to a constructor

Start without imports in `fn main() { val m = ¦; m.insert(1, 2); }`.
Type through `HashMap::new`, requesting completion at each prefix.

- No `HashMap` at `H`, `Ha`, `Has` or the full name. `Has` already returns
  a complete list. `HashMap::¦` and `HashMap::ne¦` both return zero items
  even on a fresh request. In contrast `val m: Has¦ = HashMap::new();`
  offers `HashMap<$1, $2>$0` with `use std::collections::HashMap;`.
  Applying both edits and filling `i32, bool` gives the expected local
  type and no errors. `Vec` is a weak import control: it is in the prelude.
- Add `mod api { pub fn HashMap() {} }`. At `Hash¦::new()` the server
  offers the function with `use crate::api::HashMap;`. Accepting leaves
  E0101 on `HashMap::new`. A qualifier needs a target that supports the
  suffix; `fetch¦::<i32>()` still needs the callable, not a type.
- The baseline import action existed for `fn f(x: HashMap) {}` but not
  `fn f(x: HashMap<i32, i32>) {}` or `HashMap::new()`. Distinguish an
  unresolved head from a missing or inaccessible member of a resolved type.

### I2 — Apply the first path item, not only the refreshed item

With the standard import, compare `val m = HashMap::¦` and `::n¦` before
`m.insert(1, 2);` on the next line, without a terminator at the cursor.
Both lists are complete. The first `new` inserts only `new`, the second
`new()$0`. Type `;` after acceptance: the first fails E0205, the second
checks. The local `for_each` fix covers a field, not this path. Preserve
`m::¦n::f()`, existing arguments and comments. A newline is not proof.

`HashMap<i32, bool>::n¦;` offered `new()` but failed E0205. Contrast
`HashMap::n¦::<i32, bool>();`, inserting only `new`. Keep explicit enum
constructors distinct. Check that labels use binder names, not `#0, #1`.

### I3 — Find the method needed to infer the type

Import `HashMap`, write `val m = HashMap::new();` and edit the next line.

| Current text | Wire observation |
| --- | --- |
| `m.¦` or `m.ins¦` | Zero candidates; hover just `m`; E0224 for `K` and `V`. |
| `m.get(1); m.¦` | Only `V` remains uninferred; still zero methods. |
| `m.get(1); m.insert(¦);` | Signature already knows `key: i32, value: V`. |
| `m.insert(1, true); m.¦` | 15 candidates; `get` returns `Option<bool>`. |
| Replace `true` with `2`, then remove the insertion | `Option<i32>` then zero candidates again. No stale specialization observed. |

`Vec::new()` and `Ok(7)` also have empty dot lists. For a user type,
declare `Cell<T>` with `data: T`, `flag: bool`, `read(self) -> T` and
`ready(self) -> bool`. Let `wrap<T>(x: T) -> Cell<T>` construct both fields.
After `val m = wrap(); m.¦` both fields survive, including `flag: bool`, but
neither method does. Add `1` to `wrap`: both methods return to the list;
delete it and they disappear. Keep the missing-argument error. `missing.¦`
has no known owner and is a negative control.

For `pair<A,B>(a:A,b:B) -> (A,B)`, `pair(1, ¦)` showed `a: i32, b: B`
but returned `(A, B)` and hover lost the partial type. Compare known
components individually. The Rust 1.101.0 (`4fe83d837`) control with local
sources and `HashMap::new(); m.¦` showed unknown arguments and discoverable
methods, not proof that every conditional method applies.

### I4 — Diagnose the missing input, not its consequences

Use `fn visit(z: bool) {}` and change the argument of `Vec::[1].iter().map()`
from absent to `|n| true`, then `|n| n`, then absent again. For each suffix:

- `.¦` has no candidates without the callback, yet manually written
  `.count(¦)` still has `fn count() -> u64`. Both complete callbacks give
  `next` with the corresponding `Option<bool>` or `Option<i32>` result.
- `.next().is_some()` adds E0101 only with the callback missing. Compare
  `.next().typo()` which fails throughout. `.for_each(visit)` adds E0204
  for the missing callback and the `i32` case, not the `bool` case. Only
  the `i32` mismatch is established. `.take(false)` must fail in all states.
- Independently, `Vec::[HashMap::new()]` reports E0225 for `_` against `Eq`
  and `Hash`. `new::<i32, bool>()` clears the errors; `new::<f32, bool>()`
  genuinely violates both bounds. `Ok(7).err().is_some()` gives a known
  `bool` but three E0224 reports across the chain. Check the origin of the
  missing argument before treating downstream errors as independent.

Unknown projections prove neither match nor conflict. Preserve established
errors, and never use recovered facts to authorize code generation.

#### Source controls after repair

In a separate rebuilt debug server, `Ha` and `HashMap::ne` both supplied the import.
`m.` had 13 candidates including `insert`, `get` and `len` before either
argument was known. `insert(1, ¦)` selected slot 1 and retained `value: V`;
adding `true` gave `Option<bool>` for `get`. Deleting the constraint restored
`HashMap<_, _>`. The replay recorded 75 debug states versus 77 baseline states:
the two invalid applied-owner completions no longer had edits to apply.
Counts describe this sample, not an acceptance threshold.

A follow-up [multi-package control](../../crates/kagari-analyzer/src/ide/completion/tests/qualifiers.rs)
starts with a declared dependency outside the caller's active implementation
scope. Apply `Token::ma¦` and its import, then check `t.read()` and the
actual method definition. A conflicting call on another receiver must still
block the edit. In the loose-file stdio replay, `HashMap<f32, _>` followed
by `m.` reported E0225 once per violated bound rather than four times each.
The uninferred value argument and missing member remain independent errors.

## 9. Proposed expression editing and generic help

Only postfix and broader extraction remain proposals here. On the `b10c1f8b…`
package, `Result<¦>`, `Pair<i32, ¦>` and `pair::<i32, ¦>(1,true)` returned
no signature; `pair::<i32,bool>(1,¦true)` selected value argument 1. Local
extract/inline were absent while annotation worked. Empty-match repair
left unresolved `__todo` diagnostics. These are historical comparisons,
not the following source behavior.

### Generic signatures are read-only

[Select](../../crates/kagari-analyzer/src/ide/signature/syntax.rs) the innermost
active list and physical slot, not a filtered argument index. Compare
`Result<, ¦bool>`, `Result<i32 ¦bool>` and a missing close. A missing slot is
not `_`. Follow `pair::<Result<i32, ¦>, bool>` into a call, switching from
inner binders to outer binders to value parameters. Preserve the declared
order through reordered aliases, split Type/Value imports and constructors.
Do not treat comparisons as lists, leak outer help into unresolved inner
lists or select excess slots. Withhold from the first associated binding;
resolved nested lists still have their own slots. The [generic projection](../../crates/kagari-analyzer/src/ide/signature/generic.rs)
uses agreed declaration evidence and names, not guessed substitutions.
Check `<`, `(` and `,` triggers, explicit requests, UTF-16 label offsets vs
substrings and dependency-only invalidation.

#### Explicit match arm completion

**Implemented independently of postfix.** Offer the same explicit,
non-preferred “Add missing match arms with TODOs” action inside
`match x { ¦ }` and at E0301 on `x`. When the caret selects an intact
empty list, do not fall back to an enclosing E0301, even if the selected
list has no safe repair. Keep E0301 on the scrutinee and
retain the [diagnostic route](../../crates/kagari-analyzer/src/handlers/code_actions.rs)
for partially covered matches too.

For the caret route, require a cursor inside the exact, intact empty arm
list. Use its checked match and current Sema coverage even when the client
sends no intersecting diagnostic. Do not widen unrelated quick fixes or
select a neighboring match. Both routes share one arm planner, preserve
comments, existing arms, guards and terminators, and issue at most one
versioned action for the same edit. Revalidate the original selection and
semantic evidence on resolve. Withhold on stale or conflicting owners.

For new arms on either route, share the [trait stub's Core function identity
check](../../crates/kagari-analyzer/src/ide/placeholder.rs) and account for the
actual lexical scope at the insertion point. Prefer `todo()` when it denotes
Core's function; otherwise use `core::panic::todo()` only if that path is
proven too. If neither spelling is safe, withhold the action. Never call a
user-defined namesake. Budget parser depth for the generated calls. Unlike
`__todo`, these placeholders can compile and fail at runtime if reached;
never apply them automatically. Missing field repairs are unchanged.

### Local refactors must preserve evaluation

[Extract](../../crates/kagari-analyzer/src/ide/code_actions/local.rs) an exact
nonempty expression or [inline](../../crates/kagari-analyzer/src/ide/code_actions/local/inline.rs)
a simple unannotated immutable local at its binding or only resolved read in
the next statement or tail. Require a valid named function/method root block,
independent concrete scalar typing and an unconditional first operand path.
Prove builtin selection per operation, not just result type. Exclude statics
and initializer regions, captures, places, later arguments, short circuits,
context-dependent literals and user overloads. Count uses in interpolation,
closures and index expressions. Never move overflow before `key()` in
`bag[key()] += n * n`. Preserve full literals including `-128i8`.

In `return price * count + fee;` extract the product, then inline it.
Compare the actual edits with the original: `(6,7,0)` returns 42;
`(2147483647,2,1)` traps after only the print **before** the computation
under checked arithmetic. Verify fresh spelling against later uses and unit
constructors. Preserve precedence, trivia, CRLF and token boundaries at both
joins. `return(a*b)` must not become `returnextracted`. In `{ 1i32 } val x = -n; x`,
unparenthesized substitution silently changed `Neg::neg` to `Sub::sub`.
Keep `(-n)` separate; test `-2147483647` and `i32::MIN`.

Require one editable open file and `documentChanges`. Exercise parent, exact
and unrelated `only` filters, altered URI (even an equivalent path), stale
owners, same-text version advances and reopen. Compare selectors, evidence
and edits on deferred resolve. No legacy fallback or server-side application.

### Extract function is a separate decision

A new function is not a larger `val`. A [named local function](../spec/syntax.md#blocks-and-statements)
is visible throughout its block, cannot capture outer locals or generics,
and must take explicit inputs. A new call can add a [cancellation point](../spec/execution.md#opt-in-execution-cancellation),
change stack and trap frames and introduce a [published reload key](../spec/module-activation.md).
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

### Postfix delivery decision

**Paused.** Keep ordinary member ranking, prefix templates and checked `.await`.
Neither completion shape nor a common deferred action meets the two-editor
gate. A separately authorized VS Code-only `.if` experiment is an option,
not permission to ship or to weaken the Zed path.

#### Client gate replay

Use the `b10c1f8b…` baseline for ordinary completions and distinguish the
unshipped `.if` prototype from synthetic split edits. These are pinned
client-code and converter controls, not physical typing observations.

- **Wide edit.** At `fn f(ready: bool) { ready.if¦; }` replace `ready.if`
  with `if ready {\n    $0\n}`, `filterText: ready.if`, `isIncomplete: true`.
  Type `x`, **hold the retrigger response**, then accept the retained item.
  [VS Code 1.151.1](https://github.com/microsoft/vscode/blob/5333c1dd678257d8b3d71cbd683e0923ad2d3d0d/src/vs/editor/contrib/suggest/browser/suggestController.ts#L573-L589)
  overwrote `ready.ifx`. With competing `ifx()`, the wide edit for `x.if`
  scored 27 against 10. An empty list supplied no incomplete provider to
  retrigger. With receiver `ifx`, [Zed 1.33.0](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/editor/src/code_context_menus.rs#L1390-L1430)
  still matched `ifx` inside `ifx.if` after local filtering; the projected
  replacement consumed `ifx.ifx`. Neither refresh nor failed resolve revokes
  an item already delivered.
- **Split edit.** Repeat the same A/B replay with a short lookup, word
  replacement and `additionalTextEdits` deleting through the dot. Compare
  the first filtered item before holding refresh. At `.i` vs `i()`, VS Code
  changed from `if` to `i`; Zed kept `i`. At `.for` vs `for_each`, Zed
  changed from `for_each` to `for`; VS Code kept `for`. Short lookup stopped
  Zed matching inside the receiver after filtering but not before it. VS Code
  still deleted `v.iter().` and replaced `for_` with the loop, and still lost
  the `x` in `ready.ifx`. No partial host write was observed; Zed projections
  assume both edits land. This was not a rust-analyzer session.
- **Deferred action.** With no diagnostics at one point, VS Code Quick Fix
  and unfiltered `editor.action.codeAction` (`never`, `first`, `ifSingle`)
  converted to the same `{"diagnostics":[],"triggerKind":1}` without `only`.
  [Prefetch and automatic choice](#why-the-common-action-fails) undermine
  confirmation even before the write race.

Keep three independent gates:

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

#### Client evidence and limits

- **Zed 1.33.0.** The [extension surface](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/extension_api/src/extension_api.rs)
  has no completion-commit veto in the [adapter](../../editors/zed/Cargo.toml). The client can [prefetch actions](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/editor/src/code_actions.rs)
  on selection changes and [resolve on confirmation](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/project/src/lsp_store.rs).
  [Range translation](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/project/src/lsp_store.rs)
  can map a historical snapshot into live anchors before an asynchronous
  [write](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/project/src/lsp_store.rs).
  [Registration starts at zero](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/project/src/lsp_store.rs);
  [version lookup](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/project/src/lsp_store.rs)
  cannot distinguish a reopened buffer's zero from its previous lifetime.
  Check [batch paths](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/project/src/lsp_store.rs)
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
edit and documentChanges](../../crates/kagari-analyzer/src/handlers/lifecycle.rs).
Neither an initial edit nor a command would be sent. Both clients support
these capabilities, but neither `resolve` nor one point proves user intent
or a single cursor.

- Zed can [prefetch at a point](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/editor/src/code_actions.rs)
  with [neither field](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/project/src/lsp_command.rs)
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
normalization. Use an operation-and-point [selector](../../crates/kagari-analyzer/src/handlers/code_actions.rs),
not the kind shared with annotations, for admission, [owner capture](../../crates/kagari-analyzer/src/handlers.rs)
and [evidence replay](../../crates/kagari-analyzer/src/handlers/code_actions/edits.rs).
Reject injected edits or commands and changed selector, title, kind, owners,
evidence or bytes. No fallback to an eager edit or unversioned `changes`.
This path is not needed by a dedicated command.

### Postfix operand and operation

Even with a safe writer, require a fully typed single-line operand and exact
adjacent keyword ending at the caret. Recover only that suffix. Verify the
physical `;` or owning `}` independently (`x.match` can consume the outer
brace). Decline an ambiguous following statement, `if a {} else tick().if;`,
`pred(false).if` for `pred(i32) -> bool`, `!ready.if` and `a + b.val`;
explicit grouping can change the operand. Require a whole statement or
proven unit tail except the final return below. Compare inner targets too:
`check(source()).if` is unsafe if owners disagree about `source`. Withhold
on incomplete proof. Copy literal bytes, backslashes, `$`, indentation and
line endings in one plain replacement. Preserve exactly one existing
terminator, neighbors and effects. No assumed Tab stops, caret or undo.

- `.if`: checked `bool`, evaluate once. Keep real `ifx()` and `.await` controls.
- `.val`/`.var`: independent initializer, fresh name not captured by later
  uses or a visible constructor. `.return`: direct final statement or tail of
  a synchronous named function with matching declared result, never a branch.
- `.for`: `v: Vec<i32>` would yield `for _ in v { ... }`, not `.iter()` or
  a possible unit variant named `item`. Require closed static `Iterable`
  and iterator selections, agreed implementations, substitutions and item;
  a checked loop record alone lacks implementation identities. Decline open
  `Vec<T>`, dynamic dispatch and iterator alone. Compare `(0i32..4).for`
  with open, full and character ranges. `0..n.for` must not widen selection.
  Keep `for_each` usable from both initial and refreshed lists.
- `.match`: closed enum to empty match only; reanalyze before the separate
  arm action. No synthesized wildcard, invented diagnostic or expansion of
  every variant during discovery.

### Reopening and manual-only checks

Follow the [client gate](../implementation-roadmap.md#postfix-client-gate).
Require a changed client signal or policy decision. Prove `.if` alone first.
Test point versus selection, partial keyword, comments and bad recovery;
compare `pred(1).if` with `pred(false).if`. Exercise empty and populated
menus, save, batch and automatic paths. Hold refresh across the two `ifx`
witnesses above and, only at later gates, `s.val` → `s.valu` and
`v.iter().for` → `v.iter().for_`. Verify ordinary member acceptance too.

Before publication and resolve, invalidate altered evidence, changed text,
same-text version advances, same-version reopen, alternate URI, dependency
or owner changes and cancellation. Separately delay **delivery and dispatch**
across interior and trailing edits, focus, multi-cursor, model replacement,
language switch and restart. Check committed bytes or refusal. Stop on
lost input, automatic application, partial writes or unreachable actions.
No retries or weaker fallback.

Compare plain edits with hand-written output for CRLF, Unicode, comments,
terminators, targets, effect counts and traps. Measure unrelated dot work
and large-enum cost separately. Only real clients can establish visible
selection, physical Tab, undo and actual caret placement. Count gestures
for short and long conditions against prefix templates, replacing `_`,
finishing `for_each` instead and moving into a match to request arms.
One host cannot prove parity. No expansion without independent re-review.
