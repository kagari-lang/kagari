# Compiler optimization, JIT/AOT middle-end and reload invalidation

## Status and links

Converged, audited candidate plan (Topic 3), synchronized to `main` after
Topic 1 (`UserStackMap`, FP `NativeSegment` chain, `stop_epoch`), Topic 2
(`H1`/`H2`, adaptive K=1, inline short `repeat_ref`, specialized `String::slice`),
shipped `verify/host_free.rs`, shipped VM `BodyRef` position caching, Phase 7
lazy diagnostic maps, and direct MIR integer `Range` lowering.

- **Authoritative contracts:** [Architecture](../../architecture.md),
  [Execution](../../spec/execution.md), [JIT](../../spec/jit.md),
  [Compact bytecode](../../spec/bytecode.md),
  [Module activation](../../spec/module-activation.md),
  [Codegen backend](../../spec/codegen-backend.md).
- **Aligned plans:** [Architecture overview](architecture-overview.md),
  [03 · Compiler & MIR](architecture/compiler-and-mir.md),
  [06 · Linking & code management](architecture/linking-and-code-management.md),
  [11 · Native optimizer](architecture/native-optimizer.md),
  [Shared codegen](shared-codegen.md),
  [Native call ABI](native-call-abi.md),
  [GC, heap and collections](gc-heap-and-collections.md),
  [LLVM AOT](../llvm-aot.md).

## Goal and non-goals

Consume verified facts Kagari already establishes, eliminate wasted Eager/Tiered
machine compilation, and close measured warm AWFY gaps (`Queens`, `Bounce`,
`CD`, `DeltaBlue`, `Havlak`, rebaselined on current `main`) without breaking
source-free `.kbc` admission, feature boundaries (`scripts/check_features.py`),
cancellation/trap origins, GC root/stress invariants, or hot-reload recovery.

### Already landed or retired (do not rebuild)

- **Host-free layout/capture proofs:** `crates/kagari-bytecode/src/verify/host_free.rs`
  (including mutable Host-free layouts) and its native closure wiring are
  shipped; Topic 3 only diagnoses remaining closure SROA rejections.
- **VM `BodyRef` member cache:** shipped in `crates/kagari-runtime/src/code.rs`
  and `code/selection.rs`.
- **Direct MIR integer `Range` lowering & general `Guards` inequality refinement:**
  shipped; do not recreate link-time range witnesses or iteration recognizers.
- **Topic 1 physical recovery & Topic 2 H1/H2/W6:** `UserStackMap` + FP segments
  + `stop_epoch` and H1/H2 allocation protocols are shipped; drop alternative
  shadow-root selection discussion.

### Explicitly rejected or deferred out of Topic 3

- **Static LLVM bounded cross-function inlining:** returned to
  [LLVM AOT](../llvm-aot.md) (blocked on LA02 Windows deployment and Win64 stack
  reconciliation).
- **Full `kagari-exec` optimizer-IR relocation:** decoupled from the performance
  chain; keep `ProjectionFacts::prepare` shared with VM and `aot-load`, and only
  split `PollSite` scope resolution (`working.rs`) when independently justified.
- **Tiered lazy `general`, `Option<String>` `EnumStorage::Direct`, global Eager
  `OptLevel::Speed`, dynamic scalar-repeat tables, and arbitrary-PC
  deoptimization:** deferred or rejected absent new measured evidence.
- **Deleting `general` recovery or `tier/retained.rs`**, making `origins::verify`
  debug-only, partial Cranelift `AliasRegion` tagging, blanket managed
  `readonly`, or unmeasured in-place `OptFunc` mutation remain rejected.

## Key decisions and invariants

### 1. Explicit execution modes and clean SDK/Runtime configuration

Keep five clear execution/deployment strategies (VM, Eager JIT, Tiered JIT,
Reloadable Cranelift AOT, Static LLVM AOT) with no hidden `Auto` mode:

- Replace asymmetric `with_jit()` / `with_tiered_jit()` and implicit
  `require_jit_entry` coercion (which currently forces Eager or starts an unused
  worker; update [`docs/spec/jit.md`](../../spec/jit.md) first) with explicit
  Runtime-owned `JitMode::{Eager, Tiered}` exposed through `EngineBuilder` and
  low-level configuration.
- Validate conflicts in both setting orders (`Tiered + require_jit_entry` and
  `VM + require_jit_entry` rejected explicitly; no worker spawned on rejected
  builder configs; keep `AotPolicy` / `link_aot` independent).
- Split [`tiered.rs`](../../../crates/kagari/tests/compact_jit/tiered.rs) into
  conflict rejection, explicit `Eager + require_jit_entry` (first call, reload,
  and failed-replacement rollback), and non-required fallback coverage.

### 2. Compile attribution first and Reloadable AOT `Arc<Guards>`

- Extend `KAGARI_JIT_PLAN_TIMES` first (Phase 0.1) to split installation,
  projection, graph/expansion/escape/memory/analysis/verification, scheduling,
  separate `current`/`general`/`core`/`adapter` emission, e-graph, machine
  compile, publication, and proof-rejection counts.
