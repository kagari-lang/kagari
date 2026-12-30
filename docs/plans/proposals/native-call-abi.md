# Native call ABI, root ownership and Runtime transitions

## Status and links

Phase 1 (`e4abdf99b`) and Phase 2 (`16258e196`) switched production Cranelift
JIT execution to `Fast` private calls, `UserStackMap` and FP-based
`NativeSegment` walking. This document now tracks the follow-up remediation
required to close unsafe-boundary and semantic gaps, eliminate redundant
return-PC/stack-map metadata, and recover the paired AWFY (`bounce`, `list`,
`queens`), root-scan and `table_bytes` regressions.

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
span Runtime entry through return. Each segment pins the **selected**
`&JitImage` (including any `rebound` batch) and resolves exact return PCs
directly inside that image rather than through a global return-PC directory;
the drive-level frozen `NativeView` retains lifetime, dependency and binding
authority. Reconcile the `Private`, `Call`, `Effect` and `Adapter` inventory
with Cranelift `UserStackMap` data, including explicit empty maps. A missing
map is not evidence of an empty root set. Validate empty `Call`, `Effect` and
`Adapter` maps at image load time, and match the recovered machine transition
(`Call`/`Effect` kind and verified word PC) against the callback request before
projecting or executing. Separate persistent entry identity from transient
active-stop coordinates on `NativeSegment`, disarming the active stop before
resuming generated code.

Keep `frame_span` and `tail_slot` per `Function`, and store stack maps inline
in one `ReturnSite` table (inline 31-bit word mask for small frames plus a
checked `Box<[u32]>` wide pool — never truncating large frame offsets to
`u16`). Coalesce adjacent validated root words into borrowed slices when
visiting roots. Keep the tail-elision flag separate from managed slots and
access it through `stack_addr` plus volatile loads/stores (transitioned once on
first restart) so Cranelift cannot sink or eliminate stores observed by the
walker. Validate linkage, alignment, bounds and monotonicity before following
the next FP, and stop at the recorded entry, never at an arbitrary Rust or AOT
frame. Keep production machine-code verification (`checked_layout`, `is_call`,
`Evidence::verify`, `Safepoint::reconcile`), isolating Cranelift-version
encoding details into a dedicated submodule.

| Point | Authoritative storage |
| --- | --- |
| Private call | The child receives evaluated inputs. The caller's map covers its continuing roots if the child can collect. Pre-call spills stay unconditional; post-call restoration is gated on a per-invocation `stop_epoch` advanced on every stateful Runtime stop (including noncollecting bank relocation), keeping local initialization intact so `frame.groups` destinations never expose uninitialized or stale words. |
| Synchronous `Call` or `Effect` | Only the youngest operation occupies the VM ingress slot. Scratch exposes its initialized roots. Its map does not repeat them. |
| Collection or reentry | Replay VM and scoped roots and the mapped ancestors of every stopped segment. A nested JIT ingress links a new segment. |
| Successful resume | On an epoch change (or local Runtime callback), renew Entry bases, copy back updates, sanitize expired slots and reload continuing SSA references; on an unchanged epoch after a private call, retain live SSA values and bank bases. |
| Failure | Keep the failing operation or VM child for attribution and cleanup. Skip caller recovery on failed private children. Do not resume or retry a completed effect. |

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
  only the parked access on success; pass projected-descendant status
  explicitly so a private descendant under a static initializer can still use
  `restart_self_tail` and report `tail_calls_elided` without losing static
  failure ownership.
