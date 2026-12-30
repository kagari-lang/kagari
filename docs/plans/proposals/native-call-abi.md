# Native call ABI, root ownership and Runtime transitions

## Status and links

Converged candidate design for synchronous private calls; implementation is
deferred. [Execution](../../spec/execution.md#optimized-synchronous-calls)
and [JIT publication](../../spec/jit.md#runtime-abi-and-safepoints) still govern
every pending frame. This is the recovery design for the
[non-leaf gate](../native-execution.md#design-required-before-general-non-leaf-expansion).

[Optimization](compiler-optimization.md), [shared lowering](shared-codegen.md#shared-calls-and-safepoints),
[GC](gc-heap-and-collections.md) and [Host transitions](host-interop-and-async.md)
consume the shared semantic contract below. **Physical root storage is decoupled
by backend:** Cranelift JIT prioritizes `UserStackMap` + FP-chained segments in
an isolated experimental entry (with fixed-cursor shadow roots as fallback),
while Reloadable Cranelift AOT and Static LLVM AOT keep independent paths.

## Goal and non-goals

Use ordinary typed machine calls within a pinned execution view without paying
for VM pending-frame publication on every private edge. Unify the **Runtime
semantic contract** (handoff, bridge destination, logical Guard cleanup, stack
admission, fault provenance and replayable GC root enumeration) across engines,
while letting Cranelift JIT exploit machine stack maps for zero-publication
noncollecting calls and minimal root/capture traffic.

The [scheduler](../../../crates/kagari-codegen/src/compact/physical/call.rs)
can require banks and pending PCs even for noncollecting recursion because the
static stack peak is unbounded. [Cranelift cores](../../../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs)
already use `Fast`. Remove this coupling without changing Compact, public
ingress, observed debugging, VM frame semantics or task suspension. No machine
storage survives await. No general deoptimizer, mandatory moving GC or unified
JIT+AOT physical stack walker is required.

## Key decisions and invariants

Follow [HotSpot C2 on the same workloads](../../performance/native-workloads.md#hotspot-call-sites-and-roots)
for direct calls, selective inlining and cold allocation exits. Separate the
**semantic transition contract** (phase 1) from **physical root storage**
(phase 2 on Cranelift JIT, phase 3 independent AOT). Defer two premature ABI
specializations from v1:

- **No `cursor mask` specialization in v1.** Combining optional root and capture
  cursors multiplies signatures, cross-function fixed-point propagation, indirect
  adapters and reload invalidation before any workload justifies it.
- **No mandatory hot-path `RawCapture` bank in v1.** Explicit
  `Backtrace::capture()` is rare; recover physical frames on demand and store
  only minimal dynamic state that static PCs cannot reconstruct (such as
  `tail_calls_elided`).

### 1. Decisions at each transfer

A segment spans one Runtime entry into generated code. Its physical Script
frames may each contain multiple inlined logical activations.

- Runtime supplies the adopted view, exact selection, environment, provider,
  authority, exclusions and eligibility. Retain dynamic receiver checks.
- Shared codegen derives **may collect**, **may inspect physical callers**,
  reentry, mutation, failure and cleanup separately. Compute a conservative
  fixed point over affected recursive groups including callbacks, allocation
  misses, fallback arms and cleanup. Unknown calls allow all effects. Reentry
  includes collection and inspection. A checked divide can fail without either.
  When every observable physical call site stays recoverable from frozen image
  metadata, adding `Backtrace::capture()` in a leaf does not invalidate
  callers' inspection proofs; collection, inlining, selection, stack-bound and
  transport dependencies still invalidate affected callers.
- After specialization and inlining, recompute affected dependencies and derive
  live values from final SSA on each edge. Include exceptional uses, partial
  windows, active components, aliases and bases of derived addresses. Use
  path-specific initialization at joins. Missing type precision cannot prove a
  slot dead. Keep checked facts in codegen, outside Compact.
- A site in a leased definition identifies the physical body and call word,
  logical inline chain and operation word, input and output layouts, taken-edge
  origins, effects and required homes. Distinguish copies of one operation and
  non-Script fragments (`Part::Entry`, `Core`, `Adapter`, `Worker`). Preserve
  the selected generation and environment per inline scope. Retain the call or
  decline the route before entry if a required [site encoding](../../spec/jit.md#runtime-abi-and-safepoints)
  cannot fit.

| Selected path | Root action | Other action |
| --- | --- | --- |
| Noncollecting search, even recursive | None | Pre-prologue stack admission, polls, terminal status and exact fault |
| Collecting child | Keep caller continuation live across the call site | Protect last-use inputs through handoff |
| Proven local allocation | No publication on fast hit | Expose live continuation at the cold miss, preserving prior effects |
| Inspectable descendant, even without roots | Expose only roots required by collection | Keep physical site recoverable (plus dynamic `tail_elided` if applicable) |
| Runtime operation or VM bridge | Protect inputs, intermediates and live continuation as needed | Supply exact site, explicit bridge destination, loans and completion storage |

### 2. Private calls and physical stack admission

Use one fixed typed signature per private target without cursor-mask variants:

```text
Fast(vmctx, [group_out], receiver, environment, args...) -> (control, payload)
```

Use target registers and overflow slots. Cranelift JIT uses `CallConv::Fast`;
C ingress and Rust callbacks retain the platform ABI (handling Win64 register
saves, alignment, overflow args and 32-byte home space in stubs). Bind the
convention, argument/result layouts and checked stack bound to the leased
endpoint. If a simplified shadow-root fallback is ever selected, pass one fixed
root cursor rather than a 4-way cursor mask.

Return control status separately from a scalar or reference payload. Unit needs
status only. Multi-word or mixed-root aggregates ([`GroupResult`](../../../crates/kagari-exec/src/jit.rs#L45))
use their checked layout in caller-owned `group_out` storage. Success
initializes a complete active result after full validation; failure leaves the
destination unchanged. Keep managed results rooted across public ingress,
validate the verified Return word and active discriminator, and never let a
private return overwrite the outer completion. No payload bit denotes failure.

Keep receiver validation, selection and enabled call polls in order even on
bypass and inline paths. Poll before the first required effect. Poll only taken
back edges, distinguishing step overflow from cancellation. A GC miss adds no
cancellation point. A pre-entry miss can route evaluated inputs to a fitting
eligible target. A started activation completes or fails without replay.

**Machine stack.** Preserve [Cranelift JIT caller-side admission](../../architecture/runtime/calls.md#same-image-machine-calls)
when replacing pending publication. Bound each entry from the caller's
pre-call SP to the deepest access before the next checked edge. A frame's active
`span` alone is **not** a complete bound: include linkage, alignment, probe
reach, callee-saved spills, outgoing argument areas, adapters, exit stubs,
unchecked descendants, SP drift between check and call, and safe failure
handling. Count caller-owned areas once. A leaf can still have a large frame.

- Require the final unchecked machine call graph to be acyclic; compute peaks
  bottom-up. Pair each checked target's final address atomically with its
  post-layout bound in the immutable image or binding. Every surviving edge
  requires a bounded target, an audited helper reserve or a dominating check of
  the same address and bound without reselection. Preserve [LLVM Win64 rejection](../../../crates/kagari-codegen-llvm/src/win64.rs)
  of unproved cycles or indirect edges until final evidence covers them.
- At segment entry, probe actual thread headroom and reserve the embedding and
  helper margins (`128 KiB` helper headroom, independent Rust reentry depth).
  Before an unreserved call, check remaining usable bytes at caller SP against
  the selected bound with checked arithmetic. Recompute on reentry. Unknown
  bounds or headroom prohibit that entry.
- [Cranelift's prologue](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/cranelift/codegen/src/machinst/abi.rs#L2416-L2509)
  runs before an IR entry-block SP comparison (and `ir::StackLimit::Call` only
  supports `CallConv::Tail`). A 256 KiB callee can exhaust 64 KiB of headroom
  before an entry-block check; inline probes do not give recoverable admission.
  Always enforce the check on the caller side before entering the prologue.

**Scratch.** Independently charge committed [execution storage](../../spec/security.md#execution-control)
(`max_stack_bytes`, default 8 MiB) including bridge windows, retained leases and
Guard records. Preserve distinct `StackOverflow` (Scratch quota),
`NativeStackOverflow` (thread stack) and `AllocationFailure` reasons.

### 3. Runtime transitions and root ownership

**Primary Cranelift JIT storage: `UserStackMap` + FP segments.** Within
restricted Cranelift JIT frames (`preserve_frame_pointers=true`, verified
x64/aarch64 prologue and call emitters, no unintended tail calls), place live
managed references in explicitly reused sized stack slots and register each
collecting call site with Cranelift `UserStackMap`:

```text
sp = fp - span
root_slot = sp + stack_map_offset
parent_fp = [fp]
return_pc = [fp + 8]
```

Each Runtime → machine entry pushes one `NativeSegment` record linking the
previous suspended segment, VM ingress frame index, frozen `NativeView` pin,
entry/exit boundary FP and stop PC. **A frame's `UserStackMap` `span`
(`sp = fp - span`) locates local root slots only; it does NOT replace the
complete physical stack admission bound in §2** (which must still cover
linkage, alignment, probe reach, callee-saved spills, outgoing areas, adapters,
exit stubs, unchecked descendants and helper margin, with boundary tests at
exact headroom thresholds and overflow refusal/fallback). No global
`CodeRegistry` lock: index return PCs directly inside the immutable frozen
`NativeView` snapshot (accounting for non-contiguous batches,
general/current/rebound variants, retained old batches and
`JitImage::table_bytes` memory budgets). Validate FP alignment, stack bounds,
monotonicity, stop boundary, span and slot range before reading any machine
word. Reuse spill slots across non-overlapping safepoints to avoid frame bloat,
and pair `UserStackMap` with an explicit mandatory site inventory because
Cranelift omits entries for empty iterators (distinguishing a proved zero-root
safepoint from an accidentally missing map).

**Simplified shadow-root fallback.** If paired AWFY/JSON measurements (especially
under moving GC) show no net gain from stack maps over shadow slots, the same
semantic contract below supports a single contiguous, fixed-cursor shadow root
bank in [Scratch](../../../crates/kagari-runtime/src/vm/scratch.rs) without
`cursor mask` or hot-path `RawCapture`.

**Decoupled AOT backends.** Do not apply Cranelift's FP walker formula to LLVM
AOT. On Win64, LLVM's `frame-pointer=all` prologue pushes callee-saved
registers after `rbp` and sets `rbp` to the bottom of the save area (yielding
`parent_fp = [fp + 16]`, `return_pc = [fp + 24]`, `sp != fp - stack_size`),
while [win64/unwind.rs](../../../crates/kagari-codegen-llvm/src/win64/unwind.rs)
rejects `UWOP_SET_FPREG` and `.llvm_stackmaps` requires PE `.reloc`
reconciliation and manifest binding. Reloadable Cranelift AOT keeps its public
context boundary and protected Runtime slots; Static LLVM AOT keeps its
verified fixed-frame path until an independent LLVM proof is justified.

**Handoff protocol (shared across storage backends).** Only synchronous stops
on the owning thread observe roots. Every root carrier holds a valid
[`GcSlot`](../../../crates/kagari-runtime/src/heap.rs#L57) (null, heap object
pointer or inline enum — never treat arbitrary nonzero `I64` words as pointers).

1. **Once-only evaluation and last-use handoff.** Evaluate once in order. A
   single return PC cannot by itself distinguish "caller still owns last-use
   input `source` during admission GC (e.g. `admit_native_string`)" from
   "callee/Runtime has taken ownership and `source` must become collectible".
   Either transfer last-use inputs into Runtime scoped roots in a noncollecting
   interval before admission, split admission and execution safepoints, or
   clear relinquished caller root slots after handoff. Dead-slot hygiene is
   reduced, not eliminated.
2. **Explicit bridge destination (`BridgeSink`).** In
   `A(v1 retained) → private B(v2) → VM C → Host → native D`, VM frames are
   `[A, C, D]`; `frames[len - 2]` points to A, not B. Keep a non-copyable local
   bridge destination in the synchronous bridge drive carrying B's leased site,
   expected transport, protected result home and saved VM floor. Both
   `vm_reply` and `return_reply` commit to this destination, never `frames[len - 2]`.
   Keep `LoadStatic*`/`StoreStatic*` cold-initializer retry (`ReturnTo::Static`)
   with the store operand rooted across initialization, GC and sticky poison.
3. **Return and reload.** Protect the complete result before releasing its
   source; commit once after validation. Under non-moving GC (first milestone),
   roots stay valid in place; under moving GC (verified upfront via simulated
   writeback), reload all continuing SSA references from their updated stack
   slots on every resumable path and reconstruct derived addresses. Never reuse
   pre-call SSA reference values or stale derived addresses across safepoints.

### 4. Runtime consumers and backend obligations

| Consumer | Replacement for implicit pending frames |
| --- | --- |
| [Heap entry](../../../crates/kagari-runtime/src/vm/roots.rs) | Replace one-shot `FnOnce() -> &[GcSlot]` with a replayable, allocation-free segmented root provider covering VM banks, scoped roots and all suspended native segments across Minor, Start, Remark and pressure retries (including VM-initiated polls and borrowed-scalar paths). Preserve `GcSlot` semantics and `gc-stress` / heap verifier visibility. |
| [Effects & calls](../../../crates/kagari-runtime/src/vm/jit/call.rs) | Resolve the leased logical operation from the site; replace `stage_snapshot` and top-frame assumptions with explicit typed arguments, protected root homes and `BridgeSink`. Stage VM children above complete VM extents without fabricating ancestor VM frames. |
| [Entry and return](../../../crates/kagari-runtime/src/vm/jit/direct.rs) | Keep ingress as the VM boundary. Clear relinquished ingress mirrors with no other owner. Validate `GroupResult` and verified Return slots before releasing protection. Retained v1 → collecting v2 requires explicit selection/environment proof. |
| [Explicit capture](../../../crates/kagari-runtime/src/vm/backtrace.rs) | Walk suspended segments and real VM frames at saved boundaries, counting ingress once and skipping non-Script `Adapter`/`Worker` frames. Report up to [128 physical Script frames plus exact omission count](../../spec/error-reporting.md#bounds-versions-and-source-positions) with actual image/epoch/concrete function/word PC and dynamic `tail_calls_elided` (stored per tail-capable frame when replaced). |

**Backend proof (three lifetimes).** Keep the separation between codegen plan,
final machine evidence and immutable Runtime product (`Exec` image/bindings).
`Cranelift` alias analysis treats `Call` as a memory fence, so spill/reload
safety depends on Kagari's own lowering and post-finalization checks under both
production (`None` + selective e-graph) and `opt_level=speed` settings. Verify
mandatory site inventory against emitted `UserStackMap` entries, return-PC
ownership, AArch64 FP/LR/PAC rules and Win64 stub conventions independently on
each target before publishing. Never upgrade test-only diagnostic checks into
GC safety proofs.

### 5. Scope exit, failure and reload

- **Logical Guard watermark.** Physical FP alone conflates inlined caller and
  callee scopes. Save a logical `guard_len` watermark at each scope that can
  acquire or leave a Guard, and bound **both** explicit `leave` lookup (which
  supports out-of-order release and scoped-root compaction) and exit cleanup by
  that floor, covering inline exits, tail replacement, traps, cancellation,
  panic and `Reentry::drop`.
- **Fault provenance.** Inline frames have no machine frame and returning
  status can pop the faulting frame before Runtime inspects it. Record
  `JitTrapOrigin` / innermost fault word and taken-edge origins while the frame
  is live; do not rely on post-hoc FP walking for fault attribution.
- **Panic and reentry containment.** Catch Rust unwinding at callback
  boundaries, restore nested segments, loans, roots and leases in reverse
  order, preserve sticky termination over cancellation and provider results,
  and resume panic only after generated frames exit.
- **Hot reload.** Pin code, sites, bounds and [dependencies](../../spec/jit.md#optimization-dependencies-across-patches)
  in the frozen `NativeView` through the last reader. Count map metadata in
  `JitImage::table_bytes` and tier budgets. Ordinary calls use adopted slots;
  retained closures keep their definition and environment while their inner
  calls follow current slots.

## Remaining steps and acceptance

1. **Phase 1 — Shared semantic contract.** Factor once-only handoff, explicit
   `BridgeSink`, logical `Guard` watermark, pinned selection/evidence and the replayable multi-pass collector
   root provider out of the current `pending` model. Keep `cursor mask` and
   hot-path `RawCapture` deferred.
2. **Phase 2 — Cranelift JIT `UserStackMap` trial (isolated entry).** Implement
   `Fast(vmctx, [group_out], args...)`, reused sized stack slots, `UserStackMap`,
   FP segments, frozen `NativeView` PC index and dynamic `tail_elided` behind a
   distinct experimental entry (do not bypass `JitCode::invoke`'s production
   pending-publication contract via a flag). Ship non-moving GC first and verify
   with simulated moving writeback.
3. **Phase 3 — Decoupled AOT.** Keep Reloadable Cranelift AOT on its public
   context boundary and Static LLVM AOT on its verified fixed-frame path; defer
   independent LLVM stack-map and PE relocation work so AOT does not block JIT.
4. **Correctness and boundary acceptance.** Reuse and extend
   [pending.rs](../../../crates/kagari/tests/compact_jit/pending.rs),
   [effect_calls.rs](../../../crates/kagari/tests/compact_jit/effect_calls.rs),
   [groups.rs](../../../crates/kagari-runtime/src/vm/tests/jit/groups.rs) and
   [publication.rs](../../../crates/kagari-runtime/src/compact/jit/tier/tests/publication.rs)
   to prove: noncollecting recursion with zero publication and pre-prologue
   stack refusal (small thread stack + large cold frame + helper margin, exact
   headroom boundary and overflow fallback distinct from `UserStackMap` `span`);
   collecting recursion matching an independent VM live-root oracle; last-use
   String slice surviving admission GC then becoming collectible; mixed
   `GroupResult` preserving destination on tag/root failure; retained
   `v1 → v2 → VM` transport/descriptor/fault versions; `JIT → Host → VM → JIT`
   multi-segment roots and trace order; 129+ frames with omission count and
   dynamic `tail_calls_elided`; cold static store retry and sticky poison;
   scoped Guard cleanup and panic unwinding; reload/eviction with zero dangling
   maps and last-reader budget refund. Require the [moving-root gate](jit-and-nursery.md#moving-root-gate)
   before enabling moving collection.
5. **Paired measurement and cutover.** Hold graph, checks, inlining and
   collector fixed to isolate root storage on real AWFY and JSON workloads
   (separating compile/load, first call, warm execution, map bytes, scanning
   work and pause tails). Measure **both** `UserStackMap` and the simplified
   fixed-cursor shadow-root candidate against **both** the shipped path (Arm A)
   and an equivalent semantic adapter control (Arm B). Cut over production
   specs (`execution.md`, `jit.md`) and remove obsolete pending publication
   only when the winning candidate beats both controls and passes the full
   acceptance suite; **if neither candidate delivers a net end-to-end gain,
   retain the current shipped path**.
