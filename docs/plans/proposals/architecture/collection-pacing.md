# 09a · Collection pacing and hard pressure

## Status and links

**Converged P2 subset; keep W6 as control.**
[Topic 2 plan](../gc-heap-and-collections.md) ·
[09 · allocation, stress and idle roots](managed-memory.md) ·
[H3–H6 and M1–M2](../../../review/gc.md#high-priority) ·
[W6](../../native-workloads.md#w6-generational-and-incremental-gc) ·
[Heap contract](../../../spec/runtime.md#collection-pressure-and-failure).
Source at `1659996be`; [B](../../../performance/architecture/memory.md) at
`5400d80c9`. Solve **M1** first via exact short-string pooling (both
`build_string` and `NativeString::Built`), then land **H5** (early Sweep fit
and late-Mark single Minor) plus exact Mark→Sweep crossing step transfer.
Drop `extending guard` and defer the full persistent debt ledger (`P`,
unconditional 8 KiB lending, page share) unless remeasured residual H4
requires it under the new allocator. The standalone controls below are not
Runtime results.

## Goal and non-goals

Can a large committed allocation leave room for the next small ones without
hiding the cost until quota, idle or the next frame? Trial a separate wakeup
and debt balance, **not** unlimited catch-up in a stop. Independently test
where hard-pressure retries end. Neither experiment changes promotion, roots,
barriers, actual charge, explicit Full or [allocation-driven stops](../../../spec/execution.md#allocation-driven-collection).
No new timer, background worker, arbitrary heap-size cutoff or pause promise.

## Key decisions and invariants

### What moves after a burst

[B's matched replay](../../../performance/architecture/memory.md#h4-and-m2-under-real-post-burst-work)
kept a 16 MiB graph and 4,194,304 external strings under 1 GiB quota. A
replacement left **8,320 KiB committed excess** at the next small allocation.
The following 4,096 × 16 B escaped into a ring. Compare equal phase and
measured excess, not equal request sizes: the Buffer static and preflight
credit change where the burst lands.

| First phase / storage | Stops / longest run | Inline hits / helpers / reservation misses | Frozen blocks / pages examined |
| --- | ---: | ---: | ---: |
| Sweep, 9 B strings, no burst | 0 / 0 | 4,013 / 17 / 17 | 0 / 0 |
| Mark, 9 B | 3 / 3 | 4,024 / 3 / 0 | 0 / 0 |
| Mark → Sweep, 9 B | 197 / 190 | 3,819 / 213 / 18 | 999,424 / 0 |
| Sweep, 9 B | 236 / 230 | 3,783 / 251 / 20 | 1,718,272 / 0 |
| Sweep, 8 B | 1 / 1 | 4,016 / 1 / 0 | 0 / 16,616 |

The 9 B finite-limit string is a 20 B block; 8 B uses a 16 B page slot.
Both populations are live. The 236 stops reclaimed **zero** bytes; another
16 pages attached while no frozen page was examined. One call reproduced
the 4,096-call counts. Neither reservation misses nor polls measure service.

[Separate timers](../../../performance/architecture/burst.md): at 9 B in
Sweep, no burst → 8,320 KiB moved first-action ordinary wall from 0.021 to
6.439 ms, next 96 from 20.445 to 14.472 ms, paired-horizon medians from
20.467 to 20.911 ms. Replacement itself cost 1.643 ms outside that sum.
Largest first poll was 0.085 ms vs 1.111 crossing and 1.462 in early Mark.
Four processes per build support a shift in **when** work was paid, not a
percentile, a large total regression or a win for another policy.

### Separate the three decisions

**Admission — [GcHeap](../../../../crates/kagari-runtime/src/heap.rs).**
`L = live_bytes` includes inline claims and frozen garbage. Check actual
layout and overlapping growth against `limit - L`, allowing equality. A
pending estimate `e` may fail and is not debt. Only [physical reclamation](../../../../crates/kagari-runtime/src/heap/collection/sweep.rs)
subtracts frozen bytes, equally from `L`, baseline and Major retained. Freeze
100 KiB, promote 8, free 24: baseline 84, retained 76; growth still sees 8.
Never trade work credit for free storage.

**Wake — actor and [rooted preflight](../../../../crates/kagari-runtime/src/vm.rs).**
Keep [young, growth and volume triggers](../../../architecture/runtime.md#execution-policy-and-allocation-boundaries),
including Major progress at zero survival. For admissible estimates poll on
`saturating_add(L, e) >= W`, hard pressure, lost records or requested stress.
Zero estimate is legal. The one machine ceiling is `min(limit, W.saturating_sub(1))`;
revoke for quarantine or `full_required`. No cached per-class credit. Refresh
only after rooted transfer. Use [09's opportunity protocol](managed-memory.md#one-allocation-protocol-several-implementations)
for stress; preserve its deliberately tiny steps and phase boundaries, not
the normal pacing experiment. No GC from an unpublished frame.

**Service — [collection.rs](../../../../crates/kagari-runtime/src/heap/collection.rs).**
On ordinary W6 entry take `D = 0` in Idle (even on Start), else
`D = max(0, L - W)`. Define `n = 1 + floor(D / 768 KiB)`, `B(0) = 0`,
`B(n) = 256 KiB + (n - 1) × 768 KiB` for positive `n`. W6 budgets
`n × 49,152` old slots and, if sweeping, `n × 2,048` owners **again**.
Credit `C = B(n)` is capped in Sweep at examined bytes / 4, not bytes freed.
If still active, `W = min(young, L_after + C - D)` using ordered differences.

At 8,320 KiB, `n = 11`. The 8,126,464 B nominal grant becomes only
`22,528 × 20 / 4 = 112,640 B`. Wake trails charge by 8,407,040 B. The next
16 B cannot hit inline even with ample quota. Conversely, a 64 MiB burst
needed only 29 stops on this finite prefix: the first took 176,128 owners.
A shorter streak can reflect a *larger* stop or simply reaching the end.

### Split candidate

> **Deferred backup detail (see Status above):** The persistent unpaid-debt
> ledger (`P`, `H = 8 KiB` loan, progress check) and frozen-page-share
> experiments below are **deferred** behind exact short-string pooling (M1),
> H5 early recovery and exact Mark→Sweep crossing transfer. Reopen this ledger
> only if remeasured residual H4 persists under the Stage 2 allocator;
> `extending guard` remains dropped.

**If reopened (first trial):** preserve W6 triggers, block-first order, work units and
quota recovery. Change only the wake ledger in pure Sweep. Then isolate the
crossing rule and repeated-shock rule below, before combining them. Keep a
W6 arm on identical inputs at every step. [Go 1.24 `deductSweepCredit`](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgcsweep.go)
compares a target to pages actually swept from a common basis. Borrow the
separation of progress from demand, not its background sweeper, concurrent
rebasing or use of prospective span bytes. Here only a stopped actor works.

#### One extra balance, one publisher

`GcHeap` owns `P`, projected unpaid bytes **at** wake `W`. Keep it beside
`next_threshold`, not in each JIT bank. Zero in Idle. At an active poll,
snapshot `D = max(0, P + L - W)` **before** Minor or sweep can lower `L`.
Subtract the unused window on early entry. Use ordered saturating differences
and products for pacing, never wrapping quota arithmetic. Compute service
from `D`, not `P` or `L + e`. The executing poll alone publishes `(W, P)`
after transactions commit; an intermediate `update_threshold` must not erase
arrears. Do not carry credit from a finished cycle into its successor.

1. Keep `n` and `B`. For pure Mark credit `B(n)`; for pure Sweep credit
   `min(B(n), examined / 4)`. If active after work, set `A = 256 KiB`,
   capped by `examined / 4` if sweeping. Use actual processed owners. Even
   a whole page counts as one owner but contributes 4,096 examined bytes.
2. Keep unpaid `U = max(0, D - C)` and earned spare `S = max(0, C - D)`
   unchanged. With trial loan `H = 8 KiB`, set `w = clamp(S, min(H, A / 2), A)`.
   Cap **only `w`** by `young.saturating_sub(L_after)` and room to represent
   `U + w`. Overdue young work forces zero width. Never move a quota check.
3. Propose `W' = L_after + w`, `P' = U + max(0, w - S)` using the **original**
   `S`. [Example](../../../../benchmarks/tools/gc_pacing.rs#L186-L194): with
   `D = C + 17 B`, `U = 17`, `S = 0`, `w = 8,192`, so `P' = 8,209 B`.
   Immediate debt is `8,209 - 8,192 = 17 B`; a 16 B commit leaves 33 B.
   Overwriting `S` with `w` would give `P' = 17` and erase the immediate
   debt. A failed fill charges nothing; prior sweep commits stand.

#### Crossing and repeated shocks

- **Crossing:** use the [old walk's](../../../../crates/kagari-runtime/src/heap/collection/trace.rs)
  consumed budget, not emitted edges, worklist length or a second traversal.
  Count external positions, empty visits and partial tails. Let `m` be the
  consumed slots divided by 49,152 rounded up, capped at `n`. Transfer only
  unused steps; take `max(1, n - m)` immediate sweep slices. Credit
  `min(B(n), B(m) + examined / 4)`. A first slice cannot erase Mark work or
  grant a second budget. Never count forced Drain as discretionary credit.
  Measure unsliced close and indivisible Native work separately. Rediscovery
  still reopens once with headroom or drains before Finish; no mutator gap.
- **Progress check:** trial `G = 768 KiB`. If incoming `P >= G` and proposed
  `P' >= P`, withhold the window: publish `W' = L_after`, `P' = U`. The
  already preflighted allocation can finish; the **next** one must poll.
  No extra sweep loop in this poll. Reopen a positive window only through
  the same calculation with real progress. This limits discretionary lending,
  **not** debt, work per frame or pause time. Another large commit can outrun
  service. Reject growing arrears or worsening completion across repeated
  bursts; do not silently zero `P`, use quota as normal pacing or spin.
- **Rejected default:** the earlier guarded split extends sweep by 2,048
  owners until done or `C >= max(0, D - (P - H))` when `P >= G`. It can
  enforce nonincreasing high projected debt (`G - H >= 512 KiB`), but can
  concentrate millions of owners in one stop. Keep that control, unrestricted
  loans and a one-step cap distinct. The numbers above are trial parameters.

#### Frozen page order is a separate experiment

[Reclaim](../../../../crates/kagari-runtime/src/heap/collection/sweep.rs)
takes the individual prefix first, then [classes](../../../../crates/kagari-runtime/src/heap/page.rs)
in order. Compare reserving one page per 2,048-owner slice when available,
returning unused capacity to the other kind. Do not increase total owners.
Rotate the starting class across nonempty frozen prefixes in a separate arm;
reset that cursor at freeze, drain or teardown. A first page need not have
a hole in the requested class. Count class wait, useful holes, attachments,
empty detachments, dead block delay and exact examined-byte credit. Preserve
the active word, recent dirty cards, promoted suffix and frozen charge.
Reject an unconditional share: changing bytes per slice changes wakeups too.

### Hard pressure and failure

[Recovery](../../../../crates/kagari-runtime/src/heap/collection.rs) owns one
rooted admission attempt. Keep the old and replacement backing live together
until successful handoff. Check quarantine and known oversize distinctly;
`e > limit` alone cannot fit and is **not** a Full test. Do not bypass an
owed fresh trace at a liveness decision. Recheck exact remaining space after
each committed transaction and at allocation, without reevaluating inputs.

| Boundary | Trial against W6 | Required fallback |
| --- | --- | --- |
| Sweep | W6 drains. Try one owner, then chunks of at most 2,048, checking fit after each. Stop early only on physical fit. | Every retry consumes a nonempty prefix or exits. If still short, finish committed sweep. Stress must trace current roots even on exact drain fit. |
| Idle | Keep at most one Minor if `e <= limit - baseline` and neither growth nor volume is due **assuming all young survive**. | No second speculative Minor. With retained 32, baseline 46 and live 48 MiB, growth is already due even if the next Minor could free 2 MiB. |
| Mark | If fit beside baseline is possible, trial one interleaved Minor before discarding the walk. Set a cycle-local “shortcut used” bit; clear only after real old progress, not on queue growth, Minor or reopen. | Without new progress, or still short, abandon tentative discovery and use fresh Full. Reset the bit with the cycle. |
| Lost record, explicit Full | No shortcuts. Drain committed Sweep, discard tentative Mark, trace both generations from current roots. | Full storage commit clears `full_required`, not successful return. No intermediary Minor before an explicit weak callback. Never reject a potentially satisfiable request on partial liveness. |

While still active after an early shortcut publish `W = L_after`, `P = D`
without normal credit. Example: at a 40 MiB limit, freeing 32 KiB admits a
32 KiB request, not the next claim. An overdue young interval stays due.
In Idle clear the cycle balance and recompute the young wake. Never expose
an intermediate ceiling to a helper or resurrect it after failure.

[H5 controls](../../../performance/architecture/memory.md#h5-admission-cliffs)
are calls to existing primitives, **not** implemented shortcuts. With 65,536
of 65,537 positions visited, one dead 16 B young leaf and a 32 B request,
Minor fit at 525,400 B while preserving Mark. Full reread all positions.
Keep the last edge to 718. One byte less with both roots live must fail;
drop one old root and fresh Full succeeds at 525,384 B. In Sweep one dead
520 B owner fit instead of draining 8,192. The other 8,191 remain due.
Test repeated exact fits, no deaths, one byte short and explicit drain.

**Failure boundaries.** Respect [MarkCycle](../../../architecture/gc.md#failure-boundaries).
Failed Mark/Remark abandons tentative work and resets its balance, not prior
Minor commits or unconsumed writes. Failed young preparation in Sweep keeps
frozen marks, charges and pending debt. On interrupted service publish no
speculative credit; rebase surviving active debt on committed charge before
retry. **Before Full commit**, failed tracing, retirement reservation or weak
callback unwind preserves any `full_required` latch and prior reclamation.
Propagate the failure, not exhaustion. Reserve retirement before the callback;
[`run_stop`](../../../../crates/kagari-runtime/src/heap/collection.rs#L429-L496)
disarms rollback before detachment. Finish mandatory cleanup exactly once.

**After [Full storage commit](../../../../crates/kagari-runtime/src/heap/collection/sweep.rs#L16-L37)**,
[`drops.finish()`](../../../../crates/kagari-runtime/src/heap/weak.rs#L147-L167)
can propagate a release panic after draining. Keep the latch cleared, logs
consumed, committed charge, baselines and phase intact (including frozen
Sweep after Finish). Never restore old debt or repeat detachment. Native
panic still requires cleanup and quarantine. Test the same latched Full with
precommit reservation failure vs postcommit release unwind, checking the
latch, surviving edges, exact charge and once-only drops separately.

### Keep independent policy changes out of the pacing score

- **M1, finite strings:** [0–504 B](../../../performance/architecture/memory.md#what-the-stress-and-lifetime-probes-actually-exercised)
  admitted 28 page lengths with a limit vs 505 without. A 9 B string fits
  exactly at 20 B, not a rounded 32 B slot. At 128 MiB, 9 vs 8 B produced
  [33,552 vs 144 sweeps](../../../performance/architecture/memory.md#host-strings-at-the-same-rotating-root-count)
  with zero measured debt. The wake loan cannot explain this. Test pooling
  only with exact layouts, actual backing and overhead counted separately,
  failed fill rollback, zero partial charge and unchanged admission. Check
  63/64 references (512/528 B including card and padding) independently.
- **H3, adoption:** [309 unique edits](../../../performance/architecture/memory.md#holding-managed-bytes-steady-across-309-edits)
  with 150 MiB retained reached first Full at edit 153, peak 153 MiB leaves.
  A 2 MiB interval moved it to edit 3 but changed two Fulls to 154. Compare
  the current trigger, a fixed 16 MiB actor growth budget (trial only) and
  pruning expired weak table entries alone. At `adopt_captured` check before
  replacing the still-live prior view. Count new table and distinct leaf bytes.
  [LoadedLiterals](../../../../crates/kagari-runtime/src/heap/strings.rs)
  must not free a leaf merely because its table expired: an old clean holder
  can still read it. Reset growth only after whole-heap pruning. Retain old
  readers, alternate two texts, then release; measure scans and adoption wall
  across actors. Reject unconditional extra Fulls or charging literals to `L`.
- **H6, scratch:** [131,072 all-live entries](../../../performance/architecture/memory.md#h6-retirement-scratch-and-failure-controls)
  reserved 3/5 MiB for untagged closures/Futures but only 96 B for one tag.
  Exact counting cost ~0.7 ms even when all died and saved nothing. Keep
  upper reservation unless real allocation pressure justifies a precommit
  exact retry. Test mixed keys, callback panic and actual high water, not
  capacity as RSS. No fallible reserve after irreversible work.

## Remaining steps and acceptance

### Accounting controls

Run `uv run python benchmarks/tools/architecture_models.py 09`.
[`gc_pacing.rs`](../../../../benchmarks/tools/gc_pacing.rs) tests arithmetic,
not JIT dispatch, liveness, young cost or latency. `NoGuard` is the split
ledger with ordinary slice counts; `Split` is the **extending** guard.
`progress_window` tests withholding instead. Keep all three distinguishable.

**Finite Sweep.** Model 4,190,210 equal 20 B blocks then 3,346 pages, no
reclamation, no young constraint. Start after burst preflight. Observe 4,096
16 B charges, then continue identical requests until the original prefix
empties within the 96 × 16,384 follow-up. Count the request whose preflight
finishes it, not a forced drain. Every arm must exhaust identical owners and
examined bytes. This simplifies B's actual owner mix and later young work.

| 8,320 KiB excess | First polls | Blocks / pages examined by 4,096 | Unpaid B | Drain request | Total polls to drain |
| --- | ---: | ---: | ---: | ---: | ---: |
| W6 | 236 | 1,718,272 / 0 | 0 | 792,130 | 1,445 |
| Positive window | 9 | 198,656 / 0 | 7,591,936 | 792,367 | 1,333 |
| W6 + page share | 214 | 1,561,861 / 763 | 0 | 907,082 | 1,499 |
| Window + share | 9 | 196,512 / 96 | 7,504,352 | 907,218 | 1,409 |

The block-first W6 prefix also matches B at 640 KiB (71 polls, 145,408
blocks); the window takes 13 and leaves 587,776 B. Withholding agrees with
unrestricted lending on both single shocks. Page share visits a page on
request one but finishes later in **every** pairing. This says nothing about
useful holes. Stop after the first action too: an idle actor can keep the
whole unpaid suffix indefinitely. Neither fewer polls nor eventual equality
alone is a pass.

**Negative controls.** Keep the 16 B homogeneous crossing (11 steps, dead
burst: W6 296 polls vs extending split 17 with 320 KiB left), partial last
step, maximum debt, early preflight, failed fill and signed-balance oracle.
Two 8 MiB commits over 8,388,608 frozen 16 B owners distinguish the second
poll: extending guard takes 2,097,152 owners; withholding takes 45,056 and
carries 16,112 KiB with zero window. The next tiny preflight restores a loan
after progress. This is **not** a bound on a third shock. With 320 repeated
8 MiB replacements and an 80-step old walk, a one-step cap peaks at 1,640
MiB with two finishes vs 200 MiB and 24 for W6 and extending split. Retain
81 steps too. Do not substitute these numbers for [B's real buffer](../../../performance/architecture/memory.md#pressure-replacements-old-writes-and-dropped-roots).

### Runtime gates

1. Require 09's P0 proof first. Replay [burst, closure and failed Remark](../../../../crates/kagari-runtime/src/heap/collection/tests.rs),
   [moving boundaries, unlogged store and drain-fit stress](../../../../crates/kagari-runtime/src/heap/collection/tests/sweep.rs),
   [quota, rollback and retirement](../../../../crates/kagari-runtime/src/heap/tests/generations.rs).
   Inject failures before and after each commit. Check exact roots, weak keys,
   charges, phase, cursor, latch, finalizer counts and next reservation.
2. [Replay B](../../../../benchmarks/architecture.md#b--w6-memory-pressure-and-pauses)
   before comparing alternatives. Match phase, debt, route, initialized bytes,
   identities and releases. Cross Mark, crossing and Sweep; no/640/8,320 KiB,
   repeated and 64 MiB excess; 8/9 B, live/dead, dense/sparse and no leases.
   Check first action, 96/192 follow-ups, same completed cycles, a no-more-work
   branch, explicit drain and refill. Report remaining charge and frozen work,
   physical peaks, new pages, misses, debt and emergencies at each boundary.
3. Separate ordinary wall from diagnostic whole polls and frame sums. Include
   publication, renewal, cards, Minor, Remark, Drain, Finish, Native traces,
   finalizers and release. Report maxima and missing counters. The 151 MiB
   sizing probe stopped when one Full-bearing pause took 98.15% of GC time;
   that is not a percentile or zero debt. Preserve W6's matched G3/G6 gates,
   including Minor/Major P99 <2/3 ms, frame GC P99.9 <2 ms and <8% throughput
   overhead on the ordinary comparison. Require repeatable first-action gains
   without worse full-cycle tails, sustained backlog, quota or idle regressions.
   Rebaseline after changes to root traversal, layouts, survival, wake sites,
   class order or lowering; otherwise retain W6.
