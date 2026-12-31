# 09 · Managed memory, allocation and GC

## Status and links

The [GC architecture](../../../architecture/gc.md) owns the current
allocation protocol, K=1 pacing, root summaries and idle handling.
[Topic 2](../gc-heap-and-collections.md) scopes deferred allocator trials.
[09a](collection-pacing.md) covers residual pacing questions.
Keep [W6](../../native-workloads.md#w6-generational-and-incremental-gc)
as the production control. The historical
[measurements](../../../performance/architecture/memory.md) predate these
changes. Reopen [review cases](../../../review/gc.md) when assumptions change.

## Goal and non-goals

An allocation must see one current budget, finish exactly once and expose
its result before any further collection. A stopped actor must be able to
find every live edge, including those held outside the running frame. Reduce
work on vacant storage without changing identity, selection, quota or final
release. No new heap crate, portable allocator ABI, concurrent progress,
background idle deadline or blanket collection at calls and loop edges.

## Key decisions and invariants

### What the measurements establish

- [Fixed churn](../../../performance/architecture/memory.md#fixed-churn-graphs):
  at 150 MiB the same 16,384 escaping nodes per frame cost 51.085 µs with a
  1,024-entry ring and 147.226 µs with 524,288. Timer frame GC P99.9 was
  144.374 vs 1,565.541 µs. No fresh Full or positive measured debt. Survival,
  revisited edges and backing changed together. A quicker bit claim cannot
  remove this tracing work. Nor does this compare promotion ages.
- [Native controls](../../../performance/architecture.md#a--the-native-gap-has-multiple-causes):
  Storage made 5,462,001 objects with no individual blocks. Dynamic repeat
  accounted for 41.7% of sampled execution; equal-charge escaping literals
  took 0.583–0.739× the time. Isolate checks, transfer, fill and publication
  with [07](execution-engine.md) before changing page supply. Retest the
  [reload cliff](../../../performance/architecture/memory.md#reload-produced-a-second-kind-of-tail)
  with both related and unrelated edits. A fresh object cannot become a
  reused singleton simply because the returned scalar agrees.
- [Pre-preflight stress witness](../../../performance/architecture/memory.md#interpreted-raw-writes-and-actual-generated-entries):
  32 warm calls under `Every(1)` offered **zero** opportunities on either
  optimized route. At 1,024, fixed offered 4, dynamic 13; VM and public-only
  JIT offered 1,024 each. Use the [current controls](../../../performance/gc-storage.md#stress-coverage)
  to check opportunity counts separately from successful fast claims.

### A single writer for each heap fact

| Owner | Authority | Last use or invalidation |
| --- | --- | --- |
| [Exec](../../../../crates/kagari-exec/src/heap.rs) and [08](object-and-value-model.md) | Process-local verified layout, edges, offsets and flags. Runtime checks actual layout. | Never persist a pointer, displacement or collector policy in Compact. Use the defining layout, not a successor's. |
| [GcHeap](../../../../crates/kagari-runtime/src/heap.rs) | Exclusive actor, `live_bytes`, limit, next threshold, phase and logs. | Frozen garbage remains charged. Only committed reclamation subtracts bytes. Only rooted refresh can raise machine credit. |
| [Classes](../../../../crates/kagari-runtime/src/heap/page.rs) and individual storage | Physical partition, active word, old prefix, writable slot. | Publish the active mask before inspecting occupancy. Freeze closes supply; sweep alone reopens a frozen hole. Protect newer allocations. |
| [Invocation](../../../../crates/kagari-runtime/src/vm/jit.rs) and [07](execution-data-model.md) | Machine loan, pending PCs, current banks, staged inputs and exact continuation. | End the loan on transfer. Reentry has separate banks. Never borrow across collection, vector growth or return. |
| [RootSlab](../../../../crates/kagari-runtime/src/heap/roots.rs), scopes, statics, parked owners | Actor-local reachability, not Host authority. | Only actor drain removes a lease. Roots cannot extend an expired capability. Retain queued and in-transfer roots as well as parked ones. |
| [Weak owners](../../../../crates/kagari-runtime/src/heap/weak.rs) and Native registrations | Selected code, literals, origins, Futures and payloads. | Reserve retirement before commit, detach dead keys before reuse, pin through destruction. Never undo a detached release. |

### One allocation protocol, several implementations

Shared lowering identifies the operation, checked extent, live operands,
pre-effect exit and destination. The backend owns actual offsets, clobbers
and stores. Runtime owns validation, pressure, weak registration and failure.
Neither a helper call nor a JIT entry proves a collection. Keep three distinct
lifetimes, including below a pending private caller:

1. **Projection.** A machine segment borrows the active word and charge
   through `JitBanks.heap`. No independent per-frame/class balance. Compare
   checked `live + stride` to `min(limit, next_threshold.saturating_sub(1))`.
   Zero revokes all positive claims. With 64 B left, 16 then 48 in different
   classes exhaust the same budget. A new 16 must miss without clearing a bit.
2. **Claim.** [Cranelift `take_bit`](../../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs)
   takes a non-last bit; empty/last words go to `reserve`. Dynamic repeat
   and new Buffer use [existing storage](../../../../crates/kagari-runtime/src/heap/arrays.rs).
   Check Host exclusions, layout, epoch/tag/image, side capacity and charge
   before consumption. A clean miss owns neither storage nor binding. The
   original effect can publish, collect and attach. No GC inside a leaf.
3. **Exclusive initialization.** From bit/charge commitment through header,
   complete tails, binding and result root, allow no collecting exit, reentry,
   cancellation point or replay. `reserve_native` returns a slot to its
   immediate generated initializer. Short repeats fill inline and the fallback
   returns a complete array. Read the
   last aliased input before replacing the destination. A committed claim
   grants no right to the next bit. [Fallible string fill](../../../../crates/kagari-runtime/src/heap/strings.rs)
   instead delays bit consumption until success. Publish no partial result.

For `parent[i] = build(next_length())`, keep the evaluated length, parent,
index and live intermediates, not an interior pointer. A miss must not run
`next_length` again. A failed construction leaves the destination unchanged;
a failed dirty append **after** assignment leaves the new edge installed.

#### P0 · H1: prove the last borrow, not address stability

Apply the [writable projection contract](../../../architecture/gc.md#generated-reservations-and-stress)
to any new helper, exit or resumed claim. Recheck both Miri models and actual
generated code when the loan sequence changes.

#### P0 · H2: schedule an operation, then exercise its real claim

The [stress contract](../../../architecture/gc.md#generated-reservations-and-stress)
also applies to dynamic repeat operations. Preserve the original before-PC
roots and prove both fast hits and single-decision continuations independently.

### Reservation experiment: keep placement constant

[HotSpot 21 `ThreadLocalAllocBuffer::allocate`](https://github.com/openjdk/jdk/blob/jdk-21-ga/src/hotspot/share/gc/shared/threadLocalAllocBuffer.inline.hpp)
checks remaining extent before advancing `top`. That proves local supply,
not actor-wide admission or publication. Kagari already has exclusive access.
[Word drains](../../../performance/native-workloads.md#independent-reservation-controls)
do not justify replacing a bitmap with a bump cursor. Keep `allocation_runs.rs`
as the placement oracle: every prefix, partial word, revocation and rollback;
reconstruct all unused bits at handback. Neither kernel pays the generated
last-bit transfer. Count that transfer separately before considering refill.
Extra classes can save tree bytes and still pin an extra page per idle actor.

### Why promotion and barriers are one decision

Keep [post-store recording](../../../architecture/gc.md#one-write-barrier)
before any transfer. Dirty every destination card even on a queued parent.
During Mark, Minor discovers old targets before consuming writes. Moving the
sole old edge from 128 to scanned slot 1 defeats a young-only filter; a white
old parent can still be the sole owner of a young child. Close again after
mutator work. A missing log entry forces fresh Full, including unqueued cards.

At age two, a surviving young parent can receive a new child and promote
alone without any old-parent store. Clearing the log and young lease range
then loses the child. Reject age changes without promotion edges, young weak
keys and a new closure proof. For [08a](value-storage.md#2-mixed-elements-are-a-separate-gc-decision),
row 21 spans slots 63–65: card 0 cannot cover the sole edge at 64. Verify
physical card bases, moves, vacancy and both backends independently. Defer
[motion](../jit-and-nursery.md#moving-root-gate): parked copies, Native loans
and derived addresses need repair, not simply a reachability walk.

### P1 · Skip vacant spans without moving a handle

Use the [physical cursor and budget rules](../../../architecture/gc.md#root-coverage).
Compare any alternative with an unfiltered slab walk, including reuse behind
a suspended cursor and failure during mark.

### P1 · Release capacity at the right owner

[Explicit idle release](../../../spec/runtime.md#gc-heap) separates empty pages,
drained slabs and retired queues. For refill experiments keep the
[three owners](../../../performance/architecture/idle.md#what-survives-the-burst)
separate and include same-class, other-class and fresh-peer demand.

## Remaining steps and acceptance

1. Gate new fast paths on H1 and H2 independently. Extend [reservation tests](../../../../crates/kagari-runtime/src/heap/tests.rs),
   [log-failure renewal](../../../../crates/kagari-runtime/src/vm/jit.rs) and
   [integrated witnesses](../../../../benchmarks/architecture.md#integrated-witnesses).
   Reopen proofs on layout, helper ABI, borrow order, root map, scheduler,
   optimization or backend changes. An unsupported route remains unqualified.
2. Replay [interleavings](../../../../crates/kagari-runtime/src/heap/collection/tests.rs),
   pending/parked Watch, reentry and M4–M8. Inject lost records and incomplete
   drains against the [independent oracle](../../../../crates/kagari-runtime/src/heap/verify.rs).
   Do not let summary-assisted traversal verify itself.
3. With P0 intact, isolate each P1 intervention. Match actual live identities,
   quota decisions, completed work, idle and refill as in [09a](collection-pacing.md#runtime-gates).
   Keep W6 if the gain moves to a later pause, another actor or another owner.
