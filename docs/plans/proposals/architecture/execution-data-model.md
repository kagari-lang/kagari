# 07a · Execution data model

## Status and links

**Candidate, not the current ABI.** [07](execution-engine.md) owns execution order;
[private calls](../native-call-abi.md) own machine obligations. Keep [today's full
publication](../../../architecture/runtime/calls.md) until coordinated cutover.

## Goal and non-goals

Charge each byte to a live boundary, reference, inspection or cleanup need.
No new crate, universal `Activation`, per-call `Arc`, general deoptimization,
heap redesign, public API change or suspension of Rust or machine stacks.

## Key decisions and invariants

### 1. Keep the durable owners; split the loans

The following is an audit and target map, not a request to rename `vm`.
Immutable code can span actors. A callback cannot retain an execution loan.

| Lifetime and source | Keep / change | Last use and exclusions |
| --- | --- | --- |
| Installation: [`code`](../../../../crates/kagari-runtime/src/code.rs) | Keep stable slots, immutable revisions and executable owners. `BodyRef` holds unit + local index; `Selection` adds the exact descriptors; `Resolved` borrows both. | A body identity alone cannot supply a layout. Reclaim code after the final reader, not on replacement. No actor roots here. |
| Actor: [`Vm`](../../../../crates/kagari-runtime/src/vm.rs) | Keep heap, statics, adopted `ExecutionView` (revision + optional native view), optional live subscription, dedicated scratch, Host store, tasks, `ActorNative`, observations, limits and `ActorData`. | Treat as actor state, not an interpreter frame owner. No second `Actor` wrapper; drop tasks before Rust actor data. No active loan on worker transfer. |
| Outer entry / drive: `Execution` | Keep split borrows of actor services, revision and Scratch, effective limits and token. [`NativeActivation`](../../../../crates/kagari-runtime/src/vm/jit.rs) borrows actor policy and freezes publication visibility. | Adopt at outer entry, not synchronous reentry. Fixed actors stay fixed. An observed drive withholds machine capability; counters are not a debugger. |
| Admitted computation | Ordinary calls use the adopted slots. Retained closures, queued work and restored frames keep the exact selection and necessary environments. | Even a current-image closure can have a unit-local index. Do not replace `(index, retained)` by a slot or a raw address. |
| Waiting: [`ParkedChain`](../../../../crates/kagari-runtime/src/vm/parking.rs) | Keep frame + selection per saved frame, indexed references, scalar prefix, maximum and top ends, operand and root registrations. | Scheduler owns parked data, not Scratch. Restore into empty banks, reacquire indices and commit before releasing roots. See [10](async-and-scheduling.md) for waits without frames. |

The selected body and adopted view can differ. Publishing v3 during synchronous
reentry changes neither. Validate authority, liveness and generation independently.

### 2. Keep one storage owner, not one stack format

**Storage options over one contract.** [Native call ABI](../native-call-abi.md)
prioritizes Cranelift JIT `UserStackMap` + FP-chained segments (with a frozen
`NativeView` return-PC index and minimal dynamic `tail_elided` state) behind
the shared semantic contract below, while keeping a simplified fixed-cursor
shadow root bank (`MachineBanks` without `cursor mask` or mandatory hot-path
`RawCapture`) as a fallback and keeping AOT paths decoupled. The sketches below
illustrate the shared segment, bridge, guard and Scratch accounting obligations;
use inline headers, no boxed sub-stacks, and keep the flat
[Scratch](../../../../crates/kagari-runtime/src/vm/scratch.rs) layout where
grouping would worsen dispatch or borrow granularity.

