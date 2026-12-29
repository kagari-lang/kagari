# Shared native lowering proposal

**Queued for review, not authorized.** CG01–05 and the three design questions
remain open. No migration, deletion, acceptance waiver or change to the
order of other plans has been approved. The gates below belong to the
proposal; they are neither evidence of delivery nor new release requirements.

## Current implementation

Both Cranelift and LLVM implement [shared physical lowering](../../architecture/native.md#shared-physical-lowering)
through `Emit` and `Memory`. Codegen owns [typed graph rewrites](../../../crates/kagari-codegen/src/compact/graph.rs),
[guards](../../../crates/kagari-codegen/src/compact/guards.rs) and the physical call
schedule. Cranelift still chooses root homes using its own [placement costs](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/roots/placement.rs).
LLVM already lowers an [admitted subset](../llvm-aot.md#implementation-and-evidence).
This is not a common builder, uniform pass pipeline or shared GC placement.
The [backend contract](../../spec/codegen-backend.md) and [NA06](../native-execution.md#na06-llvm-integration)
continue to protect existing consumers, including source-free input.

## Shared calls and safepoints

Apply the [native call proposal](native-call-abi.md) to Cranelift JIT,
Cranelift AOT and LLVM AOT wherever the producer supports the operation.
Extend the existing handoff at the point of use. This contract can be
evaluated independently of the proposed common builder.

| Owner | Proposed responsibility |
| --- | --- |
| `kagari-codegen` | Derive call effects, ordered arguments, result shape, logical scopes, failure edges and live managed values on the optimized Kagari graph. Specify who protects each input, continuation and output at a collecting transfer. |
| Machine backend | Choose the private convention, registers, spills and frame layout. Preserve the obligations through target rewrites. Bind each surviving stop to its final machine location, root representation and scope chain. |
| `kagari-exec` | Define shared entry and helper contracts and the metadata needed to identify a suspended operation in its owning image. Keep compiler IR and target register numbers out of Compact. |
| `kagari-runtime` | Admit the selected image and stack bound. Use the target decoder to visit protected locations, apply any required writeback and preserve leases through cleanup. An AOT host needs no compiler. |

For `update(player)` followed by `player.attack()`, a collecting call
requires the caller to protect its continuing use of `player` even after
the callee takes the argument. If that later use disappears, protect the
last-use argument through handoff. A target that inlines `update` must
recompute the affected stops and live values on its transformed control
flow. One source word may have several machine locations or none.

- **Cranelift.** The proposed [segment walk](native-call-abi.md#4-suspended-segments-and-exact-maps)
  consumes final `UserStackMap` slots. Keep slot selection and reload
  placement in the producer. Include inserted loads and stores in cost comparisons.
- **LLVM.** The [existing producer](../../../crates/kagari-codegen-llvm/src/function/banks.rs)
  uses Runtime banks for stateful transfers. Follow the [LLVM root plan](../llvm-aot.md#roots-and-managed-objects)
  before selecting [statepoints](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.8/llvm/docs/Statepoints.rst#L229-L261).
  A nonmoving collector still needs live locations. For movement, preserve
  base and derived pointer relationships and use relocated values on every
  continuation. LLVM 22.1.8's [SelectionDAG lowering](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.8/llvm/lib/CodeGen/SelectionDAG/StatepointLowering.cpp#L59-L68)
  defaults `max-registers-for-gc-values` to zero. Measure emitted code before
  assuming register roots save spills.

For either producer, reconcile stop locations and stack bounds against the
final linked image. Reject unsupported location encodings before entry.
Test a sole surviving caller reference, a last-use input, a relocated alias
and an empty stop on each applicable route. Compare observable results and
root ownership across backends. Register assignments and slot offsets may differ.

## Proposed migration and acceptance conditions

The proposal would move physical optimization and lowering into
`kagari-codegen` behind a typed builder, leaving target APIs in thin
adapters. Each proposed step requires existing test parity as well as
its own evidence. The original size estimates are not a new measurement.

| Phase | Proposed change | Proposed acceptance gate |
| --- | --- | --- |
| CG01 | Define `BackendBuilder`, `IrType`, `MemHint` and `RtHelper`; implement `ClifBuilder` and a deterministic `MockBuilder`. | Migrate `lower/emit.rs`, `lower/flow.rs` and `lower/abi.rs` to `ClifBuilder`. All existing Cranelift JIT/AOT tests must pass with bit-identical results and no performance regression. |
| CG02 | Introduce `EffectDesc`, `GuardFact`, `OptContext` and `PassPipeline`; port guards, escape, inlining and memory passes to a uniform trait. | Pass existing guard, interval and escape tests. Demonstrate bounds-check elimination and `PhysicalLicmPass` with `MockBuilder` on array and loop benchmarks. |
| CG03 | Share [call and safepoint obligations](#shared-calls-and-safepoints) in codegen. Keep physical placement in each backend. | Check logical handoffs in the mock and final locations on real targets. Require GC stress coverage of collecting calls and reentry. |
| CG04 | Move managed arrays, strings, objects and buffers, plus direct calls, closures and page-table fallback, onto the builder. | Reduce the proposed Cranelift translation layer from the original 4,000+ lines to fewer than 1,000. Require VM/JIT equivalence and equal or better throughput on all four `kagari-demos` smoke workloads: `retro-gb`, `retro-nes`, `factory-sim`, `voxel-craft`. |
| CG05 | Connect `LlvmBuilder` and BX04 `ExchangeBuffer` loop-invariant code motion to the same pipeline. | Demonstrate hoisted direct `ExchangeBuffer<T>` access in both Cranelift JIT and LLVM AOT from a single `EffectDesc` registration. |

## Recommendations for evaluation

Compare the proposed builder with extending the existing traits on a real
operation. Check emitted control flow, calls, roots and traps in both targets.
A textual mock cannot establish machine layout or stack safety. For CG03,
compare the targets' physical options, transfer points and measured costs.
Deletion requires a working replacement and
[handoff evidence](../native-execution.md#root-handoff-before-frame-retirement).

For CG05, [BX04 JIT](../host-bulk-exchange.md#bx04-jit-access-to-external-buffers)
requires a shipped BX02 path and measured repeated checks. The proposal
does not authorize BX02, LLVM buffer access or C projection. Prove backing
identity, authority, extent, aliasing and borrow lifetime on every path,
including zero iterations, cancellation, reentry and failure. Reacquire
after invalidation. A memory hint or effect flag cannot grant a loan.

## Open design questions for review

1. **Cold capture.** Should `guard_or_cold` emit a borrowed `FnOnce(&mut Self)`
   immediately into a pre-created block marked with `set_cold_block`, or
   queue boxed closures for later emission? The original recommendation
   favors immediate emission to avoid boxing and `'static` captures. Compare
   actual target layout, branch arguments, trap order and untaken arms.
2. **Analysis sharing.** Should MIR and codegen share a small pure helper for
   dominance, loop forests or intervals, or keep independent algorithms?
   Compare edge conventions and proof lifetimes. Neither option may require
   source analysis to verify or load a standalone executable.
3. **Ordering.** Where would CG01 fit relative to BX01 and PL01? Should a
   builder precede BX04 and any still-unimplemented LLVM work? The original
   question included LA01, whose scalar path now exists. Assess migration
   of that consumer separately from future LA work. No new dependency or
   priority follows from the existing implementation.

## C6 and B2: remaining shared work

Review the actual [numeric](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/numeric.rs),
[text](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/text.rs),
[bulk](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/bulk.rs),
short equality and [allocation](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs)
paths against [LLVM selection and lowering](../../../crates/kagari-codegen-llvm/src/function.rs)
when extending NI or LA04–05. Inventory each supported operation, exact
provider, general entry and rejection before adding primitives. A missing
LLVM selection is not evidence of two implementations. A process leaf is
not portable even when its signature is trivial.

For instance, if both producers can admit a range move, keep the range,
overlap, poll, barrier and commit sequence together in shared lowering;
only the actual move or callback needs target primitives. Do not translate
raw CLIF line for line. Compare against the general path for zero length,
overlap, first failure, committed prefixes and retained installations.
For integer and float operations check signedness, width, invalid shifts,
NaNs, signed zero and original fault PCs. Check UTF-8 and poll batches on
both sides of a text fast path. Retire duplicate selection only after its
last consumer migrates.

For GC changes force collection at the first exposure, inside a nested
callback and between allocations. Keep a parent as the sole alias and
verify the mutated object after return. Check independent roots, rollback,
partial results, bank growth, traps and actor reuse on stripped VM, actual
JIT and applicable AOT routes. Compare final IR, work counts, code size,
preparation and unobserved execution, including unsupported fallback.
[Delayed initialization](../native-execution.md#delayed-initialization-abi-gate)
and general non-leaf recovery require separate ABI decisions.
