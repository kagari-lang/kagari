# Compiler optimization, JIT/AOT middle-end and reload invalidation

## Status and links

Topic 3 follow-up proposals. The [compiler controls](../../performance/compiler-optimization.md)
cover targeted preparation, memory and lowering experiments. Broad paired
performance and recovery acceptance remains open.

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

- **Closure SROA:** diagnose remaining escape and recovery constraints. Ordinary
  [storage and capture](../../spec/host-interop.md#external-host-access-and-scope)
  need no proof that a graph excludes Host proxies. Preserve the runtime check
  at [callback delivery](../../spec/embedding-api.md#retained-script-callbacks).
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

Use the [JIT dependency contract](../../spec/jit.md#optimization-dependencies-across-patches)
and [backend contract](../../spec/codegen-backend.md) for publication,
recovery and graph edits. Keep independent guard and origin validation.
Reconsider AOT proof compression only with evidence of a peak-memory problem.

### Phase 4 logical recovery gate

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

Before selecting optional work, compare uninstrumented Release VM and JIT
on checked and wrapping AWFY, call placement, closure and inline-budget
boundaries, Player HP and retained-loop recovery. Investigate unexplained
NA05-E regressions above 5% or VM regressions above 3%. A short diagnostic
probe is not a throughput baseline.

| Phase | Ordered commits / scope | Exit gate |
| --- | --- | --- |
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