```rust,ignore
struct Scratch {
    vm: VmBanks,
    machine: MachineBanks,
    guards: Vec<GuardScope>,
    reentry_floor: usize,
    reentry_depth: u8,
    reentry_failure: Option<Arc<ExecutionError>>,
}

struct VmBanks {
    refs: Vec<GcSlot>,
    scalars: ScalarBank,
    frames: Vec<CallFrame>,
    images: Vec<Selection>,
}

// Fallback/historical shadow-bank sketch; Cranelift JIT prioritizes UserStackMap +
// FP segments and v1 defers any mandatory hot-path RawCapture bank.
struct MachineBanks {
    roots: Vec<GcSlot>,
    captures: Vec<RawCapture>, // deferred beyond v1
    segments: Vec<SegmentStart>,
}
```

- Preserve the VM scalar backing's initialized extent separately from its visible
  end. VM references include initialized outgoing windows. Never infer either
  from the current instruction's argument count. `Registers` is a short loan,
  not a field of `Execution`. End it before growth, observation or handoff.
- `images` stays **VM-only**, in frame admission order. Zero image selects the
  active directory; positive values are one-based leases popped by frame
  retirement. A native capture must not push into this stack. A retained entry
  can take a local lease before callbacks can move `images`.
- The real [24-byte frame](../../../../crates/kagari-runtime/src/vm.rs) stays:
  body, `ExecPc` ordinal, two checked `u32` bases, image and packed destination.
  Preserve Unit/scalar/reference/static tags, slot, guard, tail, diagnostic,
  native-window and [root-site](../../../../crates/kagari-runtime/src/vm/roots.rs)
  bits. A machine ingress is still a real boundary frame. Do not reclaim bits
  simply because private machine children no longer use VM frames.
- Keep [`ScriptCall`, `CallHandoff`, `ReservedCall`](../../../../crates/kagari-runtime/src/vm/call.rs)
  as locals, not parallel stacks. The first borrows the function and carries
  prefix + selection. The second describes staged bases, outgoing starts,
  full ends and mapped placement. The third consumes a successful reservation:
  source, checked frame and ends, outgoing start, user widths, prefix and lease.
  Move overlapping users before the prefix. No second lookup on a proved fit
  retry, no collection or growth between reservation and commit. A stale heap
  prefix cannot survive a collecting conversion. Do not store borrowed slices.

### 3. Segment starts, not per-call links

```rust,ignore
// Fallback/historical shadow-bank sketch; v1 defers hot-path RawCapture banks
// and recovers physical frames on demand with minimal dynamic tail_elided state.
struct SegmentStart { ingress: usize, roots: usize, captures: usize }
#[repr(C)]
struct SiteKey { binding: u32, site: u32 }
#[repr(C)]
struct RawCapture { key: SiteKey, tail: u8, route: u8, reserved: u16 }
```

One start per actual Runtime → machine entry, not per compiled call. `ingress`
is the zero-based index of its live VM boundary frame. Previous segment is the
preceding vector element. Each bank's end is the next start or its published
length. Empty ranges are legal. Starts and lengths are indices, **never**
pointers. A synchronous machine → VM bridge retains the segment; reentering
machine code pushes another one. No segment crosses a wait.

- The [Invocation](../../../../crates/kagari-runtime/src/vm/jit.rs) on the Rust
  stack still borrows `Execution`, contains the generated prefix and catches
  faults/panics. Keep the view and exact executable pin through final cleanup.
  Do not put `&mut Execution`, code pointers or addresses of Rust invocations
  into Scratch. Reconstruct metadata from the ingress selection and frozen
  publication. `binding` names the **actual** pinned artifact and entry variant
  (general/current/rebound or AOT) in that domain, not an eligibility decision.
  `site` indexes its final physical operation. Never rerun selection or stack
  checks to identify a suspended caller. The binding resolves the exact
  selection, environments, inline origins and layouts for each such site.
  An indirect target not recoverable from that domain uses a real boundary
  before entry. No lookup against the latest publication during capture.
- Use checked, per-binding site numbering, not global program ordinals. The
  candidate widths are for optional routes only. Reject that route before entry
  on overflow, unresolved dynamic ownership or missing proof. A site cannot be
  reconstructed from the callee address, a bare word or the VM predecessor.
