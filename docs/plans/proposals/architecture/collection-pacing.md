# 09a · Collection pacing and hard pressure

## Status and links

Discussion only at `abde5a652`. [Managed memory](managed-memory.md) ·
[H4–H6](../../../review/gc.md#h4-pacing-debt-can-disable-inline-allocation) ·
[W6](../../native-workloads.md#w6-generational-and-incremental-gc) ·
[Heap contract](../../../spec/runtime.md#collection-pressure-and-failure).
**Keep W6.** Separating debt from the wakeup breaks consecutive misses in
this model, but can defer reclamation or concentrate it in a later poll.

## Goal and non-goals

Test whether one burst must block every subsequent small reservation. Do not
change age, barriers, root publication, quota or the [allocation boundaries](../../../spec/execution.md#allocation-driven-collection).
No background progress, timer, new safepoint or latency guarantee. As in
[Go's sweep-before-reuse distinction](../../../architecture/gc.md#prior-art-and-scope),
work scheduled is not storage available. Here only the stopped actor collects.

## Key decisions and invariants

### Separate the three decisions

- **Admission:** `L = live_bytes` includes inline commits and frozen garbage.
  Check actual layout and peak growth against `limit - L`; exact fit is legal.
  Only [physical sweep](../../../../crates/kagari-runtime/src/heap/collection/sweep.rs)
  reopens frozen holes. Subtract freed bytes from `L`, baseline and Major
  retained together, preserving intervening young allocation and promotion.
- **Wakeup:** keep [young pressure and both Major triggers](../../../architecture/runtime.md#execution-policy-and-allocation-boundaries),
  including volume at zero survival. Poll on `L + estimate >= W` (saturating),
  even for a zero estimate. A pending request can fail. Do not bill it.
  The shared [reservation ceiling](../../../../crates/kagari-runtime/src/heap.rs)
  is `min(limit, W - 1)` with saturating subtraction; revoke on missing records
  or quarantine. Only rooted transitions refresh it. Test stress separately;
  no leaf may evade a required root trace or spend a stale allowance.
- **Service:** [W6](../../../../crates/kagari-runtime/src/heap/collection.rs) and split take
  `D = 0` on Idle entry **including Start**. In Mark/Sweep W6 takes
  `D = max(0, L - W)`. Set `n = 1 + floor(D / 768 KiB)` and grant
  `B(n) = 256 KiB + (n - 1) * 768 KiB`. It budgets `n * 49,152` old slots
  and, if sweeping, `n * 2,048` owners, even across Finish. Sweep caps the
  **whole** credit at examined bytes / 4, not bytes freed. Remaining active,
  it sets `W = min(young, L_after + credit - D)` with saturation. A negative
  balance puts the wakeup behind the mutator, not necessarily near quota.

### Split candidate

Keep one extra actor-local quantity `P`: projected debt **at** `W`, reset in
Idle. In Mark/Sweep snapshot `D = max(0, P + L - W)` before reclamation.
An early poll subtracts the unspent window. Use ordered differences and
saturating pacing arithmetic (including both evaluations of `B`); never
wrap admission. The model checks clipped balances against signed `i128`.

1. Keep `n` and `B`. In Mark count the [old walk](../../../../crates/kagari-runtime/src/heap/collection/trace.rs)
   including external positions and empty visits, not a second traversal.
   On crossing let `m` be steps consumed, rounding a partial step up. Sweep
   `max(1, n - m)` steps immediately. With `B(0) = 0`, grant `C = min(B(n),
   B(m) + examined / 4)` when sweeping, otherwise `B(n)`. A first sweep slice
   cannot cancel earned marking work or grant a second poll budget.
2. **Tuning hypotheses:** guard `G = 768 KiB`, loan `H = 8 KiB`, half-window
   floor. If prior `P >= G`, extend Sweep in 2,048-owner chunks until done
   or `C >= max(0, D - (P - H))`. High projected debt then cannot increase.
   Require `G - H >= 512 KiB` since `D - B(n)` can approach 512 KiB. A first
   shock can carry; the guard does **not** cap work.
3. While active set `A = 256 KiB`, capped by examined / 4 if sweeping. Clamp
   spare `S = max(0, C - D)` into `[min(H, A / 2), A]`. Limit this **relative**
   width `w` by `young.saturating_sub(L_after)` and room to represent debt.
   Publish `W = L_after + w`, `P = max(0, D - C) + max(0, w - S)` together.
   Overdue young work means `w = 0`, not unsigned subtraction from a past
   wake. With 17 unpaid and an 8 KiB loan, a 16-byte commit leaves 33 unpaid.

### Hard pressure and failure

- [W6](../../../../crates/kagari-runtime/src/heap/collection.rs) drains Sweep. Compare fit
  after each committed chunk. At `L = limit = 40 MiB`, baseline and retained
  32 MiB, young wake 34 MiB, freeing 32 KiB fits a 32 KiB request with work
  still frozen. Young remains overdue. Rebase active shortcuts with zero
  window and no normal credit: `W = L_after`, `P = D`. Preserve the next poll.
- Decide Minor eligibility **before** scripted survival. Require fit beside
  baseline. In Idle exclude Major growth or volume even at complete survival:
  retained 32, baseline 46, `L = limit = 48`, request 2 (MiB) hits growth;
  both skip Minor even if all 2 MiB young die. In Mark only split tries Minor;
  require strictly more completed old work since the last shortcut in this
  cycle or fall back to Full. The model uses a monotone cursor, not queue size.
- If still short, finish committed Sweep, abandon tentative Mark and trace
  both generations from **current** roots before rejecting a potentially
  satisfiable request. Never replay a committed allocation. `full_required`
  bypasses shortcuts even at exact fit; only successful Full clears it.
  Preserve stress traces and explicit Full's weak callback without prior Minor.

Keep [transaction boundaries](../../../architecture/gc.md#failure-boundaries):
reserve retirement before callback, detachment or reuse. Failed Mark/Remark
clears tentative discovery and cursors, not committed Minors or unconsumed
writes. Failed Minor in Sweep clears only young marks; keep frozen marks and
charges. Publish no speculative service on failure; rebuild pacing from the
last committed state. Failed Full retains the latch and earlier reclamation,
not a false exhaustion verdict. After detachment finish cleanup exactly once,
quarantine on Native panic and propagate release failures after draining.

## Remaining steps and acceptance

### Accounting controls

Run the standalone model (`gc_pacing.rs`):

```text
rustc --edition 2024 --test -D warnings benchmarks/tools/gc_pacing.rs -o target/gc_pacing_tests.exe
target/gc_pacing_tests.exe --nocapture --test-threads=1
```

**Synthetic counts, not W6 measurements.** After Full retain a 32 MiB owner
with 80 old steps and one 8 MiB leaf. Replace the leaf after each allocation.
Every next request triggers Minor; survival makes growth the first Major
trigger. Only leaves dropped before Start die this cycle. Sweep fits one
slice. No rediscovery, layout simulation, quota or end-of-run forced drain.

| Replacements | W6 and split: peak MiB / finishes | One-step cap: peak MiB / finishes | Cap peak poll debt MiB |
| ---: | ---: | ---: | ---: |
| 32 | 200 / 2 | 296 / 0 | 217 |
| 160 | 200 / 12 | 1,296 / 1 | 612.25 |
| 320 | 200 / 24 | 1,640 / 2 | 612.25 |

Both uncapped policies peak at 8.25 MiB incoming debt here. At **81** old
steps and 320 replacements their peaks/finishes become 224/21; the cap's
become 1,664/2. This one-step policy accumulates debt on these inputs, not
proof of unbounded growth or a result for other caps. These are not
[G6 measurements](../../../performance/native-workloads.md#limits-large-replacements-and-external-roots).

Inject one block past a paid wake, then 4,096 known 16-byte charges. Count
preflights due, not JIT hits or substeps. Model 4,194,304 frozen 16-byte
owners. A block dead before Remark is reclaimed young; a survivor joins
last and is swept **first**. A burst during Sweep stays outside the prefix.

| Entry / excess KiB | W6 polls / longest run | Split polls / longest run | Split final debt KiB |
| --- | ---: | ---: | ---: |
| Mark, 80 steps left / 8,320 | 3 / 3 | 3 / 1 | 0 |
| Crossing, 11 left, dead / 8,320 | 296 / 288 | 17 / 1 | 320 |
| Crossing, 11 left, survives / 8,320 | 269 / 261 | 16 / 1 | 328 |
| Sweep / 640 | 89 / 81 | 17 / 1 | 568 |
| Sweep / 8,320 | 296 / 288 | 9 / 1 | 7,600 |

W6 ends each tail at zero debt. In **the crossing poll** both rows examine
22,528 / 2,048 owners (W6 / split). **Cumulative** over the tail: 2,148,352 /
34,816 if dead; 1,599,488 / 32,768 if live. Fewer polls can mean less work
completed. Separately, 64 MiB debt and 86 steps left cost 4,227,072 slots
plus 176,128 / 2,048 tiny owners in one poll; 85 steps plus one slot rounds
up to 86 for credit. The model also exercises `u64::MAX` debt.

Two successive 8 MiB commits during Sweep, 8,388,608 frozen owners. **Second
poll** only; guard-off keeps split accounting. Reject the guard as a default
without whole-stop evidence.

| Owner | W6 and guard-off: owners / unpaid KiB | Guard on: owners / unpaid KiB |
| --- | ---: | ---: |
| 16 B | 45,056 / 16,112 | 2,097,152 / 8,096 |
| 8 B | 45,056 / 16,248 | 4,194,304 / 8,144 |

### Runtime gates

- Replay [burst and failed Remark](../../../../crates/kagari-runtime/src/heap/collection/tests.rs),
  [drain and missing record](../../../../crates/kagari-runtime/src/heap/collection/tests/sweep.rs)
  and [quota retries](../../../../crates/kagari-runtime/src/heap/tests/generations.rs).
  The model scripts fit, one byte short and failed Full, not reachability.
  Retain one-survival promotion: its K=2 counterexample loses a younger child
  when its parent promotes without an old-parent store. Recording that edge
  repairs only this example, not weak keys, leases or Major closure.
- Compare equal roots and completed cycles, including idle backlog, pages
  behind blocks, physical peaks, actual inline/helper counts and emergencies.
  Preserve W6 gates. Measure entire polls and frames including young/card
  walks, Native traces, Remark, forced Drain, Finish, finalizers and releases.
  Compare [retirement](../../../../crates/kagari-runtime/src/heap/weak.rs) upper bounds
  with exact dead counts including prepass cost, scratch and injected failures.
  Neither the model nor existing local W6 results close H4–H6.
