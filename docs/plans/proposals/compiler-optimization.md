# Compiler optimization, JIT/AOT middle-end and reload invalidation

## Status and links

Converged candidate design (Topic 3); implementation is deferred.
[Architecture](../../architecture.md), [execution](../../spec/execution.md),
[JIT](../../spec/jit.md), [Compact bytecode](../../spec/bytecode.md),
[module activation](../../spec/module-activation.md) and
[codegen backend](../../spec/codegen-backend.md) remain authoritative.

Aligned with [Architecture overview](architecture-overview.md),
[03 · Compiler & MIR](architecture/compiler-and-mir.md),
[06 · Linking & code management](architecture/linking-and-code-management.md),
[11 · Native optimizer](architecture/native-optimizer.md),
[shared codegen](shared-codegen.md), [native call ABI](native-call-abi.md)
and [GC, heap and collections](gc-heap-and-collections.md).

## Goal and non-goals

Close the remaining JIT-code gaps on AWFY (`CD 2.01x`, `DeltaBlue 2.07x`,
`Queens 1.97x`, `Bounce 1.73x`, `Havlak` JIT share) and cut wasted Eager/Tiered
compilation work **without** breaking source-free `.kbc` admission, VM/AOT-load
feature boundaries (`scripts/check_features.py`), cancellation poll invariants
or hot-reload recovery (`retained`/`rebound`).

**Explicitly rejected directions (do not re-introduce):**

- Wholesale relocation of `kagari-bytecode/src/native/` + `kagari-exec/src/jit.rs`
  or deleting `verify/{groups,frame,iteration}` and `code/fixed/ranges.rs` (VM
  and `aot-load` consume `ProjectionFacts::prepare`, `local_roots` and counted
  iteration, and feature checks forbid linking `kagari-codegen` into them).
- Deleting `general` recovery or `tier/retained.rs` (`JSON`, `DeltaBlue`, `CD`
  and `Havlak` wrappers already rely on `general` on first run when `PROOF_FANOUT`
  rejects `current`, and dropping `retained.rs` risks 385.75x reload cliffs).
- Making `origins::verify` debug-only (it enforces Release cancellation-poll
  coverage on SSA cycles, scope provenance, hidden receivers and borrowed roots).
- Partial Cranelift `AliasRegion` tagging in `payload.rs` alone, blanket
  managed `readonly`, or global Eager `OptLevel::Speed` (+10.4% compile time
  with no warm gain in prior controls).
- Unmeasured in-place `OptFunc` dirty-flag mutation, universal `BackendBuilder`
  (`CG01–05`), generic MIR fixed-library inlining, unconditional MIR `Range`
  lowering, or copying a flat `Box<[*const PreparedFunc]>` on every reload commit.

## Key decisions and invariants

### 1. Unified execution modes and clear fact ownership across crates

Keep the existing pipeline stages and present three clear product tiers (five
execution/deployment strategies) with explicit SDK boundaries instead of
merging crates or adding a hidden `Auto` switch:

| Mode | Product role | Optimization & binding | Hot reload |
| --- | --- | --- | --- |
| **VM** (default) | Zero compile, tiny footprint, WASM, debugging, one-shot scripts | Portable MIR + optional link prep (`groups`, `frame`, `Range`) | Full |
| **Eager JIT** (Cranelift) | Primary workhorse for small projects, short compute scripts, benchmarks, `require_jit_entry` | Shared `Graph::optimized(Current)` + foreground full compile | Full (with `retained`/`rebound`) |
| **Tiered JIT** (Cranelift) | Primary workhorse for large projects controlling startup compile latency | Same optimizer (`Current`); zero foreground machine compile, on-demand background worker (`LOOP=8`/`COLD=64` entry sampling; note projection still runs at link until deferred) | Full |
| **Reloadable AOT** (Cranelift DLL) | Compiler-free offline deployment with compatible bytecode patches (`AllowFallback`) | Shared `Graph::optimized(Rebindable)` + single-function `Guards` (restoring dropped `object_bodies` guards while keeping `requires_core` admission); zero cross-function inline | Bytecode patches under `AllowFallback` (rejected under `RequireEntry`) |
| **Static AOT** (LLVM DLL) | Compiler-free fixed deployment targeting deep offline optimization | Shared `Graph::optimized(Rebindable)` + `Schedule::offline` scalar `fastcc` DAG + LLVM O2; bounded static inlining deferred to P3 until synthetic 24-bit trap/20-bit poll origins, single-function fallback and LA02 Win64 stack reconciliation land | Prohibited |

