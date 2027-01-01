# Collector ownership

## Runtime integration map

Each actor owns one nonmoving heap. A collecting step stops that actor,
not the installation. The [Runtime contract](../spec/runtime.md#gc-heap)
defines observable effects; [storage and roots](runtime.md#values-and-roots)
describes the actual slots, pages and release queue. This page explains
why a writer, tracer or allocator change cannot be made in isolation.

## Target and evidence

The [collector](../../crates/kagari-runtime/src/heap/collection.rs) promotes
every young survivor in place. Minor closes the young graph in one stop;
Major spreads old discovery and reclamation across allocating boundaries.
Only Minor traverses young objects during an incremental Major. A single
write log suffices because Minor submits old targets to Major **before**
consuming the writes. Explicit full GC remains a fresh synchronous trace.

[W6](../plans/native-workloads.md#w6-generational-and-incremental-gc)
owns workload selection, measurements and acceptance. Stable graphs with
churn motivate avoiding repeated old scans; low-survival churn and frequent
writes are counterexamples to assuming that a larger interval or a barrier
always pays. Neither collector timing nor `Send` justifies moving objects
or collecting concurrently. See the [open findings](../review/gc.md).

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

The [8-byte object header](../../crates/kagari-runtime/src/heap/storage.rs)
and [page bitmaps](../../crates/kagari-runtime/src/heap/page.rs) distinguish
occupancy, committed age and discovery. A fresh slot has neither bit of
`OLD`. A clean old parent has `BARRIER`; a queued one has `REMEMBERED`
and keeps `BARRIER` only if carded. The page old bitmap agrees with the
occupied old slots. Individual blocks have an old prefix and young suffix.
Publish active free words before reading occupancy; restore the projection
before reentering generated code, including on recovery.

Scalar [Product layouts](../../crates/kagari-exec/src/layout/storage/product.rs)
assign physical offsets by decreasing alignment, keeping ordinal order
within each bucket. Use that packing only for a strictly smaller stride.
Nested children stay intact. Logical bank and traversal order never change.

### Generated reservations and stress

Every resumed machine segment gets its writable heap projection after the
last conflicting borrow. In particular, a reservation completes callable row
projection first, even on a clean miss. A leaf can revoke credit. Only a
rooted transition can increase it. An interrupted closure registration
leaves an initialized empty header and stops the invocation.

In a stress build, a scheduled active JIT entry probes the next allocation
ordinal before claiming storage. Only an admissible, unselected operation
without pressure or pending work can consume it in a leaf. Otherwise the
mapped stop publishes the suspended chain, deferred argument homes and
live locals, then runs the ordinary poll. It reloads the before set for
that PC. The result may alias the last use of a source and does not exist
yet. A clean miss on either edge completes with the same arguments through
a private continuation with no further poll. The ordinary unsplit effect
retains checks that cannot be moved past a poll. No continuation state
survives the instruction.

The [integrated witnesses](../../benchmarks/architecture.md#integrated-witnesses)
compare ordinal digests, charges and actual optimized hits after tracing.
The Rust projection tests exercise callback loans under Miri separately
from the generated closure row lookup, claim and publication.

A dynamic reference repeat checks the full length, Host exclusion and
source before indexing the active installation's immutable table for
lengths zero through fifteen. Each row derives the array header and
bitmap offsets from the same native layout as a fixed literal. Only a
non-last free bit and checked charge below the wakeup permit an inline
claim. Fill the complete tail before publishing the destination. The last
bit still belongs to the allocator. A clean miss after stress preflight
continues without scheduling the operation again.

Scalar repeats use `GcHeap::try_repeat_scalar` instead of the reference table.
The leaf checks the seed and count before borrowing an existing page slot and
uses the ordinary array initializer. A post-poll miss reconstructs the kind
from the linked destination and the inputs from the two scalar homes, not an
outgoing call window. Large allocations remain with the ordinary allocator.

Installed direct String slices check both unsigned bounds and character
boundaries before borrowing the input. After a collecting preflight,
reacquire the input from the rooted window. A short page fill checks
cancellation before publishing the header, bit and charge. A long slice
keeps Native block placement. Invalid ranges retain the original fault PC.

## One write barrier

After a committed mutable reference write, before any transfer, callback,
trap or safepoint, [record the old parent](../../crates/kagari-runtime/src/heap/barrier.rs).
Dirty destination cards even if it is already queued. Otherwise append a
new parent once and only then set `REMEMBERED`. Do not test the child's
age or the parent's mark. A scanned parent can acquire a white old object
or a literal. In `root → A → B → Y`, old B may still be white when it
becomes the only path to young Y. Ignoring that write loses Y at Minor.

If append fails the write stands. Latch `full_required`, disable further
leaf reservations and consume no partial history. A card can now be dirty
without a queued parent. Full commit resets **all** surviving card tables,
including those absent from the log. A generated recorder contains
an unexpected append unwind at this same boundary. Compute the card base
from the physical header length even when a shorter logical bound proved
the access. The stopped inventory checks the tail against the actual extent
and compares log membership with every old header, including unreachable
objects. Consume the log while its parents are
still allocated. No failure after a store may return a replayable leaf miss.

### Arrays and generated stores

[ArrayLayout](../../crates/kagari-runtime/src/heap/storage/arrays.rs) computes
the complete allocation before choosing storage. Reference arrays and
Buffers with at least 64 physical slots append one initially zero byte per
64 slots, rounding up for the last partial card. Include cards
and padding in checked layout, admission, pressure and reclamation; preserve
element offsets. On the current 64-bit layout test 63 versus 64 elements.
Mark the union of committed destinations, including overlaps, both sides of
swaps and partial final cards. Writes at 0 and 128 cannot share a card.
Coalesce only for a proven common parent and covered range. After reentry
or collection recheck age and record later writes again. Search and reset
can cost a whole card table even for one dirty card.

Scalar and stack stores create no managed edge in an old object. Fresh
initialization is exempt only until a possible collection. A generated
recorder uses the actual helper ABI: declaring a C helper `PreserveAll`
would allow register corruption. Review emitted stores, clobbers and pending
frame publication together, not just the Rust helper.

### Mutation inventory

| Producer | Required owner action |
| --- | --- |
| [VM fields](../../crates/kagari-runtime/src/vm/aggregate.rs), cells, script results, record and reflection | Route reference updates through `GcHeap::set_ref` after validation. |
| [Array helpers](../../crates/kagari-runtime/src/heap/arrays.rs) and [Native operations](../../crates/kagari-runtime/src/vm/native/array_access.rs) | Cover set-ref, set-value, shifts in both directions, swap, copy, fill, Buffer and reentrant `Array::from_fn`. Check actual physical destinations including vacant slots. |
| [Shared lowering](../../crates/kagari-codegen/src/compact/physical/access.rs), [Cranelift](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/payload.rs) and [LLVM](../../crates/kagari-codegen-llvm/src/function/memory.rs) | Carry the parent and destination through the existing memory operations. Use the same semantics in direct field, array and Buffer writes. Model metadata writes as effects. |
| [ARM64 assembly](../../crates/kagari-runtime/src/vm/dispatch/arm64/segment.s) | Leave before Host checks, first registration or a clean destination card in a queued large array. Direct stores require no metadata change. Never replay a store. |
| [Native edges](../../crates/kagari-runtime/src/heap/storage/native.rs) | Protect the displaced value, update through `edit_traced`, record the owner and end the exclusive loan before collection. Keep trace and drop non-reentrant. |
| Futures, continuations, statics and root publication | Audit capture clearing, fresh parked chains and cached result writes. Rescan mutable roots and cover all new leases. Preserve complete outer roots across synchronous reentry. |

## Tracing and commit

[Discovery](../../crates/kagari-runtime/src/heap/collection/trace.rs) skips
vacant and immediate slots. Recognize immortal literals **before** testing
age or locating a page. Mark their leases on full and old discovery and
on Minor during Mark. A clean old holder may be a retired table's only
remaining reader. Run the first-visit hook for shared closure bindings even
when there are no captures.

### Root coverage

Publish active banks, scopes and statics at collecting boundaries. Scan
these mutable roots on every Minor, Major start and full trace. Parked
state uses registered roots. Last drop queues release; only actor-local
draining removes an entry. An immutable [lease](runtime.md#values-and-roots)
can introduce a new target only on insertion, including index reuse.

Minor reads the half-open interval enclosing insertions since the last
successful young or full commit, including holes. Older surviving leases
cannot point directly to young objects; their targets' writes use the
barrier. Major freezes the initial index extent, not its contents. Scan
current entries in bounded old steps. Keep no borrowed
entry across a poll. Insertions behind the cursor or beyond the original
end, and new young targets skipped ahead of it, reach a consuming Minor
before closure. A racing drop can only leave floating garbage. Abort
discards the cursor, not uncommitted insertions. Full scans all leases.

A slab counts live entries per 256 positions at publication and validated
drain. A missing summary falls back to a linear walk. A probe costs one
unit and skips only a vacant span. Each inspected position costs one unit,
including holes. With one unit left, inspect a position directly. Reacquire
counts and entries on each resume. The stress oracle walks raw entries.

At [explicit idle collection](../spec/runtime.md#gc-heap), publish first
and complete a fresh Full. Detach only empty, unfrozen spare pages. Drain
releases before discarding an empty slab with no pending insertions or
cursor. Its next registration creates a new queue identity. Final slab
destruction closes the queue under the same lock as last drop and frees
its buffer even when a stale handle remains elsewhere.

### Minor in any phase

Drain releases, publish occupancy and trace the current roots and every
dirty destination. Mark each young object once and exhaust its edges in
this stop. Old targets end young traversal. During Mark submit those old
targets to Major, including ones reached through a dirty **white** parent.
For example, `old O → young Y → white old W` must leave Y promoted and
marked, and W discovered. The log must not be drained by an old step alone.

After fallible preparation, detach dead young weak entries and Native
payloads. Finalize before reuse. Consume writes and cards, promote all
survivors and reset the young baseline. On each touched page word with
committed old bits `O` and marks `M`, promote `M & !O`, set occupied and
old to `O | M`, and retain marks only during Mark. Frozen pages are not
touched. Advance the individual old boundary too. No precommit age write
needs undoing. Return to the incoming phase.

### Incremental Major

1. **Start.** Complete a Minor, then start Mark without resuming. Everything
   is old. Visit mutable roots and begin the external scan. The Minor stays
   committed even if Mark fails. If discovery finishes immediately, finish
   in this stop without a redundant closing Minor.
2. **Step.** Queue only old owners. Slice reference tails by physical index
   in chunks of at most 1,024 slots. Process children before continuing a
   wide parent to avoid queueing its entire fan-out. Save only owner and
   next index; reacquire the current tail on resume because Future captures
   may have been cleared. A Native trace is indivisible. Young targets
   skipped here remain covered by roots and logged writes.
3. **Close.** After any mutator interval, once both old work and the slab
   scan drain, run a closing Minor even without young pressure. This sees
   changes to already scanned slices. For example, moving the sole edge
   from slot 128 to scanned slot 1 dirties both cards. If discovery resumes,
   reopen Mark at most once with sufficient headroom, then close again.
   Otherwise drain remaining old work synchronously.
4. **Freeze.** Allow no mutator interval after the last closing check and
   drain. Every root is covered, every survivor is old and each marked
   object's current edges were scanned or covered by a consuming Minor.
   This closes even alternating-generation paths. A white dirty parent
   may conservatively retain garbage. Only now prune weak state, finalize
   dead old payloads and freeze the liveness decision.

### Explicit and emergency full GC

Abandon tentative Mark or drain committed Sweep. `collect_with_weak` traces
both generations from current roots, ignoring ages and logs. Do not insert
an intervening Minor: keys valid at entry must remain inspectable. Reserve
retirement capacity before calling the weak callback once, after tracing
and before internal pruning or reclamation. A successful full commit
promotes all survivors, clears marks and logs and returns to Idle.

## Storage lifetime and rollback

### Page and block ownership

```text
[ frozen | clean available | active? | touched full | clean full ]
[ frozen individual | swept old individual | young individual ]
```

Within a class only the last available page supplies allocations. Equal
frozen and available ends mean no active page, even at a nonzero index:
publish an absent base and zero mask. A hole on a frozen page is not free.
Minor scans the active page and adjacent touched full run, plus the young
individual suffix. A sparse reuse can touch a whole page; allocated bytes
alone do not bound work. A [string fill](../../crates/kagari-runtime/src/heap/strings.rs)
selects a free slot but consumes its bit only after successful fill and
admission. No collection or reentry can observe a partial string.

Freeze commits occupancy and clears active masks. [Sweep](../../crates/kagari-runtime/src/heap/collection/sweep.rs)
removes owners from the end of frozen prefixes by in-place boundary swaps,
not by moving payloads. Keep `occupied & marked`, clear consumed marks and
reopen survivor holes at the opposite end from the active page. Preserve
later allocations, promotions, live remembered bits and new cards. Removing
an empty owner must preserve an active word and any young suffix. Finish
all frozen work before another Major. No dead payload is read for reuse.

### Weak state, leases and destruction

- [Futures](../../crates/kagari-runtime/src/heap/futures.rs),
  [untagged closures](../../crates/kagari-runtime/src/heap/callables.rs) and
  [overflow origins](../../crates/kagari-runtime/src/heap/structure_origins.rs)
  reserve table and young-key log capacity before publication. Remove dead
  raw keys before address reuse. Skip already claimed Futures without a
  second release. Major checks complete tables. Repair moved binding rows
  and refresh projected JIT tables before reentry.
- Minor never prunes shared bindings or [literal leases](../../crates/kagari-runtime/src/heap/strings.rs).
  A whole-heap decision preserves running tables and marked escaped leaves,
  even without another reload. Keep exact [selected code](../spec/module-activation.md#live-installations-and-call-selection).
- [Retirement](../../crates/kagari-runtime/src/heap/weak.rs) reserves space
  before irreversible work. Release detached code and awaitables after
  storage and indices agree. Catch each unwind and propagate the first
  failure after draining; do not reenter rollback.
- [Native finalization](../../crates/kagari-runtime/src/heap/storage/native.rs)
  detaches **all** affected dead registrations before any destructor, runs
  each once while storage is pinned and excludes reentry. On panic finish
  the drain and reclamation, quarantine and report `NativeFinalizerPanicked`.
  Shutdown finalizes remaining registrations once before freeing storage.

### Failure boundaries

Each collection has a fallible trace and preparation phase followed by a
commit with no required allocation or unchecked user callback. The
[MarkCycle guard](../../crates/kagari-runtime/src/heap/collection.rs) owns
precommit cleanup according to the phase rules below. A committed Minor
is a separate transaction even inside a Major. Rollback never resurrects
objects it reclaimed.

| Failure | Required state before another collection |
| --- | --- |
| Weak-key table or young-key log reservation fails | Reject registration before publishing the key. This failure does not set `full_required`. |
| Dirty-parent log append fails after a committed store | Keep the write and latch `full_required`. Finish any committed sweep, abandon tentative marking and trace both generations from fresh roots before another liveness decision. |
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

Start the young interval at 2 MiB. A committed Minor with at least 1 MiB
allocated compares promoted charge with that interval's allocation. Move
one step up above one third survival, one down at or below one sixth,
otherwise hold. The levels are 2, 4, 6 and 8 MiB. For example, three
surviving intervals of 2, 4 and 6 MiB admit an 8 MiB interval. The next
8 MiB still crosses the independent 16 MiB Major volume floor. Tiny closing
stops and failed attempts leave the level alone. Hard quota and incremental
wakes bound admission independently. Keep the Minor spare cap at 2 MiB
and check adoption against baseline plus a separate fixed 2 MiB allowance.

[Runtime](runtime.md#execution-policy-and-allocation-boundaries)
owns committed debt and worked accounting examples. Count
unswept garbage until reclaimed. Subtract reclamation from usage, baseline
and frozen Major charge together; do not hide intervening promotion. Include
inline allocations. Volume pressure must advance Major even at zero survival.
Image adoption checks literal growth separately from managed heap quota.

On a Mark to Sweep transition, round consumed old slots up to steps of
49,152, including external probes, vacancies and partial tails. With n
steps due and m used, examine up to `max(1, n - m)` Sweep slices and grant
`min(B(n), B(m) + examined_bytes / 4)`, where `B(0) = 0` and
`B(n) = 256 KiB + (n - 1) * 768 KiB` otherwise. Forced Drain earns no credit.

At hard pressure stop committed Sweep at the first physical fit and
preserve any unpaid work. Stress still traces the published roots. If the
request fits beside the baseline, Mark can try one Minor before restarting
with a Full. Only real old scanning permits another shortcut. In Idle the
shortcut also requires no imminent Major. Use a fresh full trace
before rejecting a request reclamation could satisfy. Required full recovery
cannot take the shortcut. Never collect from a leaf or unpublished frame.
Quarantine and failed post-store dirty logging disable reservations. Refresh
ceilings across transfers. See the [review](../review/gc.md)
for stress coverage, pacing and pause risks. Work budgets are not deadlines.

## Implementation and acceptance

[W6](../plans/native-workloads.md#w6-generational-and-incremental-gc)
owns G0–G6 results and exceptions, including the [G3](../plans/native-workloads.md#g3-pressure-write-costs-and-activation)
and [G6](../plans/native-workloads.md#g6-pacing-integration-and-activation)
comparisons. Keep throughput separate from instrumented census runs. Report
whole-frame GC and individual pauses, maxima, emergency work, retained and
peak memory. Large replacements, mass root turnover and tight quotas need
separate controls. In particular, [lease churn](../plans/native-workloads.md#limits-large-replacements-and-external-roots)
exceeded the ordinary throughput reference. Local evidence is not a full
backend or CI result.

Use the W6 targets only on their matched inputs. G3 compares Minor P99
below 2 ms at 150 MiB retained, at least a fivefold reduction in mixed
frame GC P99, under 3% barrier overhead on Richards, List and DeltaBlue,
and under 5% churn regression. G6 compares Major pause P99 below 3 ms,
frame GC P99.9 below 2 ms and under 8% throughput overhead against
synchronous Major with the same Minor on the ordinary 150 MiB graph.
These are comparison criteria, not guarantees for other workloads.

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

Under tests and GC stress the [oracle](../../crates/kagari-runtime/src/heap/verify.rs) must compute full reachability **before reclamation**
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
