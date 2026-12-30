# 07a · Execution data model

## Status and links

[07](execution-engine.md) covers execution order. The [Runtime call path](../../../architecture/runtime/calls.md)
and [JIT stop contract](../../../spec/jit.md#synchronous-runtime-stops) define current
ownership. Use this model to check storage costs and [private call obligations](../native-call-abi.md)
without assuming a VM frame for every Script activation.

## Goal and non-goals

Charge each byte to a live boundary, reference, inspection or cleanup need.
No new crate, universal `Activation`, per-call `Arc`, general deoptimization,
heap redesign, public API change or suspension of Rust or machine stacks.

## Key decisions and invariants

### 1. Keep the durable owners; split the loans

Immutable code can span actors. A callback cannot retain an execution loan.

| Lifetime and source | Owner | Last use and exclusions |
| --- | --- | --- |
| Installation: [`code`](../../../../crates/kagari-runtime/src/code.rs) | Stable slots, immutable revisions and executable owners. `BodyRef` holds unit + local index; `Selection` adds the exact descriptors; `Resolved` borrows both. | A body identity alone cannot supply a layout. Reclaim code after the final reader, not on replacement. No actor roots here. |
| Actor: [`Vm`](../../../../crates/kagari-runtime/src/vm.rs) | Heap, statics, adopted `ExecutionView` (revision + optional native view), optional live subscription, dedicated scratch, Host store, tasks, `ActorNative`, observations, limits and `ActorData`. | Drop tasks before Rust actor data. No active loan on worker transfer. |
| Outer entry / drive: `Execution` | Split borrows of actor services, revision and Scratch, effective limits and token. [`NativeActivation`](../../../../crates/kagari-runtime/src/vm/jit.rs) borrows actor policy and freezes publication visibility. | Adopt at outer entry, not synchronous reentry. Fixed actors stay fixed. An observed drive withholds machine capability; counters are not a debugger. |
| Admitted computation | Ordinary calls use adopted slots. Retained closures, queued work and restored frames keep the exact selection and necessary environments. | Even a current-image closure can have a unit-local index. Do not replace `(index, retained)` by a slot or a raw address. |
| Waiting: [`ParkedChain`](../../../../crates/kagari-runtime/src/vm/parking.rs) | Frame + selection per saved frame, indexed references, scalar prefix, maximum and top ends, operand and root registrations. | Scheduler owns parked data, not Scratch. Restore into empty banks, reacquire indices and commit before releasing roots. See [10](async-and-scheduling.md) for waits without frames. |

The selected body and adopted view can differ. Publishing v3 during synchronous
reentry changes neither. Validate authority, liveness and generation independently.

### 2. Keep one storage owner, not one stack format

[Scratch](../../../../crates/kagari-runtime/src/vm/scratch.rs) owns the VM banks,
frames, retained selections and Guard records. Its segment head borrows live
stack-local records only while executing on the owning thread. Machine locals
belong to their generated frames, not a second set of growable VM banks.

- Preserve the VM scalar backing's initialized extent separately from its visible
  end. VM references include initialized outgoing windows. Never infer either
  from the current instruction's argument count. `Registers` is a short loan;
  end it before growth, observation or handoff.
- `images` holds retained VM selections in admission order. Zero selects the
  active directory; positive values are one-based leases. The saved JIT ingress
  keeps its image index through projection and vector relocation. A private
  call does not append a lease or VM frame.
- A [VM frame](../../../../crates/kagari-runtime/src/vm.rs) carries body, `ExecPc`,
  two checked bank bases, image and packed destination. Preserve destination,
  Guard, tail, diagnostic, native-window and [root-site](../../../../crates/kagari-runtime/src/vm/roots.rs)
  semantics. The JIT ingress is a real boundary frame even while a younger
  operation temporarily occupies its slot.
- Keep [`ScriptCall`, `CallHandoff`, `ReservedCall`](../../../../crates/kagari-runtime/src/vm/call.rs)
  as locals. They describe selection, placement and a successful reservation,
  respectively. Move overlapping users before the prefix. No collection or
  growth between reservation and commit. A stale heap prefix cannot survive
  a collecting conversion. Do not store borrowed slices.

### 3. Segment starts, not per-call links

Each Runtime → JIT entry links a stack-local [`NativeSegment`](../../../../crates/kagari-runtime/src/vm/segments.rs)
with the previous segment, frozen `NativeView`, thread bounds, ingress index,
saved frame and body identity. Only the innermost segment publishes a new
stop. The entry FP and saved return PC bound the segment; the exit FP and
return PC identify the youngest stopped operation. Coordinates are walkable
only during the synchronous stop. Pop before releasing the lease. No segment
crosses a wait, pool return or thread transfer.

- Resolve the actual code variant and exact return PC in the frozen view, not
  the latest slot. The [walker](../../../../crates/kagari-runtime/src/vm/segments/walk.rs)
  checks alignment, range, ordered links, entry identity and map extents.
  Recursion can repeat the ingress body; only the link to the boundary or
  adapter identifies the real ingress. Rust and AOT frames are outside the walk.
- Each `Private`, `Call`, `Effect` and `Adapter` site has a map even when its
  root list is empty. An ancestor's mapped `GcSlot` lives at `fp - span + offset`.
  A separately mapped tail-elision word is not a root. The span locates homes;
  the pre-prologue stack bound includes more than this span.
- [Projection](../../../../crates/kagari-runtime/src/vm/jit/direct.rs) lends the
  ingress slot and bank bases to the youngest core for **one** operation.
  Preserve the ingress destination and retained lease. Replace stale mirrors
  with the initialized root window and copy only declared scalar inputs.
  A standalone entry already operates on Runtime banks. Do not fabricate
  ancestor VM frames or keep a pointer into a growable vector.
- On successful return verify frame and lease counts and bank ends, reacquire
  banks, copy updated words back to the core and restore the ingress with a
  cleared reference suffix. A stale mask must not retire newly restored homes.
  On failure retain the active site or failing VM child for fault attribution.
- [Script capture](../../../../crates/kagari-runtime/src/vm/backtrace.rs) visits
  VM children above each ingress, then the segment in its place, innermost
  first. Count the ingress once, omit adapters and workers, retain dynamic
  tail elision and count omitted frames beyond the bound. A zero-root frame
  can still appear. Inline origins are not additional physical frames.

### Token stop

For the [JSON token exits](execution-engine.md#trial-json-token-exits), separate
last-use inputs from the caller's continuation. Keep the source protected
through allocation admission and reborrow for the copy. Preserve independent
aliases and the old result until commit. Protect intermediates before a second
allocation.

- Consume [VM masks](../../../../crates/kagari-runtime/src/vm/roots.rs) once.
  Scratch covers the projected operation, including outgoing roots. The
  `Call` or `Effect` map does not scan them again. Each suspended ancestor
  contributes its mapped continuation, not stale ingress mirrors.
- The [collector](../../../../crates/kagari-runtime/src/heap/collection.rs) can
  revisit the VM and all stopped segments alongside scoped and other roots on
  every pass, including borrowed-scalar paths, Minor then Start, Remark and
  pressure retry. Reload live values before reuse. Check [caller reloads](native-optimizer.md#slice-exit-proof)
  separately from the youngest core's copy-back.
- JSON can retain input through its parser. Also exercise a dynamically built
  multibyte String with **only** the last-use argument keeping it alive. Require
  a trace visiting that slot during admission, correct output and later death.
  A stress request, skipped poll or parser alias is not evidence. Keep quota
  failure separate. Follow [09](managed-memory.md#p0--h2-schedule-an-operation-then-exercise-its-real-claim)
  for real stops and compare with VM uses, not bank offsets.

### 4. One destination per drive, not per frame

A typed, non-copyable [`BridgeSink`](../../../../crates/kagari-runtime/src/vm/jit/boundary.rs)
binds the saved VM floor and image count, caller frame, leased `PreparedFunc`,
`ResultSlot` and optional `ComponentHome`. The expected layout comes from the
caller's operation. Indices survive bank relocation. A nested drive never
inherits the sink. Ordinary `ReturnTo` and VM-to-VM returns remain local.

```text
JIT A → private B → VM C → Host → JIT D
VM slots at D's stop    [B projected over A, C, D ingress]
segment ingress indices  0 and 2
combined Script trace    D, C, B, A
```

1. B protects inputs through handoff. Its sink saves floor 1. Admit C with
   the checked VM placement. A's continuing roots remain in A's mapped homes.
   Use B's leased site for arguments and expected output, C's selection for
   constructing its result. Keep ordinary calls bound to the adopted slots.
2. Pass the expected layout to the final return of the [drive](../../../../crates/kagari-runtime/src/vm/dispatch.rs).
   `vm_reply` can supply matching components. `return_reply` consumes the sink,
   checks the child and destination and commits matching or converted output.
   A [cold static access](../../../../crates/kagari-runtime/src/vm/jit/effect.rs)
   instead completes or poisons the cell. Retry only the access on success.
3. D can move every vector. Discard only its suffix. Keep C and conversion
   intermediates protected through validation: copied `Components` are not a
   root. Commit without a stop, release C and resume B, not A. With C = 21,
   B doubling it and A adding 100, the result is **142**, not 121. On failure
   keep the old destination and identify the fault before unwind.

### 5. Scope marks, resources and teardown

- [Reentry](../../../../crates/kagari-runtime/src/vm/reentry.rs) saves bank ends,
  frame and image counts and previous drive and Guard floors. Release nested
  loans, roots, scopes and segments in dependency order. Preserve the first
  fault and initializer poison. Catch panic at callbacks. Never restore stale
  pointers or undo completed writes. Keep Rust headroom and reentry depth checks.
- [GuardScope](../../../../crates/kagari-runtime/src/vm/native/guard.rs) records
  owner, scoped root and previous state. VM depth distinguishes VM owners;
  a logical guard-count floor bounds machine scopes sharing a VM slot or FP.
  Restrict explicit release and reverse cleanup to the owned suffix. Compact
  scoped roots on out-of-order release. Check conflicts and capacity before
  mutation. Cover return, tail replacement, cancellation, failure and panic.
  Reject guards and active initializers before even a ready await.
- Charge actual vector capacities, including scalar backing and slack, with
  checked arithmetic under the [execution limit](../../../spec/security.md#execution-control).
  Preflight minimum extents before allocation. Keep successful growth charged
  on partial failure. Account for machine frames and helpers separately.
- At root teardown clear retained owners and sticky errors. Never cache a
  slice, sink, segment link or borrowed selection between drives.

### 6. Crate boundary and cost model

| Owner | Responsibility |
| --- | --- |
| `kagari-bytecode` | Verified words, layouts and suspension facts. No machine records. |
| `kagari-exec` | [Machine interface](../../../../crates/kagari-exec/src/jit.rs), immutable sites, maps, transport and raw carriers. |
| `kagari-codegen` and targets | Derive effects, live homes and scope exits; establish placement, bounds and initialization for each backend. |
| `kagari-runtime` | Bind and pin executable owners, admit calls, project windows, walk segments, trace slots, commit replies and own parked work. |

## Remaining steps and acceptance

1. Use [Topic 07](../../../../benchmarks/tools/execution_storage.rs) for alias,
   growth, prefix restoration and zero-input controls. IDs cannot establish
   actual collector or machine behavior.
2. Exercise nested fit/grow/refuse, stale layouts, both reply paths, repeated
   scans, mixed traces and failure cleanup in [Runtime](../../../../crates/kagari-runtime/src/vm/tests/jit/groups.rs)
   and [machine calls](../../../../crates/kagari/tests/compact_jit/pending.rs).
   Require the same effects, sites and reusable state on stripped inputs,
   including retained selections.
3. Follow [engine gates](execution-engine.md#remaining-steps-and-acceptance)
   and [ABI acceptance](../native-call-abi.md#remaining-steps-and-acceptance).
   Measure frame and segment sizes, map bytes, live slots, projection traffic,
   growth, pins, guard costs, stack peaks and VM-only idle costs separately.
