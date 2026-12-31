# 10M-LOC compilation scalability: incremental reuse, memory bounds and delivery

## Status and links

Converged Topic 7 design proposal (aligned with
[05 · Build & Incremental](architecture/build-and-incremental.md) and
[incremental compilation](../incremental-compilation.md)).
[Architecture](../../architecture.md), [native execution](../native-execution.md),
[large-project roadmap](../../implementation-roadmap.md#large-project-roadmap) and
[scale measurements](../../performance/scale.md) own operating targets (10M LOC:
cold check <=60 s, cold KAPP <=180 s, peak RSS <=12 GiB, primed fresh leaf KAPP
<=5 s, resident SDK publication <=500 ms).
Coordinate with [Frontend, Sema & LSP](frontend-sema-lsp.md),
[Compact bytecode](compact-bytecode-slimming.md) and
[host interop and async](host-interop-and-async.md).

## Goal and non-goals

Close the real measured gaps between 1M and 10M LOC workloads — where a
**single 8-job split-game probe** (`docs/performance/scale.md`) recorded
47.744 s cold check / 141.806 s cold KAPP (within 60 s / 180 s targets) but
peaked at **17.33 GiB** check / **38.02 GiB** KAPP (vs <=12 GiB target, with
stage-level attribution not yet proving Sema owns that peak). For 10M
fresh-process leaf delivery, [two paired edits](../../performance/edits.md#closed-output-rebuild-at-1m-and-10m)
retained 727,606 executable bodies and yielded a **historical midpoint of
18.732 s**. Subtracting the four stage midpoints (14.656 s in total) and
reassembly (0.843 s) gives an estimated difference of **~3.233 s** before
adjusting for stage overlap.

1. **P0 ownership & admission deferral:** instrument simultaneous live memory
   by stage and concurrent process-tree peak (never naively summing per-stage
   peak cuts across `prior`, Trial A/B, rolling MIR verify and consuming
   emission), release CLI `prior` before `Delivery::project`, and land `05`
   Trial A (defer old delivery admission until after projected edit
   eligibility; note Trial A does not change old-graph admission on valid hits).
2. **P1 retry reuse & bounded concurrency:** land `05` Trial B (frozen retry
   input with exact validated-payload promotion + lazy CLI history read),
   validation-only pre-pass MIR analysis, dense semantic slot storage,
   consuming MIR emission, parallel 64 KiB LZ4 archive blocks under
   frontier-first memory reservation, and SDK in-process shared external
   `LibraryUnit` receive.
3. **P2 sharded persistent reuse & local declaration invalidation:** replace
   `KQRY\x01`'s transitional 4,096-entry / 16 MiB session ceilings with
   immutable sharded per-module/package indexed segments, expand persistent
   query coverage beyond free scalar functions while removing `workspace_key`
   per proven query family, implement declaration-region + reverse-reader
   invalidation (`incremental-compilation.md`), and trial conflict-free
   later-round lowering windows.
4. **P3 structural 10M memory & delivery scaling:** reclaim frontend/Sema
   arenas alongside bounded streaming of closed MIR/Compact windows, co-deliver
   full prechecked Core/Std semantic evidence with Topic 6, evaluate
   relocatable closed non-generic `.kimpl` only if non-generic lowering
   dominates after stage attribution, and drive Step 20 (1M) -> Step 21 (2M/5M)
   -> Step 22 (10M).

**Non-goals:** Do not extract a new `kagari-driver` crate, collapse five
distinct lifetime/evidence caches into one undifferentiated store, skip
pre-optimization MIR verification, weaken independent Compact admission on
external artifacts/cache hits/patches, construct `VerifiedCompactProgram` from
a digest alone or expose safe `bind_unchecked` for arbitrary caller bytes,
remove Topic 6's `db/edits/candidates.rs` text fence, claim topological
`O(single_package * workers)` streaming across cross-package
participation/specialization, or rely on cache-cap increases alone to hit 5 s.

## Key decisions and invariants

### 1. Actual memory overlap and bounded staged reclamation

Live inspection shows one-shot non-retaining export in
[`driver/incremental.rs`](../../../crates/kagari/src/engine/source/driver/incremental.rs)
already drops `CheckedModule` after `prepare_mir` and drops MIR before
`VerifiedCompactProgram::with_jobs`, while borrowed `Lowered<'a>` /
source-retaining / SDK replay paths legitimately retain checked inputs. In the
single 8-job split-game probe (`docs/performance/scale.md`), cold check peaked
at **17.33 GiB** and cold KAPP at **38.02 GiB** — existing counters cannot yet
attribute that peak specifically to Sema, so P0 must first measure
simultaneous live ownership per stage and concurrent process-tree peak before
summing any individual peak savings across `prior`, Trial A/B, rolling MIR
verify and consuming emission:

- **CLI `prior` drop (P0):** end the companion borrow scope and drop `prior` in
  [`kagari-cli/src/project.rs`](../../../crates/kagari-cli/src/project.rs)
  after `build_package`, before `Delivery::project`.
- **MIR analysis & slots (P1):** keep pre-optimization MIR verification
  (preventing optimizers from hiding invalid unreachable original ops), but
  feed it a validation-only rolling sink instead of retaining full point-level
  snapshots; trial dense storage for logically dense semantic slot domains
  (keeping sparse exceptional cell carriers and absent-slot diagnostics intact).
- **Consuming MIR emission (P1):** split `VerifiedMirProgram` into an immutable
  emission directory (slots, signatures, effects, layouts, imports, origins,
  reload commitments) plus owned module bodies released as workers finish
  emitting Compact modules.
- **Staged reclamation over naive topological streaming (P3):** Kagari's
  cross-package participation (`docs/spec/packages.md`) and consumer-only
  private generic specialization (`kagari-cli/tests/libraries.rs`) prevent
  closing upstream packages before seeing consumers. Bound live memory by
  releasing syntax/checked arenas after last use, streaming closed MIR/Compact
  windows under frontier-first byte reservations, and preserving single-large-
  package scalability.

### 2. Trial A, Trial B and sharded persistent reuse (replacing `KQRY\x01` caps)

Preserve the five distinct evidence lifetimes (`semantic_cache.rs`,
`persistence.rs`, `edits/candidates.rs`, `supplier.rs`, compiler `reuse.rs`)
while unifying their semantic validation rules:

- **Trial A (P0 — defer old admission):** make the bound previous delivery a
  single-use owned opportunity moved into `Projection`; run projected semantic
  checks, full physical comparison and both-sided independent-body
  classification **before** admitting the old graph (saving 71,507 verified
  slots per root on 1M ineligible sibling/gap **misses**; valid hits still
  admit the old graph unchanged).
- **Trial B (P1 — frozen retry & lazy CLI history):** after projected workers
  join and cancellation passes, move selected clean body records out of `next`
  into a read-only frozen retry input; search `resident -> frozen -> previous ->
  recompute` and directly promote the **exact validated `BodyCandidate` payload
  handle** (closing the multi-source expansion risk in `Layer::promote`, where
  re-selecting by key after adding same-key `frozen` alongside `previous` could
  validate the new candidate yet promote stale `previous[key]`, rather than a
  confirmed live-code bug today). Verify same-key / different-content /
  dual-source ordering against a forced fresh-root full oracle. Isolated
  Trial B measurement may proceed early, while reuse and sharded publication
  depending on fine-grained invalidation must wait until these payload and
  `AnyTrait(H)` read contracts pass. Separately trial lazy CLI history restore
  that skips optional hints on predecessor drift alone (without
  `require_current`), while still aborting on clean-epoch invalidation, unsafe
  ownership or cancellation.
- **Sharded persistent body store & declaration regions (P2):** keep current
  `KQRY\x01` caps (4,096 entries / 16 MiB body layer / 64 MiB CLI reads) only
  as P0-P1 experimental controls. For 1M-10M scale, replace aggregate session
  selection and whole-layer rewriting with immutable per-module/package indexed
  segments (writing only changed shards, referencing unchanged immutable records
  without re-encoding, under independent configurable disk/index/decode/staging
  budgets). Expand persistent owner identity and ordered read validation
  incrementally from free scalar functions to methods, constants, generics,
  closures and async bodies; **never retire `workspace_key` prematurely**
  (retire only per proven query family, falling back conservatively to full
  invalidation whenever Topic 6's `AnyTrait(H)` read set is unclosed, and
  preserving Topic 6's text fence). Pair with `incremental-compilation.md`'s
  declaration-region + reverse-reader invalidation so single-large-package
  edits stay local.

### 3. Separate compilation (`LibraryUnit`), `PackageBatch` and Core/Std evidence

Live 1M measurements (`docs/performance/architecture/delivery.md`) showed split
source saved 90.0% while explicit `.kmeta`/`.kimpl` pairs saved -1.3% because
each client re-checked and emitted all 71,507 functions after private edits
changed pair keys.

- **In-process SDK supplier reuse (P1):** after canonical grammar validation,
  checking, provider admission and exact reprojection succeed on an external
  `LibraryUnit`, detach `CheckedSupplier` (captured before consumption in
  `unit/receiving.rs`) for reuse across a shared acquisition under exact
  document/dependency checks.
- **Defer relocatable closed `.kimpl` (P3):** first attribute grammar
  reconstruction, supplier Sema, reprojection, non-generic lowering, generic
  lowering, MIR passes and archive encoding separately; build relocatable
  closed non-generic code only if non-generic lowering dominates, preserving
  consumer specialization and independent final verification.
- **Core/Std prechecked semantic evidence (P3, joint with Topic 6):** carry
  full checked generic/default/private bodies, associated outputs, positive/
  negative dependencies, constants, profile/prelude variants and diagnostics —
  never substituting `ExecutableModule` for Sema inputs.

### 4. Bounded parallelism and delivery path (no `kagari-driver` crate)

Initial concrete lowering, MIR verify/opt, Compact emission and Compact
verification already run in parallel. Keep orchestration in SDK `Driver` behind
`05`'s typed request boundary (preserving `kagari-analyzer`'s zero dependency
on compiler/runtime crates under `check_features.py`):

- **Parallel 64 KiB LZ4 archive blocks (P1):** parallelize existing independent
  64 KiB blocks in `wire/archive/{manifest,directory}.rs` with byte-identical
  output and **frontier-first memory reservation** (reserving earliest
  outstanding block credit first so later workers cannot starve the ordered
  consumer).
- **Conflict-free later-round lowering windows (P2):** keep one `InstancePlanner`
  admission writer and preserve shared recursive ancestry counters
  (`recursion.rs`, preventing out-of-order budget exhaustion); process only
  proven disjoint-ancestry prefixes in parallel and commit in deterministic
  order.
- **10M fresh delivery critical path (P1 same-process export + P3 offline rebuild):**
  in the paired 10M edit probe (`docs/performance/edits.md`), acquisition
  (3.739 s), old admission (4.855 s), encoding (2.768 s) and reopening with
  verification (3.294 s) sum to 14.656 s against an 18.732 s midpoint
  (reassembly 0.843 s, ~3.233 s residual before overlap adjustment). Split the
  two delivery verification costs cleanly:
  1. **Same-process export (`-3.294 s` upper bound, P1):** replace
     `Delivery::project`'s unconditional `verify_export` reopen (and the
     standalone equivalent at `kagari-cli/src/standalone.rs`) with an
     internally owned `PackageProduct::encode_delivery` that reuses existing
     BLAKE3 `Record::bind` over the exact generated root + ordered companion
     bytes, skipping redundant reopen/graph comparison in normal optimized CLI
     builds while retaining full round-trip verification in `debug_assertions`,
     tests, image-generation acceptance and explicit `--verify-export` (update
     `docs/architecture.md` and `docs/spec/toolchain-tools.md`).
  2. **Prior-process `target/kagari` rebuild (`-4.855 s` upper bound, P3 measurement-gated):**
     **reject digest-only verification bypass.** `source/reuse.rs` already
     computes a domain-separated BLAKE3 binding over record + ordered delivery;
     `Previous::admit` is expensive because `verify/rebuild.rs` consumes derived
     flow, liveness, layout and certificate tables from `VerifiedCompactProgram`
     that a digest cannot supply. After same-process export ships and P0
     timelines re-measure residual rebuild cost, separate build-only offline
     assembly from executable admission — carrying a narrow **offline rebuild
     base** (unchanged editable records + declaration/relocation contracts,
     validating changed bodies and affected contracts without manufacturing an
     executable verification seal), paired with process-local retained
     `VerifiedCompactProgram` for resident tools, while keeping full
     independent admission for every external executable, exact cache hit and
     patch. Also evaluate parallel record encoding if encoding dominates.

## Remaining steps and acceptance

| Phase | Scope | Acceptance gate |
| --- | --- | --- |
| **P0 · Baseline & Trial A** | Record simultaneous live memory per stage, concurrent process-tree peak and concurrent stage spans on a shared wall-clock timeline per run; drop CLI `prior` before `Delivery::project`; implement `05` Trial A; split semantic vs executable reuse counters. | Report unattributed wall time per run by subtracting the union of stage intervals from elapsed process time. Zero old admissions on ineligible sibling/gap/demand/supplier **misses** (saving 71,507 slots/root at 1M; valid hits keep old admission unchanged); 1/1/2 emitted functions on private/leaf/mixed hits; identical ordered JSON, `KG_BLOCKED` and prior runnable outputs. |
| **P1 · Trial B, export & overlap cuts** | Internally owned `PackageProduct::encode_delivery` + existing `Record::bind` (skipping redundant release reopen; keeping `debug_assertions`/tests/`--verify-export` round-trip); `05` Trial B frozen retry + direct validated `BodyCandidate` payload promotion (closing the multi-source `Layer::promote` expansion risk; isolated measurement may start early); lazy CLI history read; validation-only pre-pass MIR sink; dense semantic slots trial; consuming MIR emission; parallel 64 KiB LZ4 blocks with frontier-first budget; SDK shared external `LibraryUnit` receive. | Zero redundant export reopen on optimized CLI builds while independent readers still reject malformed outputs; reduced retry solver work with same-key / different-content / dual-source order verified against forced fresh-root full oracle; byte-identical parallel LZ4 output; measured combined peak (never summing individual savings); reject any candidate with semantic drift or >5% hit/peak regression. |
| **P2 · Sharded store & regions** | (Gated on Trial B payload promotion & Topic 6 `AnyTrait(H)` closed-read contract) Immutable sharded per-module/package body store lifting 4,096 / 16 MiB caps; expand persistent coverage (methods/constants/generics/closures/async) retiring `workspace_key` only per proven family (conservative full invalidation when unclosed); declaration-region + reverse-reader invalidation; conflict-free later-round lowering windows. | Work proportional to affected dependencies including single-large-package edits; >99% body reuse where eligible with full forced-build parity; private `+16`, generic `+650` and viewer `i64 -> bool` edit controls pass. |
| **P3 · 10M matrix (Step 20-22)** | Frontend/Sema arena reclamation (guided by P0 peak attribution); streaming closed MIR/Compact windows; joint Topic 6/7 Core/Std semantic evidence; measurement-gated build-only offline rebuild base (replacing prior-process full verification without manufacturing executable seals) & conditional relocatable `.kimpl` / parallel record encoding. | Complete Step 20 (1M) -> Step 21 (2M/5M) -> Step 22 (10M) across single, split and source-removed pairs (both roots; working set / private commit / Rust heap reported separately) meeting roadmap statistics: **>=5 cold runs** (check <=60 s, KAPP <=180 s, peak <=12 GiB), **>=20 primed fresh runs** (P95 <=5 s), **>=100 resident samples** (P95 <=500 ms), with **10,000-edit sustained control reported separately** and independent external admission intact. |
