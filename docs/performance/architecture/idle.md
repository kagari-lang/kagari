# B · Idle actors, page reuse and external owners

[Back to B](memory.md) · [Open question](../../review/runtime.md#idle-actors-after-a-burst) ·
[Commands](../../../benchmarks/architecture.md)

## What survives the burst?

There are at least four different lifetimes. A last handle can enqueue a release while its slot is
still marked occupied. A trace can remove that charge while leaving a spare page. A Full can
detach all empty pages and leave vacant registration vectors. Even the actor can be gone while its
last Rust reader keeps a release queue. These experiments counted each owner separately. Their
capacities cannot be added to RSS.

### Conditions and controls

The same revision, M1 Max and toolchain as [B](memory.md#conditions-and-decision-rules). For state
observations, default Runtime test features, opt-level 1, debug and overflow checks on, one test
thread. Builder copies Runtime under the ignored tree, checks all original source bytes, and
appends only test observers. Build and inputs use the locked test artifacts. This checks ownership
and state only. No allocation or tracing policy changed.

- Link a checked fixture once per test process. Create 1, 4, 8 or 32 warm actors and the same
  number of initially untouched peers on one installation. Step from 8 to 64 to 512 pages. The
  main rows use 1 and 32. Each actor gets the same burst, followed by the same positive refill
  check. Access is serial. There is no between-actor lock timing.
- Each [VM string](../../../crates/kagari-runtime/src/vm/strings.rs#L21-L33) has eight bytes of
  payload and a 16-byte slot. Each 4 KiB page has 248 usable slots. The 512-page burst has 126,976
  strings and 2,031,616 bytes of charge, below the 2 MiB interval. Verify no intervening
  collection, no individual blocks, no static or scoped roots. Track page addresses on each heap,
  including the uncommitted active allocation word. Assert no page simultaneously belongs to two
  heaps.
- Keep no strings, the first 512 or one every 248. The last two keep equal charge, packed into
  three pages or dispersed over 512. Vary registration separately. In **batch**, all 126,976
  leases are simultaneously live before dropping transients. In **rolling**, drop each transient
  before the next insertion. Verify every retained payload against its original key before and
  after refill.
- First observe dropped handles without another poll. Then run 64 allocation-free calls per warm
  actor, each returning 37. Both snapshots agreed on charge, pages, lease extent and release
  backlog. Invoke the real stopped Minor or Full as a test-only control. Also run Minor then Full,
  and Minor followed immediately by a single sufficiently large start-mark step to observe
  committed, frozen, unswept pages. In that last arm a fresh Full drains sweep. These invocations
  establish possible states. There is no reliance on a public force-collection operation.
- Independent audit verified 39 exact one-test processes, 610 warm and 610 fresh heaps, 76,066,560
  original allocations, 9,150 per-heap observations, 351 process observations and 1,220 refills.
  All actors in each cohort agreed on storage counts.

### Pages and the next user

Per warm actor. The first column of numbers excludes inactive vector capacity. Frozen pages are
shown separately, before any sweep can make room reusable. The charge column is after collection,
before refill.

| Survivors | Charge, bytes | Minor pages, empty + partial + full | Frozen after finish | Drained Full pages, empty + partial + full | 32 heaps after Full |
| --- | ---: | ---: | ---: | ---: | ---: |
| None | 0 | 496 + 0 + 0 | 496 | 0 + 0 + 0 | 0 |
| Packed | 8,192 | 496 + 1 + 2 | 499 | 0 + 1 + 2 | 384 KiB |
| Sparse | 8,192 | 0 + 512 + 0 | 512 | 0 + 512 + 0 | 64 MiB |

Packed and sparse both have 256 KiB of aggregate survivor charge at 32 actors. Empty after Minor
has zero charge and 62 MiB of backing across those 32 actors. This is consistent with the
[different credit bases](../../../crates/kagari-runtime/src/heap/page.rs#L593-L615). A reachable
object in each page prevents detachment even under Full. Calling Full more frequently cannot pack
these objects together in a nonmoving heap.

Refill 63,488 slots, one half-burst per actor. Every fresh peer attached 256 pages. For **each**
Minor shape the warm heap used existing pages for every new object and attached zero pages. After
Full with no survivors the warm heap again attached 256. With packed survivors the allocator
consumed the 232 holes and still needed 256 new pages. With sparse survivors 258 pre-existing
pages sufficed for the whole refill. These results followed both handle release orders. They show
a cost to early detachment if the same actor refills. They provide no evidence that a shared page
pool would relieve a real bottleneck. Test the distribution of next users, size classes and
inter-burst intervals first.

### Capacity after complete reclamation

After the refill all roots are dropped, followed by Full on every heap. This includes the fresh
group. Verify zero charge, zero pages, no outstanding leases or pending releases. A warmed actor
still has 16 KiB of page-vector capacity in the 512-page cases. The per-thread reusable call
scratch retained one entry with 32 bytes of measured bank capacity after the quiet calls, shared
across sequential actors. No dedicated scratch remained on an actor. This covers
[synchronous loans](../../../crates/kagari-runtime/src/vm/scratch.rs#L373-L424) for a simple
return. It is not a bound on deep stacks, asynchronous frames, all collector scratch or the
allocator.

| Registration history per actor | Entry capacity, bytes | Pending-vector capacity, bytes | Total across 32 actors |
| --- | ---: | ---: | ---: |
| Rolling, no survivors through refill | 96 | 64 | 5 KiB |
| Rolling, 512 survivors through refill | 24,576 | 16,384 | 1.25 MiB |
| Batch, any survivor pattern | 3,145,728 | 2,097,152 | 160 MiB |

The [registration path](../../../crates/kagari-runtime/src/heap/roots.rs#L108-L165) reserves space
before issuing leases. On this host entries are 24 bytes, release IDs 16. A batch pushed both
vectors to 131,072 slots. Their retained capacities scale with peak simultaneous roots. Equal
total allocations under rolling release had far smaller footprints because the next insertion
drains the release queue. The registration table is separate from managed storage. The
[charge contract](../../spec/runtime.md#L109-L118) applies to actual managed allocations and
backing growth. Changed layout or eliminated allocation may change the required quota.

For the 32-actor packed batch with Full, process RSS went from 14.88 MiB at construction to 246.73
after quiet calls, 255.56 at ready, 252.05 after the post-refill cleanup and 252.08 after dropping
every actor. This snapshot includes the compiler, test-only validation state, shared program,
allocator caches and other process storage. Weak queue observers expired, and only the harness's
program reference remained. The nearly flat last two RSS readings would miss that release. These
are in-process snapshots via `ps`, separate from the W6 high-water measurement.

### Can one stale handle hold capacity after teardown?

After a burst, retain only the first root and its clone. Collect Full to a single live 16-byte
slot, check the bytes, destroy the VM, then drop one clone. Each retired holder has index zero and
generation zero. A new peer on the same installation has the same numeric coordinates but rejects
every foreign handle with `InvalidSlot` and still reads its own string. A weak observer proves
that even the shared program expires when the peer and the harness release it. The remaining
handles can observe the queue's capacity without touching the retired heap.

Across 32 retired actors after batch one old handle each kept **64 MiB** in empty pending-ID
vectors. The rolling control kept **2 KiB**. The 96 MiB of batch entry capacity belonged to the
live slabs, not to the remaining handles. In every case a separate Rust thread dropped the final
handles and all weak queue probes expired. Six processes, 68 retired actors, zero wrong-owner
resolutions. No claim that an old handle retains the old script heap, and no demonstrated
permanent leak.

An integration that exports individual handles and keeps the last datum in a long-lived queue has
a different exposure from one that streams a batch and releases each handle. Measure concurrent
leases, vacant entry count, pending IDs, outstanding old handles and age by actor. If the
high-water effect is common, test trimming **only** at a proven safe point with adequate
pre-reserved capacity for every possible final release.
[Last drop](../../../crates/kagari-runtime/src/heap/roots.rs#L17-L41) may be concurrent. Preserve
heap identity, generation, retirement on overflow and the ability to enqueue without allocating. A
generic shrink-on-Full policy could regress repeated bursts and violate these constraints.

## Does a vacant slab still cost work?

The state experiments above cannot establish cost. A separate **Release SDK** experiment did. It
kept one eight-byte string live after a narrow or broad registration burst. It then tested the
same failed Host operation and, separately, a successful script workload with ample headroom. A
full walk and a paced walk responded to different properties of the same registration history.

### Protocol

The independent executable uses the ordinary and gc-stats Release libraries, opt-level 3, fat LTO,
checked script arithmetic, single application thread, JIT on. Same AC host and unchecked OS file
cache as B. No builds, profilers or other experiments during measurement. Desktop indexing was
intermittently active. No new swap over the measurement blocks. All statements on service use the
second binary, all application wall measurements the first.

1. Load the saved W6 pressure artifact in a fresh process with a 128 MiB managed limit. Issue N
   eight-byte registrations. **Rolling** releases each before the next, keeping the final one.
   **Front, middle, back** register N concurrently and retain position 0, N/2 or N−1,
   respectively. Payload and number of allocations match. **Empty** and **unused** each keep
   position 0 until after the failed Host requests, then release it before script setup. They used
   batch and rolling histories, respectively. The label unused denotes no external root during
   script work, not an unused actor.
2. The original smoke requested a 128 MiB payload. Its header takes it over the limit.
   [Known oversize](../../../crates/kagari-runtime/src/heap.rs#L818-L830) skips recovery, so the
   observed rejection **does not measure Full**. Keep this negative control in each process. Use
   the same preallocated Rust string shortened by eight bytes. This layout can fit alone but
   cannot fit alongside the survivor. Confirm `ResourceLimitExceeded` and unchanged text. After
   one recovery and four untimed repeat attempts, measure 33 identical refusals. Each instrumented
   attempt contains exactly one Full with one root, 16 bytes before and after, one page, no edges,
   no individual block and no pace record. No allocation of the large managed copy succeeds. This
   is a bounded request-path diagnostic independent of the stopped 151 MiB W6 case.
3. Discard the oversized input. Run W6 graph setup with zero resident graph, 1,024 ring entries
   and 16,384 churn nodes per frame. Exclude setup and 512 warmups, then measure 2,048 frames.
   Validate every returned cursor, the final graph, retained text and one JIT entry per measured
   frame. No Full, sweep drain or positive incoming debt occurred in the measured success window.
   Check counts and settings with a separate observed process per cell and binary. Each reported
   2,565 JIT entries including preparation and checks, no VM or AOT. Step through the
   2,048-registration pilot, two smaller inputs and largest input before the repeated runs.
4. Four fresh processes per cell, rotated order, 18 cells per worker, 147,456 measured frames and
   2,376 timed rejections per worker. An additional 36 observed preflights are excluded. Use the
   median of four process means for ordinary frame time, and the median of four within-process
   medians for refusals. The timer writes detailed records. Its elapsed wall includes that
   observer and is excluded. The shortest ordinary refusal times are near the clock's resolution.
   Do not use their ratios.

### One live slot, two different scan patterns

| Prior registrations | Ordinary rejected request µs, front / middle / back | Ordinary churn µs per frame, rolling / front / back | Rooted polls, rolling / front | Incremental Mark steps, front |
| ---: | ---: | ---: | ---: | ---: |
| 126,976 | 0.083 / 19.854 / 39.625 | 43.703 / 43.959 / 44.170 | 256 / 330 | 84 |
| 1,048,576 | 0.083 / 194.063 / 403.750 | 43.730 / 47.623 / 47.854 | 256 / 689 | 488 |
| 4,194,304 | 0.083 / 840.855 / 1,651.313 | 43.665 / 55.320 / 55.425 | 256 / 1,325 | 1,204 |

**Full.** With 4,194,304 prior simultaneous registrations the median whole poll was 0.208 µs for
the first position, 844.584 µs in the middle and 1,653.751 µs at the end. In the last case
1,653.271 µs were in the root interval. Every counter still reported **one emitted root**. The
[iterator](../../../crates/kagari-runtime/src/heap/roots.rs#L208-L229) filters vacant entries then
stops at the live count. A Full over the entire range can terminate after the first slot when the
only root sits there. The same live count at the last position entails scanning all preceding
gaps. The retained slot's address also changes in this contrast. The isolated root interval and
matched page counts argue against reclamation of more pages explaining the cost.

**Incremental.** At the same largest size, front versus rolling took 1.267× as long per successful
frame, paired range 1.228–1.319×. Middle cost 55.436 µs. Keeping the first root did not rescue
churn. Releasing it before setup brought the batch history to 256 polls and ordinary time to
43.523 µs. Releasing it after a rolling history gave 256 and 43.647 µs. All three live batch
positions agreed on the sequence of transaction kinds, charges, edge counts, attached backing and
owner counts. The total Start and Mark root interval was 24.069–24.345 ms per window versus 0.0026
ms for rolling. The front case used 27.097 ms of whole-poll service versus 2.408 ms for rolling.
Only 112 root values including active banks were emitted by Start and Mark in the former, versus
224 in the latter. It completed 14 cycles versus 28. Counting delivered values or completed cycles
alone would invert the diagnosis. At the smallest scale the front-versus-rolling time difference
was only 0.6%.

**Source interpretation.**
[Start](../../../crates/kagari-runtime/src/heap/collection.rs#L260-L283) takes the entire
historical extent whenever any lease is live.
[Batched traversal](../../../crates/kagari-runtime/src/heap/collection/trace.rs#L87-L137) charges
positions and limits the iterator to one interval. A later interval lacks the fact that a previous
interval already yielded the last current root. It can spend the slice scanning vacancies. With
zero leases the initial range is empty.
[Metrics](../../../crates/kagari-runtime/src/heap/collection/trace.rs#L158-L171) count values
returned by the iterator. The physical extent comes from the known construction and source, not an
instrumented per-slot read counter. At one million entries a cycle was in progress at the end of
the window. Throughput compares equal application work, not equal accumulated debt repayment or
identical collection schedules.

**Decision.** Record the distribution of physical positions examined, occupied slots, last live
index and reinsertions in real embeddings before changing representation. Test cheap skipping of
wholly empty spans against a dense growing table, a single occupied tail, release and reinsertion
behind an active cursor, interrupted marking and concurrent final drops. A shorter suffix alone
should lose on the occupied-tail case. A continuous packed rewrite must not invalidate existing
IDs. Preserve generation, exact ownership and the independent recent-insertion coverage for
old-to-young reachability. Growth, cancellation and safe last-drop costs belong in that
comparison. This is evidence for a bounded root-table experiment, not for raising the whole
collector's slice allowance or adopting a moving collector.