- Roots are dense Runtime slots, including canonical null where necessary,
  not machine words guessed to be pointers. Generated code passes initialized
  ends only where needed. During machine execution cursors describe private
  prefixes. At reserve **and** stop, check each cursor against the segment
  start and capacity. Admitted code must prove each prefix fully initialized
  (including canonical reserved bytes and slot provenance); bounds do not prove
  that. Before any Rust slice or relocation, synchronize `Vec` lengths to those
  ends, trimming dead suffixes too. Copy exactly those prefixes, not the last
  stop's lengths. A reserve failure preserves this synchronized input, never
  publishes requested additions. Refresh bases even on failure. No inspection
  during reserve. At a stop validate raw tags before decoding. No Rust `bool`,
  enum, dropping carrier or `Vec` header in generated storage.
- Under the deferred shadow-bank / `RawCapture` sketch (not v1), inspectable
  paths would append one capture per suspended **physical** caller; in v1
  `Backtrace::capture()` recovers physical callers on demand from frozen
  `NativeView` PC metadata plus minimal dynamic `tail_calls_elided`, merging
  each segment in place of its ingress frame, innermost first, counting the
  ingress once. Keep the [trace limit and symbol ownership](../../../../crates/kagari-runtime/src/vm/backtrace.rs).
  Inline failures use logical sites, not made-up physical frames. No roots does
  not mean no trace; no trace does not mean no fault origin.

### Token stop

