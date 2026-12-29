# Proposal: Native calls, stack maps and Runtime transitions

## Status and links

Deferred design for synchronous private calls (Block 1). The
[execution contract](../../spec/execution.md#optimized-synchronous-calls)
and [JIT ABI](../../spec/jit.md#runtime-abi-and-safepoints) still require
full publication of pending frames. Selection requires the
[non-leaf recovery decision](../native-execution.md#design-required-before-general-non-leaf-expansion)
and [migration gates](jit-and-nursery.md#migration-and-rejection-gates).

This proposal specifies the boundaries shared by [optimization](compiler-optimization.md),
[GC](gc-heap-and-collections.md) and [Host calls](host-interop-and-async.md).
Those proposals cannot independently remove a publication or cleanup path.

## Goal and non-goals

Let private native calls use the target calling convention. Make every
suspended operation recoverable by its actual consumers. Pay for GC visibility
where collection can occur, for diagnostics where execution can fail, and for
machine stack safety on every path.

The [scheduler](../../../crates/kagari-codegen/src/compact/physical/call.rs)
can require root banks and pending PCs for noncollecting recursion because
its static stack peak is unbounded. [Private cores](../../../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs)
already use `Fast`. Measure staging and publication separately from inlining.

Keep Compact, public ingress, VM storage, observed debugging and suspension
semantics unchanged. No machine stack survives an await. No general
deoptimizer, signal handler, moving collector or new portable ABI is required.
Experiments must avoid temporary production ABIs and dual publication on one edge.

## Key decisions and invariants

Use [HotSpot C2 on the same workloads](../../performance/native-workloads.md#hotspot-call-sites-and-roots)
as the reference for surviving calls. Compare mechanisms at the boundary where they apply.

| Reference mechanism | Decision for Kagari |
| --- | --- |
| HotSpot 17 [Java argument registers](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/sharedRuntime_x86_64.cpp#L457-L524) and [C2 outgoing roots](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/buildOopMap.cpp#L214-L249) | Separate argument transport from the caller's live continuation. The callee takes responsibility for consumed arguments. |
| C2 [allocation expansion](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/macro.cpp#L1151-L1324) and [scope recording](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/output.cpp#L936-L1089) | Keep a [successful reservation](../../spec/jit.md#non-collecting-reservation) local. A miss needs its precise inline operation, live roots and continuation. Preserve completed effects without general deoptimization. |
| HotSpot [entry probes](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/macroAssembler_x86.cpp#L4738-L4777) and Go [frame-size checks](https://github.com/golang/go/blob/go1.24.0/src/runtime/stack.go#L17-L57) | Prove space before consuming the frame. Kagari borrows the embedding thread's fixed stack and must return a recoverable failure. |
| CoreCLR [managed-to-native transitions](https://github.com/dotnet/runtime/blob/v9.0.0/docs/design/coreclr/botr/clr-abi.md#per-call-site-pinvoke-work) | Give a collecting Host exit a saved caller context and addressable roots. Keep that transition cost off private calls. |

### 1. Separate the decisions at each call

A logical activation identifies a selected body and its scope, including
inlined calls. A physical frame is machine storage. A segment is one
uninterrupted entry from Runtime into generated code on the current thread.
One segment can contain many frames and one frame many logical activations.

| Question | Owner and authoritative fact | Consequence |
| --- | --- | --- |
| Which code may run? | Runtime supplies the adopted view, exact binding, authority and retained selection. | A direct edge consumes those proofs. A guarded miss keeps the evaluated arguments. |
| What can it do? | Shared codegen derives collection, reentry, mutation, failure and cleanup effects over the optimized graph. | Effects determine roots, invalidations, exceptional successors and cleanup obligations. |
| How are values carried? | Physical lowering assigns typed arguments, results and operation inputs from final SSA. | Only the receiver of a transfer dictates its required storage. |
| Where can execution stop? | The backend binds final code ranges, return PCs, root locations and inline origins to the leased image. | Runtime can inspect the suspended segment without replaying code. |
| Will the next machine frame fit? | Backend supplies final bounds. Runtime supplies live thread headroom. | Reserve a proven peak or check before the next unreserved call. |

Compute effects to a fixed point over recursive groups. Include slow paths,
unknown dispatch arms and callbacks. Reentry that can run collecting code
implies collection. A checked divide can fail without collecting. An enabled
cancellation poll still needs its fault path even when it cannot collect.
Recompute affected facts after inlining, specialization and other rewrites.
Do not infer purity from profile frequency, recursion or a matching signature.

### 2. Private calls and physical stack admission

Use one typed private signature per selected target. Pass `vmctx` explicitly,
then the actual arguments, including references, in target registers and
overflow stack slots. Cranelift uses `Fast` with no pinned global register.
Keep Rust callbacks on the platform C ABI. A scalar or reference travels
with a separate success or failure control word. Use a caller-owned typed
result area for groups that do not fit. Never use a payload bit as a sentinel.

The call poll, receiver validation and argument evaluation retain their
specified order. A miss can choose an eligible route before target entry.
A started callee completes or propagates failure. The caller commits a whole
successful value once. Keep the outer entry's actual Return word, group
validation and rooted managed return across C ingress. Private returns
cannot overwrite that entry's completion state.

**Machine stack.** Define a bound for each entry from the caller's pre-call
SP to the deepest access before the next checked edge. Include linkage,
alignment, probe reach, saves, spills, outgoing areas, adapters, exit stubs,
unchecked descendants and space for safe failure handling. Count caller-owned
areas once. A zero-call leaf can have a large frame.

- Place checked edges so the unchecked call graph is acyclic. Compute its
  peaks bottom-up using the largest reachable unchecked path. A recursive
  back edge can be checked even when the whole cycle has zero GC roots.
- Finalize checked targets' bounds after layout. Pair each selected entry
  address with its bound in the immutable image or binding. This breaks the
  dependency between emitting a recursive call and knowing its final size.
- At segment entry, probe actual thread headroom and reserve the embedding
  margin. Before an unreserved call, require the remaining usable bytes at
  the caller's SP to cover the selected bound, using checked arithmetic.
  Account for stack adjustments between the check and call. Recompute on
  reentry. Unknown bounds or headroom prohibit that entry. Use an eligible
  fitting route before effects or propagate native exhaustion at the call.
- [Cranelift's prologue](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/cranelift/codegen/src/machinst/abi.rs#L2416-L2509)
  runs before an IR entry-block SP comparison. A 256 KiB callee can exhaust
  64 KiB of headroom before that comparison. Inline probes do not provide
  recoverable admission. Retain required platform probes. Cranelift 0.139.1
  restricts `StackLimit::Call` to `CallConv::Tail`. A shared handler would
  also have to discharge the actual callee-popped argument area.

**Scratch.** Independently charge actual committed [execution storage](../../spec/security.md#execution-control)
including bridge windows, retained leases and Guard records shared by reentry.
Preserve storage exhaustion, native exhaustion and allocation failure reasons.
Removing machine credit cannot remove private eligibility, exclusion or
sticky-failure checks currently encoded alongside it.

### 3. Runtime transitions and root ownership

Ordinary private edges need no parallel VM argument bank. A stateful exit
passes the context, a site identifier local to the exact code definition and
a bounded view of the operation's live inputs and result storage. A leaf
helper can omit the anchor only if it cannot collect, reenter or inspect
suspended frames and has an independent failure protocol.

| Lifetime | Data | Responsibility |
| --- | --- | --- |
| Leased code | Site, logical scope chain, verified operation word, operand and result layouts, continuation and fault origins | Bind the site's defining body, provider, type environment and authority through the admitted selection. |
| Suspended call | Evaluated scalar words, writable reference homes, result area and dynamic receiver or environment | Generated code owns initialized storage through the synchronous exit. Runtime borrows only the declared fields. |
| Runtime operation | Temporary roots, loans, Guard scopes, VM handoff and sticky failure | Runtime acquires and releases these resources at their actual lifetime boundaries. |

Today [effects](../../../crates/kagari-runtime/src/vm/jit/effect.rs) recover
the instruction and banks from the top Scratch frame. An inlined operation
must resolve its own site. Share the checked operation implementation with
the VM. An interpreter call builds the required VM window at that boundary.
No helper may assume the outer native entry owns its instruction.

**Handoff protocol**

1. Evaluate once, left to right. Retain partially prepared arguments through
   subsequent evaluations, joins, admission misses and failure paths. Protect
   the receiver through selection. Keep last-use references until the callee
   has taken them into its own live set or the bridge has rooted them. Allow
   no unprotected safepoint between producer and consumer.
2. Before a possibly collecting call, expose all live continuation roots,
   including exceptional paths. The callee owns consumed inputs through their
   last reads. A local allocation can spill only on its cold miss when the
   successful fast path cannot collect. A parent calling a collecting
   descendant must already be recoverable at the call.
3. On a stateful exit, publish the anchor before lending control. Register
   intermediate results before another allocation. Reacquire references and
   bank addresses after callbacks. No borrowed payload address crosses a
   collecting stop. Recheck mutable access conditions after reentry.
4. Transfer a complete result into protected storage before releasing its
   source. A new reference output needs a scoped root until consumed if the
   exit can collect again. Never scan uninitialized output slots. On failure
   keep the old destination, retain committed effects and propagate the
   original failure. Retire dead inputs promptly, including unused arguments.

For `retain(make(17), make(3), spare, divisor)`, the first array must be
visible during the second allocation. Once `retain` owns it, a collection
inside `consume` finds it in the suspended `retain` frame if still needed.
A map of values live after the outer call alone would lose that array.
See the [handoff fixture](../../../crates/kagari/tests/fixtures/embedding/jit/reference-mixed.kgr).

### 4. Suspended segments and exact maps

Use one linked anchor per segment, owned by the synchronous invocation.
The entry adapter records the previous segment, entry stop FP, stack bounds
and pinned view. A generated exit stub saves the last generated caller's FP
and exact post-call PC before invoking Rust. Reentry pushes a fresh segment
above the suspended one. Resume clears the exit state. Pop the anchor on
every terminal path before releasing its leases. Never walk through Rust
frames. At collection the actor walks every suspended segment once, newest
to oldest, even when a VM frame initiated collection. An inner exit cannot
overwrite the outer exit state. [Wasmtime](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/crates/wasmtime/src/runtime/vm/traphandlers/backtrace.rs)
uses comparable entry and exit boundaries.

Extend the existing [machine origins](../../../crates/kagari-exec/src/jit/origins.rs).
Key each stop by leased machine definition and exact return offset. Use the
preceding byte only to find the caller's range. Two copies of the same
allocation word can have different root sets. Associate each stop with its
own inline scope chain even when no local trap exists. Keep fault ranges
separate. Share unchanged indexes and include reachable retained definitions.

The heap visits each writable root location through the same tracing
operation across VM banks, scoped roots and suspended segments. Each location
has one tracing owner. Independent aliases remain roots. A moved reference
must be read back from its updated home on every resuming path. Rebuild
derived addresses from the relocated base. A GC map describes references
only. Scalar operation inputs and diagnostics have their own consumers.

**Cranelift 0.139.1 binding.** Use explicit pointer-width stack slots at
collecting stops. Reuse a valid home when possible. Attach typed
[`UserStackMap` entries](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/cranelift/codegen/src/ir/user_stack_maps.rs)
to the call. Record a verified empty root set explicitly when no slot is live.
[Appending zero entries](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/cranelift/codegen/src/ir/dfg.rs#L605-L634)
can leave no backend map. A missing required record must fail validation.

For supported x64 and AArch64 layouts require preserved frame pointers,
known linkage and a supported return-address encoding. For ordinary calls
with the verified two-word linkage and unsigned return addresses, the
target decoder uses the following walk.

```text
(fp, pc) = segment.exit
while fp != segment.stop_fp:
    validate_frame_bounds_alignment_and_progress(fp, segment)
    site = exact_leased_return_site(pc)
    sp = checked_sub(fp, site.function.sp_to_fp)
    for offset in site.root_offsets:
        visit_checked_writable_slot(sp, offset, site, segment)
    (fp, pc) = read_checked_linkage(fp, fp + 8)
```

Before publication, reconcile final emitted calls, `PostCall` tags, expected
stops and maps. Derive SP-to-FP distance from the final function layout
even at empty stops. Check emitted map spans against it. Validate typed slot
extents and alignment, initialized roots, disjoint offsets, scope chains
and return PC uniqueness per definition. Include workers and adapters.
Reject unsupported frame layouts, tail transfers and signed addresses
without a decoder. At runtime bound every read and require progress to the
exact anchor. Before committing any collection, reject a failed walk as a
sticky engine failure, preserving the heap and unwinding the activation.
Never sweep or relocate using a partial root set.

The reported Windows x64 probe (MSVC, speed, inline probes, nine parameters,
six recursive frames, span 64, slot 32) supports the spill, rewrite and
reload mechanism. Its deep recursive status return does not establish
pre-entry safety for arbitrary frames. Reproduce it as a target test.

**Register roots.** C2 builds maps [after register allocation](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/compile.cpp#L2557-L2602).
[HotSpot](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/compiler/oopMap.cpp#L336-L363)
tracks saved registers. Cranelift's [frontend spiller](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/cranelift/frontend/src/frontend/safepoints.rs)
rewrites SSA before allocation. Measure extra loads and stores in final code,
including on noncollecting edges. Require writable recovery through every
intervening frame and a net benefit to select register roots.

Apply the [shared call and safepoint contract](shared-codegen.md#shared-calls-and-safepoints)
to LLVM through its own location and relocation decoder. Keep [AOT admission](../../spec/aot.md)
and final stack-size evidence. Each backend must validate its own transformed
code before publishing the image and its maps.

### 5. Scope exit, failure and reload

- Associate Guard cleanup with a dynamic logical activation. A physical FP
  alone conflates inlined callers and children. Use the segment, live frame
  and inline scope identity or an equivalent scoped ownership proof. Restore
  outstanding Guards on normal return, inline exit, tail replacement, trap,
  cancellation and terminated reentry before reuse. A child cannot release a
  caller's Guard. Preserve independent owner order and scoped roots.
- Carry the innermost checked operation and capture required caller origins
  while their frames are live. For a local trap, record the fault site before
  returning status and accumulate caller sites during propagation. For a
  Runtime failure, capture the suspended path before clearing the anchor.
  Preserve diagnostic truncation, taken-edge origins and completed writes.
  A return PC alone cannot recover a destroyed faulting frame.
- Contain Rust unwinding at callbacks. Restore loans, roots, segments and
  leases on every exit. Preserve sticky termination through nested callbacks.
  Only resume a caught panic after generated frames have returned safely.
- Publish code, maps, bounds and [dependencies](../../spec/jit.md#optimization-dependencies-across-patches)
  together. Pin them through the last reader. The adopted view spans reentry.
  Proven direct calls need no per-call version check within that view.
  An old closure retains its definition and environment while its
  ordinary calls select the adopted implementations. If a new callee can
  collect, invalidate callers that omitted roots, including transitive and
  inlined consumers. Recheck changed stack peaks and provider assumptions.

## Remaining steps and acceptance

1. **Design review before implementation.** Resolve the changes to the
   execution and JIT publication rules, supported target layouts, exact
   operation inputs and result shapes, and failure handling for invalid
   metadata. Account for every existing publication, tracing, completion,
   inspection and cleanup consumer. Keep the current contract until then.
2. **Prove both extremes with the same lowering.** Use a noncollecting
   recursive search with a trapping branch and a collecting Storage tree
   with an inlined allocation miss. Check actual native routing, values,
   root sets against an independent VM oracle, writeback, and absence of
   synthetic pending frames. Check the same allocation word with zero roots
   outside an inline scope and a live parent inside. Vary leaf size, cycle
   depth, argument width, Scratch limits and available machine headroom.
3. **Exercise boundaries.** Extend [pending tests](../../../crates/kagari/tests/compact_jit/pending.rs)
   for last-use inputs, partially staged windows, dead roots, double
   allocation, group returns and Guard cleanup including `early_child`.
   Inject empty and missing maps separately. Cover JIT → Host → VM → JIT,
   panic, cancellation, reload from a noncollecting to a collecting target
   and retained closures. Check the exact fault word, committed state,
   resource release and successful next invocation. Validate Windows and
   Linux x64 and macOS arm64 independently.
4. **Measure before replacement.** Compare matched builds with precise
   shadow slots and physical maps. Hold inlining fixed, then vary it alone.
   Count dynamic transfers, frame sizes, root locations and actual spill
   traffic separately. Record compilation, first call, warm execution,
   code and metadata bytes, peak memory and collection tails. Apply the
   [full scorecard](../native-execution.md#scorecard) and embedding controls.
   If maps fail to deliver a net gain, keep precise shadow slots at
   collecting transfers under the same ownership and call contracts.
5. **Cut over by ownership.** Migrate all consumers of the selected private
   convention together. Remove pending PC writes, redundant bank clears,
   publication and finish loops, packed credit and image-wide budgeting
   only when their last obligations have moved. Retain real VM bridges.
   Require the independent [moving-root gate](jit-and-nursery.md#moving-root-gate)
   before enabling relocation.