- **Explicit SDK & Runtime API (`EngineBuilder` + low-level config):** Replace
  the asymmetric `with_jit()` / `with_tiered_jit()` and implicit
  `require_jit_entry` fallback (which silently forces Eager on Tiered or starts
  an unused worker) with explicit `with_jit(JitMode::Eager | JitMode::Tiered)`.
  Keep `AotPolicy` (`RequireEntry` vs `AllowFallback`) and `link_aot` separate.
  Do not add an `Auto` mode based on function/KBC size. Split the
  [current JIT test](../../../crates/kagari/tests/compact_jit/tiered.rs#L476-L546)
  into three cases:

  1. Replace the implicit Eager success with explicit rejection of
     `Tiered + require_jit_entry` in both setting orders through `EngineBuilder`
     and low-level post-construction configuration (`api/engine.rs`,
     `compact/jit.rs`). Apply the same checks to `VM + require_jit_entry`.
  2. With explicit `Eager + require_jit_entry`, verify native entry on the
     first call and after hot reload. Reject an unsupported entry replacement
     and verify that the prior native entry still runs.
  3. Preserve interpreter fallback for non-required functions, including an
     over-budget replacement of `step` while `main` remains native.

```text
Compiler / MIR        -> reload-independent static passes + committed demand
Verified Compact      -> (1) mandatory legality verification -> (2) optional link prep
Runtime Link Prep     -> provider/slot/version authorization -> VM | Native projection
kagari-codegen        -> private-candidate atomic SSA optimizer (inline, escape, memory,
                         guards, liveness, Release origins::verify, dependencies)
Cranelift / LLVM      -> JIT (Eager / Tiered: Current) vs AOT (CL Reloadable / LLVM Static)
Runtime Publication   -> exact reverse dependency index, revocation, retained/rebound
```

- Separate **mandatory verification** from **optional link preparation**
  (grouping, frames, `Range` recognition) so optional optimization failures
  never reject valid Compact bytes.
- Keep `ProjectionFacts::prepare` shared with VM and `aot-load`; narrow
  `kagari-exec`'s IR surface incrementally by moving optimizer-only state
  (`WorkingSet`, `FrameFits`, `Probe`, `ReleaseWindow`) into `kagari-codegen`
  and splitting `PollSite::in_frame` encoding from compile-time scope lookup.
- Keep `Emit` and `Memory` traits; extract operations from Cranelift's
  `lower/managed/` only when a second backend (LLVM) actually implements them.

### 2. Cranelift 0.139.1 aliasing and optimization policy

- **Dynamic `AliasRegion` requires a complete access inventory.** Cranelift
  0.139.1 (`alias_analysis.rs`) treats untagged accesses as an implicit `other`
  region **disjoint from every named `AliasRegion`**. Never enable `AliasRegion`
  in `lower/payload.rs::flags` alone: object construction (`lower/allocation.rs`),
  `managed.rs::prefix_word`, `call.rs::field_argument`, `direct.rs` and
  `payload.rs` must share a complete region assignment first. Merge `Unaligned`
  with `Elements` (matching LLVM's 4 TBAA classes).
- **No blanket managed `readonly`.** `Area::Header` covers mutable GC flags and
  card bytes (`barrier()`), and `JitBanks` moves across callbacks/reentry
  (`refresh_jit_banks`). Mark `readonly` only on individually proven immutable
  context fields (`struct_epoch`, `cancel_flag` pointer, never the atomic flag
  target itself).
- **Selective e-graph over global `Speed`.** Because `lower.rs` already runs
  explicit `egraph_pass` on loops/installed/scoped functions, `OptLevel::Speed`
  mainly expands e-graph coverage at higher compile cost. Keep selective
  e-graph on Eager (testing `Speed` only on Tiered workers and offline AOT,
  ensuring post-optimization CLIF verification remains intact).

### 3. Eliminate wasted code emission without breaking recovery

- **Attribute compile cost first.** Extend `KAGARI_JIT_PLAN_TIMES` to split
  projection, graph, inline, analysis, `origins::verify`, `current`, `general`,
  `core`, `adapter`, e-graph, and rejected `current` counts.
- **Cut doomed emissions before touching `general` semantics:**
  1. Move final structural assumptions ahead of emission and share one bounded
     proof walker (`PROOF_FANOUT` / `RECOVERY_WORK`) between codegen and
     Runtime. Skip doomed public `current` wrappers while preserving distinct
     internal states (complete single-copy vs general-only pending recovery vs
     private-only) so retry/sampling is never suppressed.
  2. Separate private machine records (`private core` bytes, origins, stack
     bounds, dependency evidence) from public ABI adapters/generals in
     `JitImage` and `jit::validate`, dropping redundant public adapters for
     private-only imports.
  3. Retain `general`, `Selection::detached`, and `Selection::retained`
     (`rebound`) so hot retained closures and tight-stack callers stay native.
     Trial Eager parallel machine compilation (`Context::compile` + ordered
     `define_function_bytes` via `try_for_each_ordered`, 1/2/4 jobs) in P2 only
     after P0 attribution shows machine compilation dominates Eager startup;
     trial optional Tiered lazy `general` only in P3.

### 4. Optimizer commit model and targeted runtime wins

- **Unified private-candidate atomic commit:** Unify `Graph::edit` and
  `Expander::transform` behind one private-candidate commit that publishes body,
  facts and `memory_assumptions` together (fixing post-`edit` assumption
  insertion in `memory.rs`), keeping Release `origins::verify` on transformed
  bodies and full-solve `Guards::analyze`. Pull this commit refactor ahead of
  P2 if any earlier rewrite pass depends on atomic body/facts/assumption
  publication. Trial selective fixed-CFG `liveness` repair only if compile
  profiling justifies it.
- **`ArrayRepeatScalar` fast path (P0 design / post-Stage-0 merge):** `Queens`
  (1.97x) hits 40,000 scalar repeat helpers because `lower.rs` only accelerates
  `ArrayKind::Ref`. Add a non-collecting `try_repeat_scalar` Runtime leaf
  (reusing `ArrayInit::RepeatScalar`, `admits`, `try_array`, preserving
  `u64->u32`, `ceiling`, staged roots and single-evaluation miss semantics)
  before considering fixed-width CLIF unrolling. **Ordering gate:** attribution,
  design and baseline for allocation fast paths touching `vm/jit.rs`,
  `heap/arrays.rs` or `lower.rs` may proceed in parallel with Topic 2 Stage 0,
  but **merging them into production fast paths must run serially after
  Topic 2 Stage 0 (H1/H2 and relevant M5–M7)** so no fast path bypasses
  unified GC pressure/stress admission.
- **`ReadRoot`, `BindArrayLength` and guarded LICM (P1–P2):** Forward `ReadRoot`
  inside non-collecting regions using proper `CopyRoot`/root homes (never raw
  integer copies), expand `BindArrayLength` reuse, and extend loop-body scalar
  LICM only where zero-trip, early-break and alias-write safety are proved.
- **Conservative `DefinitelyHostFree` capture proof (P1–P2):** Derive
  `DefinitelyHostFree` vs `MayContainHost` bound to **final values and
  installed revisions** (defaulting generics, open interfaces, unknown
  closures, mutable aliases, Cells, Futures and opaque Native payloads to
  `MayContainHost`) from the final verified Compact type graph with reload
  dependencies, unlocking safe closure SROA (`Havlak::chase_predecessors`, `CD`)
  while preserving `check_parkable` DFS on unknown captures/mutable aliases
  and guarding against post-revocation residual Host proxies.
- **Better `CallClosure` ranking & `Dependency::Receivers` (P1):** Rank
  candidates (exact constructor > incoming source > immutable prefix > hotness >
  stable tie-break) before the 8-arm cutoff, retain dynamic miss fallback, and
  emit actual `Dependency::Receivers` whenever closing a receiver set.
- **Topic 1-gated inlining (P3):** Once [Topic 1](native-call-abi.md)'s
  verified semantic transition contract and recovery path (whether via
  `UserStackMap` or a winning fixed-cursor shadow-root fallback) provide
  logical `InlineScope` provenance (definition + descriptors, not bare `u16
  struct_epoch`) and collecting-call recovery, lift `inline.rs` bans on
  collecting residual calls and banked bounded self-recursion, plus
  cross-safepoint `ReadRoot` reuse.
- **Low-risk MIR & VM wins (P0–P1):** Reuse `BlockDominance` from MIR `memory`
  to adjacent `cse` when CFG is unchanged; merge `SetStructFieldScalar`'s double
  check in `vm/aggregate.rs::try_field`; cache `lease_literals` only after the
  first actual `LoadString` hit in the current execution frame/table lease;
  cache resolved `Unit` positions in `BodyRef` (preserving O(affected pages)
  `BindingPages` reload) and specialize hot integer arithmetic handlers rather
  than duplicating the entire `interpret` loop. Evaluate `Option<String>`
  `EnumStorage::Direct` independently alongside Topic 2's short-string pool.

### 5. Mature compiler precedents absorbed

- **HotSpot C2:** Exact dependency registration (`Binding`/`Definition`/
  `Receivers` including folded/eliminated calls), distinguishing non-escaping
  vs scalar-replaceable vs safepoint-recoverable, and allocation-aware inline
  profitability (without building dual C1/C2 compilers or Sea-of-Nodes).
- **V8 (Maglev / TurboFan):** Tiered compile effort, profitability-ranked
  inlining before truncation, commit-time dependency recheck and discarding
  stale worker jobs (without an arbitrary-PC general deoptimizer).
- **Cranelift / Wasmtime:** Supplying language-level layout/dependency/alias
  facts cleanly to Cranelift's e-graph and backend (without incomplete
  `AliasRegion` tagging or blanket `Speed`).
- **rustc MIR:** Static portable passes, same-CFG dominance reuse and
  post-transform verification (while keeping independent Compact verification).

## Remaining steps and acceptance

| Phase | Scope | Acceptance gate |
| --- | --- | --- |
| **P0 · Attribution, API & immediate wins** | Clean SDK/Runtime `with_jit(JitMode::Eager \| Tiered)` with explicit conflict rejection; restore final `Arc<Guards>` in `Graph::object_bodies` -> Reloadable Cranelift AOT (`object.rs`, keeping `requires_core` admission) **and measure AOT peak RAM immediately in P0**; add compile-stage/emission breakdown counters; design/baseline `ArrayRepeatScalar` non-collecting leaf (**serial merge into production fast path gated after Topic 2 Stage 0 H1/H2/M5–M7**); merge `SetStructFieldScalar` double check; first-hit `lease_literals` cache; MIR `memory -> cse` dominance reuse; paired `None`/manual/`Speed` control; complete managed memory access inventory. | Queens scalar-repeat hits verified with unchanged charge/faults after Topic 2 Stage 0; Cranelift AOT guard-elimination lowering tests and peak-RAM measurements pass with jobs=1/4; Builder and low-level APIs reject Tiered + required in both orders, explicit Eager + required passes first-call and reload checks, and non-required functions retain fallback; compile-time breakdown recorded. |
| **P1 · Cut wasted emission & safe load opts** | Share bounded `PROOF_FANOUT` precheck to skip doomed public `current` wrappers (preserving retry state); split private machine records from public adapters/generals in `JitImage`/`validate`; land full-inventory Cranelift 0.139.1 dynamic `AliasRegion`; non-collecting `ReadRoot` forwarding (`CopyRoot`), `BindArrayLength` & strictly-proved loop-body scalar LICM; final-value/version-bound `DefinitelyHostFree` closure proof with reload deps (unknown captures & mutable aliases still DFS); `CallClosure` ranking + `Dependency::Receivers`; VM `BodyRef` position cache & hot int-arith handlers. | Eager link time/text drops with `retained`/`rebound` intact; CLIF + execution parity across all AliasRegion counterexamples; zero regressions >5% on NA05-E / player-HP loop controls. |
| **P2 · Unified commit, Eager parallelism & wider SSA** | Unify `Graph::edit` + `inline` private-candidate commit (atomic `memory_assumptions`, Release `origins::verify` retained; pull earlier if an earlier rewrite depends on it); split optimizer-only IR variants out of `kagari-exec`; trial Eager parallel `Context::compile` + ordered `define_function_bytes` (1/2/4 jobs) if P0 shows machine-compile dominance; freeze compact AOT `Guards` slices only if P0 peak-RAM measurement requires it; trial fixed-CFG incremental `liveness`; scalar Phi forwarding; allocation-aware inline profitability. | Identical facts/decisions vs full derivation on rejected & accepted edits; 1/2/4-job Eager parity on bounds/origins/loop alignment; `scripts/check_features.py` passes cleanly. |
| **P3 · Topic 1-gated inlining, lazy general & Static LLVM** | (Gated on Topic 1's verified semantic contract & recovery — `UserStackMap` or winning shadow-root fallback) Full logical `InlineScope` provenance (definition + descriptors); collecting residual-call inlining; banked bounded self-recursion; cross-safepoint `ReadRoot` reuse; polymorphic speculative inlining; evaluate optional Tiered lazy `general`; bounded Static LLVM scalar inlining (after LA02 deployment, logical trap/poll origins, per-function compile fallback and Win64 stack reconciliation). | The revised `tiered.rs` and existing `facts.rs`, `materialization.rs`, `fields.rs`, `jit_roots.rs`, `fixed_library.rs` and `check_aot.py` suites pass; no recurrence of historical cliffs (retained loop 385.75x, 128/129 placement, 8/9 dispatch, 64/128/256 inline budget). |
