# Shared native lowering proposal

**Converged decision: reject the universal `BackendBuilder` rewrite (`CG01–05`).**
Keep and extend the existing `Emit` and `Memory` traits in `kagari-codegen`
incrementally only when a second backend (LLVM) actually implements a given
operation. Do not rewrite Cranelift-only paths (`lower/managed/`) behind a
generic trait or introduce a third IR. See [compiler optimization](compiler-optimization.md)
and [12 · Native backends](architecture/native-backends.md).

## Current implementation

Both Cranelift and LLVM implement [shared physical lowering](../../architecture/native.md#shared-physical-lowering)
through `Emit` and `Memory`. Codegen owns [typed graph rewrites](../../../crates/kagari-codegen/src/compact/graph.rs),
[guards](../../../crates/kagari-codegen/src/compact/guards.rs) and the physical call
schedule. Cranelift still chooses root homes using its own [placement costs](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/roots/placement.rs).
LLVM already lowers an [admitted subset](../../spec/aot.md#supported-deployment).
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
| Machine backend | Choose the private convention, registers, spills and frame layout. Preserve each surviving site, its scope and its backend-selected root storage (`UserStackMap` slots or shadow-slot fallback on Cranelift JIT; fixed-frame banks on LLVM AOT) through final emission. |
| `kagari-exec` | Define shared entry and helper contracts and the metadata needed to identify a suspended operation in its owning image. Keep compiler IR and target register numbers out of Compact. |
| `kagari-runtime` | Admit the selected image and stack bound. Visit the published root prefix through the shared scanner and preserve leases through cleanup. An AOT host needs no compiler. |

For `update(player)` followed by `player.attack()`, a collecting call
requires the caller to protect its continuing use of `player` even after
the callee takes the argument. If that later use disappears, protect the
last-use argument through handoff. A target that inlines `update` must
recompute the affected stops and live values on its transformed control
flow. One source word may have several machine locations or none.

Both producers implement the [explicit transfer protocol](native-call-abi.md#3-runtime-transitions-and-root-ownership).
The shared contract names live carriers and the required publication lifetime.
Each target chooses instructions and private spills. Pass initialized ends
as indices. Publish them at actual exits. A transfer can change both bank
addresses and root contents. Reload from the owning invocation and rebuild
derived addresses. Preserve these effects through final optimization and
linking, including inlining and tail decisions.

- **Cranelift.** Keep private spills separate from Runtime banks. Under the
  converged [native call ABI](native-call-abi.md), Cranelift JIT prioritizes
  `UserStackMap` + FP segments behind the shared semantic contract (with
  fixed-cursor shadow slots as fallback).
- **LLVM.** Keep [banked operations](../../../crates/kagari-codegen-llvm/src/function/banks.rs)
  and its verified fixed-frame path under the [root contract](../../architecture/native.md#admission-and-publication)
  independently of Cranelift JIT's physical stack walker. Make banks visible
  through the invocation, reject unsound memory attributes and verify the
  optimized path.

Test a sole surviving caller reference, last-use input, relocated alias
and rootless inspection on each applicable route. Validate private layouts,
bounds, expected sites and cleanup before admission. Follow the [cutover and paired measurement gates](native-call-abi.md#remaining-steps-and-acceptance)
for Cranelift JIT `UserStackMap` validation, shadow-root fallback and any
future LLVM statepoint experiment.

## Rejected universal builder scope (archived)

The former `CG01–05` migration (`BackendBuilder` / `ClifBuilder` /
`MockBuilder` / `LlvmBuilder`, unified `EffectDesc` / `PassPipeline` rewrite,
moving Cranelift's `lower/managed/` behind a generic trait, and the three
former design questions on cold capture, shared MIR/codegen helpers and
CG01/BX01/PL01 ordering) is **rejected**. A textual mock cannot establish
machine layout, clobbers or stack safety, and rewriting Cranelift-only paths
behind a universal trait adds indirection without a second consumer.

Retained guardrails when extending `Emit` and `Memory` incrementally:

- Extract a primitive into `kagari-codegen` only when a second backend (LLVM)
  actually implements it, verifying emitted control flow, calls, roots and
  traps on real targets; deletion requires a working replacement and
  [handoff evidence](../native-execution.md#root-handoff-before-frame-retirement).
- [BX04 JIT](../../spec/host-interop.md#bulk-exchange-scope)
  is retired alongside BX02. Any future external-buffer hoisting would require a
  shipped external-buffer model, measured repeated checks and proofs of backing
  identity, authority, extent, aliasing and borrow lifetime on every path
  (including zero iterations, cancellation, reentry and failure), reacquiring
  after invalidation; a memory hint or effect flag cannot grant a loan.

## C6 and B2: remaining shared work

Review the actual [numeric](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/numeric.rs),
[text](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/text.rs),
[bulk](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/bulk.rs),
short equality and [allocation](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs)
paths against [LLVM selection and lowering](../../../crates/kagari-codegen-llvm/src/function.rs)
when extending NI or LLVM coverage. Inventory each supported operation, exact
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
has its own gate. [Non-leaf recovery](native-call-abi.md) requires its own consumer cutover.
