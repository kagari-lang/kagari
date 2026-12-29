# 10M-LOC compilation scalability: streaming builds, unified cache and peak memory

## Status and links

Design proposal only, based on `main @ 16f48867e`.
[Incremental compilation](../incremental-compilation.md),
[native execution](../native-execution.md) and the
[roadmap](../../implementation-roadmap.md#large-project-roadmap) own operating
targets (10M LOC: cold check <=60 s, cold KAPP <=180 s, peak RSS <=12 GiB, primed
fresh leaf build <=5 s, resident hot-reload publication <=500 ms).
Coordinate with [frontend and Sema](frontend-sema-lsp.md) and
[Compact bytecode slimming](compact-bytecode-slimming.md).

## Goal and non-goals

Eliminate the architectural walls that cause memory blow-up, cache thrashing and
serial bottlenecks when compiling and hot-reloading 1M-10M LOC workspaces (~400 MB
of `.kgr` source, ~100k-300k functions):

1. **Break the 6-generation simultaneous RAM pile-up:** release upstream IRs
   between stages immediately (Tier 1) and move cold builds to topological
   **per-package streaming emission** bounding peak RSS to
   `O(single_package * workers)` (Tier 2).
2. **Collapse 5 overlapping Sema/compiler caches into 1 sharded,
   dependency-tracked cache:** eliminate `KQRY\x01`'s 4,096-entry / 16 MiB cap
   and whole-workspace invalidation (`workspace_key`).
3. **Make `LibraryUnit` (`.kmeta` + `.kimpl`) a true separate-compilation
   boundary:** stop re-checking imported supplier bodies on every downstream build.
4. **Break the serial whole-program tail & extract `kagari-driver`:** parallelize
   monomorphization/emission by SCC/package and slim `crates/kagari` to a thin
   SDK facade (~1.5k LOC).

**Non-goals:** Do not impose arbitrary workspace-wide function/word ceilings,
weaken cross-package soundness or stale-supplier rejection, or require manual
package splitting to compile a 10M-LOC app.

## Key decisions and invariants

### 1. Peak memory: break the 6-generation RAM pile-up

In [`driver.rs`](../../../crates/kagari/src/engine/source/driver.rs), `Lowered<'a>`
borrows `&'a CheckedModule` and holds `CheckedCompilation<'a>` alive through
[`compact_emit`](../../../crates/kagari-compiler/src/bytecode/compact_emit.rs)
and `VerifiedCompactProgram`. At peak on 10M LOC, **six full-program generations**
sit in RAM at once: (1) `SourceSnapshot` (~400 MB), (2) `ParsedFile` + `HirNodes`,
(3) `CheckedProgram` + side-tables, (4) `VerifiedMirProgram` (with `O(N^2)`
per-instruction [`PointAnalysis`](../../../crates/kagari-mir/src/verify/analysis.rs)
and `BTreeMap` [`MirFunction`](../../../crates/kagari-mir/src/function.rs) slot
maps), (5) `CompactProgram`, and (6) `VerifiedCompactProgram` + LZ4 archive buffer.

- **Tier 1 (immediate, same build model — cuts peak RSS ~50-70%):**
  1. Drop `CheckedModule` and `CheckedCompilation` immediately after `prepare_mir`
     (extract only the compact source manifest if `retain_source == true`).
  2. Consume `VerifiedMirProgram` **by value per module** in `compact_emit`
     (dropping each `MirModule` as its Compact module finishes).
  3. Land block-only `PointAnalysis`, dense `Vec<SlotType>`, and skip pre-opt
     `analysis::build` in [`mir/program.rs`](../../../crates/kagari-mir/src/program.rs).
- **Tier 2 (structural — `O(single_package * workers)` peak RSS):**
  Compile packages in topological order: for each package emit its binary
  `.kmeta` (checked public interface + generic templates) + `Package.kbc` (closed
  non-generic bodies), immediately drop its Source/AST/HIR/Sema/MIR arenas, and
  keep only the compact `.kmeta` summary in RAM for downstream packages.

### 2. Unify 5 overlapping caches and lift 10M-LOC cache ceilings

Today five overlapping mechanisms fight over body reuse (~9.3k prod LOC = ~20% of
`kagari-sema`): [`semantic_cache.rs`](../../../crates/kagari-sema/src/db/semantic_cache.rs)
(whole-workspace `workspace_key`),
[`persistence.rs`](../../../crates/kagari-sema/src/db/persistence.rs) (`KQRY\x01`,
hardcoded **`MAX_ENTRIES = 4096` and `MAX_LAYER = 16 MiB`** — holding <2% of a
10M-LOC workspace!), [`edits/candidates.rs`](../../../crates/kagari-sema/src/db/edits/candidates.rs)
(raw-text `impl` slicing), [`supplier.rs`](../../../crates/kagari-sema/src/db/supplier.rs),
and `program/update.rs` / [`driver/incremental.rs`](../../../crates/kagari/src/engine/source/driver/incremental.rs).

*Causality:* On a 10M-LOC workspace, editing one function signature invalidates
`workspace_key` globally; meanwhile `KQRY\x01` caps at 4,096 non-async free
functions and re-encodes every record into one 16 MiB blob, causing near-0% hit
rate on fresh CLI builds.

**First-principles replacement (one Rustc-style green-dependency query cache):**
1. **Fine-grained body identity (no global `workspace_key`):** key each checked
   body (free functions, methods, async bodies and closures alike) by
   `(BodyIdentity, body_hir_hash)` plus its **recorded dependency fingerprint list**
   (only the declaration/signature/impl-bucket/constant digests that body actually
   read during checking — never unrelated modules).
2. **Green-edge promotion:** on a fresh process or resident edit, a cached
   `BodyFact` is valid iff `body_hir_hash` matches and every recorded dependency
   digest is unchanged (green). Editing a private leaf invalidates 1 body; editing
   one helper signature invalidates only its actual callers.
3. **Sharded content-addressed disk store:** shard cache records by package/module
   hash (no global 4,096-entry or 16 MiB ceiling; bounded instead by configurable
   LRU disk budget, e.g. 512 MiB–2 GiB, mmap/streamed per touched package).
4. **Retire legacy layers:** delete `KQRY\x01` monolithic blob codec,
   `edits/candidates.rs` text slicing and redundant 3-branch lookup waterfalls
   (`prior.function` -> `memo.get` -> `DiskBody::restore`).

### 3. True separate compilation for `LibraryUnit` (`.kmeta` + `.kimpl`)

Today [`engine/source/units.rs`](../../../crates/kagari/src/engine/source/units.rs)
already defines `LibraryUnit` (`metadata` + `implementation`), but cross-process
consumers still re-check imported supplier bodies and re-verify shared suppliers
across multiple roots (`game` + `viewer` sharing a diamond paid ~26.6 s of
duplicate supplier verification at 500k LOC).

- **Split interface from closed implementation:**
  - `.kmeta`: checked declarations, signatures, trait/impl headers, const values
    and serialized HIR/typed templates **only for generic / inlineable items**.
  - `.kimpl` / `Package.kbc`: already-checked, already-lowered MIR/Compact for
    non-generic concrete bodies.
- **Consumer contract:** downstream packages typecheck against `.kmeta` without
  re-running Sema on upstream non-generic bodies. Only newly demanded generic
  instantiations (e.g. `Vec<ViewerOnlyType>`) instantiate from `.kmeta` templates
  in the consumer. Stale-pair and provider-mismatch hashes still reject corrupt
  or mismatched supplier pairs before linking.

### 4. Break the serial whole-program tail and extract `kagari-driver`

At 10M LOC, Amdahl's law is dominated by four serial stages:
1. **Monomorphization worklist** ([`instances.rs`](../../../crates/kagari-compiler/src/source/lower/instances.rs)):
   partition demand discovery (cheap signature/callee graph closure) from body
   lowering/MIR emission, then run independent concrete body lowering + MIR passes
   in parallel with longest-body-first scheduling (Go-style priority queue) under a
   shared scratch memory budget and deterministic output ordering.
2. **Parallel per-package Compact emission & compression:** emit and LZ4-compress
   package records in parallel; assemble the final root `.kapp` manifest by
   concatenating pre-encoded package segments and relocating indices once.
3. **Eliminate triple cold verification:** combine with
   [Compact bytecode slimming](compact-bytecode-slimming.md) (single post-opt MIR
   verify + Tier 1 in-process emission + precompiled Core/Std interfaces).
4. **Extract `kagari-driver` from `crates/kagari`:** ~90% of `crates/kagari/src/`
   is compiler driver, incremental store and bundled-image orchestration. Move it
   into `kagari-driver` so `kagari-cli`, `kagari-analyzer` and the thin `kagari`
   SDK facade share one build/cache engine with zero divergence.

## Remaining steps and acceptance

| Phase | Scope | Deletions / simplifications | Acceptance gate |
| --- | --- | --- | --- |
| **S1 · Tier 1 lifetime & MIR memory cut** | Drop `CheckedModule` after `prepare_mir`; consume `VerifiedMirProgram` per module in `compact_emit`; land block-only `PointAnalysis`, dense `Vec<SlotType>` and skip wasted pre-opt `analysis::build`. | Eliminate 6-generation RAM overlap and redundant pre-opt MIR liveness pass. | Peak RSS on 1M mixed KAPP build drops by >=40%; cold KAPP wall time drops measurably; byte-identical verified outputs. |
| **S2 · Unified green-dependency cache** | Replace the 5 Sema caches + `KQRY\x01` (4,096/16 MiB cap) + global `workspace_key` with one per-body dependency-tracked cache backed by a sharded per-package disk store covering methods, async and closures. | Delete ~5-8k LOC of overlapping cache layers and `KQRY\x01` monolithic codec. | Fresh primed 1M/10M leaf rebuild drops toward <=2 s / <=5 s (P95) with >99% body reuse; forced-build parity matches 100%. |
| **S3 · True `LibraryUnit` & streaming builds** | Upgrade `LibraryUnit` so downstream consumers import `.kmeta` without re-checking upstream non-generic bodies; stream per-package emission + parallel compression; parallelize concrete body lowering in `instances.rs`. | Eliminate duplicate cross-root supplier re-checking and monolithic whole-workspace RAM retention. | 10M cold KAPP peak RSS <=12 GiB, cold check <=60 s, cold KAPP <=180 s; diamond shared-supplier builds verify upstream once. |
| **S4 · `kagari-driver` extraction** | Extract `crates/kagari/src/engine/` driver/cache orchestration into `kagari-driver`; wire CLI, SDK and `kagari-analyzer` onto one shared driver/cache owner. | Shrink `crates/kagari` to a ~1.5k LOC thin public facade. | Zero CLI/SDK/LSP cache divergence; all workspace, hot-reload and 1M/10M scale acceptance gates pass. |