[Arm C](native-backends.md#trial-design) needs a separate collector root provider.
Today's [poll_with](../../../../crates/kagari-runtime/src/vm.rs#L1121) obtains a single prepared
VM slice, not pending storage. In the isolated harness route every collecting
path of the actual builder through a scoped provider or exclude the exit.

- Check leased maps, ingress order, disjoint ownership, initialized runs and
  bounds before transfer. Reserve charged stop-local storage without a stop.
  Gather only proved homes, e.g. `[ancestors, parser, alias, old result | source]`.
  Keep independent aliases. Null relinquished ingress mirrors; never mask stale
  pointers. Preserve the last-use receiver through fill even if the suspended
  mask omits it. Null empty results and protect intermediates before another stop.
- Consume [VM masks](../../../../crates/kagari-runtime/src/vm/roots.rs) once, retiring stale ones
  before installing excluded temporaries even after a skipped poll. Supply the
  [collector](../../../../crates/kagari-runtime/src/heap/collection.rs) replayable, allocation-free
  VM and dense slices alongside scoped and other roots, once per pass including
  borrowed scalars, Minor then Start and pressure retry. Scatter refreshed values
  back before fault or resume, truncate last. [Private caller reloads](native-optimizer.md#slice-exit-proof)
  are separate from scatter.
- JSON can retain input through its parser. Also slice a dynamically built,
  nonliteral multi-byte String with **only** the last-use argument keeping it
  alive. In the real [builder](../../../../crates/kagari-runtime/src/vm/native.rs#L954-L990), require a
  completed trace visiting that slot during admission, before fresh loan and
  copy. Verify output bytes and later death. A stress request, poll, trace
  elsewhere or live parser alias is not evidence. Keep quota failure separate.
Like [HotSpot OopMaps](https://github.com/openjdk/jdk/blob/jdk-21-ga/src/hotspot/share/compiler/oopMap.cpp#L436-L548),
distinguish live locations from saved registers; no machine walker here. Compare
with VM uses, not bank offsets. Force a dead sentinel, aliases and writeback.
Follow 09 for [reservation](managed-memory.md#reservation-experiment-keep-placement-constant)
and [stress](managed-memory.md#p0--h2-schedule-an-operation-then-exercise-its-real-claim); verify real stops.

### 4. One destination per drive, not per frame

```rust,ignore
struct BridgeSink { segment: usize, key: SiteKey, destination: BridgeDestination }
```

`BridgeSink` is a non-copyable local of the synchronous bridge. `segment` is a
live stack index, not a reusable handle. `key` identifies the **caller's**
operation and therefore the expected transport. `destination` binds the caller's
protected result home (a caller-owned reply/stack home under `UserStackMap`, or
a checked continuation-only `root_end` suffix under the shadow-root fallback)
and saved VM floor. Preserve last-use inputs through collecting admission;
release or clear relinquished inputs once C owns them without a stop. A failed
admission never commits. Rootless results use no root slot; Unit needs no
payload. Return scalar words in a checked local reply to the generated caller,
not in the outer completion. Keep ordinary `ReturnTo` and VM-to-VM fast returns
unchanged. No sink in every `CallFrame`.

```text
machine A → private B → VM C → Host → machine D
VM frames       [A ingress, C, D ingress]
segment starts  [(0,0,0), (2,2,2)]
shadow roots    [A live, B result, D live]
physical trace  [A, B, D]       if inspection is reachable
combined trace  D, C, B, A
```

1. B publishes its continuation and protects inputs through handoff. Initialize
   the result home to null or keep the old live value. Save VM lengths and
   floor (1 here). Stage C above both complete VM extents, not in A's outgoing
   window. Check resources including Rust driver headroom. No synthetic B frame.
   Thread the leased operation through [adapters](../../../../crates/kagari-runtime/src/vm/native.rs),
   DTOs, task origins and [materialization](../../../../crates/kagari-runtime/src/vm/aggregate/value.rs).
   For retained A(v1) → private B(v2), `frames.last()` would supply A's
   descriptors. Use B's for staged arguments, C's for constructing C's result,
   and B's expected transport for destination conversion. Do not override the
   adopted slots for ordinary calls.
2. Pass the expected transport to the **final** return in the nested
   [drive](../../../../crates/kagari-runtime/src/vm/dispatch.rs). Use B's site
   for both the direct component shortcut in `vm_reply` and the converted
   `return_reply` path in [boundary](../../../../crates/kagari-runtime/src/vm/jit/boundary.rs).
   Today `frames[len-2]` is correct only because B is materialized. Keep normal
   C → VM child returns local; a nested Host drive never inherits B's sink.
   Interpreted and immediate machine completions use the same drive owner.
   A [cold static access](../../../../crates/kagari-runtime/src/vm/jit/effect.rs)
   has a distinct owner: finish or poison the cell, not B's sink. On success
   retry only the parked access, with the store operand still protected.
3. D can move every vector. On return discard only D's suffix and refresh
   bases. Verify the live segment, exact site, reserved output range, actual
   child Return and entire group. A copied [`Components`](../../../../crates/kagari-runtime/src/vm/aggregate/value.rs)
   is not a root. Keep C and conversion intermediates protected until commit.
   Only after all fallible work, store the complete result without a stop,
   retire C and return to B. Do not advance A. With C = 21, B doubling it and
   A adding 100, the result is **142**, not 121. On failure keep the old
   destination and attribute C's fault before unwind. Restore saved extents,
   **not** [ordinary child retirement](../../../../crates/kagari-runtime/src/vm/call.rs)
   which would mutate A. Reject a synchronous wait.

### 5. Scope marks, resources and teardown

- Extend the **scope**, not each frame. [Reentry](../../../../crates/kagari-runtime/src/vm/reentry.rs)
  saves VM ends, frame and image counts and previous floor. Also save segment,
  shadow, capture and guard counts at a suspended boundary. Keep temporary heap
  root marks scoped separately. Use a local cleanup guard, never a second owner
  of Scratch. On C's trap record origin and initializer failure while live;
  unwind C's suffix before B's logical scopes, then its segment. Use infallible
  teardown independent of `Invocation::helper` (blocked once stopped), preserving
  the first fault. Catch panic at callbacks. No Script, polling or fallible
  work during restoration. Never restore stale pointers or roll back completed
  writes. Sticky termination outranks applicable cancellation then provider
  outcome. Keep Rust headroom and reentry depth checks.
- [GuardScope](../../../../crates/kagari-runtime/src/vm/native/guard.rs) currently
  uses frame depth including pending calls. For private machine scopes use an
  entry guard-count floor saved by each logical scope that can acquire **or
  leave**. Search only its live suffix, newest matching receiver first. On
  exit restore the remaining suffix in reverse, including inline exit, tail
  replacement and failure. Equal floors are safe under strict nesting. Tag
  owners as VM(depth) or machine. VM lookup sees only the trailing same-depth
  run. Bound lookup **and** cleanup by the current drive's guard floor and
  retain `reentry_floor` admission. Never tag A
  for B. Check ownership and conflict before reserving record and scoped root,
  then mutate once. No live temporary above a guard being restored or compacted:
  transfer survivors first to independent rooted homes. Nested temporary runs
  can separate owners, never split one owner's adjacent run. Keep guard and
  initializer rejection before ready await; park only with no active segment.
- Charge actual capacities of all eight vectors (including scalar backing),
  using checked multiply/add and the [execution limit](../../../spec/security.md#execution-control).
  Include them in fit, growth, guard reservation, pool and fixed-actor reuse.
  Preflight all minimum extents of each request together before allocation,
  including slack, vector representation limits and room for later banks. Use bounded
  noncollecting reserve with initialized ends; check actual replacement capacity
  before installing. On partial failure keep successful growth charged, lengths
  unchanged and reload every moved base. Preserve allocation vs quota vs native
  stack failures. Account Rust locals and helpers in stack admission separately.
- Clear all logical state, retained owners and sticky errors at root teardown,
  not nested return. Reuse no loan over the existing idle byte policy. Never
  cache a slice, sink, segment index or borrowed selection between drives.

### 6. Crate boundary and cost model

| Owner | Retain / replace |
| --- | --- |
| `kagari-bytecode` | Verified words, layouts and suspension facts. No machine cursors, optimizer caches or segment records. |
| `kagari-exec` | Immutable private ABI, site, transport and raw carrier contracts. Replace pending count, spare-frame PCs, staged scalar windows and packed credit in [the machine interface](../../../../crates/kagari-exec/src/jit.rs) only at cutover. Keep unrelated heap, static, literal and closure access contracts. |
| `kagari-codegen` + Cranelift/LLVM | Derive effects, live homes, sites and scope exits; prove placement, stack bounds, initialization and backend aliasing after transformations. Never own live Runtime memory. |
| `kagari-runtime` | `code` binds sites and pins executable owners; `vm` owns admission, Scratch, transitions and return; `heap` traces slots; driver owns parked work. Remove `Invocation.outer` credit bookkeeping, pending publish/finish and depth synthesis together, not eligibility, guard cleanup or failure attribution. |

Price live frame, segment, slot and capture bytes separately from banks, leases,
guards, stack, headers and slack. Include cold allocation and VM-only idle costs.

## Remaining steps and acceptance

1. [Topic 07](../../../../benchmarks/tools/execution_storage.rs) separates saved caller copies
   from bank writeback. Detect stale aliases, test growth, fault words, prefix
   restoration and a zero-input successor. IDs do not prove GC or machine paths.
2. Before migration, force nested fit/grow/refuse, stale layouts, direct and
   converted replies, repeated scans, mixed trace order and failure cleanup in
   [Runtime](../../../../crates/kagari-runtime/src/vm/tests/jit/groups.rs) and
   [real machine tests](../../../../crates/kagari/tests/compact_jit/pending.rs).
   Require same effects, sites and reusable state on stripped inputs, with
   both backends and old selections. Reject any path without a proven owner.
3. Follow [engine gates](execution-engine.md#remaining-steps-and-acceptance)
   and [ABI cutover](../native-call-abi.md#remaining-steps-and-acceptance).
   Measure actual sizes, bytes touched, growth, pin counts, guard costs,
   stack peaks and dispatch spills. No production change is selected here.
