# GC red-team findings

The [collector invariants and independent checks](../architecture/gc.md#independent-checks)
define the controls for these findings, including rollback and finalizer failure.
The allocator and promotion counterexamples below are derived from those
invariants and the current owners. They are acceptance cases for proposed
changes, not observed failures of K=1.

## High priority

### H3. Literal growth uses an absolute threshold

[Literal growth](../../crates/kagari-runtime/src/heap/strings.rs) starts at zero
after a whole-heap sweep. The fixed allowance sits above the managed baseline:
150 MiB retained plus a 2 MiB interval gives 152 MiB, not 2 MiB. With no
new managed allocation, repeatedly adopt a unique literal, retain one old
leaf and release the rest. Measure attached tables, leaves and adoption
stops against an interval-only trigger. Distinguish delayed pruning from a
permanent leak; Minor intentionally preserves these leases.

### H4. Pacing debt can disable inline allocation

[collect_due](../../crates/kagari-runtime/src/heap/collection.rs) uses
`steps = 1 + debt / 768 KiB` with `256 KiB + (steps - 1) * 768 KiB` credit.
Sweep further caps credit at one quarter of bytes examined. If debt exceeds
credit, `next_threshold` can fall below `live_bytes`. Follow a large array
with 16-byte allocations. Compare inline hits, helper misses, consecutive
stops and debt in Mark, Sweep and the poll crossing both. The latter can
spend the step count twice and clamp the whole credit to the sweep result.
2,048 individual 16-byte blocks earn only 8 KiB. Check any separate debt or
minimum-progress proposal against sustained large replacements, not just
small-allocation throughput.

### H5. Hard-pressure recovery cliffs

[recover_space](../../crates/kagari-runtime/src/heap/collection.rs) restricts
the Minor shortcut to Idle without imminent Major pressure. A small deficit
late in Mark can discard nearly complete work. During Sweep, `DrainSweep`
reclaims the entire frozen prefix. Test requests that fit after one young
collection or a few swept pages, plus exact fit and one byte short. Compare
interleaved Minor and incremental retries with the current path. Preserve
fresh full recovery before rejecting a satisfiable request; neither partial
marking nor a conservative young trace proves exhaustion.

### H6. Work concentrated in one pause

A poll can combine Mark, Remark, Drain, Finish and Sweep. At 64 MiB of
committed debt the formula permits 86 steps: 4,227,072 slots or 176,128
owners, potentially individual deallocations. These are work counts, not
measured latencies. Include the unsliced young traversal, large card scans,
forced drain, Native traces and finalizers in whole-pause measurements.
[Retirement::prepare](../../crates/kagari-runtime/src/heap/weak.rs) can reserve
for entire untagged/shared callable and Future tables even with no deaths.
Compare peak scratch and time with exact dead counts. Keep every fallible
reservation before commit and verify rollback under injected failures.

## Medium priority and hardening

### M2. Frozen page starvation

[Reclaim](../../crates/kagari-runtime/src/heap/collection/sweep.rs) spends the
owner budget on individual blocks first. [Classes](../../crates/kagari-runtime/src/heap/page.rs)
then visit low classes first. With at least 2,048 blocks or many 16-byte
pages, record how long larger classes wait for holes and how many fresh
pages attach. Compare a page share or interleaving without allowing reuse
of a frozen slot.

### M3. Watch snapshot admission

**Missing preflight addressed in `f41a77020`; not rerun here.** The original
failure was `LimitExceeded` while packing a value-home local with reclaimable
frozen bytes. [Running Watch](../../crates/kagari-runtime/src/vm/debug.rs)
polls for the complete snapshot with initialized Scratch references live,
then reloads and packs. [Parked preparation](../../crates/kagari-runtime/src/vm/parking.rs)
computes the batch; [watch_parked](../../crates/kagari-runtime/src/vm/driver.rs)
polls with registered continuation roots before materializing it.

Recheck `component_watches_admit_the_whole_value_and_keep_watch_only_edges`
in the [debugger tests](../../crates/kagari-runtime/src/vm/tests/async_execution/debugger.rs):
repeat running inspections past quota, reject a child-only allowance without
a partial charge, then fit the whole parked value after reclaiming pending
sweep garbage. Check watch-only edges after resume and collection. This
supersedes only the missing Watch poll in [middle-backend P0-9](codegen.md#checks-across-compiler-and-backend-boundaries).
Stack guards, parked storage duplication and entry decoding remain separate.

### M4. Barrier-free bulk copy

[copy_range](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/bulk.rs)
emits a plain move. The [binding producer](../../crates/kagari-runtime/src/native/binding/link.rs)
excludes `Ref` and `Product`. Trace all producers and exercise malformed
lowering input before deciding whether the precondition needs enforcing
elsewhere. No reference-copy failure was shown on the admitted route.

### M8. Backend and helper details

- [GcPtr](../../crates/kagari-runtime/src/heap/storage.rs): compare `card_tail`
  with forming a discarded `card_bytes` slice solely to test presence.
  Check `set_ref` on String for `InvalidIndex` versus `InvalidSlot`.
- [LLVM](../../crates/kagari-codegen-llvm/src/function/memory.rs): inspect
  emitted branch weights; `when` ignores the cold hint on the recorder path.

### M9. Avoidable work and maintenance

Check whether quota rejection can precede page attachment and string fill;
whether quarantined Future, origin and object paths reserve side tables
before rejection; and whether sweep threshold updates are overwritten by
`collect_due` on every route, including unwind. Compare unbounded large
object estimates with the array path before changing pacing. Recheck effective
LOC at `heap/tests.rs`, `heap/storage.rs` and `vm/jit.rs` when modifying
those owners; historic counts do not establish current compliance.

## Allocator counterexamples (I1–I12)

These controls derive from the [collector invariants](../architecture/gc.md),
[idle inputs](../performance/architecture/idle.md) and
[slot geometry](../performance/native-workloads.md#independent-reservation-controls).
Compare the same rooted objects, K=1 schedule, per-object charges and quota on
each allocator. Repeat with 128 and 256 B lines. Record attached backing,
metadata, stranded bytes and largest usable hole separately from live charge.
Require the [independent inventory](../../crates/kagari-runtime/src/heap/verify.rs)
to reconcile extents, age, object marks, line coverage and charge after each
decision. A line with a survivor can still contain a dead object.

| ID | Minimal input or transition | Rejection condition |
| --- | --- | --- |
| I1 | Keep one 16 B object per actor through Full, then repeat at 1,024 actors. | One 32 KiB block each costs 32 MiB against 4 MiB of W6 pages. Reject increased sparse backing even at equal charge. |
| I2 | Per actor on x64 keep one length-8 and one length-10 reference array. Compare W6 with and without 80/96 B classes. | Report the split from one page to two separately from the 256 → 176 B charge. A charge reduction alone cannot establish a memory win. |
| I3 | Allocate 512 × 248 eight-byte strings per actor. Retain the first 512 or every 248th, Full, then refill half the burst on the same actor or a peer. | Reject missing survivors, cross-actor supply, or worse sparse backing at equal live bytes. Include a zero-survivor idle control and a different-class refill. |
| I4 | Put two small objects in one line. Root only one, give the other a Native destructor, then Full twice. | Reject a missed or duplicate drop, charging both objects, or making the survivor's bytes reusable. |
| I5 | Start an object near the end of a line so it spans three. Kill both neighbors and refill the holes. | Reject an overlap on any covered line, including the partial last one. Alternate live and dead lines and request two contiguous lines to detect using total free space as one hole. |
| I6 | Claim a Future with two captures, clearing `aux`, then Full with a live neighbor. Repeat with a Native payload requiring extra alignment and a struct carrying an epoch. | Reject a changed physical extent, a misaligned slot, or an incorrect refund. Header tags and current edge counts cannot recover allocation size. |
| I7 | Allocate dynamic 8 and 9 B strings with exact quota and one byte less. Inject a failed backing allocation with sufficient quota. | Reject line billing, quota-dependent placement, partial publication or `LimitExceeded` for physical failure. Retry after a failed fill with unchanged charge. |
| I8 | Freeze a block with a pre-existing hole and a dead object. Request space before its sweep turn, then sweep and refill. | Reject a stale cursor into any frozen region, early refund, or a later sweep reclaiming the new allocation. |
| I9 | After Finish store young children into slots 0 and 128 of a surviving frozen array. Sweep its owner, then Minor. | Reject cleared post-freeze cards, lost registration or either missing child. Repeat with Minor before that sweep. |
| I10 | In a 65-slot reference Buffer move the sole edge from slot 63 to 64 and clear slot 63. Compare 63 and 64 physical slots and a shorter logical view. | Reject a card base derived from view length, missing tail padding or failure to visit the second card when small-object supply expands. |
| I11 | Force mark-stack or retirement failure after touching two objects in different lines. Retry with only one rooted. Repeat a failed Minor beside a frozen block. | Reject surviving tentative marks, loss of frozen decisions, changed supply or charge, or address reuse before weak detachment and finalization. |
| I12 | Sweep a frozen prefix under repeated replacements, first in 4 KiB pages, then in uniform 32 KiB blocks. Interleave an individual allocation and a new small allocation. | Reject silently increasing one 2,048-page slice from 8 to 64 MiB, lost young suffixes, unbounded backlog or double subtraction from the frozen charge. |

## Promotion counterexamples (K1–K15)

The [runtime contract](../spec/runtime.md#collection-pressure-and-failure)
requires K=1. These are prospective failures if a first Minor leaves a survivor
young while other owners still assume promotion. Number consecutive Minors
M1, M2 and M3. Use a single strong path unless stated otherwise. Check the
current K=1 control against fresh Full reachability, allowing floating old
garbage until Full. A future age change must close each case before adoption.

| ID | Minimal input or transition | Required property |
| --- | --- | --- |
| K1 | Keep an external lease as the sole root of Y through M1 and M2, without reinsertion. | Clearing `RootSlab::recent` at M1 cannot hide Y while still young. |
| K2 | Store Y into one old field, run M1 and M2 with no further writes. | The old parent still protects Y at M2. Consuming its log entry at M1 requires another way to find that edge. |
| K3 | Put Y in slot 64 of an old array. After M1 write only slot 0, then M2. | Requeueing the parent for card 0 alone loses card 1. Both live children must survive. |
| K4 | Root P through M1, then assign a fresh Y to P. M2 promotes P alone. Run M3 without writes. | Promotion must cover P → Y even though the original store needed no old-parent barrier. Repeat with a carded P. |
| K5 | In K4 force remembered-set growth failure at M2 with a dead weak key and Native payload pending. | Reserve before irreversible commit. Failure preserves ages, logs, owners and charge, with no detach or drop. Retry must retain Y. |
| K6 | Keep a full page of objects and an individual object through M1. Drop one page root and the individual root, then run M2 with no intervening allocations. | A clean page or an advanced `old_individual` boundary cannot exclude still-young objects. Reclaim dead young extents exactly once. |
| K7 | Keep a Native payload through M1, drop it before M2, reuse its slot and destroy the actor. | `old_finalizers` must never skip a dead young registration. Detach before reuse, drop once and drain siblings even on panic. |
| K8 | Retain an untagged closure across M1 and reload, invoke it, drop it before M2 and reuse its address. | Preserve the selected body while live. The young weak-key index must permit detaching the old binding before reuse. |
| K9 | Retain two cold Futures across M1 and reload. Claim one, abandon the other and run M2. | Transfer the claimed selection once, tolerate its absent table entry and retire the unclaimed owner exactly once. Reserve for all remaining young entries before commit. |
| K10 | Allocate a struct at epoch 65,535, keep through M1, drop before M2 and reuse the slot at epoch 65,536. | Prune the overflow `StructureOrigins` key before reuse. Only the new epoch may resolve. |
| K11 | Start Major immediately after M1 with just a young root Y → old O and no pending old work. | The old-only start may drain instantly. Fast Finish must still protect Y and O before freezing storage. |
| K12 | During Mark let a white old parent be the sole path to Y → white old W. Run Minor, then close without rewriting the parent. | `YoungDuringMark` must submit W before consuming the write. A tentative Major mark cannot suppress the next young traversal or retain a dangling old work item. |
| K13 | Keep a shared closure and an escaped literal only through a first-survival young holder. Reload and finish Major. | Preserve the exact binding and literal table through the holder, then reclaim after its last edge disappears and a fresh Full runs. |
| K14 | Commit M1, then fail M2 during Mark after discovering an old child. Retry from Idle. | `MarkCycle` discards tentative discovery, preserving M1's age and deaths and M2's unconsumed roots and writes. No resurrection or second aging on failure. |
| K15 | Keep one 16 B survivor through M1, allocate one more, then drop the first and run M2. Repeat during Sweep with one frozen refund. | Track carried young charge separately from new volume. Count each allocation once, never subtract the same bytes twice and enforce exact-fit and one-byte-short limits. |