- [Explicit capture](../../../crates/kagari-runtime/src/vm/backtrace.rs) merges
  real VM frames and physical Script frames in place of each ingress. Skip
  adapters and workers. Keep the [trace bound and omission count](../../spec/error-reporting.md#bounds-versions-and-source-positions),
  exact selections and dynamic tail elision. Inline faults do not create
  frames, and an inlined callee never inherits its physical caller's self-tail
  history.
- [Backend evidence](architecture/native-backends.md) separates a lowering
  plan, final machine evidence and the immutable Runtime product. The JIT
  walker applies only to the restricted Cranelift frame layout. Gate JIT
  binding-directory lowering on JIT mode (`may_bind`), not `direct_heap`, so
  Cranelift AOT emits no dead binding lookups. Reloadable Cranelift AOT keeps
  context calls and Runtime banks. Static LLVM AOT keeps its
  [fixed-frame evidence](../../../crates/kagari-codegen-llvm/src/win64.rs).
  Neither uses JIT FP maps. LLVM Win64 save areas and unwind conventions need
  independent proof for any extension.

### 5. Scope exit, failure and reload

- A logical Guard floor bounds both explicit release and reverse cleanup.
  Narrow per-activation Guard setup to guard-capable operations (excluding pure
  primitives such as `Intrinsic::Length`), and verify interface-dispatched
  Natives cannot bypass machine Guard ownership. Propagate cleanup panics from
  `release_guards` as terminal failures so generated code never continues after
  recording `Stopped::Panic`, bail early in `leaf()` when `state.stopped` is
  set, and restore `scratch.guard_floor` unconditionally on unwind.
- Publish `context.runtime` only after all direct setup accesses to
  `Invocation` complete, validate segment bounds before mutating entry counters
  or native windows, and clear stale `RootSite` bits on ordinary returns and
  Entry callback resumptions.
- Retain the original fault and taken-edge origin through private returns.
  Catch Rust unwinding at callbacks and release nested scopes in reverse
  order. Sticky termination outranks cancellation and provider results.
- Pin code, sites, bounds and [dependencies](../../spec/jit.md#optimization-dependencies-across-patches)
  through the last reader. Account for maps in `JitImage::table_bytes` and
  tier budgets. A retained body keeps its environment while ordinary inner
  calls use adopted slots. Emit indirect-branch landing pads (`endbr64` /
  `bti c`) on naked `exit` stubs; keep signed-return targets fail-closed until
  authenticated-return walking is implemented and tested end to end.

## Remaining steps and acceptance

Land the remediation in six isolated, independently verified steps:

1. **Close correctness and unsafe-boundary gaps.**
   - Delay `context.runtime` publication until after `state.context` and
     `segment.push` (including `moving.rs`); move fallible segment-bound checks
     before `enter_native_window` and counter updates.
   - Fix `CallFrame::tail_calls_elided` and pass explicit projected-descendant
     status for `restart_self_tail` under `ReturnTo::Static`; keep existing
     inlined fault-owner separation for `trap_tail_elided`.
   - Access `tail_slot` via `stack_addr` + volatile stores/loads (written once
     on first restart).
   - Separate `NativeSegment` entry identity from RAII-disarmed `active_stop`;
     clear `RootSite` on ordinary `ReturnRef` and Entry resumption; add
     `state.stopped` early return in `leaf()` (and guard post-`leaf` callback
     work), drop-guard `scratch.guard_floor`, and make `release_guards` panics
     terminal to generated code.
   - Verify typed `Transition::{Call, Effect}` + word PC agreement in
     `Invocation::helper`, reject nonempty `Call`/`Effect`/`Adapter` maps at
     image load time, and confirm or propagate Guard ownership on interface
     Native calls.
2. **Remove the global return-PC directory (`Entries::returns`).**
   - Store the selected `&JitImage` (post-`rebound`) directly on
     `NativeSegment`; delete `Entries::returns`, `CompileResult::return_pcs`
     and the `returns.len() * 16` table charge; update publication tests to
     validate image-local lookups, retained/rebound callers, reentry and
     last-reader refunds.
3. **Consolidate stack-map metadata and root scanning.**
   - Hoist `frame_span` and `tail_slot` onto `Function`; merge `stack_maps`
     into `ReturnSite` with inline 31-bit word masks and a checked `Box<[u32]>`
     wide pool; return `(&Function, &ReturnSite)` in one lookup.
   - Coalesce contiguous validated root runs into borrowed `&[GcSlot]` slices
     in `Frame::visit_roots`, and reuse validated `youngest` metadata within an
     active stop without dropping boundary checks.
   - Add isolated `NativeSegment::walk` timing/count diagnostics (segments,
     frames, zero-root frames, lookups, root runs) separate from total
     collector root-phase timing; add a per-walk 1–2 entry PC cache only if
     isolated measurements justify it.
4. **Reduce low-risk generated hot-path overhead.**
   - Narrow `guards = true` using linker-provided guard capability (excluding
     pure primitives like `Intrinsic::Length`).
   - Mark invariant `vmctx.{capacity, stack_limit, binding_stack_bound}` loads
     `readonly`; exclude `Admission::Reserved` unframed leaf routes from
     `placement.rs` transfer costs; skip full scalar copy-out in
     `direct::transition` when the stopped operation has no scalar output.
   - Directly `def_var` `Root::Local` Core parameters in `enter_roots`, stop
     re-spilling unmodified `writes == 0` Core parameters (Core only, never
     Entry), remove duplicate `outgoing_refs` prologue clearing while keeping
     complete `prepare_outgoing` coverage, and merge failed-child checking with
     Core recovery so failed calls skip `restore_suspended`.
5. **Introduce conditional `stop_epoch` restoration.**
   - Add a saturating per-invocation `stop_epoch: u64` on `JitVmCtx` (never
     `readonly`), advanced on every stateful `Call`/`Effect` stop (including
     noncollecting bank relocation in `compact/tests/stack.rs`).
   - Gate `restore_suspended` (Entry base renewal/writeback, Core `Root::Local`
     reload, and dead-slot clearing) behind an out-of-line cold branch when
     `cur != saved_epoch`, while keeping prologue local initialization intact.
   - Verify no-stop controls, moving-GC writeback (`moving.rs`), noncollecting
     relocation, empty suspended sets, grouped destinations, failures,
     cancellation, retained callers and reentry before considering any further
     lazy local clearing.
6. **Hygiene and platform polish.**
   - Isolate Cranelift `0.139` instruction/prologue/veneer decoders into a
     dedicated submodule of `stack.rs` while keeping production verification.
   - Gate binding-directory lowering on `plan.may_bind` (not `direct_heap`);
     remove `JitImage::largest_frame` and `terminal_failure`, deduplicate
     `entry_fp`/`stop_pc` emission, trim unused `Effects` fields (retaining
     `may_collect`/`may_reenter` propagation), refresh stale pending-frame
     comments, and keep `checks_stack()` until AOT/test providers converge.
   - Add `endbr64` / `hint #34` (`bti c`) landing pads to `vm/jit/exit.rs`;
     keep signed-return hosts fail-closed as a separate task.

### Acceptance gates

- **Correctness tests:** strengthen `moving.rs`, `compact/tests/stack.rs`,
  `origins/tests.rs` (production `tail_slot` walker test), `vm/segments/tests.rs`
  (disarmed stop, typed callback mismatch, contiguous/disjoint runs),
  `vm/jit/direct.rs` (projected static self-tail/cancel/poison),
  `vm/native/guard/tests.rs` (cleanup panic propagation),
  `tier/tests/publication.rs` (selected-image lookup & refunds) and
  `compact_jit/{scalar_calls,pending}.rs` (inlined fault ownership after caller
  tail restart).
- **Paired benchmarks:** re-run the 4-round AB/BA AWFY (14 workloads) + JSON
  suite with intermediate measurements after Steps 2, 3, 4 and 5, separating
  compile/load, first call, warm execution, physical `table_bytes`, isolated
  `NativeSegment::walk` cost and GC pause tails. Confirm `table_bytes` bloat,
  root-scan slowdown, and the `bounce`/`list`/`queens` regressions are closed
  without regressing the other AWFY workloads.
- **Local checks:** pass `check_structure.py`, `check_docs.py`, `cargo fmt`,
  `cargo clippy --workspace --all-targets -- -D warnings`, `git diff --check`
  and focused affected runtime/codegen/SDK test suites.
