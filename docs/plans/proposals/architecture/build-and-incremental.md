# 05 · Build driver, separate compilation, incremental work and scale

## Status and links

**Candidate design, not shipped behavior.** Baseline `abde5a652`.
[Overview](../architecture-overview.md) · [Frontend and Sema](frontend-and-semantics.md) ·
[Compiler and MIR](compiler-and-mir.md) · [Compact](bytecode-and-verification.md) ·
[Current sessions](../../../architecture.md#local-compiler-sessions) · [Incremental target](../../incremental-compilation.md) ·
[Step 20](../../../implementation-roadmap.md#large-project-roadmap).

**Trial A (P0):** move old admission after projected eligibility. **Trial B (P1):**
independently reuse checked answers when the executable attempt fails. Keep exact
hits, fresh builds and required admission intact. [Delivery](../../../performance/architecture/delivery.md)
measured existing routes at `5400d80c9`, not these changes or their frequency.
Coordinated with the converged P0–P3 scale sequence in
[10M-LOC build scale](../ten-million-loc-build-scale.md).

## Goal and non-goals

A developer changes a shared price calculation. The editor needs the first
error and then a complete verdict; `build --app` owes every byte of a runnable
application; a service may need only a compatible publication. A successful
check cannot stand in for either product. A one-file script should not need a
project cache, daemon or package splits. A large single package is normal input.

Make avoided work attributable to a specific proof. Never turn an eviction into
a validity limit, an optional miss into a diagnostic, or a local generation into
Host authority. No new language semantics, portable compiler history, live patch
format, cross-root transaction or promise of sublinear fresh-process delivery.

## Key decisions and invariants

### 1. Share a request boundary, not every route

Keep orchestration in the SDK [Driver](../../../../crates/kagari/src/engine/source/driver/incremental.rs).
Use a request borrowing one immutable `ProgramInputs` and the captured provider
and analysis environment. Keep root, variant and result kind fixed through retry.
Carry entry requirement, source attachment, effective options, cancellation and
worker allowance explicitly. Keep the store ticket and installation outside.
The driver can ask for evidence; it cannot select a new revision halfway through.

| Request | Shortest justified route | What remains mandatory |
| --- | --- | --- |
| Editor / lint | Resident view or rebound facts; lint needs its analysis | Preserve broken revisions and diagnostic ownership. A local answer is not root completion. No dependency on executable crates. |
| [Project check](../../../spec/toolchain-tools.md#project-checking) | Incremental opt-in. Exact successful comparison, else eligible dependency check, else full diagnostics | Reacquire membership. Only a complete success advances the witness. No executable lookup, lowering or build manifest. |
| [Project build / run](../../../spec/toolchain-tools.md#exact-build-reuse) | Exact verified delivery, else incremental projection or checked-root build | Dev and release allow exact hits; release partial reuse is opt-in. Bypass still publishes managed output. Run requires entry, links and runs even on a hit; no convenience export on a run hit. KAPP has its own generation. |
| Explicit compile / loose file | Standalone opt-in product store, otherwise direct | Recheck pairs or executable graph on hits and regenerate requested dep-info. Metadata/dep-info alone and explicit file runs bypass it. |
| [SDK package](../../../spec/embedding-api.md#package-compilation-cache) | Cache off by default. Verify and link exact package or check with body hints | On hit retain startup `Capture` for recovery. On miss build checked replay. Neither route borrows the CLI output projection as an installed base. |
| Resident update | Edit against selected replay and installed obligations | Prepare outside publication, validate the predecessor, publish once. Track adoption and first call separately; disk polling uses the last successful disk capture. |

Use `Result<Attempt<T>, Failure>` with `Hit(T)` or `Miss(reason)` per **typed**
attempt, not a bag of optional products. Keep a small set of reasons for counters. The check path returns verdict evidence, the build path a
`PackageProduct` and optional pending record, the SDK its own source state.
Keep `CompileObserver` notifications once per stage across retries; preserve
[the captured analysis inputs](../../../../crates/kagari/src/engine/source/driver.rs) across observer reentry.

No new driver crate for [facade-size targets](../ten-million-loc-build-scale.md). Keep CLI path, lock and
export policy separate from SDK installation; Analyzer needs Sema, not a build dependency.

### 2. Who owns a key, and what invalidates its answer?

These are comparison inputs at existing owners, not another serialized key tree.
A lookup selects a candidate; the reader establishes eligibility. Keep logical
identity, result equality, physical placement and publication generation distinct.

| Owner / result | Required comparison | Counterexample to a cheaper key |
| --- | --- | --- |
| `kagari-package`, `kagari-source` / capture | Rediscover selected packages, aliases, preludes, membership and exact documents. Bind revisions, physical origins and inline projections. | A new ambiguous module can break unchanged text. Same mtime or logical name cannot establish equality. |
| SDK `QueryInputs::start` / domain | Toolchain, compiler, analysis environment and provider declarations; supplier selection plus alias → dependency selections. Root domain adds the root and ordered package domains. | Another root may share a package, not a verdict. Changing Rust captures alone requires current linking, not different typing. |
| `kagari-sema` / checked body | Scoped definition and enclosing structural content, applicable resolution and recorded answers, or wider workspace/constant comparison. Rebind local IDs and sites. | A newly applicable impl changes a previously empty bucket. Equal parameter types do not make their slots interchangeable. |
| `kagari-compiler` / clean verdict | Domain, root, document names, identities, text, logical membership, participation and dependency order. Check treats lowering fields as opaque. | A successful build comparison can seed check, not the converse. An unchanged file can now participate. |
| Compiler / executable edit | Additionally match optimization, overflow, type limits and positive independence on **both** versions. Key concrete demand by declaration, lexical parent and full application. | `pick<i64>` → `pick<bool>` preserves counts, not instances. A line shift can change the delivery without changing types. |
| CLI or SDK store / product | Match current request, target, layout, options, provider environment, compiler and product kind. CLI output evidence binds the length-framed root and ordered companion bytes. | Swapping companions, changing retained origins or replaying a different generation invalidates the evidence. Jobs are not a key. |
| `kagari-bytecode` / verified graph | Decode and link actual suppliers. Only equality to the verified in-process graph carries verification across fresh export. | A digest is neither a verification seal nor installed provider rights. |

**B · Retry input, not another store.** [Driver::build_package](../../../../crates/kagari/src/engine/source/driver/incremental.rs)
uses one body session for both views. But [Layer::candidate](../../../../crates/kagari-sema/src/db/persistence.rs)
reads `previous`, not the `next` receiving newly checked bodies. `Generation::insert`
keeps the first record per key. Sharing the session alone neither exposes a new
answer for retry nor replaces its obsolete reads under an equal key.

1. After projected workers finish and cancellation is checked, let Sema **move**
   the selected clean body records out of `next` into a read-only retry input.
   Never read a live writer. Drop projected verdict, diagnostics, selection ceiling
   and draft; keep work counters. Start empty output selection for the full root.
   On a patch hit finish normally without freezing or reading another history.
2. Prefer resident hits, then frozen candidates, then prior frames. For encoded
   hits carry `(owner, scoped key, Arc<[u8]>)` through [validation and binding](frontend-and-semantics.md#3-record-the-question-even-if-the-answer-is-empty).
   Promote **that payload**, including reads. Today's `Layer::promote` refetches
   `previous[key]`: it could lose a frozen-only hit or save stale A after validating
   frozen B under the same key. Insert the validated handle or the recomputation's
   own record, never a key-only lookup or bulk merge. Reserve a deterministic
   frozen prefix within the body allowance, select fresh records in the remainder
   and release leftovers at retry end. Measure displaced hits.
3. Separately trial one lazy CLI history read before the root snapshot if initially
   suppressed. Under the ticket's read lock check cancellation, owner, clean epoch
   and revision. **On predecessor drift alone, skip hints**: do not use [require_current](../../../../crates/kagari-cli/src/project/store/snapshot.rs)
   for this optional read, retarget the ticket or take the winner's history. Keep
   acquisition unchanged. Validate claims and paths on reads; use original domains
   and remaining root-first budget. Unlock before analysis. Poll even on a skip;
   cancellation, unsafe ownership and clean-epoch invalidation remain fatal.

Borrow [rustc's ordered validation and fresh edges](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
and [Go's action vs content distinction](https://github.com/golang/go/blob/go1.25.5/src/cmd/go/internal/work/buildid.go#L26-L68),
not a persistent query graph. A rebound answer is neither a work product nor a seal.

### 3. Share suppliers, close demand per consumer

[PackageBatch](../../../../crates/kagari/src/engine/source/driver/incremental.rs) indexes selection →
`{weak capture, remaining, optional CheckedSupplier}`. Match the actual immutable
capture, not two equal names. Multiple recipients or already detached facts
block root projection for that participant. Check pending suppliers before
[detaching facts](../../../../crates/kagari-sema/src/db/supplier.rs); release claims on hits, failures
and cancellation via request drop. Last use removes the slot. Each consumer
still rebuilds its catalog, visibility, coherence, diagnostics and concrete queue.
Cancelling one reader must not poison another. No general cross-root pointer key.

**Do not conflate SDK sharing with separate CLI processes.** At [1M private](../../../performance/architecture/observations.md#1m-pairs)
the three warm pair producers checked 1,317 / 27,027 / 22,586 bodies; **each**
client checked 48,304 and emitted 71,507. Split source checked 1,317 and emitted
one per root. These are calls, not unique bodies. The [two-root saving](../../../performance/architecture/delivery.md#what-a-dependency-edit-saved)
was 90.0% split vs −1.3% pairs (one sample, not a regression estimate).

[Standalone compile](../../../../crates/kagari-cli/src/standalone.rs) assembles the selected closure **before**
exact lookup. Reject stale middle units, mixed members or provider/selection
mismatches there. On a miss [LibraryInputs::verify](../../../../crates/kagari/src/engine/source/units.rs) can skip
an already rebound in-process supplier, not an [external pair](../../../spec/artifacts.md#checked-library-admission).
For files check grammar, coverage and semantics and [compare reprojection](../../../../crates/kagari-compiler/src/source/unit/receiving.rs).

Compare `LibraryOutput::InProcess` against file receives first. For a shared SDK
batch only, trial detaching `CheckedSupplier` after successful receive and exact
reprojection; reuse only through `snapshot_with_suppliers` on the same documents,
settings and dependency selection. Reject conflicting inputs; recheck on evidence
miss. Serialization loses that proof. Count `pairs.checks` vs `pairs.admitted`;
`pairs.verify` includes checking, not just I/O. This cannot help separate processes.
An [ordinary body edit](../../../../crates/kagari-compiler/src/source/unit.rs) can preserve the declaration projection
(`Projection.metadata`) and interface digest, **not** the pair when implementation
bytes change. [Wire encoding](../../../../crates/kagari/src/engine/source/units/wire.rs) hashes symbolic dependencies and grammar
into `.kmeta`; the complete metadata digest keys `.kimpl`. Reject mixed halves
and stale dependents even at equal interface. Templates can change the interface.
After source removal only the [consumer](../../../../crates/kagari-cli/tests/libraries.rs) knows `Player`,
yet it needs private `Claim<Player>::grant` and derived `Award<Player>` methods.
Keep implementation access for specialization, not general private visibility.

**Defer** relocatable closed code until repeated non-generic lowering dominates
pair admission, checking and packaging separately. It would need independently
checkable symbolic imports, access, origins and reload contracts. Neither `.kmeta`
alone nor yesterday's instance set suffices. Keep [ordered demand discovery](../../../../crates/kagari-compiler/src/source/program/scheduler.rs),
recursive ancestry and late requests; a signature-only prepass cannot close it.

### 4. Change one ordering on the executable miss path

**Today.** [Ticket::build](../../../../crates/kagari-cli/src/project/store.rs) tries exact restore first.
When projection is possible, a prior output can [suppress body reads](../../../../crates/kagari-cli/src/project/store/sessions.rs).
[Previous::new](../../../../crates/kagari-compiler/src/source/reuse.rs) binds the delivery;
[Layout::select](../../../../crates/kagari-compiler/src/source/reuse/inputs.rs) compares the header and copies
matching rows until the first changed physical file. That file schedules work;
it proves nothing about the suffix. `Previous::project` constructs the dependency
view, consumes the record and admits the old graph **before** `check_dependency`
and `Projection::rebuild`. A miss can buy old verification, projected checking
and full checking without histories. The full-root `reuse::rebuild` already
classifies edits before admission. Do not reorder it or the exact-hit path.

**Measured ceiling for A.** [100k split, per root](../../../performance/architecture/projection.md#100k):
sibling edits checked 8,648 bodies (3,336 + 5,312), a trailing gap 6,236
(924 + 5,312). Both presented 15,991 vs 8,562 forced verification slots.
A can avoid one old 7,429-slot admission, **not** the second check. At 1M
siblings that difference was 71,507 slots. Removing the old KAPP also enables
history reads and loses valid patches; it is not a timing control for A.

**A · Keep `Layout`, `Edits`, `Record` and `try_edit`.**

1. Require normal inputs, bound record, body session, no source attachment and
   `can_project()`. Follow all dependency aliases and preludes from the selected
   package, retain provider context, decline if this includes the requested root.
   Require the analyzed view to match the physical projection. Before handoff,
   a decline leaves the full-root comparison available, including for root edits.
   Preserve `export_package`'s library exclusion and source-retaining route.
2. At the existing consumption point **take** the record from the request. Move
   the sole bound candidate (record, borrowed ordered bytes, jobs) into `Projection`
   instead of `admitted`. Remove `Copy`/`Clone` from `Previous`; borrow for budget
   calculations. Keep layout cursor, selected unit and options. Retry keeps only
   the fresh record allowance, never a second route to admission.
3. Check the projected program and admit current providers. Match its logical
   root, finish `Layout::capture(projected = true)` and frame the next record.
   Restore remaining texts; copy identical rows. For changed rows compare module
   identities, edges, ordered block ownership and every gap/trailer. Require evidence
   for every changed file; an edit outside the view fails. Reject unmatched rows,
   missing owners or empty change sets. Never publish a partially copied prefix.
4. Collect changed definitions and per-document length, fingerprint and ordered
   old/new block ends. Require the old independent bit **and** current checked
   classification before optimization. Switching between `9i64` and
   `if false { id(5i64) } else { 9i64 }` can change demand in **either** direction.
   Even a comparison can introduce layouts. Never infer eligibility from opcodes.
5. Only now consume the opportunity. Independently verify the previous delivery;
   require preserved diagnostics, source manifest and compatible overflow. Derive
   rebuild contracts, pin current facts, lower and emit exactly the changed set.
   [04 owns offline rebuild](bytecode-and-verification.md#6-invalidate-at-the-transformation-not-by-a-universal-cache-key),
   including full verification where required. Miss on unrepresentable rewrites.
   Check entry; do not mistake verification for successful delivery.
6. On a projected build miss drop the draft, check cancellation, retry the original
   capture once. B may offer individual hints, never a partial program or verdict.
   A supplier signature can pass there but fail only at the consumer. By contrast,
   `reuse::check` can report dependency diagnostics after its **own** complete
   comparison; root-sensitive export errors still require the original root.

Remove eager admission at cutover. Keep initial reads and byte binding. A bad
bound image can now waste a projected check; a hit can raise the live peak.

### 5. Failure and publication are part of reuse

- Missing, damaged, oversized or unsupported **optional** evidence misses. Keep
  stores private: comparisons may contain complete compressed source. Unsafe paths,
  invalid claims, bad required pairs and failed required verification are errors.
  Check cancellation after every optional `None`/`.ok()` before fallback. Poll
  long reads, checks, emission and staging. Cancel is not a request to compile again.
- [Workers](../../incremental-compilation.md#ordered-failure-and-cancellation) publish in input order;
  a late failure arriving first cannot mask an earlier one. Stop issuing, wake and
  join before discarding a failed draft or propagating panic. Preserve diagnostic
  order, truncation, blocked roots and completed effects. No partial clean verdict.
- [CLI export](../../../../crates/kagari-cli/src/delivery.rs) reopens the complete encoded set before
  commit. Only equal graph plus preserved diagnostics consumes the record once.
  [Commit](../../../../crates/kagari-cli/src/project/store.rs) still checks cancellation, ownership and clean epoch under
  the writer lock. Compare against the **original** predecessor: on drift accept
  only an identical candidate generation and keep the winner's history. Stage owned
  objects, commit manifest **before** replacing histories. Before commit preserve
  the prior usable generation; after commit report managed paths even on history
  or convenience-copy failure. Do not claim rollback across that boundary.
- SDK [cache](../../../../crates/kagari/src/engine/source/cache.rs) replaces delivery and histories
  together. Its [writer](../../../../crates/kagari/src/engine/source/cache/store.rs) skips replacement on a
  stale predecessor; chaining the previous seal distinguishes A → B → A from A.
  [Replay](../../../../crates/kagari/src/engine/source/replay.rs) recovers from retained inputs
  even after cache deletion; install only against the same capture. Only a winning
  compatible publication may refresh restart bytes, not staged or realigned live
  identities that differ from a fresh build. Old closures and admitted frames keep
  selected bodies; ordinary inner calls still select current implementations.

### 6. Bound simultaneous owners, not program size

Model peak as the maximum **at one time** of unique live inputs, retained views
and products, drafts, queued outputs, worker scratch and stacks. Charge shared
allocations once. Track process-tree working set and private commit separately
from requested Rust bytes, mappings and GC. Do not sum independent stage maxima.

- **Fresh retry.** Track prior bytes, copied prefix, expanded document, projected
  checked facts, next record and old decode scratch separately. Eager keeps the
  graph through checking; deferred keeps checks and record through decode. Compare
  both crests. In [project.rs](../../../../crates/kagari-cli/src/project.rs) end the borrowed companion
  slice scope and drop `prior` after `build_package`, before `Delivery::project`.
  This cannot save admission memory. Measure retry, encode and reopen separately.
- **Cold build.** One-shot non-retaining export releases checked ownership after
  `prepare_mir` and [MIR before verification](../../../../crates/kagari/src/engine/source/driver.rs). [Compact emission](../../../../crates/kagari-compiler/src/bytecode/compact_emit.rs)
  still borrows all MIR while accumulating output. Measure this overlap separately
  from retained source, borrowed `Lowered` and resident replay.
- **Concurrency.** Preserve scoped jobs including caller, nested serial fallback
  and one unpublished result per worker. At the scratch owner reserve checked
  bytes for work **and** queued result before dispatch, transfer result charges
  to the ordered consumer and release on drain/drop. Admit the frontier first;
  never let later outputs hold all credit while it waits. Reduce concurrency or
  run one large item alone under existing resource checks. Bound runaway expansion
  at its owner, not total independent functions. Fail required allocation explicitly.
- **Retention.** Keep [body frames](../../../../crates/kagari-sema/src/db/persistence.rs) distinct from root
  evidence: up to two histories per scope, 4,096 entries / 16 MiB per body layer,
  CLI 64 MiB aggregate prior body reads, root first, **as transitional P0–P1
  experimental controls** (replaced in P2 by sharded per-module/package indexed
  segments with configurable disk/index/decode budgets in
  [10M-LOC build scale](../ten-million-loc-build-scale.md#2-trial-a-trial-b-and-sharded-persistent-reuse-replacing-kqryx01-caps)).
  Root records have separate source-relative limits. Evict deterministically with
  eligibility. Release batch references at last use; measure replay, retained
  executions and store generations after failed drafts, eviction, supersession
  and final reader release.
- **Cost floor.** Fresh discovery and comparison read the selected inputs. A patch
  can lower one definition yet traverse all slots and write a complete delivery.
  Resident work should follow affected readers and publication, not disk traversal.

## Remaining steps and acceptance

1. **Independent control.** `uv run python benchmarks/tools/architecture_models.py 05`
   compares `build_reuse.rs` to clean pools, positions, demand and errors. Across
   7,936 edits, 112 hits per order; deferral saves 23,472 admission row inspections.
   At 4,096 suppliers a hit visits 8,192 directory entries, remaps two rows and
   patches one. Mixed miss: 8,192 → zero admission inspections; bad last reference:
   deferred adds two checks. Compare retry with cold diagnostics and publication;
   expose ignored empty reads and stale same-key promotion even with equal code.
   Synthetic controls, not Sema, wire verification, timings or a hit-rate estimate.
2. **Production gate.** Extend [driver](../../../../crates/kagari/src/engine/source/driver/incremental/tests.rs),
   [worklist](../../../../crates/kagari-compiler/src/tests/source_programs/worklist.rs), [writer races](../../../../crates/kagari-cli/src/project/store/tests.rs) and [SDK cache](../../../../crates/kagari/tests/sdk.rs) controls. Require zero old admissions on
   siblings, gap, demand and supplier errors; one on private, leaf and mixed hits
   (emit 1/1/2), never two on bad bound bytes or failed assembly. Require identical
   ordered JSON; [CLI](../../../../crates/kagari-cli/src/project.rs) reports incomplete + `KG_BLOCKED` only for nonempty
   dependency-only primary errors, failed for mixed root/dependency or unknown
   owners. Preserve manifests and runnable prior outputs. Race lazy reads against
   identical/different winners, clean and cancellation; assert history ownership.
   Reject stale pairs before cache use; keep both clients' products unchanged.
   Compare repaired pairs, changed callbacks vs signatures, fixed-path forced bytes,
   stripped execution and [edit deltas](../../../performance/edits.md#what-the-edit-controls-distinguish)
   (+16 private, +650 generic; viewer changes instance, game bytes unchanged).
3. **Isolate effects.** Cross eager/deferred with retry hints off/frozen, then
   add lazy histories alone and together. Hold predecessor and bytes fixed; use
   forced and exact controls. Count by owner and attempt: capture costs, validation,
   successful rebinds, solver calls, admissions, dirty rows and bytes reopened.
   Compare joint, reversed, independent, exact-hit-first and next viewer-only builds.
   Require one check and one reuse in the [next-root scalar control](../../../performance/scale/regression-cases.md#the-next-build-of-the-second-application).
4. **Reject displaced cost.** Alternate matched baseline/candidate and A/A, same
   machine, toolchain, profile, features, providers, paths, jobs and cache state.
   Report wall, CPU, bytes, route counts, cancellation-to-join and live peaks.
   Require repeatable miss savings; reject semantic drift, no net gain on the
   declared edit mix, repeatable >5% hit or peak regression, or growth after
   [10,000 edits](../../native-execution.md#large-project-acceptance) drain. Keep changes independent.
5. **Not scale acceptance.** [Two 10M edits](../../../performance/edits.md#closed-output-rebuild-at-1m-and-10m)
   retained 727,606 bodies yet took 18.732 s midpoint. Even free assembly misses
   5 s. Keep the [roadmap matrix](../../../implementation-roadmap.md#proposed-operating-targets): single, split and source-removed
   pairs, per root, combined and prebuilt separately. A full retry is not reuse.
