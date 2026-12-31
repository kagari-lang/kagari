# 09 · Managed memory, allocation and GC

## Status and links

**Proposal, not shipped behavior.** [Review priorities](../../../performance/architecture.md#decisions-across-all-fourteen-proposals) ·
[09a · pacing and quota](collection-pacing.md) · [Collector ownership](../../../architecture/gc.md) ·
[Heap contract](../../../spec/runtime.md#gc-heap) · [Open findings](../../../review/gc.md).
Source reviewed at `1659996be`; [B](../../../performance/architecture/memory.md)
measured `5400d80c9`. Neither is an implementation of these changes.

**Keep [W6](../../native-workloads.md#w6-generational-and-incremental-gc), nonmoving
pages and K=1 single-survival promotion as the production control.** Follow the
converged [Topic 2 staged plan](../gc-heap-and-collections.md):
**P0** with [12](native-backends.md) — fix H1 borrow provenance (latent safety
gate; no proven UB today), H2 stress preflight (counting every eligible
canonical preflight once with hit/page-miss/over-limit/fallback/uncovered
breakdown), `verify.rs` (M5–M7) and check in minimal I1–I12 / K1–K15
counterexamples; **P1** — `RootSlab` 256-entry summary, idle capacity release,
unified slot-charged `max_live_bytes` quota (removing the finite-vs-unlimited
string split and enabling bounded 129-entry empty/ASCII literal sharing under
finite quotas), and decoupled K=1 adaptive young intervals
(`2 → 4 → 6 → 8 MiB`, 8 MiB requiring integrated verification); **P2** — first
decouple card tables in `heap/storage/arrays.rs` (L129–139), then head-to-head
trial of enhanced W6 (inline dynamic class + 80/96 B) vs full non-moving Immix
32 KiB bump blocks (with immutable physical extents and decoupled >= 64-slot
card tables); **P3** — defer non-moving K=2 and moving GC until their full
transactional and writable-root proofs pass. Do not change the collector to fix
a test mode.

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
- [Stress witness](../../../performance/architecture/memory.md#interpreted-raw-writes-and-actual-generated-entries):
  32 warm calls under `Every(1)` offered **zero** opportunities on either
  optimized route. At 1,024, fixed offered 4, dynamic 13; VM and public-only
  JIT offered 1,024 each. All requested stops completed. This confirms H2's
  coverage gap, **not** a wrong ordinary result. H1 is a separate proof.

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
   immediate generated initializer; repeat fills inside Runtime. Read the
   last aliased input before replacing the destination. A committed claim
   grants no right to the next bit. [Fallible string fill](../../../../crates/kagari-runtime/src/heap/strings.rs)
   instead delays bit consumption until success. Publish no partial result.

For `parent[i] = build(next_length())`, keep the evaluated length, parent,
index and live intermediates, not an interior pointer. A miss must not run
`next_length` again. A failed construction leaves the destination unchanged;
a failed dirty append **after** assignment leaves the new edge installed.

#### P0 · H1: prove the last borrow, not address stability

Today `refresh_jit_banks` projects callables before forming the writable
heap pointer. `reserve` calls `leaf` (which runs `renew_leaf`) **then**
[`project_callables`](../../../../crates/kagari-runtime/src/heap/callables.rs).
The shared access reads a separate index. [Six Rust sequences](../../../performance/architecture/memory.md#what-the-stress-and-lifetime-probes-actually-exercised)
passed strict-provenance Stacked and Tree Borrows, including a real cold
512 B miss, two projected rows and a subsequent raw 16 B claim. This argues
against an unconditional conflict; Miri did not execute the generated code.

**Proposed exit rule.** Suspend generated access before every Rust borrow.
Finish mutations, reads, accounting and any index projection first. End
conflicting references. Form the fresh writable projection **last** on every
resumable exit, then reload bases in generated code; no later whole-heap
borrow before use. Make `reserve`'s projection part of leaf completion, not
a second callback after renewal. Keep the row pointer read-only and bounded
by the projected length. No borrow of an entry spans a table mutation.

| Exit | What must be true at the next machine access |
| --- | --- |
| Initial entry, rooted effect, reentry return, self-tail restart | Pending chain published where required. Rebuild banks, static and callable views, current limit and heap projection. Discard cached word/base/tag proofs. |
| Leaf hit **or miss**, repeat, Buffer, unit leaf, `remember` | End Rust access, refresh affected views, preserve or reduce the ceiling. A lost record forces zero even under pending frames. Never renew a revoked allowance here. |
| Fault, panic, cancellation, invalid publication | No resumed write through the old projection. Propagate stopped status, not a replayable miss. An unwind after [closure claim](../../../../crates/kagari-runtime/src/heap/storage.rs) must leave a traceable header and consistent weak ownership; test the empty-header guard separately. |

**Proof pair.** Runtime replays actual callback → row lookup → layout-derived
mask/base/charge accesses → header/tails → root → Full under both Miri modes.
Keep original order and extra-renewal controls. Exercise tagged insert with
space, same tag/different image, miss, forced rooted index relocation and
pruning with row repair. `has_space` cannot grow the index in a leaf. Force
real relocation, not merely a capacity request. Include zero ceiling, failed
registration and unwind; a deliberately stale projection must be detected
by the test oracle before use. Never dereference freed storage to test it.

12 independently checks final target code and observed execution: record
projection generation at handoff, actual row read, bitmap stores, slot fill
and next root publication. Compare offsets, widths, bounds, call clobbers,
alias assumptions and reload order against Runtime; force a second claim
after each resumable path. Assert exact bytes, occupancy, selected body and
survival after collection. A diagnostic generation is not production pointer
authority. No H1 clearance from equal addresses, IR alone or Miri alone.

#### P0 · H2: schedule an operation, then exercise its real claim

Define one opportunity **per reached canonical allocation preflight**, not
per source expression, helper, successful object or GC transaction. Elided
objects have none; multiple real preflights remain distinct. Preserve the
operation's order of checks, including polls with estimate zero and faults
after polling. `native_poll` is a cancellation check, not this boundary.

**Trial a stress-only preflight before the first possible claim**, shared by
inline → `reserve` → effect and dynamic leaf → effect. Start with the two
[fixture shapes](../../../../benchmarks/tools/architecture_cases/stress.rs),
then Buffer and closure. Runtime derives the estimate from `upcoming_tail_bytes`
or array pressure, not the inline stride: a small unlimited tail can poll
with zero; a large array still contributes pressure. Preserve layout faults
that follow a zero-estimate poll. If pre-poll checks or estimate cannot be
matched, enter the canonical effect untouched and count the optimized route
as uncovered. Never move an observable check across a poll.

1. At a proven site with an active schedule, a noncollecting probe previews
   the next ordinal using [Stress](../../../../crates/kagari-runtime/src/compact/gc_stress.rs),
   including pending work. If admissible, unselected and ordinary pressure
   is absent, consume that ordinal once, renew per H1 and continue even under
   unpublished callers. Otherwise **do not advance** in the probe. Transfer
   to a preflight-only rooted continuation, not to a constructor.
2. On that rooted edge, [stage deferred sources](../../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs#L218-L233)
   and scalar inputs, publish the [pending chain](../../../../crates/kagari-runtime/src/vm/jit/direct.rs),
   pre-instruction roots and partially staged arguments. End loans.
   [poll_with](../../../../crates/kagari-runtime/src/vm.rs) consumes the ordinal,
   runs recovery and checks admission. Complete pending stress only after
   successful requested tracing, not sweep alone. Keep oversize/quarantine
   deferral and coalescing. A stopped invocation cannot claim or retry.
3. **Restore `Point::before(pc)`** at the same instruction. Ordinary
   [`resume`](../../../../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs#L1057-L1062)
   calls [`refresh_roots`](../../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/roots.rs#L286-L324)
   with `Point::after(pc)`: it can omit a last-use input and expect a result
   that does not exist yet. Check status, reset pending depth, renew bank
   bases and H1 projections, then reload the **before** set. Read deferred
   operands from their published argument homes, not old SSA definitions or
   cached addresses: the original moves precede the live mask. Reload the
   saved repeat seed and count from their published locals. Do not retire
   staging, overwrite an aliased input or advance the PC at preflight.
4. Both successful edges now own **one completed preflight**. Recheck dynamic
   guards and attempt the actual `take_bit` or `try_repeat_ref` with fresh
   supply and credit. No bit, tag proof or allowance survives collection.
   On a clean miss **even after an unselected probe**, publish any pending
   callers and inputs and enter a separate private post-preflight callback.
   Check stopped status first; resume construction from saved operands with
   actual admission, attachment and binding checks, **no second poll or
   ordinal**. The ordinary effect is only for paths not yet preflighted.
   Apply this split to any inline dynamic [repeat lowering](value-storage.md#dynamic-reference-runs-construction-not-a-new-array-kind)
   too; only a completed instruction can use after-state restoration.

Keep this permission on the immediate edge for one invocation, PC and request;
consume on commit or failure. No skip-next flag, reentry, suspension or reuse
by another operation. If unsupported, choose the unsplit effect **up front**.
Under `Every(2)`, force an empty class on unselected request one: attach
without polling again. Request two must still trace, then hit or miss once.
The [preflight model](../../../../benchmarks/tools/allocation_runs.rs) varies all 16
supply patterns for four admissible requests. Repolling a first miss moves
traces from 2/4 to 1/3. An after-only reload reads a poisoned bank index;
forcing every claim slow preserves values and ordinals but misses fast hits.
This checks ordering, not a collector, target stores or pointer provenance.

Keep ordinary emission unchanged without the feature. A schedule installed
after warmup must apply to existing code; test inactive, active and reset
actors sharing one image. Never bake one actor's decision into shared code.

**Reject slow-only success.** Force zero ceiling on both routes as a control,
not the solution. Check VM, public-only and normal JIT, schedule off, every,
spaced and seed 42, 32 and 1,024 calls. Require 1,024 opportunities and
1,024 / 240 completions for every / seed on each long admissible fixture,
matching ordinal digest, no deferrals. Independently count selected returns,
renewals, inline writes, leaf successes, clean misses, rooted effects and
commits. Require positive **post-trace optimized hits** on prepared eligible
pages for both shapes, plus unselected pending-frame hits; force a frozen
miss separately. Check physical tier, per-call 16/32 B charge, distinct ring
identities, values, staged aliases and final reachability.

Extend [JIT root windows](../../../../crates/kagari-runtime/src/vm/tests/jit_roots.rs):
make a deferred constructor operand the sole edge to a child and its last-use
home alias the destination. Force rooted preflight with bank relocation, then
both a fast hit and a post-preflight miss. Require the original child in the
result after Full, unrelated staging intact, one charge and one ordinal. On
failure require the original destination and fault PC. Repeat with a local
seed and count; reject after-only reloads and duplicate operand evaluation.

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

[One live root](../../../performance/architecture/idle.md#one-live-slot-two-different-scan-patterns)
after 4,194,304 registrations: a fresh Full refusal cost 0.083 µs at the
front vs 1,651.313 at the back. Successful churn still cost 55.320 µs at the
front vs 43.665 rolling. Full can stop after the last emitted lease; sliced
Mark budgets the historical range. Trimming a suffix misses a live tail.

Trial an actor-owned live count per 256 physical entries. Reserve before
extending the slab; if optional metadata cannot grow, discard it and scan
linearly. Increment on publication including reuse; decrement only on a
validated drain, never on concurrent Drop. Skip only zero spans. Bound each
[Mark slice](../../../../crates/kagari-runtime/src/heap/collection/trace.rs)
by charging one unit per summary probe and one per inspected position, not
per emitted root. Ensure progress even at budget one: in an occupied span
inspect a position instead of spending the last unit probing it. Save only
the physical cursor and initial end. Reacquire counts and entries on resume.

Keep Minor/Remark's independent recent insertion range, including reuse
behind the cursor and growth past the end. Clear only on consuming commit.
Abort loses tentative cursors, not recent edges. Full covers every live slot.
Compare linear, suffix-only and span scans with dense growth, empty, front,
middle, tail, separated reinsertions, failed Mark and racing drops. Compare
against an unfiltered slab walk, count probes, positions and emitted roots,
and charge insertion, memory and closing costs. Reject stale skips or dense
regressions; never compact live IDs or raise the global slice to mask holes.

### P1 · Release capacity at the right owner

[Idle observations](../../../performance/architecture/idle.md#what-survives-the-burst)
separate three experiments. Run each against no action at the same quiescent
boundary, not as automatic work on every return or Full.

- **Pages:** 32 actors at 8 KiB live each held 384 KiB packed vs 64 MiB
  sparse after Full. Minor alone could leave 62 MiB empty but refill without
  attachments. Compare a requested idle Full with no further allocation and
  same-actor, different-class and fresh-peer refill. No shared pool or moving
  survivors. Only detach proven empty, published, non-frozen pages.
- **Registrations:** after batch peaks, zero pages still left 160 MiB in two
  vectors. First trial whole-slab reset only at stopped Idle after draining,
  zero leases, empty recent range and no cursor. Retire the queue identity
  with the entries; mint a fresh owner on reuse. Otherwise preserve indices,
  generations, overflow retirement and pre-reserved capacity for every live
  **and reusable** slot. No shrink-on-Full or generation reset in place.
- **Last reader:** one stale handle per retired actor kept 64 MiB of queues,
  not heaps. Separately trial closing the queue under its lock only at final
  slab destruction. Discard pending storage there; racing last Drop either
  enqueues before close or sees closed and does nothing, never allocates or
  touches a dead actor. Keep identity rejection at identical numeric IDs.
  Verify clones, off-thread final drop, weak expiry, repeated bursts, teardown
  and lock cost. Do not infer an RSS leak from retained vector capacity.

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
