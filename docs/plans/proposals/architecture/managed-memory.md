# 09 · Managed memory, allocation and GC

## Status and links

**Candidate, not a collector change.** Source baseline `abde5a652`. [Architecture overview](../architecture-overview.md) ·
[Object and value model](object-and-value-model.md) · [Heap contract](../../../spec/runtime.md#gc-heap) ·
[Collector invariants](../../../architecture/gc.md) · [W6](../../native-workloads.md#w6-generational-and-incremental-gc) ·
[Open review](../../../review/gc.md)

**Keep W6, bitmap slots and one-survival promotion.** Separate the right to
reserve from storage and [how much GC work is due](collection-pacing.md).
[Word-drain controls](../../../performance/native-workloads.md#independent-reservation-controls)
do not support replacing every bitmap word with a bump cursor. Measure actual
miss causes before choosing a refill experiment. No new GC crate or call ABI.

## Goal and non-goals

A batch transformer cares about throughput and peak memory; an editor about a
single stalled interaction and retained old text; a service about aggregate
slack across thousands of mostly idle actors. Compare all three. A low median
on one continuously allocating actor says little about an idle actor with a
frozen sweep backlog. No hard real-time guarantee, global heap, concurrent
marker, collection-library redesign or user-visible lifetime annotations.

## Key decisions and invariants

### What the measurements establish

[W6 controls](../../../performance/native-workloads.md#collector-controls) are local
checked Release runs on M1 Max, not a new measurement of this revision. At
150 MiB, matched synchronous Major → G6 (same Minor) **reduced maximum frame
GC from 22.92 to 1.787 ms but raised P99.9 from 0.012 to 0.146 ms**; elapsed
+0.24%. More frames pay a little work. The 6.65× mixed P99 improvement uses
G0, not that control. A 151 MiB quota produced 54.742 ms, the large ring cost
~96 MiB extra peak and mass lease replacement lost 12.17% throughput. The
[lease driver](../../../../benchmarks/src/gc.rs) drops and roots Host strings without
entering Script: optimizing JIT allocation cannot by itself fix that control.

**Reject the causal attribution**, not the questions, in the [earlier heap proposal](../gc-heap-and-collections.md).

- Checked G0 → G6 Havlak +17.13% and DeltaBlue +4.36% change more than promotion.
  The [Windows wrapping ratios](../../../performance/native-workloads.md#windows-awfy-and-the-redesign-decision)
  compare entire systems. Neither isolates age, barriers or allocation. Count
  bytes surviving exactly one interval and subsequent writes by allocation site.
  [`major_due`](../../../../crates/kagari-runtime/src/heap/collection.rs) has a volume
  trigger even with zero survival; [young intervals](../../../../crates/kagari-runtime/src/heap.rs)
  can triple. Fewer promotions need not mean fewer Majors.
- [JSON `JsonObject::add`](../../../../benchmarks/suites/awfy/macro/json.kgr) uses two
  `SomVector`s and an index array; [Havlak](../../../../benchmarks/suites/awfy/macro/havlak.kgr)
  uses [SomDictionary with chained entries](../../../../benchmarks/suites/awfy/som/dictionary.kgr).
  Std `HashRow` counts cannot explain these paths. [Storage](../../../../benchmarks/suites/awfy/micro/storage.kgr)
  builds four-child arrays and leaves of length 1–10. Those arrays never cross
  the 512-byte cutoff. Vary calls, reservation and fill separately on that tree.
- On x64, [ArrayLayout::allocation](../../../../crates/kagari-runtime/src/heap/storage/arrays.rs)
  selects storage **before** cards. 63 references cost 512 bytes; 64 need 520
  before one card and **528** after padding. Compare a 520-byte non-reference
  block too. [`Block::new`](../../../../crates/kagari-runtime/src/heap/storage.rs) calls
  the Rust allocator, not necessarily the OS. A class miss is not a system call.

### A single writer for each heap fact

Keep `GcHeap` inside the exclusively driven actor. Split decisions at existing
ownership boundaries, not via a generic collector trait or a new layer around
every allocation. A class owns addresses, **not** spending power. A trace
establishes liveness, **not** immediate availability. Example: a 48 B slot
on a frozen page cannot satisfy a 48 B request even if dead and below quota.
After sweep it can; if the quota was spent elsewhere it still cannot.

```text
actor / GcHeap
  physical: Classes[one Class per stride] + individual blocks, old/young cuts
  charge:   live_bytes, max_live_bytes           (including unswept garbage)
  policy:   young baseline, Major retained and volume, next_threshold
  cycle:    Idle | Mark {work, external range, reopened} | Sweep {frozen cuts}
  edges:    scoped + static roots, RootSlab, Remembered {parents, full_required}
  leases:   callable / Future / origin tables, literals, Native registrations
  borrowed by active machine entry: writable projection + revocable ceiling
```

These are responsibility groups, not additional copies. Keep page partitions
in each class, block partitions in their existing owner and only the selected
phase's scratch. The marker may hold `(old owner, next physical slot)` between
steps, never a slice. [Trace](../../../../crates/kagari-runtime/src/heap/collection/trace.rs)
reacquires the current extent; cleared Future captures need not remain present.
Keep the 8 B header: no age bit, permanent object ID or code pointer per object.
Use layout facts from [08](object-and-value-model.md), not the current source or
installed successor, to find the object's actual edges and allocation extent.

| Change | Authority and publication | Invalidate or release |
| --- | --- | --- |
| New object | Operation supplies checked extent, layout, initialization and any binding. Class supplies storage; actor owns one charge. | No address escapes until initialized. Discard uncommitted work on failure. |
| Existing reference update | Storage owner performs the checked store and records the actual parent before control leaves. | A missing record revokes fast allocation; not a reason to replay a store. |
| Collecting transition | [07](execution-data-model.md) supplies live execution roots. Runtime adds registered roots and publishes active occupancy. | Close raw projections before borrow, growth or collection. Renew after all conflicting borrows, including unsuccessful helpers. |
| Liveness decision | Marker plus a stopped final closure. [Retirement](../../../../crates/kagari-runtime/src/heap/weak.rs) reserves before commit. | Prune dead weak keys and detach victims before destruction. Keep resources pinned until mandatory cleanup finishes. |
| Reuse | Sweep alone reopens a frozen hole, subtracting reclaimed charge consistently from all baselines. | Preserve the newer active word and young suffix. Release idle pages by actual spare policy, not by subtracting RSS. |

### One allocation protocol, several implementations

| Owner today | Decision for discussion |
| --- | --- |
| `kagari-exec` publishes [process-local offsets and flags](../../../../crates/kagari-exec/src/heap.rs); Runtime checks its physical layout. | **Keep** Exec as the shared contract, not a page allocator. No allocator choice, mark bits or displacement in Compact. |
| `kagari-runtime` owns the exclusive actor, `GcHeap`, roots, weak state, pressure and publication. | **Simplify** around one revocable reservation ceiling. Keep charge, available storage and collector work debt distinct. Only a rooted transition may raise the ceiling. |
| Cranelift emits [bitmap reservation](../../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs); shared codegen already emits [post-store work](../../../../crates/kagari-codegen/src/compact/physical/access.rs). | **Move** the proof of which exits may collect, which operands survive and when a miss is replayable into shared lowering. Keep address selection, clobbers and emission target-specific; do not require LLVM to inline allocation. |
| Runtime VM, Host adapters and Native providers know the operation and its live inputs. | **Keep** them responsible for publication, loan exclusion, peak growth and result handoff. The heap cannot discover a live Rust temporary by tracing the actor. |

1. **Try without collecting.** `take_bit` leaves a last-bit word to its owner;
   [`try_repeat_ref` → `reserve_existing`](../../../../crates/kagari-runtime/src/heap/arrays.rs)
   can use existing storage too. A helper call need not be a collecting miss.
   Check overflow, actual charge, quota, pressure and side-table capacity before
   committing. Initialize before transfer. Never retry an already committed effect.
2. **On a clean miss**, expose active and pending callers, staged inputs and
   intermediates; end conflicting loans. [`poll_with`](../../../../crates/kagari-runtime/src/vm.rs)
   requests roots when due and checks admission. Unlimited tail estimates may
   be zero, not permission to skip pacing; large arrays still report pressure.
   Preserve [allocation-driven stops](../../../spec/execution.md#allocation-driven-collection),
   not GC on every call, back edge or cancellation poll. Use today's banks until
   [precise shadow slots](../native-call-abi.md#3-runtime-transitions-and-root-ownership) are proven.
3. **Commit once.** Reserve and fill without reentry, then root the complete
   result before another poll. [String fill](../../../../crates/kagari-runtime/src/heap/strings.rs)
   can fail before `consume_slot`; bounded heaps use pages only for exact class
   charges. A cursor comparison alone cannot establish valid UTF-8, rollback,
   callable metadata, card space or quota shared with another allocation path.
   A cached end must be revoked or debited when another path spends its credit.

**Worked handoff.** In `parent[i] = build(next_length())`, `next_length` has
already advanced the input. Carry its result, the checked destination facts and
all live references to a collecting exit, not a borrowed field address. Failure
before the store leaves the old field intact; a barrier failure after it leaves
the new field intact. If Rust creates a new object, expose its root before the
next possible collection. Keep the required order of checks on either route.

- Split `try_existing` (no reentry, no collection, no page attachment) from
  rooted `admit` (can collect, attach, grow tables or report the exact fault).
  This is a semantic split, not two mandatory calls. Inline fixed-size claims
  where profitable. A dynamic repeat can still enter a leaf, initialize and
  return without exposing the stack. Compare these misses separately.
- An active word's actual free mask and the actor's `live_bytes` are the
  authoritative mutable pair. Cache only an **absolute** bound, never one
  allowance per class, frame or provider. If two classes each see 64 bytes
  left, a 16-byte claim then a 48-byte claim exhaust the same budget. Another
  16 must miss without consuming a bit. Keep checked addition and the current
  `min(limit, next_threshold.saturating_sub(1))` even when polling estimates
  differ. A zero bound is a revocation, not a request to collect in a leaf.
- Candidate `leaf` exit: finish any projection of callable metadata, then
  renew raw writable access **last** on every path that can resume. A panic
  may instead exit stopped without executing a machine store. Test this with
  [H1](../../../review/gc.md#h1-write-provenance-after-jit-reservation), not pointer
  equality. For H2 compare disabling **both** noncollecting claim paths while a
  stress schedule is active. Verify actual eligible polls and traces, not just
  a feature flag. Do not change ordinary dispatch to pay for stress plumbing.

### Reservation experiment: keep placement constant

[HotSpot's local allocation buffer](https://github.com/openjdk/jdk/blob/jdk-21-ga/src/hotspot/share/gc/shared/threadLocalAllocBuffer.inline.hpp)
advances a top within a private extent. Here an actor already has exclusive
access; the question is contiguous supply and refill cost, not lock removal.
[Go's allocation cache](https://github.com/golang/go/blob/go1.24.0/src/runtime/malloc.go)
also exploits cheap bit selection within a size class. Compare those mechanisms,
not their host schedulers or full collectors.

```text
common: stride, word base within one non-frozen page, physical valid mask
Bits:   free                         -> clear lowest set bit
Runs:   next, end, later_free         -> bump by stride in [next, end)
close:  later_free | mask(next / stride .. end / stride)
```

The alternative partitions **one word** into the lowest consecutive free
extent and all later holes. `next` and `end` are byte offsets from the word
base. Refresh only when exhausted. At each stop or handback reconstruct the
unused mask including later holes; record occupied as `valid & !unused`.
Do not shift a word by 64 or expose alignment padding as a slot. Never keep a
writable mask and a separate live cursor over it. The class owner still must
advance words and pages, including the generated last-bit handoff. Freeze
withdraws access even to old holes. On failure before commit publish neither
a consumed bit nor an increased charge. A scratch copy is valid only with no
intervening observer or competing claim. No extra region per idle actor.

**Reject this replacement as a default.** [Synthetic measurements](../../../performance/native-workloads.md#independent-reservation-controls)
show no robust dense win and worse isolated holes. The kernels include different
compiler checks and neither models the machine-to-owner transfer. A fresh-only
extent across words could amortize that transfer but is a different candidate:
prove object-start recovery, partial publication, refill and spare cost first.
Only try it if real profiles isolate that cost. No per-site shape predictor.

**Do not tune classes solely to one tree.** The same controls save 15.1% of
array charge with 80/96 B classes on one tree yet double the minimum pages of
a sparse actor. Even with fixed classes, 124 live 32 B objects occupy one
packed page or pin 124 pages after a burst. Both charge 3,968 B. Count retained
vector capacity, warmed actors and unswept work separately. Compare 08's field
packing on both sides of a class boundary. A 32 → 24 B rewrite can save zero.
Test bounded short strings separately: changing rounding can change exact fits.

### Why promotion and barriers are one decision

[Remembered::store](../../../../crates/kagari-runtime/src/heap/barrier.rs) records the
old parent after the write, before a trap or transfer. Dirty every affected
physical card even on a queued parent. If append fails, the write stands;
`full_required` revokes leaf allocation and requires fresh full tracing before
another liveness decision. Reset even unqueued dirty cards. A [Native edit](../../../../crates/kagari-runtime/src/heap/storage/native.rs)
must protect a displaced live edge and record the owner before releasing control.

[Interleaving tests](../../../../crates/kagari-runtime/src/heap/collection/tests.rs)
move the only old edge from slot 128 into already scanned slot 1 and install a
young child under a white old parent. Filtering by child age during Mark loses
the former; filtering by parent mark loses the latter. [Minor discovery](../../../../crates/kagari-runtime/src/heap/collection/trace.rs)
submits old targets during Mark. Close after mutator work even below young
pressure. Freeze liveness before incremental reclamation; unswept bytes stay
charged and unavailable. A stop budget is not a bound on the whole poll.

**Keep one-survival promotion.** [Page sweep](../../../../crates/kagari-runtime/src/heap/page.rs)
sets old equal to occupied. [Storage commit](../../../../crates/kagari-runtime/src/heap/collection/sweep.rs)
advances the individual old prefix, consumes the log and resets the insertion range;
[weak pruning](../../../../crates/kagari-runtime/src/heap/weak.rs) drains young keys.
These are consequences of having no remaining young survivor, not independent
optimizations. At K=2 a young parent survives, receives a new child, then ages
out alone. **No old-parent store occurred.** Record the edge at promotion or
lose the child next Minor. Also retain young weak keys and leases, cover young
→ old discovery, direct Start → Finish, failed Remark and frozen Sweep. This
changes the [specified age rule](../../../spec/runtime.md#collection-pressure-and-failure).

**Mixed backing is not scalar Product.** For [08a](value-storage.md#2-mixed-elements-are-a-separate-gc-decision)
row 21 with three references spans physical slots 63–65. A store to slot 64
can install the sole live edge on card 1 while card 0 already queued the owner.
Compute cards from full physical geometry, not visible length or row index.
Require full, young, incremental and Host walks to agree with an independent
slot oracle; null vacant slots even when occupancy is separate. Preserve
managed fallback until every store, bulk move, scan and generated exit agrees.

[`RootSlab::insert`](../../../../crates/kagari-runtime/src/heap/roots.rs) widens one
range. Reusing slots 0 and 65,535 between Minors exposes 65,536 positions,
not two. Compare adjacent reuse at equal live handles; count holes separately
from edges before proposing a sparse log. Preserve actor and generation checks,
actor-side draining of off-thread drops and insertion behind the Major cursor.

**Defer motion separately.** [Parked copies](../../../../crates/kagari-runtime/src/vm/parking.rs)
and Native `trace` over borrowed slots illustrate why reachability is not
writability. Require the [moving-root gate](../jit-and-nursery.md#moving-root-gate),
rekeying, derived-address repair and worst-case evacuation space before forwarding.
Borrow [Lua's modified-parent idea](https://www.lua.org/source/5.4/lgc.c.html)
and [Go's sweep-before-reuse distinction](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgcsweep.go),
not their schedules. [Immix](https://doi.org/10.1145/1375581.1375586) motivates
line reuse, not a guaranteed three-instruction allocation. Price sparse lines,
refills, object starts and idle-actor block retention against existing holes.

## Remaining steps and acceptance

1. **Adjudicate [open findings](../../../review/gc.md) before trusting coverage.**
   H1: [`reserve`](../../../../crates/kagari-runtime/src/vm/jit.rs) projects callables
   after `leaf` renews writable access. Test provenance and real subsequent
   writes separately. H2: [stress counts](../../../../crates/kagari-runtime/src/compact/gc_stress.rs)
   count polls, not hits. Compare warm inline and helper routes with ceiling
   zero under stress. Neither observation by itself proves memory corruption.
2. H3: compare literal growth since sweep with interval versus absolute threshold
   on a retained graph and reload-only traffic. For [H4–H6](collection-pacing.md)
   reject a fixed single-step limit and unmeasured catch-up guard: a shorter
   run of consecutive polls can hide unfinished work. Follow a large allocation
   with tiny ones; record debt, ceiling misses, phase changes and whole stops.
   Sweep credits at most examined bytes / 4 and takes blocks before pages.
   Compare interleaving and bounded retries, including M1–M2 and M9. Reject
   deferred debt growth; keep fresh full recovery before declaring exhaustion.
3. M4–M8: prove scalar-only bulk admission, physical card base, recorder ABI,
   helper behavior and [independent oracle](../../../../crates/kagari-runtime/src/heap/verify.rs)
   sensitivity to lost records and incomplete drains. M3 has a [Watch witness](../../../../crates/kagari-runtime/src/vm/tests/async_execution/debugger.rs),
   not blanket clearance. Inject [retirement and quota failures](../../../../crates/kagari-runtime/src/heap/tests/generations.rs);
   require rollback before commit, generation-safe release, once-only destruction,
   panic cleanup and quarantine. Test both backend stores and reentrant callbacks.
4. Slot model (`allocation_runs.rs`): compare every prefix of
   all 16-bit masks at both ends of a word, physical page tails, revocation,
   rollback and one reopened word behind an active word. This does not prove
   Rust aliasing, production synchronization or allocator failure behavior.
   [Pacing model](collection-pacing.md#accounting-controls): compare arrivals,
   service, charge and debt; no timing inference from work units.
5. After Steps 24–25, compare W6, one class/refill change, then nonmoving line
   reuse separately at equal roots. Run [matched controls](../../native-workloads.md#research-protocol-for-the-next-machine)
   and held-out applications. Separate diagnostic counts from paired release
   timings, cold load from warm throughput, charged bytes from pages and RSS.
   Retain ordinary W6 gates (Minor/Major P99 <2/3 ms, frame GC P99.9 <2 ms,
   throughput cost <8%) **and** report maxima, emergency stops, debt, lease
   churn and teardown. Require repeatable net gains without moving costs to
   another route. Local W6 results do not establish cross-platform acceptance.
