# Native call ABI, root ownership and Runtime transitions

## Status and links

[Execution](../../spec/execution.md#optimized-synchronous-calls) and the
[JIT ABI](../../spec/jit.md#private-jit-calls) govern synchronous calls. The
[Runtime walkthrough](../../architecture/runtime/calls.md#same-image-machine-calls)
describes the implementation. This proposal tracks evidence needed for the
[non-leaf gate](../native-execution.md#design-required-before-general-non-leaf-expansion),
not a separate entry or a choice of root storage at invocation.

[Optimization](compiler-optimization.md), [shared lowering](shared-codegen.md#shared-calls-and-safepoints),
[GC](gc-heap-and-collections.md) and [Host transitions](host-interop-and-async.md)
share observable semantics, not a physical stack layout.

## Goal and non-goals

Keep private Script calls typed within a pinned execution view. Pay for VM
storage at actual Runtime boundaries and retain the state required for GC,
inspection, cleanup and precise failure. No Compact or public API change,
general deoptimizer, moving collector, suspended machine stack or cross-backend
frame walker. Observed debugging remains interpreted.

## Key decisions and invariants

### 1. Decisions at each transfer

- Runtime supplies the adopted view, selected definition, environment, provider,
  authority and exclusions. A prediction cannot replace a dynamic receiver check.
- The [schedule](../../../crates/kagari-codegen/src/compact/physical/call.rs)
  distinguishes collection, inspection, reentry, mutation, failure and cleanup
  from stack admission. Include cold exits and recursive dependencies. A checked
  divide can fail without collecting; recursion may need a stack check even with
  no live roots. A zero-root site still needs a recoverable return PC.
- Derive live homes after specialization and inlining. Preserve aliases,
  partially staged windows, active components and the old destination until
  commit. Missing type precision cannot prove a slot dead. Check every incoming
  path for initialization. These are backend obligations, not Compact records.
- Distinguish physical functions, logical inline origins and copies of an
  operation. A machine return PC identifies a site only within the leased code
  owner. A fault needs the selected logical operation even when its machine
  frame has already returned. Decline an optional transformation if a required
  site cannot be represented.

### 2. Private calls and physical stack admission

The [Cranelift JIT handoff](../../../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs)
is `Fast(ctx, [group_out], [receiver or environment], roots..., typed args...) -> (control, payload)`.
The signature fixes the optional inputs. Collecting and noncollecting cores
share the convention. Only generated code calls private targets. Runtime
enters through the platform C ABI and callbacks use that ABI too.

Keep three decisions independent:

1. **Permission.** `CURRENT` permits current routes and eligible adopted
   bindings. `RETAINED` permits ordinary stable-slot bindings only. `INACTIVE`
   grants neither. An older caller cannot use an image-local closure directory.
2. **Machine headroom.** Include a reserved edge in its caller's final peak or
   check the selected bound against caller SP before the callee prologue. Use
   the local target's bound or the pinned directory's export maximum for an
   indirect binding. Neither a map span nor a permission bounds stack use.
3. **Scratch.** Charge actual [execution storage](../../spec/security.md#execution-control),
   including projected windows, retained selections and Guard records. Distinguish
   `StackOverflow`, `NativeStackOverflow` and `AllocationFailure`.

[Cranelift's prologue](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/cranelift/codegen/src/machinst/abi.rs#L2416-L2509)
precedes an IR entry-block SP comparison. A 256 KiB callee can exhaust 64 KiB
of headroom before that comparison. Include linkage, alignment, saves, probes,
spills, outgoing areas, adapters and unchecked descendants once. Reject
unchecked cycles, overflow and unknown bounds. Reserve helper and failure
headroom and reprobe on reentry. Keep the pinned target through the call.

A miss before entry can route the evaluated inputs to ordinary admission.
Preserve receiver checks and enabled polls in order. Once started, a body
completes or fails without replay. Check control before consuming payload or
caller-owned group words. The public completion requires the actual verified
Return and a valid complete result, not a private child's return word.

### 3. Runtime transitions and root ownership

[Cranelift JIT segments](../../../crates/kagari-runtime/src/vm/segments.rs)
span Runtime entry through return. Resolve exact return PCs through the frozen
`NativeView`. Reconcile the `Private`, `Call`, `Effect` and `Adapter` inventory
with Cranelift `UserStackMap` data, including explicit empty maps. A missing
map is not evidence of an empty root set. Keep the tail-elision flag separate
from managed slots. Validate linkage, alignment, bounds and monotonicity before
following the next FP. Stop at the recorded entry, never at an arbitrary Rust
or AOT frame.

| Point | Authoritative storage |
| --- | --- |
| Private call | The child receives evaluated inputs. The caller's map covers its continuing roots if the child can collect. |
| Synchronous `Call` or `Effect` | Only the youngest operation occupies the VM ingress slot. Scratch exposes its initialized roots. Its map does not repeat them. |
| Collection or reentry | Replay VM and scoped roots and the mapped ancestors of every stopped segment. A nested JIT ingress links a new segment. |
| Successful resume | Copy back the projected core's updates, restore ingress and reload continuing references from current homes. Retire dead slots and discard derived addresses. |
| Failure | Keep the failing operation or VM child for attribution and cleanup. Do not resume or retry a completed effect. |

Last-use inputs must survive **through** handoff. For example, a String needed
only by a slice must survive allocation admission, even if it is absent from
the caller's continuation. Release conflicting loans before allocation and
reborrow from the protected owner. Do not retain the source through a stale
ingress mirror after its last use. A root is a valid `GcSlot`, including null
or an inline enum, not an arbitrary nonzero machine word.

### 4. Runtime consumers and backend obligations

- [The bridge](../../../crates/kagari-runtime/src/vm/jit/boundary.rs) owns a
  typed, non-copyable `BridgeSink` per synchronous Script drive. The leased
  caller site supplies the expected transport and destination. Both direct
  component returns and conversions use it. Nested drives have their own
  floors. `ReturnTo::Static` instead completes or poisons the cell and retries
  only the parked access on success.
- [Explicit capture](../../../crates/kagari-runtime/src/vm/backtrace.rs) merges
  real VM frames and physical Script frames in place of each ingress. Skip
  adapters and workers. Keep the [trace bound and omission count](../../spec/error-reporting.md#bounds-versions-and-source-positions),
  exact selections and dynamic tail elision. Inline faults do not create frames.
- [Backend evidence](architecture/native-backends.md) separates a lowering
  plan, final machine evidence and the immutable Runtime product. The JIT
  walker applies only to the restricted Cranelift frame layout. Reloadable
  Cranelift AOT keeps context calls and Runtime banks. Static LLVM AOT keeps
  its [fixed-frame evidence](../../../crates/kagari-codegen-llvm/src/win64.rs).
  Neither uses JIT FP maps. LLVM Win64 save areas and unwind conventions need
  independent proof for any extension.

### 5. Scope exit, failure and reload

- A logical Guard floor bounds both explicit release and reverse cleanup.
  A common FP or reused ingress slot does not grant access to an enclosing
  scope. Preserve cleanup on return, tail replacement, traps, cancellation,
  panic and reentry teardown.
- Retain the original fault and taken-edge origin through private returns.
  Catch Rust unwinding at callbacks and release nested scopes in reverse
  order. Sticky termination outranks cancellation and provider results.
- Pin code, sites, bounds and [dependencies](../../spec/jit.md#optimization-dependencies-across-patches)
  through the last reader. Account for maps in `JitImage::table_bytes` and
  tier budgets. A retained body keeps its environment while ordinary inner
  calls use adopted slots.

## Remaining steps and acceptance

1. Check final return sites and stack evidence independently on x64 and arm64,
   including empty maps, wrong offsets, missing homes, exact stack thresholds,
   large cold frames, helper margins and refused recursion. Exercise both
   enabled and disabled cancellation and distinguish admission from execution.
2. Compare [private calls](../../../crates/kagari/tests/compact_jit/pending.rs)
   and [effects](../../../crates/kagari/tests/compact_jit/effect_calls.rs) with
   independent VM liveness and fault oracles. Include last-use String admission,
   repeated collector passes, nested segments, bank growth, Guard cleanup,
   static retry and poison, and traces beyond 128 frames with tail elision.
   Require refreshed-home checks and the [moving-root gate](jit-and-nursery.md#moving-root-gate)
   before enabling moving collection.
3. Exercise [mixed groups](../../../crates/kagari-runtime/src/vm/tests/jit/groups.rs),
   retained callers, current callees and [publication](../../../crates/kagari-runtime/src/compact/jit/tier/tests/publication.rs).
   Require unchanged destinations on validation failure, exact versioned
   origins and last-reader release of code and maps.
4. Measure real AWFY and JSON routes separately from correctness checks. Hold
   graph, checks, inlining and collector policy fixed. Separate compile/load,
   first call and warm execution; report stack peaks, map bytes, projection,
   scanning work, pause tails and post-edit recovery. Do not infer savings
   from a planned route or an entry count.