- Restore final `Arc<Guards>` in `Graph::object_bodies` -> `CL/object.rs` via a
  minimal `ObjectInput { body, has_polls, guards }` (moving the `Arc`, dropping
  other `Analysis` scratch, keeping `requires_core` independent of `Guards`).
  Measure jobs=1/4 peak RAM immediately; only freeze compact AOT `Guards` slices
  in Phase 3 if peak RAM regresses.

### 3. Unified candidate publication and wasted-emission elimination

- **Pull atomic publication into Phase 1.1** ahead of new memory rewrites:
  unify `Graph::edit` and `Expander::transform` behind one private-candidate
  transfer publishing body, final analysis, and `memory_assumptions` together
  (fixing post-`edit` map insertion in `memory.rs`), while preserving the
  explicit distinction between scope-preserving edits and scope-adding inlines,
  Release `origins::verify`, and full `Guards::analyze`.
- **Separate machine evidence from public callability:** split private machine
  records (`core` text, origins, stack bounds, `UserStackMap`, assumptions) from
  public callable entries (`current` adapter, `general`, leaf export) in
  `JitImage` and `RT/compact/jit.rs` so private-only imports drop redundant
  public adapters and generals without weakening machine-map validation.
- **Pre-emission structural proof precheck:** share one bounded structural
  walker (`PROOF_FANOUT = 32`, `RECOVERY_WORK = 32768`) in `kagari-exec` to skip
  predictably doomed public `current` wrappers while keeping Runtime authoritative
  over live body identity/publication and keeping distinct internal states
  (assumption-free single copy vs general-only pending recovery vs worker skip).
  Keep `retained`, `rebound`, and `allows_retained_current` exclusions intact.

### 4. Targeted warm-execution optimizations and soundness redlines

- **`ArrayRepeatScalar` Runtime leaf (Queens):** W6's shipped inline `repeat_ref`
  table is ref-only and requires `len < 16`, excluding half of Queens' length-16
  scalar arrays. Land a non-collecting `try_repeat_scalar` Runtime leaf first
  (covering all scalar kinds and lengths), strictly obeying **H1** (renew heap
  loan on every hit/miss exit) and **H2** (preserve both evaluated `seed` and
  `count` across stress preflight with post-poll recovery and no second poll).
- **Safe SSA load/length/closure/LICM wins:**
  - *Non-collecting `ReadRoot` forwarding:* forward dominating same-field
    reference loads via `CopyRoot` inside non-collecting regions only (never
    across collecting calls initially, even on immutable fields, because old
    machine addresses/homes can lose validity).
  - *`BindArrayLength` alias preservation:* track immutable length by SSA/value
    identity across copies, inline params, and joins (never by mutable home).
  - *Closure candidate ranking & SROA:* rank `CallClosure` candidates (exact
    constructor > incoming SSA provenance > immutable capture prefix > stable
    tie-break) before truncation; emit `Dependency::Receivers` only when a
    rewrite relies on a closed interface set. Instrument remaining closure SROA
    rejections (`Havlak::chase_predecessors`, `CD`) on top of shipped
    `host_free.rs` without caching dynamic `check_parkable` walks on mutable
    objects.
  - *Guarded loop-body scalar LICM:* hoist only invariant, dominating,
    non-trapping, alias-safe reads on guaranteed/guarded edges (never adding a
    bounds fault to a zero-trip or early-break loop).
- **Experimental Cranelift 0.139.1 dynamic `AliasRegion`:** Cranelift treats
  untagged accesses as an implicit `other` region **disjoint from every named
  region** (`cranelift-codegen-0.139.1/src/alias_analysis.rs`). Any trial must
  classify the **complete** access inventory — `payload.rs`, `allocation.rs`
  constructors, `managed.rs` (`prefix_word` and `Root::Capture` via `bank_word`),
  `direct.rs`, `flow.rs`, `roots.rs`, `call.rs`, `text.rs`, `bulk.rs` — keeping
  mutable `Header`/card bytes and `JitBanks` non-readonly and verifying Release
  CLIF under `Speed` controls. Land only if CLIF and benchmarks confirm net wins.
- **Low-risk MIR/VM wins:** reuse `BlockDominance` from MIR `memory` to `cse`
  only when no CFG edge changed; fuse VM `SetStructFieldScalar` into one checked
  heap write preserving `ObjKind::Fields` + mutability checks; add VM-only
  first-hit `lease_literals` caching (leaving `spec/jit.md` native ingress
  attachment intact).

### 5. Phase 4 logical recovery gate (what Topic 1 did and did not unlock)

Topic 1 solved **physical** native activation recovery (`NativeSegment`,
`UserStackMap`, `BridgeSink`, `GuardFloor`). Broad collecting inlining and
banked recursion require **logical** activation recovery:

