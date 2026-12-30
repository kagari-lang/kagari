# Runtime calls, task ownership and storage

Start with [call ownership](../architecture/runtime/calls.md). Change one
owner or one failure point at a time. Compare the selected body, visible
effects and cleanup as well as the work performed.

## Publication and adoption

Use [reload ownership](../architecture/runtime/reload.md) to distinguish
work proportional to a patch from work proportional to its consumers.

1. **Patch size.** Replace one helper while growing untouched units. Count
   newly prepared bodies versus shared units, directory lookups and Native
   member exposure collected during relocation. Compare full and patch
   delivery, including a new slot and a mismatched provider. A slot names
   an installed member; it does not prove that this caller can use it.
2. **Publication races.** Prepare two valid changes from A. Publish B, then try to commit
   C from A. The losing candidate and its bindings must not enter B. Fail
   static suffix reservation on a lagging actor: its prior view must remain
   usable. Retry without replaying completed initializers.
3. Run an old closure after adoption. Check its retained computation and
   the **new** ordinary inner target independently. Drop the closure, advance
   or drop the idle actor and measure reclamation separately from publication.
   The [retention checks](#four-retention-controls-n1-and-c25) distinguish four reasons storage may remain.

## Synchronous entry and return

**Target lookup.** The [artifact entry](../../crates/kagari-runtime/src/vm.rs)
queries `body_index` for the result, then `run_current` selects via
[`direct_target`](../../crates/kagari-runtime/src/code/selection.rs). Count actual
slot and body lookups before carrying a resolved target between them.
Compare result type, invalid entry, cancellation and fault location. The
borrow must end within this adoption; do not reuse across callback or reentry.

**Return to a retained caller (C1).** Trace a scalar direct call, mixed-bank return and retained
caller with a replaced inner callee. Separate body lookup, machine entry
selection, temporary scratch acquisition and physical stack checks. Count
per invocation and per inner call separately. A returning frame needs its
selected caller, not a fresh ordinary lookup of the same name.

Compare a certified scalar self-tail call with a loop at one, four and eight
arguments. Count [staging](../../crates/kagari-runtime/src/vm/jit/call.rs)
and [restart](../../crates/kagari-runtime/src/vm/call.rs) copies separately:
a pre-staged window need not copy a native argument snapshot. A single
entry can still call helpers. Swap two arguments on restart and replace
the target; check parallel transfer, polls, frame state and fallback.

**Reentry.** Exercise a shallow logical limit with ample physical stack and
the converse. Reenter through a throwing Native callback; preserve the
first failure, completed writes, protected aliases, restored argument
windows, root cleanup and a subsequent successful call. These are not
redundant checks on an immutable program. See [call ownership](../architecture/runtime/calls.md).

## Tasks and retained owners

### Wait handoff and cleanup (source questions)

[Integrated witnesses](../../benchmarks/architecture.md#integrated-witnesses) at `5400d80c9`
[reproduced both paths](../performance/architecture/lifecycle.md#reproduced-failures-and-negative-controls).

- [Script cancellation](../../crates/kagari-runtime/src/vm/driver/script.rs) can set the running
  task's token while its ticket is absent from the [task map](../../crates/kagari-runtime/src/vm/driver.rs).
  With automatic polls off, self-cancel then await an independent pending Task.
  Require retirement without producer progress, released roots/credit and one outcome.
- [Wake delivery](../../crates/kagari-runtime/src/task/ready.rs) catches a hint panic but drops the
  payload. With two registered waiters, check a second unwind during payload cleanup
  cannot skip a peer. Require [drive teardown](../../crates/kagari-runtime/src/api/runtime/driving.rs) to request
  owned cancellation even if releasing a displaced hint fails. Test unwind builds.
- [Cancellation forwarding](../../crates/kagari-base/src/cancellation.rs) clears the subscriber
  list before delivery. After an interrupted scope drop, late replies committed 255 writes.
  A preceding subscriber panic also allowed a write before a cancelled read. Define the unwind
  guarantee and [verify](../performance/architecture/handoff.md) each pending outcome and effect.
- [Initializer test](../../crates/kagari-runtime/src/vm/driver/tests.rs#L576) compares dispatch
  slot 98 to selected body 109. Derive location from the selected definition and require all
  three causes to preserve PC 3, sticky failure and independent sibling execution.

### Scheduler costs (C25)

[`MAX_ACTIVE_TASKS`](../../crates/kagari-runtime/src/vm/driver.rs) is 256.
A live parent plus two admitted join branches occupies three tickets.
Compare 255/256/257 single admissions and a pair with one free ticket;
check atomic failure and cleanup, not a promised number of concurrent joins.
Both scope close and dependency search have fixed scratch indexed against
this bound. A larger constant alone does not address these three costs:

| Independent input | Count | Required negative control |
| --- | --- | --- |
| Register N live wakeups on one [token](../../crates/kagari-base/src/cancellation.rs) | `subscribe` retains live weak entries on each insert: up to N(N−1)/2 prior entries visited. | Drop registrations between inserts; race cancellation with registration. Duplicate wakes must not lose a cancellation or resume inline. |
| Close one scope while all N tickets are [queued](../../crates/kagari-runtime/src/task/ready.rs) | Each queued `retire` filters the deque under lock. Count deque visits and lock hold time. | Idle and already retired tickets do not filter it. Preserve order of surviving peers, one retirement and late-wake rejection. |
| Add a wait to a [dependency chain](../../crates/kagari-runtime/src/vm/driver/script.rs) | Each edge probes a linear seen prefix. Count comparisons, not just nodes; include owning join edges. | Diamond versus cycle back to the temporarily removed running waiter. Distinguish invalid producer from `TaskWaitCycle`. |

Vary N within admission. These are possible quadratic totals, not timings
or a successful 1,000-task run. Measure parked bytes, root slots and
queue latency under a CPU-bound peer separately.
`Task::finish` retires the ticket; `Drop` tries again. Count the locks
before the retired check and the Host cancellation attempt separately from
queue scans. Keep one terminal result and cleanup on abandon or unwind.

### Idle actors after a burst

Each [heap](../../crates/kagari-runtime/src/heap.rs) owns its size classes.
[Free slots and spare pages](../../crates/kagari-runtime/src/heap/page.rs)
are local to that heap. Actors do not share a page pool. A minor
sweep uses young-interval credit; a full sweep earns spare credit from
surviving small slots. Frozen pages await separate sweep work.

Warm one actor, then many on the same installation with the same allocation
burst per actor. Release temporary roots. Compare never-warmed peers, idle
actors without another poll, completed minor collection, full collection
with sweep drained, and actor drop. Repeat with one sparse survivor per
page versus the same live bytes packed together. Refill the same size class
on the warm actor and on a fresh peer. Count new pages and reuse separately.

Record per-heap and aggregate live charge, partially occupied pages, empty
spares, unswept pages and retained page-vector and scratch capacities.
[The single-heap control](../../crates/kagari-runtime/src/heap/tests.rs)
checks holes before spares and release of idle classes. Detaching a page
need not shrink the vector or return process RSS. Do not infer a shared
lock bottleneck or a live-object leak from idle capacity.

### Suspension

**Host traversal.** [Capture](../../crates/kagari-runtime/src/vm/parking.rs)
checks mandatory roots including the awaited slot together, then checks
Watch-only roots individually. [Parkability](../../crates/kagari-runtime/src/vm/host.rs)
skips an absent Host, but unlike storage checks does not use `no_host_handles`.
Count graph visits with no issued handles, repeated aliases and overlapping
graphs with different borrow eligibility. Only a completed decision for the same root
in this capture could be reused. Preserve every saved index and distinguish
unavailable Watch data from a forbidden mandatory edge.

**Root handoff.** Compare cold preparation with immediate restore of a deep
chain, before and after adoption. Count root resolution and `requirements`
inside dispatch and restore. Keep the live typed root, later claim,
current-image comparison, stack checks, fallible reserve and cleanup on
failed dispatch. Indexed copies serve restore; the aggregate root serves
GC even outside scheduler polls. Do not retire either before handoff.

### Four retention controls (N1 and C25)

Publish B and C with unique literals and new statics, drop external handles,
then vary **one** holder. Record retained units, generated code, literal
bytes and heap capacity after publication, adoption, collection and last
release. See [revision lifetimes](../performance/scale/runtime-memory.md#revision-lifetimes). These are not four proven
leaks or the separate [R13 question](../review.md#r13--type-and-layout-provenance-retains-retired-code).

1. Compare unread and initialized statics. The [installed descriptor](../../crates/kagari-runtime/src/code/statics.rs)
   holds a recipe with a supplying lease; `Cell::Cold` is a state, not
   another code owner. Reading one actor's cell cannot retire a recipe
   still needed by a fresh actor. Verify initializer selection and failure.
2. Leave one actor on A. [Publication](../../crates/kagari-runtime/src/vm/publication.rs)
   checks the epoch and captures a root on mismatch, not an introduction
   log pinned by the slowest subscriber. Compare adoption and actor drop;
   do not charge every intermediate image to that actor.
3. Create an old closure and Future below collection pressure. Compare live,
   unreachable before GC and collected. Side-table leases can outlast the
   last script use; a reachable callable must remain executable. Separate
   unused table capacity from live payloads.
4. Compare an escaped long literal in a heap field with an unused literal.
   [Loaded tables](../../crates/kagari-runtime/src/heap/strings.rs) use weak
   ownership; reachable leaves need independent backing after code release.
   Check collection and final release, not an assumed append-only pool.

## Indexed reads and writes

**Buffer occupancy.** In [`buffer_prefix`](../../crates/kagari-runtime/src/vm/native/buffer.rs),
compare a hole at 1,023 or 1,024 with an excessive count and an earlier
hole. The count error wins. Measure header reads, occupancy decisions and
polls by representation before replacing repeated element reads with a
chunk check. Keep holes distinct from valid zero payloads. Cancel between
chunks, collect during allocation and reacquire both views before copying.
Keep the destination unpublished on failure. Also test overlapping moves,
managed edges and product vacancy before boxing.

**Array access.** At [emission](../../crates/kagari-compiler/src/bytecode/compact_emit/function/arrays.rs)
separate the source element proof from assignment to the final physical
slot. Count codec lookup at each VM read and write for scalar, packed and
reference elements. Reuse a codec only for that exact layout and access;
a readonly view cannot keep an alias from mutating the array. Compare a
wide out-of-range index, an alias write during RHS evaluation and a fault
before commit. Preserve the original PC, once-only evaluation and completed
effects in both interpreter and generated code.

Review [array header recovery](../../crates/kagari-runtime/src/heap/storage/arrays.rs)
if a new writer appears. Only `ArrayLayout::initialize` establishes the
private array tag with a valid `repr(u16)` kind; this is not a wire decode.
For [guard release](../../crates/kagari-runtime/src/vm/native/guard.rs),
release two distinct owners out of order at one depth, then unwind a nested
probe. `leave_guard` debug-asserts adjacent roots when closing the gap.
Verify every insertion and exit preserves adjacency before truncation;
a debug assertion alone cannot protect a fallible release build path.
