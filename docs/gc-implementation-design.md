# Collector ownership

The [Runtime paged heap](spec/runtime.md#gc-heap) owns executable storage and
tracing. The [Runtime architecture](architecture/runtime.md) maps heap, VM,
Native/Host and task boundaries. The standalone collector's implementation and
benchmark recipes are preserved in Git at `2faa82413`. They describe a different
allocation and tracing API, with separate denominators in the performance history.

## Runtime integration map

The actor traces exact verified reference banks, statics, owned values, parked
continuations and protected Native payload edges. Hosts use scoped external
capabilities. Each actor owns its nonmoving size-class pages, including
bounded reuse of empty pages. Heap space and borrow failures remain local
to the actor. See [values and roots](architecture/runtime.md#values-and-roots).

## Mutation and scanner coordination

A traced update must protect the displaced reference during the exclusive payload
loan and release the loan before collecting. Required initializer roots and call
scratch are published at safe points. Native finalization detaches traceable
state before invoking Rust destruction. See [managed graph and access](spec/runtime.md#managed-graph-and-access).

## Target and evidence

**Implementation in [W6](native-runtime-workloads-plan.md#w6-generational-and-incremental-gc).**
The [collector](../crates/kagari-runtime/src/heap/collection.rs) implements
one-survival young collection. [G4](native-runtime-workloads-plan.md#g4-interleaved-old-marking)
adds incremental marking and [G5](native-runtime-workloads-plan.md#g5-in-place-sweep)
slices reclamation. [G6](native-runtime-workloads-plan.md#g6-pacing-integration-and-activation)
paces both phases from committed allocation in the default runtime.
Explicit collection and recovery still use the synchronous full trace.

Keep one nonmoving heap per actor. Stop that actor for each collection step.
Use a young collection (Minor) to avoid retracing stable graphs and split a
whole-heap collection (Major) across safepoints to reduce long pauses. Reuse the
same edge visitor, mark storage, write barrier and commit rules. Explicit full
collection remains an independent synchronous operation.

**Central rule.** Only Minor traces young objects during an incremental Major.
Major queues only old objects. Minor finishes the young graph and hands its
old targets to Major before clearing any mutation record. Every survivor becomes
old at commit. This removes early promotion, a promoted-object log, separate
incremental write barriers and destructive pre-draining of dirty records.

### Measurements that motivate the split

Windows 11 x64, i9-12900K, Rust 1.100.1 MSVC release, Cranelift 0.139.1,
`eb632e59c` with local array and frame publication changes. Default Cargo
parallelism, eager JIT, checked arithmetic, normal GC, warm precompiled KBC.
Serial fresh processes pinned to logical CPU 6 under uncontrolled machine load.
Exclude compilation, setup and a separate probe actor. Verify native coverage
and results. Time inside `collect_with_weak` over seven invocations per process,
report the median of four processes. In a separate run after three warmups,
count visited slots whose parent address was also scanned last cycle.

| AWFY | GC share | Revisited slots | Total time change at 2 MiB vs 256 KiB floor |
| --- | ---: | ---: | ---: |
| Havlak | 25.1% | 76.8% | +4.2% |
| Storage | 28.3% | 0% | +13.1% |
| CD | 14.1% | 61.6% | +8.5% |
| DeltaBlue | 13.4% | 61.0% | +1.7% |
| JSON | 3.9% | 16.5% | +5.1% |

The last column is the median paired change over four alternating pairs on
the current full collector. A revisited parent can have different children.
Measure dirty cards and survival directly before projecting savings. Keep
Storage as a control for churn and Richards and List for barrier overhead.

A separate JIT control retained 6,553,600 distinct 16-byte objects in a
reference array and overwrote a 1,024-entry ring with 64 million new objects.
Across three processes, 18 full collections with at least twice the retained
charge before GC and at least the retained charge afterwards took a median
25.60 ms at 150.02 MiB retained (14.02 ms marking, 11.56 ms sweeping, 31.75 ms
maximum). Validate the retained graph and ring. Both phases matter. This sample
is too small for a tail claim. Rebaseline each gate on its own workload.

### Prior art and scope

- [Lua 5.4.9, `luaC_barrierback_` and `correctgraylist`](https://www.lua.org/source/5.4/lgc.c.html)
  record modified parents and retain touched objects across collection work.
  Kagari uses one promotion age and a stopped actor to consume both obligations
  together. Lua's age transitions do not establish safety for interleaved Minor
  and Major steps here.
- [OpenJDK 21, Generational ZGC](https://openjdk.org/jeps/439) combines work in
  store barriers and separates remembered-set recording from consumption.
  Kagari has exact reference stores and no concurrent mutator during a step.
  It can keep one log until commit without colored pointers, load barriers or
  concurrent bitmap exchange.
- [Go 1.24.0, `mgcsweep.go`](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgcsweep.go)
  separates unswept spans from reusable storage and finishes sweep before the
  next mark. Kagari has one owner and uses a partition in the existing storage
  vectors. No background workers, atomics or sweep in unpublished JIT calls.

## State and ownership

Only three phases persist across execution. Minor, final remark and synchronous
full GC run with the actor stopped. They never suspend halfway through a commit.

| Phase | Meaning of marks outside a stop | Allowed work | Exit |
| --- | --- | --- | --- |
| Idle | All clear | Allocate, log, Minor, start Major after Minor | Mark or synchronous full GC |
| Mark | Old objects discovered by the current Major | Allocate, log, trace old slices, Minor | Final remark to Sweep, or abandon to synchronous full GC |
| Sweep | Frozen liveness of unswept old storage only | Allocate in swept storage, log, Minor, reclaim old storage | Idle after drain |

`full_required` means some information needed for a Minor or an incremental
commit is unavailable. It overrides **all** three phases. Stop incremental
work at the next collecting safepoint, discard tentative marking or finish
committed sweep as appropriate, then use the synchronous full path. Only a
successful full commit clears the flag. No dirty entry may be dropped merely
because a phase, work limit or queue length changed.

| Fact | Owner and lifetime |
| --- | --- |
| Committed age | A young header has neither bit of `OLD`. A clean old object has `BARRIER` (bit 1). A queued object has `REMEMBERED` (bit 0) and keeps `BARRIER` only for a large reference array requiring per-store card updates. Page `old[4]` is the sweep projection of exactly those occupied slots. Individual blocks use the existing owner vector with an old prefix and young suffix. Only collection commit publishes age. |
| Discovery | Existing page `marked[4]` and large-object `GC_MARKED`. Young marks exist only inside a stopped trace. Old marks survive Minor during Mark. Unswept marks belong exclusively to Sweep. |
| Dirty parents | One heap vector and header `REMEMBERED` (bit 0) for **all** queued old parents. Large reference arrays additionally keep card bytes. Membership lasts through all reads until a successful consuming commit. |
| Trace work | Mark owns pending old pointers and the unfinished old tails. Only a tail needs a continuation index. Drain the local young stack before resumption. No work item borrows a payload or a vector. |
| Roots | VM, scopes, statics, parked state and [RootSlab](../crates/kagari-runtime/src/heap/roots.rs) retain authority. Rescan mutable roots at every Minor and Major start. Immutable external handles use one [registration interval](#root-coverage) and a bounded old scan. |
| Weak metadata | Existing tables own keys and values. One shared map implementation logs newly registered keys per table to bound Minor pruning. Shared closure bindings and literal leases are pruned only by Major. |
| Native payloads | One finalizer vector partitioned into old prefix and young suffix. Detach and drain synchronously while storage is pinned. |
| Pressure | `live_bytes` charges unreclaimed managed storage. A baseline after each collection measures new allocation. The previous Major's retained charge determines old growth. |

Use [the existing header](../crates/kagari-runtime/src/heap/storage.rs) and
[page geometry](../crates/kagari-runtime/src/heap/page.rs). Add the old bitmap
inside the 128-byte header and assert size, alignment, offsets, disjoint bit masks
and class bounds at the layout owner. Individual mark uses bit 7. Export shared flags from
[kagari-exec](../crates/kagari-exec/src/heap.rs). Keep the 8-byte object header,
closure tag, tuple, struct, immortal and large flags. Immortal leaves have no
page or age. Fresh allocation and reuse initialize both new bits to zero.
Commit the active allocation word before reading occupancy. Restore or rebuild
the active word before any return to generated code, including failure.

## One write barrier

A successful mutable reference store to an old parent records that parent.
No child-age test is needed. During Mark a new edge to a white old object or
an escaped literal also matters. A parent can still be white when modified.
For example, in `root → A → B → Y`, B may await discovery through A. Dropping
B's record because B is white frees Y at the next Minor. Always examine the
dirty destinations for young children, regardless of the parent's mark.

```text
after a committed mutable reference write, before any exit or safepoint
    if parent is young, return
    if parent is a large reference array, dirty every destination card
    if parent is already remembered, return
    if the queue cannot grow, set full_required and return
    append parent
    set REMEMBERED and clear BARRIER unless the parent owns cards
```

There is no safepoint, callback or unwinding transfer between the store and
recording. Reserve queue space fallibly. Failure leaves the store committed.
Suppress further failed growth attempts while full GC is required. On this
path a card may be dirty without a queued parent. A successful full collection
must reset the card state of **all surviving large reference arrays** before
resumption. Consume the log while all listed parents are still allocated.
Full sweep resets queued page headers through the log and individual
survivors at their own sweep. A dead individual needs no card reset.
Clean, queued and queued-with-cards parents all count as old. Once
the log is empty and the surviving charge is known, release the buffer
if it occupies more bytes than the whole surviving graph. Never shrink
by allocating during commit.

### Arrays and generated stores

[ArrayLayout](../crates/kagari-runtime/src/heap/storage/arrays.rs) determines
large storage from the checked payload layout before adding metadata. Only an
individually allocated `ArrayKind::Ref` array or Buffer gets a zero-initialized
byte per 64 physical slots after its payload. For the current 64-bit layout
the transition is 63 to 64 elements. Derive offsets and sizes at the layout
owner, include padding and cards in overflow checks, predicted pressure,
admission and reclamation. Preserve element offsets. All constructors,
including generated reservations, must initialize the tail or use the checked
Runtime path. Never infer a card tail from `ObjKind::Array` alone.

For ordinary objects test age and membership together. For large reference
arrays dirty the destination even when already queued. A single parent bit
replaces a second queued byte in the tail. Mark every card touched by the
committed destination range, including both sides of swaps, overlapping moves
and writes across 63/64. Pre-dirtying a range covers only the writes up to the
next possible collection. After a poll or reentry recheck age and record the
remaining destinations again. Cover each committed chunk before any exit.
Scan each dirty card up to the true end and clear it only at commit.
Charge the search and reset of card bytes as well
as the scanned edges. A single dirty card can still require walking a large
card table.

Coalesce ordinary writes only for the same proven parent. For arrays require
the same proven card or cover the union of destinations. Stores to slots 0
and 128 require two card marks. A later trap must never bypass the barrier
for an earlier store. End coalescing at a safepoint, reentry or ownership
change. Scalar, stack, proven null/inline and fresh initialization stores
need no barrier if they cannot introduce a heap or literal edge into an old
object. A constructor that can collect must recheck age on subsequent writes.

### Mutation inventory

| Producer | Required owner action |
| --- | --- |
| [VM fields](../crates/kagari-runtime/src/vm/aggregate.rs), cells, script results, DTO and reflection | Route reference updates through `GcHeap::set_ref` after validation. |
| [Array helpers](../crates/kagari-runtime/src/heap/arrays.rs) and [Native operations](../crates/kagari-runtime/src/vm/native/array_access.rs) | Cover set-ref, set-value, shifts in both directions, swap, copy, fill, Buffer and reentrant `Array::from_fn`. Check actual physical destinations including vacant slots. |
| [Shared lowering](../crates/kagari-codegen/src/compact/physical/access.rs), [Cranelift](../crates/kagari-codegen-cranelift/src/jit/compact/lower/payload.rs) and [LLVM](../crates/kagari-codegen-llvm/src/function/memory.rs) | Carry the parent and destination through the existing memory operations. Use the same semantics in direct field, array and Buffer writes. Model metadata writes as effects. |
| [ARM64 assembly](../crates/kagari-runtime/src/vm/dispatch/arm64/segment.s) | Leave before Host checks, first registration or a clean destination card in a queued large array. Direct stores require no metadata change. Never replay a store. |
| [Native edges](../crates/kagari-runtime/src/heap/storage/native.rs) | Protect the displaced value, update through `edit_traced`, record the owner and end the exclusive loan before collection. Keep trace and drop non-reentrant. |
| Futures, continuations, statics and root publication | Audit capture clearing, fresh parked chains and cached result writes. Rescan mutable roots and cover all new leases. Preserve complete outer roots across synchronous reentry. |

Use the existing [JIT leaf boundary](../crates/kagari-runtime/src/vm/jit.rs)
for noncollecting recording, including pending calls. The recorder has no
miss result. A failed log append after a store must never return the ordinary
leaf miss that would replay that store. Use a matching native
ABI on both sides. Declaring an ordinary Rust C helper as Cranelift
`PreserveAll` would let it corrupt live registers. Measure actual generated
code and spills. Invalidate affected native artifacts when layouts or helper
contracts change. No portable bytecode change is needed.

## Tracing and commit

**Discovery order.** At every root and edge, including resumed slices, dirty
cards and Native traces, discard vacant and inline values, then handle
immortals **before** testing age or locating a page. During any Major trace
or a Minor inside Mark, call `literals.mark` for an immortal and return.
Only managed objects reach age dispatch. A clean old container can be the
sole owner of a literal from a retired table throughout an entire Major.

### Root coverage

VM banks, scopes and static cells can change in place. Publish them at
each collecting poll and visit them at every Minor, Major start and
synchronous full trace. Parked state is protected through its registered
roots. The [external slab](../crates/kagari-runtime/src/heap/roots.rs)
has a stronger guarantee. A live lease always names the same slot value.
Last drop queues a release. Only actor-local draining removes an entry.
Only successful insertion, including reuse after drain, can expose a new
target. Cross-actor and generation checks still apply on resolution.

Reserve release queue space for every live or reusable entry. Only
extending the slab can increase that count. Releasing an entry keeps
the count unchanged or retires an exhausted generation permanently.
The queue keeps its capacity on drain. Thus reusing a slot needs no
second queue lock, and last drop on another thread never allocates.

Keep one half-open interval enclosing all insertions since the last
successful young or full trace. Include holes and unchanged handles
between its endpoints. A Minor scans this interval and clears it only
on storage commit. An older surviving lease can name only an old object,
a literal or an inline value. It cannot introduce a young target. Old
objects' outgoing writes still require the ordinary barrier.

For Major, also freeze the slab's index range at start and scan it
in old steps, rereading the current entries. No borrowed entry or
handle target crosses a poll. Count vacant positions against the step
budget too. Before opening another interval, drain the previous
object work. A registration behind the cursor or beyond the original
end remains visible to the next Minor. If a step skips a new young
target ahead of the cursor, the same rule covers it. A Minor during
Mark submits all old targets from its interval and keeps the marks of
promotions. Thus at closure every live lease was either scanned as
old or covered by a consuming Minor. A dropped handle can leave only
floating garbage. On abort discard the cursor. A new start rereads
the whole slab, and the next Minor still sees uncommitted insertions.
A synchronous full trace always visits all current leases.

### Minor in any phase

1. At a fully published safepoint drain released handles, commit active words
   and reject Minor if `full_required`. Prepare any retirement storage before
   irreversible work. Visit [current roots](#root-coverage) and every dirty destination.
   Use the same rule recursively on young objects. Skip vacant and inline slots.
2. First visit of a young object sets its mark and schedules its reference
   edges on the young stack. Leave age unchanged. Drain this stack completely.
   An old target ends young traversal. **During Mark only**, discover that old
   target for Major, including targets from dirty white parents, and mark
   encountered literal leases. Preserve the [first-visit hook](../crates/kagari-runtime/src/heap/storage.rs)
   for shared closure tags even on zero-capture objects. Outside Mark, young
   tracing needs no shared lease pruning or changes to old marks.
3. After all fallible work, prune dead young raw keys and detach dead young
   Native payloads. Finish synchronous destruction. Clear the consumed dirty
   records and cards. Promote all marked young objects, including individual
   blocks. Clear young weak-key indices. Reset the allocation baseline and
   rebuild allocation state. Return to the incoming phase.
4. In Mark, each promoted object stays marked and fully scanned. Its young
   children were traced in this stop and its old children were submitted to
   Major. In Sweep, leave every unswept mark intact. Never inspect a frozen
   mark to decide whether an old parent can keep a young child alive.

For each touched page word, use `O` for committed age and `M` for marks.

```text
promoted = M & !O
set BARRIER on exactly the promoted initialized headers
old      = occupied = O | M
marked   = M if phase is Mark, otherwise 0
```

Visit set bits at commit. The extra header writes buy simple rollback without
undoing age changes. Individual young survivors use the same rule and move
the old boundary in their vector. The [string writer](../crates/kagari-runtime/src/heap/strings.rs)
polls before selecting the next free slot. It takes only a shared heap
borrow while filling it, excluding allocation, collection and reentry.
Only a successful fill and charge check can consume the bit. A failed
copy leaves it free, even at a word or page boundary. No partial string
can reach a collector. A Native builder that can outlive a call owns
separate storage until publication.

### Incremental Major

**Start.** From Idle, finish a Minor and enter Mark in the same stop. All
initialized managed objects are now old. Start with empty worklists and
capture the initial external range before discovering roots. Visit
mutable roots and start the [external scan](#root-coverage), handling
immortals through the actor literal table. On failure abandon only the
new cycle. A completed Minor stays committed.

**Step.** Trace only old objects. Discover each unmarked old target once and
run the same first-visit hook. Keep a work item only if edges remain. Skip
young targets here. They can occur only behind a logged old write or a
current root, or inside a young graph reached through one of those paths.
Never retain a pointer to a young object across stops. Slice large reference
arrays and ordinary or extended reference tails by physical index. Reacquire
each slice from its live owner on resume, respecting cleared Future captures.
Use the same worklist order for stopped and incremental walks.
Process newly discovered children before continuing the parent. A wide
array of one-edge records can otherwise enqueue its entire contents before
the first record runs, even during emergency recovery. Suspend the parent
by owner and next index only. If saving that pair fails, abandon tentative
discovery through the same guard that handles a failed child push.
Full, Minor and forced completion exhaust their local work in the same
stop. Only the old worklist can remain pending between stops.
Scalar tails require no scan. An arbitrary Native trace callback is indivisible.

**Intervening Minor.** Run the ordinary algorithm above when young pressure
requires it. It also consumes writes to already scanned portions of sliced
old objects. All old targets from the dirty locations are discovered before
their records are cleared. This can retain garbage reached from a white
parent until the next Major. It avoids a second mutation history. A white
parent discovered later is still scanned in full. No step drains the dirty
log in isolation.

**Finish.** If the initial step drains before the first resumption,
the starting Minor already covered every young edge and the start
scanned current roots. Finish in that stop. Otherwise when old work
and the external range both empty, run a closing Minor even if allocation
pressure is low. This includes all mutable roots, new leases and
outstanding writes. If it discovers more old work and a step still fits,
reopen Mark once. Repeat the closing check when that work drains.
Drain any residual work on the second attempt or under pressure, counting
the whole pause. A closing Minor commits separately.
Never allow a mutator interval between the last successful closing check,
draining residual old work and deciding Major liveness.

At that point all initialized objects are old, no dirty record remains, all
root targets are marked, and every marked object's current edges have been
visited. Edges installed after scanning are covered by the last consuming
Minor. This establishes reachability by induction, including paths alternating
between generations. No mutation can change a queued old pointer's address.
Finish reuses the last Minor's publication. Its sweep already installed
current occupancy and no new allocation or handle registration can intervene.
A later last drop can only remove a root. Its release stays queued until
the next insertion or consuming trace, conservatively retaining its target.
Only now prune remaining weak state, finalize dead old payloads and freeze
liveness for sweep. Reset all cycle worklists. The synchronous sweep at G4
and sliced sweep at G5 consume the same decision.

### Explicit and emergency full GC

An explicit `collect` or `collect_with_weak` requires a fresh synchronous
trace of both generations. Abandon tentative Mark first, or drain an already
committed Sweep. Do **not** insert a Minor between the request and its weak
callback. Visit the complete current roots, ignoring ages and dirty records.
Finish all fallible preparation, including retirement capacity, before the
external callback. Invoke it once after tracing and before internal pruning
or reclaiming any storage from this trace. The caller may supply only keys
still valid at entry. Earlier successful collections already invalidated dead
keys. A successful full commit promotes every initialized survivor and
returns to Idle with clean logs, marks and counters.

For hard pressure, drain committed sweep and retry admission. If still
short in Idle, the old charge and the request may fit together. When
even promoting the entire young interval could not trigger a Major,
try a single Minor there. Its commit stands independently. If space
is still short, or the shortcut cannot apply, use the fresh full path
before rejecting a request that reclamation could satisfy. A partial
mark or a conservative Minor can retain floating garbage and cannot
justify `LimitExceeded`. Explicit and unrecorded-write recovery never
take the shortcut. Preserve
checked admission after collection, including card bytes. An oversized request
that cannot fit even on an empty heap keeps the existing failure behavior.
Never start tracing from `admit_bytes`, an unpublished frame or a leaf helper.
Return to the rooted poll before required reclamation. Keep the fast miss
free of committed allocation or repeated script effects.

## Storage lifetime and rollback

### Page and block ownership

Use the existing [Class](../crates/kagari-runtime/src/heap/page.rs) page owners.
A page containing old objects can still receive young allocations. Occupancy
percentage cannot identify pages touched since Minor. Keep the available
prefix within swept pages and extend it with a contiguous touched range that
straddles the available/full boundary. The active page is included from
activation, even when JIT takes slots without a Runtime call.

```text
[ unswept | clean available | active? | touched full | clean full ]
[ unswept individual | swept old individual | young individual ]
```

Only `[unswept_end, available_end)` may supply an active page. Empty means
equal boundaries, even when both are nonzero. Activation then publishes
an absent base and a zero free mask. Allocation uses the active word
directly. The stress verifier reconstructs it from the page range.
The first allocation after freezing must never reactivate the last unswept
page. Apply this rule to new pages and advancement after the last free
bit. A frozen page can still have free slots and nonzero marks.

Minor visits only the touched range and young suffix. Between collections
the allocator changes pages only on exhaustion. Sweep adds newly available
pages at the opposite end, preserving any active page. Thus at most one
available page can have young occupants. Derive the start of the touched
range as the active index, or the frozen boundary when no page is active.
Store only its end. Minor partitions the visited pages and resets the
end to the new available boundary. Count pages actually visited, including
sparsely reused pages. Allocated bytes alone cannot bound them.

At Major commit clear active words after publishing their occupancy. Freeze
preexisting owners as unswept prefixes by setting boundaries in place.
Keep all unswept storage unavailable for
allocation. A sweep step takes the last unswept owner, reclaims dead slots,
clears surviving marks and classifies the page or block into the swept
partition. Use boundary swaps within the same vector. Vector relocation
never moves payloads. New allocations and Minor promotions belong only to
the swept portion. Keep live remembered bits, cards and new allocations
intact. Apply the following update to each swept page.

```text
survivors = occupied & marked
set BARRIER with REMEMBERED clear on newly old survivors in a synchronous full trace
old = occupied = survivors
marked = 0
```

This includes old objects on partially occupied pages. No allocation of a
second owner vector or capacity transfer by swap is necessary. Test each
boundary transition, removal of an empty owner with a nonempty young suffix,
and preserving the active word when moving owners. Only a new allocation
may grow the owner vector. Removing a page drops its block directly.
Finish all unswept storage before starting another Major.

### Weak state, leases and destruction

- [Futures](../crates/kagari-runtime/src/heap/futures.rs),
  [untagged closures](../crates/kagari-runtime/src/heap/callables.rs) and
  [overflow structure origins](../crates/kagari-runtime/src/heap/structure_origins.rs)
  use raw weak keys. Record each newly registered key in its own table
  before another collection. Table membership supplies the kind without a
  per-key tag. Reserve capacity before publication. For an
  untagged closure include log capacity in the existing `reserve_closure`
  space check before consuming a slot. A miss here has no effects. A
  claimed Future may already be absent when pruning. Skip its stale log
  entry without releasing it again. Force full GC if a published key ever
  escapes logging. Remove dead keys before address reuse. Major checks
  the entire tables. Shared binding
  marks are independent of per-object keys. Repair moved rows and refresh
  projected JIT tables before reentry.
- [LoadedLiterals](../crates/kagari-runtime/src/heap/strings.rs) keeps every
  attached running table and each individually marked escaped leaf. Run the
  existing complete table and leaf sweep at each successful Major, clearing
  marks and growth. A previously escaped string may die without another
  table retirement. Minor never prunes these leases. Keep old closure and
  Future bodies pinned according to [call selection](spec/module-activation.md#live-installations-and-call-selection).
- Replace inline drops during `prune_marked` in CallableTable and FutureTable.
  Treat removal of the last code lease, awaitable or provider-owned value as
  potentially unwinding. Reserve space for detached values before irreversible
  work, or use existing in-place ownership. Keep their owners valid until
  indices and heap state are coherent. Release detached values after commit,
  catching individual unwinds so cleanup completes before propagating the
  first failure. Do not let an unwind reenter precommit rollback.
- [Native finalization](../crates/kagari-runtime/src/heap/storage/native.rs)
  partitions the applicable registrations, detaches **all** dead payloads in
  that collection, then runs each Drop once before any affected slot is freed.
  This includes small old objects on allocation pages and over-aligned blocks.
  A panic finishes the drain, quarantines the actor, completes reclamation and
  reports `NativeFinalizerPanicked`. Shutdown abandons tracing and finalizes
  remaining registrations once before freeing any storage. There is no
  pending list of raw pointers into reusable pages.

### Failure boundaries

Each collection has a fallible trace and preparation phase followed by a
commit with no required allocation or unchecked user callback. The
[MarkCycle guard](../crates/kagari-runtime/src/heap/collection.rs) owns
precommit cleanup according to the phase rules below. A committed Minor
is a separate transaction even inside a Major. Rollback never resurrects
objects it reclaimed.

| Failure | Required state before another collection |
| --- | --- |
| Dirty or weak-key logging fails after a store or registration | Keep the script effect and latch `full_required`. Finish any committed sweep, abandon tentative marking and trace both generations from fresh roots before another liveness decision. |
| Minor preparation or trace fails in Idle or Sweep | Clear only young marks on touched pages and young blocks. Keep ages, all logs, charges, weak owners and any frozen sweep marks. Retry safely or report the error. |
| Mark, Minor inside Mark, or final remark fails before its commit | Clear all tentative marks, including literal and binding marks, worklists and cursors. Return to Idle. Retain unconsumed records. Earlier committed Minors left no outstanding young edges from their interval. Restart any later Major from fresh roots. Keep a latched `full_required`. |
| Synchronous trace fails or the external weak callback panics | No pruning or reclamation from this trace. Clear temporary marks. Keep logs and any required-full latch across retry. The callback owns its own external effects. |
| Destructor fails after commit starts | Finish mandatory cleanup and commit. Never roll back a detached entry. Apply Native quarantine above or propagate the captured non-Native failure after cleanup. |

Discarding a Mark never clears an unconsumed dirty entry. Conversely, a
successful closing Minor may consume the log even if the subsequent Major
aborts. All survivors are then old and a fresh Major will re-read their
current edges. This is why abort needs no age undo list or reconstruction
of an earlier dirty log.

## Pacing and resource limits

- Derive young pressure from charged bytes since the last committed baseline,
  including JIT allocations. The [G3 comparison](native-runtime-workloads-plan.md#g3-pressure-write-costs-and-activation)
  selected a 2 MiB base interval, extended to 6 MiB if cumulative
  promotion exceeds one third of allocation since Major commit.
  The spare and Major thresholds use the base. Start Major from **post-Minor**
  old growth of half the last retained charge or an allocation volume of
  four times that charge. Both triggers have a floor of eight base
  intervals (16 MiB).
  Sum pre-reclamation allocation deltas once per committed Minor with
  saturating arithmetic. Reset that sum at Major commit. Even if no
  young object survives, dropping a large old root must eventually release
  that storage under continued allocation. Avoid a Major on every small fill.
  Keep hard admission independent.
- Preserve the synchronous full collection on literal pressure at
  [image adoption](../crates/kagari-runtime/src/vm.rs#L535), before argument
  decoding, with parked and external roots registered. Repeated literal-only
  reloads must make progress without waiting for script allocations. Charge
  literal growth separately from managed heap admission.
- Count unswept garbage until reclaimed. On reclaim subtract exactly the
  released charge from both current usage and the allocation baseline.
  Recompute thresholds from the adjusted baseline and outstanding step work.
  At sweep completion the adjusted baseline includes any intervening Minor
  promotions. Track the previous Major's retained charge separately by
  subtracting only its sweep reclamation from the charge frozen at commit.
  A decrease due to sweep must never hide new allocation or defer the next
  wakeup indefinitely.
- Use one next poll decision for [Runtime](../crates/kagari-runtime/src/vm.rs),
  [JIT allocation](../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs)
  and AOT. Take the earliest of young pressure and mark or sweep work, bounded
  by the hard limit. Respect quarantine, literal pressure, forced collection,
  logging failure and GC stress. Refresh cached ceilings on stateful transfers.
  When a leaf latches `full_required`, zero the running `banks.ceiling` and
  return zero from `reservation_ceiling()` until full commit. Refresh suspended
  invocations on return so neither inline allocation nor `reserve_existing`
  can bypass the next rooted poll. Publish pending frames before collection.
- A known allocation can trigger a stop before it commits. Repay only
  allocation already charged beyond the preceding wakeup. Scale old work
  with that excess. An arbitrary cap on catch-up lets a stream of large
  replacements inflate each successive generation. Count slots for marking.
  For sweeping count each examined storage owner once, bounding releases
  by the same count. A sweep visiting small individual
  blocks earns less allocation credit than a sweep of full pages. Account
  for both progress and reclaimed bytes when deriving the next wakeup.
  Storage commits establish a safe wakeup before any release can unwind.
  Discovery alone leaves that state intact. Apply the earned credit once
  at the end of the poll, before reopening the actor to generated code.
  See [W6](native-runtime-workloads-plan.md#g6-pacing-integration-and-activation)
  for the measured budgets. Count card searches, rescans, unfinished
  slices, debt and catch-up pauses. Allow synchronous completion for
  explicit requests, hard pressure or failed convergence. Outside adoption,
  an idle actor with no allocation pressure may leave work pending.
- Measure root scanning, dirty destinations, closing passes, weak pruning,
  literal retention, Native callbacks, code release and allocator stalls
  separately. A byte budget cannot bound arbitrary Rust callbacks, a huge
  allocation, repeated modifications or a final root reaching an unvisited
  graph. Report whole-frame GC time as well as individual stops, including
  emergency pauses. Do not claim hard real-time bounds.

## Implementation and acceptance

These checkpoints build one model. Keep measurements and unresolved gates
in [W6](native-runtime-workloads-plan.md#w6-generational-and-incremental-gc).
Use the same programs, KBC, backend flags, heap limits, affinity and warmup
on both sides. Record machine load, toolchain, feature set, cache state,
process and pause counts, paired variation, retained and peak bytes, and
separate compilation from execution. Keep probes out of throughput binaries.

Apply the G3 and G6 timing gates to their ordinary workloads in
[W6](native-runtime-workloads-plan.md#w6-generational-and-incremental-gc).
The targets describe measured distributions. Extreme replacement bursts,
mass lease turnover and near-exhaustion of a Host quota have no fixed
pause deadline. Keep those workloads and report their tails, maxima,
emergency work, throughput and memory separately. In every case require
progress under sustained allocation, accurate admission and recovery,
including full fallback when a partial result cannot justify rejection.

| Checkpoint | Scope and exit evidence |
| --- | --- |
| G0 | Establish reproducible workloads in the existing performance harness. Include AWFY above, Richards, List, a retained graph with churn at 1–150 MiB, a pointer graph, sustained server ticks and an arena frame loop with reload. Measure survival, old revisits, root count and pause tails. |
| G1 | Centralize reference writes and storage layout. Audit every producer above, route assembly stores through checked paths and inspect generated code. Compare barrier-only cost with synchronous full GC on both sides. Force a full promotion before timing a separate old-parent control and count first versus repeated dirty writes. |
| G2 | Enable one-cycle nonmoving Minor with synchronous Major under controlled rollout. Compare independent full reachability and forced failures on VM, eager and tiered JIT, Cranelift and LLVM AOT. Keep the existing full path available for explicit requests and recovery. |
| G3 | Select a threshold from paired tests. Target Minor P99 below 2 ms at 150 MiB retained, at least 5× lower frame GC P99 on the mixed-lifetime workload, under 3% JIT barrier overhead on Richards, List and DeltaBlue and under 5% churn regression. Report full Major spikes separately. Check Storage, CD, JSON, Havlak, fragmentation and sustained RSS before default activation. |
| G4 | Interleave old-only marking with Minor. Close the graph with a final Minor, retain synchronous sweep. Force every phase transition and abort. Measure root and remark tails, convergence and promoted garbage. |
| G5 | Slice sweep in place. Verify frozen owners, interrupted fills, active pages, accounting, quarantine and exact limit retries under allocation and intervening Minor. Compare peak memory and pauses against G4. |
| G6 | Calibrate pacing. Target Major-related individual pause P99 below 3 ms at 150 MiB retained, frame GC P99.9 below 2 ms and under 8% throughput overhead versus synchronous Major with the same Minor. Report maxima, emergency finishes and hard-limit failures. Collect enough samples for each percentile and compare to a matched baseline. |

### Independent checks

**Bounded design check.** Enumerate three managed slots with one nullable
edge each and one immutable literal. Start Mark with two old objects A → B,
only A rooted and queued. Explore allocation, root changes, writes from
reachable parents, single old scans, Minor, abort with restart through Minor,
and closing checks. Compare each Minor and closure with graph reachability
from current roots. Allowing pre-drain of a white B loses the sole young
target of B. The joint consumption rule preserved reachability in 769,416
distinct states including 78,200 closing checks. This model omits allocation
failure, physical storage, weak metadata, callbacks and generated code.

Under tests and GC stress compute full reachability **before reclamation**
from the actual published roots, independent of age, dirty records and mark
bits. Record identities and expected edges while headers are valid. Verify
that every reachable managed object survives, every live literal and code
lease remains owned and no freed address is dereferenced. Compare exact
reclamation with a fresh synchronous full trace. Allow unreachable old
objects and conservative survivors until that trace. Check occupied slots,
age agreement, clean consumed logs, valid raw keys, charges, active words
and frozen boundaries after commit and rollback.

Use the following cases for owner tests and sampled cross-backend integration.

1. A white old parent is the only path to a young chain. A scanned parent
   acquires a white old target. Move the sole edge across a scanned array
   slice, then run Minor before the next Major step. Repeat with no
   intervening Minor and force the closing pass to discover work.
2. Exercise 63/64 elements, cross-card writes in one basic block, overlap,
   swaps, shifts, fill, Buffer, a trap following a completed store and
   collection during array initialization. Check the exact result and quota.
3. Reuse a released root index, change a static and park or reenter a frame
   during Mark. Retain an escaped literal across reload, drop the last script
   reference without another reload, and verify reclamation. Include a
   clean old holder and repeated reloads with zero managed allocations.
   Exercise shared and untagged closures, a retained Future, a claimed
   Future with an outstanding log entry and overflow origin keys.
4. Inject failed log growth, mark-stack and retirement reservation failures,
   trace unwind and a panicking weak callback. Immediately retry Minor or
   full collection as permitted. Test after a committed Minor and while
   Sweep holds both live and dead frozen objects.
5. Destroy small old Native payloads on partially filled pages, over-aligned
   blocks and young payloads. Include panic, shutdown and interrupted writes
   during all phases. Check detachment before Drop, exactly-once destruction,
   quarantine and address reuse.
6. Under a tight quota mix inline JIT allocations, large arrays and delayed
   reclamation. Check exact fit and one byte short, repeated low survival,
   tiny sparse writes, high mutation and emergency synchronous collection.
   Drop the only large root, continue with zero young survival and require
   eventual old reclamation. Verify pending calls and cancellation.

### Deliberate exclusions

The collector needs no separate root log, age rollback, second large-array
queue flag, pre-draining, delayed Native destruction or double-buffered
owner vectors. Retain generation, Host, checked layout, safepoint and
explicit weak-callback checks. Every new writer must follow the shared
store rules. Leave cross-actor page caches, finer size classes,
evacuation, multiple survival ages, extra SDK surface, division tuning and
compiler optimization settings outside these gates. The single bounded
interval adjustment above addresses the measured all-promotion case.
Keep further adaptive policies out of scope.
Reopen a specific mechanism only with measured need and a lifetime proof.