- Inlined callee roots become `Home::Local` (absent from original Compact root
  maps), while [`docs/spec/jit.md`](../../spec/jit.md) currently requires empty
  root maps on `Call`/`Effect`/`Adapter` stops and forbids inlined operations
  from adding visible Script frames.
- Retained callers cannot share `JitVmCtx.struct_epoch` with expanded current
  callees; logical scopes must resolve exact `Selection` (`BodyRef` +
  `Arc<Descriptors>`) at installation/adoption while respecting 20/24-bit poll
  and trap origin bounds.
- Never treat `stop_epoch` as evidence that a mutable heap field was unchanged.
  Phase 4 remains gated on Phase 0–2 measurements and a reviewed logical
  recovery contract.

## Remaining steps and acceptance

Execute Phases **0 -> 1 -> 2** first, rebaseline AWFY and compile times, then
select only data-justified Phase 3 items and decide Phase 4 entry.

| Phase | Ordered commits / scope | Exit gate |
| --- | --- | --- |
| **Phase 0 · Attribution, API & low-risk wins** | `0.1` `KAGARI_JIT_PLAN_TIMES` stage/emission breakdown; `0.2` explicit `JitMode` + conflict rejection (`spec/jit.md` first); `0.3` Reloadable AOT `Arc<Guards>` + jobs=1/4 peak RAM check; `0.4` conditional MIR `memory -> cse` dominance reuse; `0.5` fused VM `SetStructFieldScalar`; `0.6` VM first-hit `lease_literals` cache; `0.7` `ArrayRepeatScalar` non-collecting Runtime leaf with full H1/H2 recovery. | Attribution baseline recorded; invalid JIT configs rejected with zero worker startup; AOT guard elimination & peak RAM measured; Queens scalar-repeat lengths `0..17+` & H1/H2 `gc-stress` pass. |
| **Phase 1 · Atomic commit & wasted emission** | `1.1` unified private-candidate commit + atomic `memory_assumptions`; `1.2` separate machine evidence vs public entries in `JitImage`/`validate`; `1.3` drop private-only adapters/generals; `1.4` shared bounded `PROOF_FANOUT` structural precheck; `1.5` reconcile recovery, sampling, `retained`/`rebound`, and text accounting. | Identical fallback/reload semantics (including `hot_reload.py` retained-loop recovery); fewer emitted machine bodies/bytes and lower Eager preparation time. |
| **Phase 2 · Targeted warm optimizations** | `2.1` non-collecting `ReadRoot` forwarding (`CopyRoot`); `2.2` SSA-identity `BindArrayLength` alias reuse; `2.3` `CallClosure` ranking before truncation (`Dependency::Receivers` only for closed sets); `2.4` measured closure SROA fixes atop shipped `host_free.rs`; `2.5` strictly proved guarded loop-body scalar LICM; `2.6` experimental complete-inventory Cranelift `AliasRegion` (land only on measured win); `2.7` `None`/selective e-graph/`Speed` verification parity control. | Paired `awfy_pair.py`, `jit_calls.py`, `jit-fields.kgr` (Player HP), CLIF parity across all alias counterexamples, and zero unexplained >5% NA05-E / >3% VM regressions. |
| **Phase 3 · Data-driven optional work** | Select only items justified by Phase 0–2 data: bounded Eager parallel `Context::compile` (1/2/4 jobs), frozen compact AOT `Guards`, fixed-CFG dominance / incremental `liveness`, acyclic scalar memory Phi forwarding, allocation-aware inline profitability, narrow `PollSite` scope split. | Full-solve parity oracle on accepted/rejected edits; 1/2/4-job parity on bounds/origins/alignment; `check_features.py` clean. |
| **Phase 4 · Logical recovery & advanced inlining** | (Gated on Phase 0–2 measurements & reviewed recovery contract) `4.1` logical `InlineScope` + `Selection` table; `4.2` scoped scalar/root recovery descriptor & validator; `4.3` one-level single collecting residual call; `4.4` banked bounded self-recursion; `4.5` cross-safepoint immutable `ReadRoot` reuse; `4.6` guarded polymorphic speculative inlining. | Forced GC, bank relocation, Host reentry, cancellation, backtrace, and reload tests pass per step; no historical cliffs (`retained` 385.75x, 128/129 placement, 8/9 dispatch, 64/128/256 inline budget). |

### Verification gates

Run standard local gates (`check_structure.py`, `check_docs.py`,
`check_features.py`, `cargo fmt --all -- --check`,
`cargo clippy --workspace --all-targets -- -D warnings`, `git diff --check`),
focused crate/SDK/stress/cancellation tests (`kagari-mir`, `kagari-codegen`
including `--release`, `kagari-codegen-cranelift` + `gc-stress`,
`kagari-runtime` tier/`jit_roots`/`gc-stress`, `kagari --features jit,stdlib`
`compact_jit` & `compact_composition`, `check_aot.py`), and paired benchmarks
(`awfy_pair.py`, `jit_calls.py`, `hot_reload.py`). Leave full-workspace and
cross-platform matrices to CI.
