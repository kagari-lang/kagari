# 05 · Build driver, separate compilation, incremental work and scale

## Status and links

**Candidate design, not shipped behavior.** Baseline `abde5a652`.
[Overview](../architecture-overview.md) · [Frontend and Sema](frontend-and-semantics.md) ·
[Compiler and MIR](compiler-and-mir.md) · [Compact](bytecode-and-verification.md) ·
[Current sessions](../../../architecture.md#local-compiler-sessions) · [Incremental target](../../incremental-compilation.md) ·
[Step 20](../../../implementation-roadmap.md#large-project-roadmap).

**Decide first:** on a projected dependency build, prove the edit before admitting
an entire old executable. Keep the current full-root route and one-shot admission.
Test shortening the CLI byte lifetime separately. Neither needs a new store,
artifact, worker pool or crate. Scale measurements are historical, not predictions.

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

**Reject** the [earlier proposal's](../ten-million-loc-build-scale.md) facade-size and
cache-count targets. Extract `kagari-driver` only if multiple clients actually
need this boundary without live Engine dependencies, callback ownership, reverse
edges or duplicate admission. Do not give Analyzer a build dependency to share
Sema. Keep CLI path/lock/export policy and SDK installation separate even then.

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

[BodyMemo and DiskBody](../../../../crates/kagari-sema/src/typeck/check/body_memo.rs) prefer resident
facts. On disk restore, validate reads **before** decoding typed facts; require
clean, eligible facts and successful binding into today's table before promotion.
Keep the wider comparison for incomplete reads. Do not persist every solver goal.

For finer reuse, let Sema own `(reader, ordered distinct reads, result)` and a
resident reverse index from answer to readers. Replace affected contributions as
a batch before resolving against the new catalog. Include absence, visibility,
whole candidate sets, constants and options. Visit readers once per settled change;
validate old reads in first-read order, stop at the first mismatch and recompute
against current prerequisites. Do not force an obsolete suffix after a changed
lookup. Resolve cycles together or fall back to the wider owner. Remove deleted
edges. If an alias switches from `A` to `B` with today's same value, stop at equal
**observable** results but replace the reads: tomorrow's edit to `B` must propagate.
Keep locations independently anchored; refresh ambiguous spans or recheck.

This follows [rustc 1.90's dep graph](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_query_system/src/dep_graph/graph.rs):
`try_mark_previous_green` promotes after ordered dependencies succeed;
`alloc_and_color_node` can color a rerun green while recording **new** edges.
Its `WorkProduct` discussion separately checks partition membership. Likewise
[Go distinguishes action from content](https://github.com/golang/go/blob/go1.25.5/src/cmd/go/internal/work/buildid.go#L26-L68).
Neither design licenses replaying Kagari view IDs or skipping independent admission.

### 3. Share suppliers, close demand per consumer

[PackageBatch](../../../../crates/kagari/src/engine/source/driver/incremental.rs) indexes selection →
`{weak capture, remaining, optional CheckedSupplier}`. Match the actual immutable
capture, not two equal names. Multiple recipients or already detached facts
block root projection for that participant. Check pending suppliers before
[detaching facts](../../../../crates/kagari-sema/src/db/supplier.rs); release claims on hits, failures
and cancellation via request drop. Last use removes the slot. Each consumer
still rebuilds its catalog, visibility, coherence, diagnostics and concrete queue.
Cancelling one reader must not poison another. No general cross-root pointer key.

[External units](../../../spec/artifacts.md#checked-library-admission) require both members every time.
On compilation miss, check pairing, physical grammar, complete declared membership,
provider and dependency scopes in [LibraryInputs](../../../../crates/kagari/src/engine/source/units.rs),
check semantics and [compare reprojection](../../../../crates/kagari-compiler/src/source/unit/receiving.rs).
An [ordinary body edit](../../../../crates/kagari-compiler/src/source/unit.rs) can preserve metadata and
interface while changing implementation; a template edit can change both.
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

**Candidate algorithm.** Keep `Layout`, `Edits`, `Record` and `try_edit`. Change
what `Projection` owns, not how independence or verification is defined.

1. Require normal inputs, bound record, body session, no source attachment and
   `can_project()`. Follow all dependency aliases and preludes from the selected
   package, retain provider context, decline if this includes the requested root.
   Require the analyzed view to match the physical projection. Before handoff,
   a decline leaves the full-root comparison available, including for root edits.
   Preserve `export_package`'s library exclusion and source-retaining route.
2. At the existing consumption point **take** the record from the request. Move
   a private, non-copyable admission opportunity borrowing the same ordered bytes
   into `Projection` with the job count, replacing its `admitted` pair.
   Keep the selected source unit, layout cursor, old record and lowering options.
   No second path to that record on retry. A budget for writing fresh evidence
   survives even when the old record is spent.
3. Check the projected program and admit current providers. Match its logical
   root, finish `Layout::capture(projected = true)` and frame the next record.
   For each remaining document restore old text, compare module identities,
   edges, ordered block ownership and every gap/trailer. Require matching evidence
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
   [Bytecode rebuild](../../../../crates/kagari-bytecode/src/verify/rebuild.rs) walks the fixed directory;
   remap literal operands only for changed module owners, in emission order.
   Append each owner's exported constant suffix and rebase all exports referring
   to it. Relocate origins; recheck affected bodies and global contracts. Use full
   verification where required; miss on unrepresentable rewrites. Check entry.
6. On a projected build miss drop the draft, check cancellation, retry the original
   capture once. Do not seed a root from a partial program or report its first error.
   A supplier signature can pass there but fail only at the consumer. By contrast,
   `reuse::check` can report dependency diagnostics after its **own** complete
   comparison; root-sensitive export errors still require the original root.

Remove eager admission from `project` at cutover; no permanent two-mode switch.
Keep the independent clean route. Do **not** defer initial reads or byte binding:
this trades old admission on rejected edits for projected work on bad old graphs
and possibly higher overlap on hits. If retry dominates, separately compare no
hints with one bounded lazy read under the same ticket, epoch and predecessor.
Recheck ownership, release the lock before analysis, never reacquire source or
merge a newer generation. Reject a second history budget or duplicate capture.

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
  Under the writer lock check owner, clean epoch and predecessor. A different
  winner rejects the writer; an identical winner keeps its history. Stage owned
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
- **Cold build.** One-shot non-retaining export already drops compilation and
  checked ownership after `prepare_mir`; [emit](../../../../crates/kagari/src/engine/source/driver.rs) drops MIR
  before Compact verification. Borrowed `Lowered`, retained source and resident
  replay have different last readers. [Compact emission](../../../../crates/kagari-compiler/src/bytecode/compact_emit.rs)
  still borrows all MIR while accumulating output. Only if this overlap matters,
  freeze slots, wrapper owners, origins and foreign references; consume disjoint
  bodies after last use, join in order and fix edges once. Remove the borrowed
  full-image path then, not the distinct patch path. No second full directory.
- **Concurrency.** Preserve scoped jobs including caller, nested serial fallback
  and one unpublished result per worker. At the scratch owner reserve checked
  bytes for work **and** queued result before dispatch, transfer result charges
  to the ordered consumer and release on drain/drop. Admit the frontier first;
  never let later outputs hold all credit while it waits. Reduce concurrency or
  run one large item alone under existing resource checks. Bound runaway expansion
  at its owner, not total independent functions. Fail required allocation explicitly.
- **Retention.** Keep [body frames](../../../../crates/kagari-sema/src/db/persistence.rs) distinct from root
  evidence: up to two histories per scope, 4,096 entries / 16 MiB per body layer,
  CLI 64 MiB aggregate prior body reads, root first. Root records have separate
  source-relative limits. Evict deterministically with eligibility. Release batch
  references at last use; measure replay, retained executions and store generations
  after failed drafts, eviction, supersession and final reader release.
- **Cost floor.** Fresh discovery and comparison still read the selected inputs.
  An eligible edit can lower only the changed definitions yet traverse all slots
  and write the complete output. Profile bounded streaming comparison at reopen
  only against the same linked-graph equality test. Resident edits should scale
  with affected readers and required publication, not that disk traversal.

## Remaining steps and acceptance

1. **Independent control.** Run `rustc --edition 2024 --test -D warnings benchmarks/tools/build_reuse.rs -o target/build_reuse_tests.exe`
   then `target/build_reuse_tests.exe`. The probe (`build_reuse.rs`) compares both
   orders to clean module pools, positions, first-demand inventory and errors.
   Two suppliers, three blocks: `4³ × (5³ − 1)` = 7,936 edits, 112 hits per order;
   deferral saves 23,472 admission row inspections. Not a hit-rate estimate.
   Deduplicate by declaration and type argument across sites. Same-site `i64` →
   `bool` changes the key despite identical folded rows. Both modules start with
   `7` at slot zero; splitting A's pool leaves B's pool and operand unchanged.
   At 4,096 suppliers a hit inspects 8,192 rows, visits 8,192 directory entries,
   remaps two rows and patches one. Mixed miss: 8,192 → zero admission inspections;
   bad last reference: both inspect 8,192, deferred adds two checks. Reject five
   mutants; cancel at every modeled poll on hit, retry and error. No exported
   suffix, wire encoding, Sema, real verification, concurrency or cost measurements.
2. **Production gate.** Extend [driver](../../../../crates/kagari/src/engine/source/driver/incremental/tests.rs),
   [worklist](../../../../crates/kagari-compiler/src/tests/source_programs/worklist.rs), [writer races](../../../../crates/kagari-cli/src/project/store/tests.rs)
   and [SDK cache](../../../../crates/kagari/tests/sdk.rs) controls. Require zero old admissions on
   proof misses, one on eligible attempts, none repeated on retry. Force bad bytes,
   changed callbacks vs signatures, stale middle pairs, cancellation through commit
   and retry after cleanup. Compare ordered diagnostics, same-layout forced bytes,
   stripped execution and [edit deltas](../../../performance/edits.md#what-the-edit-controls-distinguish)
   (+16 private, +650 generic; viewer changes instance, game bytes unchanged).
3. **Price separately.** Compare joint, reversed, independent, exact-hit-first and
   next viewer-only builds. The [129 vs 1 checks](../../../performance/scale/regression-cases.md#the-next-build-of-the-second-application)
   are historical; the scalar driver test expects one check and one reuse either way.
   [10M controls](../../../performance/edits.md#isolating-cli-cache-limits-at-10m) needed 956 vs 481,573 checks
   when root evidence fit vs missed. Reject blanket quota increases and restoring
   [scalar MIR replay](../../../performance/scale/incremental-builds.md#isolating-scalar-replay) on hit counts alone.
4. **Reject displaced cost.** Alternate matched baseline/candidate and A/A, same
   machine, toolchain, profile, features, providers, paths, jobs and cache state.
   Report wall, CPU, bytes, route counts, cancellation-to-join and live peaks.
   Require repeatable miss savings; reject semantic drift, no net gain on the
   declared edit mix, repeatable >5% hit or peak regression, or growth after
   [10,000 edits](../../native-execution.md#large-project-acceptance) drain. Keep changes independent.
5. **Not scale acceptance.** [Two 10M edits](../../../performance/edits.md#closed-output-rebuild-at-1m-and-10m)
   retained 727,606 bodies yet took 18.732 s midpoint (acquire 3.739, admit 4.855,
   assemble 0.843, encode 2.768, reopen 3.294). Even free assembly misses 5 s.
   [Cold split](../../../performance/scale.md#windows-split-build-through-10m-lines) peaked at 38.02 GiB;
   check alone reached 17.33. [Smaller handoff](../../../performance/scale/build-memory.md#one-shot-handoff)
   shifted peak requested heap to final MIR linking. Reject six simultaneous
   generations or package-sized peak as assumptions. Run the [roadmap matrix](../../../implementation-roadmap.md#proposed-operating-targets)
   at 1M/10M, single, split and source-removed pairs, per root, combined and
   prebuilt separately. ≥5 cold, ≥20 primed fresh, ≥100 resident; keep median,
   nearest-rank P95 and maximum distinct. At 10M require ≤12 GiB build peak,
   ≤5 s fresh leaf and ≤500 ms resident publication. A full retry is not reuse.
