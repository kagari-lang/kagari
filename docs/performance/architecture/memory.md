# B · Managed memory, W6 service and pressure

## Conditions and decision rules

- Revision `5400d80c9017b1615a23a5a8eb33ec5c94f1a0fa`, clean checkout. Apple M1 Max, 8 performance
  and 2 efficiency cores, 32 GiB, arm64 macOS 26.6.2. AC, automatic power, unpinned. Local desktop
  applications remained open. No simultaneous study, build, profiler or second worker during a
  timing series.
- Rust and Cargo 1.100.0, Cranelift 0.139.1, uv 0.12.19 and Python 3.14.7. Locked workspace
  Release with fat LTO, default jobs, one sequential benchmark process at a time. Models 08, 09
  and 14 passed 35 tests. These are independent layout, reservation, pacing and collection-storage
  examples. They do not execute W6.
- Ordinary worker was frozen before rebuilding and freezing the timer. Default benchmark features
  with source, JIT, Std and vendored Lua, checked arithmetic. The ordinary worker reused the
  existing Release build and matched A's ordinary binary. The second added only `gc-stats`. The
  generic metadata features field does not identify that additional feature. Use the per-worker
  SHA-256 and build command. Isolate the clock source by process. No mixed-worker `--compare`.
  Each non-arena driver invocation prepares a new KBC in a separate process. The arena uses a
  fresh saved source. File caches were warm or uncontrolled.
- [Driver](../../../benchmarks/tools/gc_frames.py) ·
  [Rust workload and oracles](../../../benchmarks/src/gc.rs). Each JIT configuration starts with a
  separate observed three-frame probe after one warmup. Require zero interpreter and AOT entries,
  positive JIT counts for each actor and matching per-run JIT lower bounds. The Host root path
  requires zero Script entries. Verify the saved source or artifact digest, frame ordering, every
  checksum, paired output identity, all recorded transaction fields used by the driver, phase
  durations, grouped stop accounting and the pooled and per-run distributions. For arena, a second
  score oracle groups identical initial energy histories by multiplicity.
- Ordinary CSV measures whole action latency including GC. In the instrumented build the report
  uses `GC_POLL` once per rooted stop, plus an explicit Full and any preceding drain as one pause
  when issued outside a poll. `gc_frame` sums all such pauses per measured frame, including zeros.
  Each non-Minor transaction places its whole stop in the major-pause category. JIT publication
  before the poll and bank renewal after it sit outside the poll duration. Logging perturbs timer
  CSV elapsed time, which is excluded from throughput comparisons. A timer transaction and a whole
  poll are different units.
- Unavailable fields remain missing. Upper tails use nearest rank with at least 20 observations
  above the rank, so P95 requires 400 values, P99 2,000 and P99.9 20,000. Distinguish the four-run
  pooled distribution from individual maxima. Neither a maximum nor a sizing run is a percentile
  guarantee. The pressure escalation rule was set before the first pressure measurement. Stop if
  admission fails or if Full occupies at least half of the measured stops or their summed
  duration.

## Result

**Survival and the shape of reclamation explain the largest changes in this study.** A bigger
resident graph makes the old walk visible. Keeping new nodes alive across young collections costs
much more in this graph. With millions of individual strings, allocating the same number of
escaping leaves immediately after a burst can move hundreds of sweep stops into one call. When
allocation stops altogether the actor can retain dead charge. These are different regimes. A
single allocation-throughput target misses three of them.

[Percentiles, maxima, phases and counters](tails.md). The 26 paired labels include smoke,
sensitivity and pressure rows, 6,982,076 measured frames per worker overall. No combined score
across these labels. Diagnostic probes and census data are further separate. All paired CSV
checksum streams and matched inputs agreed.

### Fixed-churn graphs

Each long configuration has four fresh processes per worker, 2,048 warmups then 310,000 measured
actions apiece. That is 1,240,000 measured per cell per worker. Each action creates 16,384
escaping 16-byte nodes, a 256 KiB charge. Both worker digests stayed fixed. The two 128-frame 150
MiB smoke runs had 16 warmups and are excluded from this comparison. A short 8 MiB interpolation,
two large-ring pilots and a 200 MiB sizing run informed escalation. No pressure extension is mixed
in. The 8 MiB interpolation uses four processes with 25,000 measurements after 256 warmups. The
larger controls reverse worker order for the 150 MiB wide-ring row. All means below are pooled,
with the range of separate process means. Units are µs unless specified.

| Resident MiB, ring | Ordinary mean [range] | Frames/s | Ordinary P99.9 | Max | Timer GC mean | GC P99.9 | GC max | Stops | Whole-stop P99.9 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 0, 1,024 | 44.196 [44.129, 44.285] | 22,627 | 69.250 | 380.500 | 1.202 | 22.125 | 178.708 | 155,000 | 25.917 |
| 8, 1,024 | 49.956 [49.718, 50.195] | 20,018 | 178.750 | 281.458 | 7.407 | 134.542 | 162.167 | 16,788 | — |
| 150, 1,024 | 51.085 [50.824, 51.744] | 19,575 | 188.250 | 387.166 | 8.013 | 144.374 | 469.791 | 217,648 | 154.709 |
| 200, 1,024 | 51.408 [51.378, 51.429] | 19,452 | 191.166 | 550.625 | 8.071 | 144.791 | 250.917 | 217,312 | 211.376 |
| 0, 524,288 | 121.117 [120.944, 121.324] | 8,257 | 1,479.250 | 2,103.833 | 72.353 | 1,471.667 | 1,934.624 | 245,400 | 1,520.292 |
| 150, 524,288 | 147.226 [147.116, 147.343] | 6,792 | 1,625.709 | 2,102.792 | 95.138 | 1,565.541 | 2,099.915 | 434,640 | 1,587.667 |

- All six rows have zero fresh Full transactions and zero measured incoming pace debt. Incremental
  Major **finishes** are real collections too. Over the same small-ring horizon, 150 and 200 MiB
  completed 488 and 364 respectively, with 64,904 and 64,556 Mark transactions. The larger live
  set increases setup and backing, while trigger volume scales with retained charge. Linear
  extrapolation from 0 to 150 MiB overpredicts the 200 MiB mean. The maxima do not order
  monotonically.
- On ordinary workers median installation was 5.18–5.22 ms for the long graph runs, including
  actor construction from a separately prepared KBC. Setup at 0/150/200 MiB small ring was
  0.035/79.240/108.841 ms. Their first post-warmup medians were 50.146/41.771/43.292 µs. These are
  not first invocation latencies. Preparation, setup and warmup are excluded from the stated
  throughput. A separate fresh load and first-call study is in [A](native.md).
- The small-ring 0 → 150 MiB shift was +6.890 µs in the ordinary action and +6.811 µs in timer GC.
  For 150 MiB small → large ring those shifts were +96.141 and +87.125 µs. This agreement in
  direction matters more than their difference. Separate builds, coupled work and different clock
  boundaries prevent an exact attribution by subtraction.
- The OS occasionally indexed files during the broader study, e.g. end of the wide 0 MiB block.
  The 150 MiB wide block started at roughly 95% system idle and ended near 90%. No user benchmark
  parallelism, pinning or claim of a dedicated bare-metal lab. Repeated moderate-size controls
  below check for gross drift. Treat extremes as observations.

### Different memory measures, MiB

| Resident and ring | Sampled peak just before stop | Last stop, after | Final pre-teardown | Sampled peak attached page bytes | Ordinary peak RSS | Timer peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 0, 1,024 | 2.133 | 0.117 | 0.125 | 2.184 | 26.422 | 26.625 |
| 150, 1,024 | 157.324 | 154.293 | 155.301 | 110.680 | 186.375 | 186.297 |
| 200, 1,024 | 209.122 | 206.857 | 206.948 | 146.910 | 239.656 | 239.688 |
| 0, 524,288 | 37.008 | 21.500 | 24.008 | 34.066 | 62.703 | 62.813 |
| 150, 524,288 | 337.848 | 234.598 | 238.106 | 292.641 | 376.953 | 376.891 |

Peak refers to the largest observed value, last and final to medians across processes. `GC_END` is
after validation. Charge includes committed but unreclaimed bytes and can change between samples.
A page sample includes slots and unused backing but excludes separately owned large blocks, root
slabs, compiled code and external literal storage. RSS is the whole worker's macOS high-water mark
with installation and buffers. One cannot infer a fragmentation ratio by dividing a page-only
observation by managed charge, nor a leak from RSS after a burst.

## Interpretation across workloads

### Surviving work costs more than the reservation alone

A focused count-only replay used the same KBCs, 2,048 warmups and 512 measured actions with the
separately hashed census executable. Its intrusive clocks do not enter the timing tables. Every
row produced 8,388,608 new objects, exactly 128 MiB. The survival fraction uses new survivors
divided by allocations since the previous collection over the sampled commits. Commits cross the
boundary of a measurement window, so these denominators can differ from objects allocated inside
the 512 actions.

| Resident MiB | Ring slots | Fresh survivors / allocations at commits | Old-parent slots | Dirty cards | Inline hits | Page attachments | MakeStruct helpers |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 0 | 1,024 | 65,536 / 8,388,608 | 73,728 | 1,024 | 8,248,088 | 4,840 | 4,968 |
| 150 | 1,024 | 65,536 / 8,388,608 | 5,521,408 | 1,024 | 8,234,487 | 265 | 587 |
| 0 | 524,288 | 8,290,304 / 8,290,304 | 10,913,536 | 129,564 | 8,219,303 | 33,817 | 34,004 |
| 150 | 524,288 | 8,372,224 / 8,372,224 | 15,451,520 | 130,838 | 8,219,097 | 33,824 | 34,209 |

Multiplying the live ring by 512 changes the age mix and increases reference-array storage,
dirty-card coverage and the working set. It is an application survival control with coupled
effects. The individual promotion cost is unidentified. More than 97% of allocations hit inline in
**all four** count windows. The small-ring resident graph went slower even with fewer page
attachments than zero resident. Refill counts or inline percentage alone cannot explain this.
Young pressure, old work and actual ownership release need separate measurements.

For comparison,
[Go 1.23.6 mark assistance](https://github.com/golang/go/blob/go1.23.6/src/runtime/mgcmark.go#L435-L459)
converts allocation debt to scan work and deliberately amortizes tiny interventions. Its
[sweep credit](https://github.com/golang/go/blob/go1.23.6/src/runtime/mgcsweep.go#L839-L893)
tracks page service with a separate basis.
[OpenJDK 17.0.7 G1](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/g1/g1Policy.cpp#L805-L850)
distinguishes pending and scanned cards from survival-dependent copy work. These are useful
examples of which work to count. Kagari has a stopped actor, nonmoving objects and no background
worker. Borrowing those systems' credit or relying on idle progress would change the premise.

### Pressure, replacements, old writes and dropped roots

- **Stop rule reached.** The same 150 MiB graph fit a per-actor 158,334,976-byte limit in one
  ordinary and one timed process with 16 warmups and 128 measured frames. Timer peak sampled
  charge reached 151 MiB. Of 66 pauses, 65 had only a Minor and one had Minor then fresh Full. The
  latter took 16.756209 of 17.071381 ms, **98.15%** of all measured pause time. One additional
  Full occurred in warmup. Frame GC maximum 16.763667 ms, ordinary action maximum 17.327709 ms.
  P95 and higher unavailable. No measured `GC_PACE` sample on this forced recovery route. Debt is
  missing. Extending it into a throughput study would violate the predeclared criterion.
- **Replacements.** `buffer` uses a 32 MiB graph, a 1,024-slot ring and a new 1,048,576-element
  u64 buffer per frame, retaining the old one over allocation. All 640 frames had a stop. Ordinary
  mean 624.694 µs. Timer GC mean 448.127, P95 1,357.249, max 1,399.582 µs. There were 240
  positive-debt polls and 160 still due at exit. Peak incoming 8,650,776 B, 12 steps, peak unpaid
  262,160 B. Measured 80 incremental finishes, zero fresh Full, 128.029 MiB pre-stop peak and
  96.029 MiB end. Extending from 160 to 320 replacements per actor doubled finishes to 160, with
  the same peaks and final charge. The late peak need not grow monotonically. The 09a synthetic
  80-step owner and its 200 MiB peak do not describe this workload. Sustained bounded progress
  here gives no evidence that a one-step cap would be safe.
- **Writes.** For `links`, the first 65,536 overwrites took 260.479 µs at the median and the
  following frames 83.458 µs. The separate counter replay recorded 65,536 remembered insertions
  then zero on the second overwrite, zero allocated objects. There were no measured collections.
  Empty stop data are unavailable, frame GC time zero. `writes` adds allocation through a one-slot
  ring before 16,384 old-parent updates at 150 MiB. Ordinary mean 126.588 µs, GC mean 37.345, GC
  P99.9 473.959 and maximum 507.667 µs. The parent log reached 131,072 slots. Repeated writes can
  get charged again after clearing. Do not subtract the `links` row with its different residency
  and batch size to assign a per-store cost.
- **Shape.** `fanout` retains distinct one-edge parents sharing a target. At nominal 150 MiB its
  ordinary mean was 65.096 µs and GC mean 23.332, P99.9 227.042, max 2,889.332 µs. The largest
  stop joined Mark and Minor. The small-ring graph at the same nominal size had far less per-frame
  service. Repeated peaks in the fanout run warrant splitting reference traversal, repeated visits
  and close work. Resident MiB alone underdetermines cost.
- **Idle.** In `drop1` a primed 150 MiB graph, ring and parents lose their roots before the first
  measured churn. The four single-action reconstructions had no measured GC and ended at 152.103
  MiB, after validation. With the same prefix and 6,000 frames in `drop` the median first frame
  was 51.313 µs, peak frame GC 1,713.417 µs and end 0.251 MiB. The actor can be idle with
  unreachable storage.
  [The allocation-driven contract](../../spec/execution.md#allocation-driven-collection) supplies
  no background deadline. It also does not require an unconditional foreground Full on every idle
  transition. To distinguish long-lived reachable owners from deferred work, compare an explicit
  Host idle collection at the same quiescent boundary with another hour of no allocation,
  retaining real closures and Futures.

### Host strings at the same rotating root count

All controls use 524,288 external roots with 65,536 replacements per frame, 190 frames × four
after zero warmups. Drop the oldest before creating the next and check all final strings. No
script entries, so no interpreter-to-JIT difference can explain this. Frame P99 is unavailable
with 760 samples. Time columns below are µs. Max whole stop and max frame can differ by several
times.

| Length, quota | Ordinary mean | GC mean | GC frame max | Stops | Whole max | Full | Peak charge MiB | Page peak MiB | Ordinary RSS MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 8, unlimited | 3,778.6 | 323.6 | 1,920.7 | 568 | 1,676.7 | 0 | 32.750 | 33.809 | 101.906 |
| 8, 128 MiB | 3,765.9 | 326.3 | 1,967.9 | 568 | 1,719.4 | 0 | 32.750 | 33.809 | 101.859 |
| 9, unlimited | 3,949.9 | 456.6 | 2,197.8 | 1,220 | 1,653.1 | 0 | 41.249 | 42.324 | 110.547 |
| 9, 128 MiB | 5,404.6 | 1,220.3 | 5,156.6 | 34,004 | 1,923.3 | 0 | 37.918 | 0.000 | 190.031 |
| 8, 20 MiB | 3,809.2 | 379.7 | 2,907.8 | 188 | 2,907.8 | 60 | 20.000 | 20.648 | 92.891 |

At 128 MiB neither length approached quota. Nine bytes switched the allocation path, with **33,552
Sweep transactions** against 144 for eight. Zero measured pace debt on both. The same string
length with unlimited admission sharply reduces stop count for nine, barely changing eight. That
interaction implicates the
[finite-limit class decision](../../../crates/kagari-runtime/src/heap/strings.rs) and a larger
owner population, beyond the extra byte of copying. More charge at a stop can coexist with less
RSS. The 20 MiB control triggers actual hard pressure, including 60 fresh Full stops taking
155.763 ms of 288.546 ms total pauses. A zero-debt observation applies only to the 128 pace
records. The other 60 stops have no pace record. An unbounded version also changes charge and
promotion timing. The evidence does not isolate allocator metadata from root processing time.

### Reload produced a second kind of tail

Each arena run schedules four actors serially over 1,024 players each. A saved closure captures 7
and calls the current `power()`. Every 2,000 measured frames from frame 2,000 the return value
toggles between 7 and 19. The published edit occurs outside the action clock. Every actor's
per-frame answer and the whole independent trajectory agreed. Source compilation and binding took
45.882 ms median in the original ordinary reload series. Setup 0.083 ms. First measured frame
16.125 µs. [Arena workload](../../../benchmarks/suites/gc/arena.kgr)

| 25,000 after 512 × four | Wall mean µs | Wall P99.9 | Wall max | GC mean | GC P99.9 | GC max | Median publish / first edited action |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Unchanged | 16.845 | 81.167 | 183.083 | 0.462 | 74.500 | 349.793 | — |
| Reload | 17.625 | 233.916 | 264.750 | 0.460 | 72.253 | 205.125 | 421.688 / 253.542 |
| Unchanged, repeat | 16.874 | 80.584 | 174.875 | 0.467 | 83.209 | 200.877 | — |
| Reload, repeat | 17.626 | 237.125 | 269.500 | 0.497 | 92.001 | 419.334 | 434.188 / 256.251 |

The original before and after showed Spotlight using much of one core. The repeated block started
quieter but the exit snapshot showed OS activity. Writes means were 126.588 and 126.614 µs,
ordinary maxima **8,201.209 and 802.500**. A large maximum can be unstable. Fanout GC maxima were
2,889.332 and 2,898.417 µs. Keep both.

**Offsets matter.** In each ordinary reload block all 288 frames at offsets 0 through 5 of the 48
edits exceeded 150 µs. At offset +1 the original median was 233.083 µs, at +7 it was 17.083. No
timed-worker poll occurred in these six positions. All four actors of a separate fully observed
25,000-frame pass reported zero interpreted and zero AOT entries. A shortened automatic counter
pass emitted no active outer snapshots at the first four positions. That absence is a diagnostic
blind spot similar to A. It cannot establish what executed.

**Intervention.** An invocation-wide probe on the Release diagnostic libraries sampled 20
positions per edit from −2 to +17. At offset 0 of all 48 actor adoptions, allocation still totaled
1,024 objects and 16 KiB per actor. Runtime entries rose from one to two and helpers from a median
of zero to exactly **1,026**. One private entry remained in both. The first helper was
`CallNative`. At +7 the median was back to zero. Adding a separate function then changing only
that function left the median at zero. Changing `power` with the same extra function restored
1,026. The sibling itself was called to verify the edit. Full score trajectories matched their
respective reload or unchanged oracle and every entry remained native.

An independent size series used the dev diagnostic build, 12 adoptions at interval 64, four actors
each and identical player scores. At 1, 16, 128, 1,024 and 4,096 players the first edited tick
required exactly **N + 2** helper transfers per actor. With a
[separate mutable Hit per player](../../../benchmarks/tools/architecture_cases/arena_mutable.kgr)
and in-place damage updates it required exactly **two** for all five sizes. No collection commit
occurred in any of these first-edited observations. Some tiny configurations were still using two
Runtime entries even before the next edit. Recovery does not promise a fixed frame count.

An ordinary same-worker comparison with all commands and windows alternated four fresh runs per
workload after separate full observed passes. Median first edited action fell from 255.875 to
31.146 µs, medians just before publication 16.146 and 12.667 µs. The experiment changes object
identity, aliasing and store shape. Only the arena scores are equivalent. It would be invalid to
replace arbitrary escaping objects this way.

[The JIT gate](../../../crates/kagari-runtime/src/vm/jit.rs) requires a current eligible optimized
frame for active capacity. General native entry remains available.
[Selection and asynchronous repair](../../../crates/kagari-runtime/src/compact/jit/tier.rs) can
restore an optimized path. The data support a temporary loss of allocation specialization when the
called implementation changes. They do not identify the compiler worker's exact queue delay or
prove every extra helper opcode. Test independent lifetime of the local allocation fast path
through a validated general call. Preserve revocable ceiling, current inner dispatch, retained
closure, effect order and safepoint publication, then measure foreground publication and
subsequent 20 frames separately.

## What the stress and lifetime probes actually exercised

The Runtime regression selection passed all 39 with `gc-stress` available, including failed
Remark, failed drain, interleaved Minor, pressure retries, retirement failure and dirty-record
recovery. The component Watch test also passed. These cases check preservation at selected
boundaries. They do not establish how often generated paths offer a stress opportunity.

| [Review question](../../review/gc.md) | Integrated observation | Limits and next falsifier |
| --- | --- | --- |
| H1 projection after reserve | Six sequences each passed strict-provenance Stacked and Tree Borrows. Real reserve, nonempty tagged index, cold 512-byte miss to a 16-byte write. Initial projection, an extra final renewal and a zero-ceiling miss followed by rooted refresh were controls. | This is evidence against an unconditional conflict. It cannot prove the alias contract for every generated operation. Check mutations that actually relocate an index, unwinding and a native-target raw-access model separately. |
| H2 active stress | Under `Every(1)`, a 32-call warm page afforded **zero** opportunities on both optimized routes. VM and forced public JIT gave 32 each. [Counts](#interpreted-raw-writes-and-actual-generated-entries). | Confirmed coverage gap. All requested collections completed and all answers were correct. Test a stress-only zero ceiling in an implementation trial, including helper-return renewal, before treating ordinary JIT stress as exhaustive. |
| H3 literal-only adoption | Keeping all other work fixed, resident managed charge changed the literal growth trigger. Explicit Full pruned dead leaves and preserved the escaped leaf. Independent reconstruction. | Confirmed retention coupling with eventual cleanup. Compare an actor-level literal budget against pruning only the retired attachments with many actors and long-lived readers. Count the additional whole-heap scans. |
| M1 finite string classes | Actual 0–504 lengths, unlimited, exact fit and one byte short for each. All exact fits returned the right text, every deficit rejected before fill with zero charge. 28 lengths admitted a page with a limit, 505 without. | A 9-byte exact-fit request has a 20-byte object and cannot be billed as a 32-byte slot. Measure block pooling with distinct logical admission and physical backing counters. |

### Interpreted raw writes and actual generated entries

An ignored copy of the pinned checkout retains original Runtime bytes and adds test-only suffixes.
The actual `Execution` and [reservation callback](../../../crates/kagari-runtime/src/vm/jit.rs)
run, followed by the layout-derived raw mask, base, payload and charge operations of `take_bit`
and final collection. The tagged fixture uses one never-invoked same-image mock callable and
projects two rows. The [shared projection](../../../crates/kagari-runtime/src/heap/callables.rs)
reads the index in a different field from the written bitmap and charge. Miri did not diagnose a
conflicting access here. Nightly 2026-10-22, installed Linux x86_64 sysroot, default Stacked and
explicit Tree modes. Miri ignores optimization levels. A recursion-depth lint in Sema was emitted
on that nightly. The original suffix and original tests identify the first four cases.

[Integrated stress witness](../../../benchmarks/tools/architecture_cases/stress.rs). Real stripped
checked KBC on the arm64 host, locked dev profile with source, JIT, stress, GC and JIT
diagnostics. A 16-slot ring retains distinct objects or arrays. One publication per call, fixed
16-byte object or dynamic repeat of two or three references charged at 32 bytes. Three repeats per
combination including an independent intrusive counter route, 72 fresh processes, both shapes in
each. Commands assert physical entry tier, objects, charge, checksums, decisions, completions and
logged polls. The first preparation omitted the Core comparison import and failed before export.
The corrected fixture supplied every scored observation in this control.

| Shape, 1,024 calls | VM and public-only JIT, each | Normal JIT | Normal JIT, inline hits / helper transfers |
| --- | ---: | ---: | ---: |
| Fixed, no schedule | — | — | 1,004 / 4 |
| Dynamic, no schedule | — | — | 0 / 8 |
| Fixed, every opportunity | 1,024 / 1,024 | 4 / 4 | 1,002 / 4 |
| Dynamic, every opportunity | 1,024 / 1,024 | 13 / 13 | 0 / 13 |
| Fixed, seed 42 | 1,024 / 240 | 4 / 0 | 1,004 / 4 |
| Dynamic, seed 42 | 1,024 / 240 | 5 / 1 | 0 / 5 |

The middle columns are opportunities / completed requests. Multiple transactions can belong to one
poll. The short 32-call run has 32 fixed inline hits or zero dynamic inline hits and zero rooted
helper transfers in either case. This separates direct bitmap hits from a second noncollecting
path. [The ceiling](../../../crates/kagari-runtime/src/heap.rs) revokes for lost write information
and quarantine. The normal
[inline path](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs) and
[dynamic repeat](../../../crates/kagari-runtime/src/vm/jit.rs) can consume it without asking the
stress scheduler. Public-only entry changes more than this ceiling. The gap concerns the strength
of an opt-in test mode. No ordinary missing store, root or failed result follows from these
counts.

### Holding managed bytes steady across 309 edits

Test-profile mirror, the original Runtime modules plus test-only code compiled against the locked
A route artifacts with GC stress available but inactive, GC statistics and JIT diagnostics. These
are state counts. Keep one four-byte escaped literal and a single externally rooted baseline
string, pre-sweep, then replace the body with a unique 1 MiB literal per publication and read it.
Exact managed limits equal the live baseline. No managed charge changes until release. Under the
interval control the harness asks the same idle Full collector to run **before** adoption after 2
MiB of growth, without altering the implementation.

| Baseline and pattern | First sweep at edit | Fulls during 309 adoptions | Peak weak table entries / leased leaves | Peak leaf block MiB |
| --- | ---: | ---: | ---: | ---: |
| 0, unique | 3 | 154 | 3 / 4 | 3.000 |
| 8 MiB, unique | 11 | 30 | 11 / 12 | 11.000 |
| 150 MiB, unique | 153 | 2 | 153 / 154 | 153.001 |
| 8 or 150 MiB, interval, each | 3 | 154 | 3 / 4 | 3.000 |
| 150 MiB, alternate two texts | — | 0 | 310 / 3 | 2.000 |

[Loaded literals](../../../crates/kagari-runtime/src/heap/strings.rs) start their growth counter
at zero after Full. The [adoption check](../../../crates/kagari-runtime/src/vm.rs) compares it
against an absolute young threshold and still owns the prior view at the check. At 150 MiB this
gave a threshold of 152 MiB. One table still had a live owner after each read. The two-text
control grew weak table entries while reusing the actual text. Each explicit pre-release Full left
two leaves. Dropping the escaped root and baseline and collecting left one current leaf and zero
managed charge. Block sizes exclude Arc keys, maps, other image memory and allocator overhead.
Treating the whole sum as a leak or making all actors trace 77 times more often would both
overstate the diagnosis. The first two exploratory harness attempts used a zero limit for an 8 MiB
baseline and an unsupported Rust formatting width, respectively. Both failed before the series,
then were corrected and rechecked.

### H4 and M2 under real post-burst work

A direct test of [09a](../../plans/proposals/architecture/collection-pacing.md) must first
reproduce the relevant heap. These are separate work counts on locked Release SDK artifacts with
JIT and GC diagnostics. They reuse W6's checked pressure KBC. These logs have extra counters and
must stay out of latency comparisons.

1. Locate a stable cycle in the actual `GC` stream, advance a fresh actor by the same number of
   16,384-node churns, then inject one replacement. Recheck the actual next phase and **measured**
   debt. Allocation count alone misses the first access to the Buffer static. A preflight while
   sweeping 20-byte blocks grants 10 KiB, compared with up to 256 KiB for pages. The first
   unadjusted probes gave 907,264 and 8,771,584 bytes of debt. The final ones size the replacement
   to hit 655,360 or 8,519,680 bytes at the first small allocation.
2. Run 4,096 one-node calls. Each charges 16 bytes and writes an escaping ring slot. Distinguish
   `JIT_INLINE`, noncollecting reservations, misses, actual `MakeStruct` helper entries and
   collection-bearing polls. Require full JIT selection, graph and ring integrity, every Host
   string correct and a separate check of both endpoints of the retained buffer. Repeat the dense
   sweep in one 4,096-node call to remove inter-call decisions. Follow with 96 or 192 larger
   churns to distinguish immediate work from unfinished sweep.
3. Start small and grow the external prefix through 524,288, 1,048,576, 2,097,152 and 4,194,304
   roots under 1 GiB quota. A 16 MiB graph remains. Eight-byte strings occupy 16-byte page slots.
   Nine-byte strings are 20-byte individual blocks. Equal root counts, different managed charge,
   different cycle boundaries. These controls align phase and debt, without assuming the same
   bytes per root. Each row below is a deterministic count observation. The first 150 MiB graph
   without external roots is a different resident mix.

| Owner mix and first phase | Incoming KiB | Stops / longest consecutive | Inline hits / MakeStruct helpers / reservation misses | Sweep blocks / pages in 4,096 charges |
| --- | ---: | ---: | ---: | ---: |
| 150 MiB graph, Mark | 8,320 | 3 / 3 | 4,012 / 3 / 0 | 0 / 0 |
| Same, Mark to Finish and Sweep | 8,320 | 3 / 3 | 4,011 / 19 / 16 | 3 / 26,621 |
| Same, Sweep | 8,320 | 2 / 2 | 4,010 / 2 / 0 | 0 / 24,173 |
| 4,194,304 page strings, Sweep | 640 | 3 / 3 | 4,010 / 19 / 16 | 0 / 6,144 |
| Same | 8,320 | 1 / 1 | 4,016 / 1 / 0 | 0 / 16,616 |
| 4,194,304 individual strings, Sweep without injection | — | 0 / 0 | 4,013 / 17 / 17 | 0 / 0 |
| Same, Mark | 8,320 | 3 / 3 | 4,024 / 3 / 0 | 0 / 0 |
| Same, crossing | 8,320 | 197 / 190 | 3,819 / 213 / 18 | 999,424 / 0 |
| Same, Sweep | 640 | 71 / 65 | 3,944 / 87 / 18 | 145,408 / 0 |
| Same, Sweep | 8,320 | 236 / 230 | 3,783 / 251 / 20 | 1,718,272 / 0 |
| Same, two successive replacements | 16,264 | 285 / 279 | 3,736 / 300 / 22 | 3,344,384 / 0 |
| Same, Sweep | 65,536 | 29 / 29 | 3,983 / 42 / 13 | 4,190,210 / 3,346 |

The 8,320 KiB sweep starts with eleven slices. The
[controller](../../../crates/kagari-runtime/src/heap/collection.rs) offers 8,126,464 bytes of
credit before the sweep cap. Twenty-byte blocks give only `22,528 × 20 / 4 = 112,640`. After this
poll the threshold trails charge by 8,407,040 bytes. For 229 polls the new threshold was already
due at exit. The next 16-byte commit keeps the debt alive. Inside a **single** call the same 236
stops, 3,783 hits, 251 helpers, 20 misses and 1,718,272 blocks occurred. A failed noncollecting
reservation alone is a poor stop proxy. Without a burst, 17 misses and 17 helpers produced zero
stops.

[Block-first sweep](../../../crates/kagari-runtime/src/heap/collection/sweep.rs) explains why 16
pages were attached during the small tail while zero frozen pages were examined. The shock makes
the actor pay now. In the following 96 churns it swept 2,471,938 more blocks and 3,346 pages
rather than the no-burst control's 4,192,258 blocks and the same 3,346 pages. Adding the 2,048
blocks of burst preflight accounts for the difference. The observed zero charge recovery during
all 236 sweep transactions reflects live roots. With half a million roots, the same 8,320 KiB
excess took only 27 stops and reached the pages. The 64 MiB excess began with 86 steps and 176,128
blocks, yet the sweep finished after 29 consecutive stops. Fewer stops need not mean less work or
better latency.

The crossing poll on the 150 MiB graph read 508,928 old edge slots, performed Remark and Finish
and then swept 22,528 owners. On the many-root crossing it read 458,759 root positions including
seven at Remark and swept 22,528 blocks. The large leaf and graph storage among these blocks
raised the first credit to 3,710,969 bytes. This is direct evidence of both budgets in one poll.
The synthetic 16-byte-owner counts in 09a cannot be transplanted to actual 20-byte blocks. The
result supports experimenting with separate service accounting and a positive wake window. It does
not validate any particular loan, guard or bound. An equal-work comparison needs surviving bytes,
completion, limits and idle debt alongside latency.

#### Does this work change latency or total service?

The [additional timing table](burst.md) uses the same W6 pressure KBC and locked Release SDK
libraries in two separately linked workers. One has ordinary features, the other adds only
`gc-stats`. Each of the seven shapes passed an observed route check per worker, then four fresh
processes per worker ran without backend observation. Every trial checked JIT entry growth, final
graph and aliases, all external roots and the replacement when present. The join requires the same
poll counts and block/page work as the intrusive replay. The timed action groups all 4,096 charges
in one call. The subsequent 96 × 16,384 charges are also timed in the same actor, with 192 calls
instead for early Mark. Full process preparation, previous prefix work and buffer replacement are
outside these two sums. The same 9-byte sweep prefix has the following medians.

| Excess | First ordinary ms | Next 96 ordinary ms | Median summed wall ms | First GC ms | Largest first poll ms | Subsequent GC ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| No replacement | 0.021 | 20.445 | 20.467 | 0.000 | — | 18.518 |
| 640 KiB | 0.572 | 19.840 | 20.416 | 0.675 | 0.013 | 18.507 |
| 8,320 KiB | 6.439 | 14.472 | 20.910 | 7.041 | 0.085 | 10.924 |

At 8,320 KiB the replacement itself cost another 1.643 ms. The comparable 8-byte page-string sweep
paid 0.570 ms in the first call and 5.095 ms over the same horizon. Meanwhile, a nine-byte
**crossing** had 197 polls, 4.872 ms first-call wall and a 1.111 ms largest first poll. Early Mark
had just three polls but a 1.462 ms largest poll. The frame and maximum poll can move in different
directions. Separate timer medians may exceed ordinary wall. Never subtract one build from the
other.

This is a strong shift in when sweep work is paid. With live individual roots an early burst moved
a large portion from later calls into the single post-burst action. The data give weak evidence
for a large increase in **total** wall over the observed follow-up horizon, and none for a
particular alternative policy. These four runs do not qualify tail percentiles. Test an
alternative on the same committed work, with a finite queue of frozen owners and the same pressure
recovery, measuring first action, complete-cycle wall and both idle and peak memory.

### H5 admission cliffs

The paired controls call the existing primitives directly in an idle, rooted Runtime test. No
replacement recovery policy was installed.

- In late Mark, Start had traversed 65,536 of 65,537 reference positions. The final edge, still
  unmarked, led to value 718. Old charge was 525,368 bytes. One 16-byte dead young leaf left a
  32-byte request 16 bytes short. With the limit set to old plus 32, stock recovery abandoned the
  tentative walk and read all 65,537 edges in Full. A single test-invoked Minor reclaimed that
  young leaf, admitted exactly the same charge of 525,400 bytes and kept the Mark active. Both
  preserved the last value.
- Set the same limit one byte lower. With both old roots live, Full led to `LimitExceeded` and no
  partial charge. Now drop one 16-byte old root. The same request succeeded after Full, ending at
  525,384 bytes. The nominal limit alone cannot prove failure. Never use an incomplete mark or a
  failed young fit as an exhaustion oracle.
- Freeze 8,192 dead individual blocks of 520 bytes each at their exact 4,259,840-byte limit. Stock
  `DrainSweep` visited all 8,192 before a single 520-byte allocation. In the control one committed
  sweep owner sufficed. The latter still had 8,191 frozen owners and a later explicit collection
  paid for every one of them. The fresh value survived both schedules. This measures a placement
  choice, without claiming a reduction in lifetime work.

The case for a progress-guarded first Minor or bounded sweep retry is about avoiding a repeated
old walk or moving bulk work away from one request.
[Recovery](../../../crates/kagari-runtime/src/heap/collection.rs) must still honor the
full-required latch, stress tracing and explicit weak callback, make forward progress, preserve
committed reclamation and retry from current roots. The rollback and unlogged-store tests exercise
those failure boundaries individually. No trial here makes the alternative safe under every
combination.

### H6 retirement scratch and failure controls

For each size and kind, full survival, half survival and no survival were tested with a synthetic,
never-executed zero-capture lease in the real heap. The original collector's precommit callback
observes final marks. The test compares the production upper reservation with an exact dead-key
count plus a separate fallible reservation at that callback. It never replaces the collector's
retirement path. The intrusive pass matched actual `GC_DETAIL` detachments at 32,768 and 131,072
entries. On the first iteration for every shape an injected retirement allocation failure had to
precede the callback, keep all weak owners and preserve the original charge. The retry and final
release both succeeded.

| 131,072 objects | Upper reservation B | Exact B, all / half / none survive | Exact prepass with reserve, ms, all live | All dead |
| --- | ---: | ---: | ---: | ---: |
| Untagged generated closures | 3,145,728 | 0 / 1,572,864 / 3,145,728 | 0.712 | 0.711 |
| One shared tag | 96 | 0 / 0 / 96 | <0.001 | <0.001 |
| Cold script Futures | 5,242,880 | 0 / 2,621,440 / 5,242,880 | 0.765 | 0.765 |

The capacity columns describe vector elements reserved, excluding allocator metadata and existing
owners. There is no implication that untouched capacity became resident. Each object set's managed
charge was 2 MiB. Untagged selection elements were 24 bytes and awaitables 40. One binding for an
entire tagged group required only the allocator's four-element initial vector capacity. This
distinction is lost if one budgets by object count alone.

The timing control used default test features, five fresh heaps per cell, nine repetitions at each
point, median of per-heap medians, outside any other workload. Upper reservation alone was about
0.000125 ms for the large vectors after allocator reuse. Per-operation nanoseconds close to timer
resolution are not precise. The count-plus-reserve read real table keys and mark bits even when
zero bytes could be saved. It ran at a different point in collection, with warm repeated scans and
the original reservation still present. These figures exclude detachment, filling, release and
allocator pressure. They are **not** a predicted change in whole-pause duration. They challenge an
unconditional prepass. Test pressure-aware scratch only with a demonstrated memory failure, mixed
tagged and untagged tables, actual allocator high water and callback failure. No branch can defer
a fallible reserve until after irreversible detachment.

## What changes in real consumers?

[Supplement with all controls, source and counters](consumers.md). These additional trials use the
unchanged checked SDK and ordinary Release worker separately from the W6 series. They cover 448
timed processes, 284 separate route checks, 852 instrumented calls and 80 fresh quota cases. They
are excluded from frame counts and AWFY scores.

- **14, Std.** With capacity 24,576, 64 cycles inserting and removing the last key took 986.6 µs
  versus 7.09 µs with one other key retained. Both charged 2,048 bytes. The next insert after
  emptying resets every position. Clear also releases the whole row extent. An independent
  bulk-fill control at the same width took 0.191× the loop time. At eight positions it took 12.2×.
  Trial a size-sensitive implementation on real workloads before redesigning the index. Preserve
  cursor invalidation, admission and cancellation.
- **08, physical placement.** Actual scalar Product arrays saved 8 MiB of charge per 1,048,576
  elements at 16 B versus 24 B stride. Construction and large permuted reads were faster.
  Streaming and updating were roughly flat. At a 40 MiB quota, replacing 786,432 rows succeeded
  only for the shorter of the two Product strides. All 14 failed replacements across budgets and
  backends kept the previous aggregate. This is a consequence of overlapping lifetimes under the
  current charge contract.
- **08, transport.** Four-field Product reads over that length charged 48 MiB of temporary objects
  per warm pass in the VM. Three-field grouped reads charged zero. The JIT charged zero on both
  after initialization. A plain tuple spread the cost differently, with reference arrays and two
  new objects per updated row. The same source-level fields can stress different owners. Isolate
  transient materialization before changing the physical representation.

## What remains after a burst?

[Idle actors and a separate sparse-root workload](idle.md). In 39 state tests with 610 warmed
heaps plus 610 fresh peers, equal survivor bytes produced radically different page ownership. With
8 KiB of live strings per heap, 32 actors kept 384 KiB of backing after Full when packed, 64 MiB
with one string per page. Zero live bytes after Minor could still mean 62 MiB of empty pages ready
for same-actor reuse. After all roots and pages were gone, peaking at 126,976 simultaneous
registrations left 160 MiB of registration and release-vector capacity across 32 heaps. Rolling
releases avoided that peak. In six more tests one stale Rust reader per retired actor kept 64 MiB
of queue capacity in the 32-actor high-peak arm. Foreign IDs failed, the shared program expired,
and dropping all remaining handles off-thread released the queues. This is observed lifetime, not
an RSS leak diagnosis.

[Successful post-burst work and exact-limit failures](idle.md#does-a-vacant-slab-still-cost-work)
show a further cost. Keep one 16-byte string from a 4,194,304-root burst. On fresh Full, its
position moved a failed request from under one microsecond to 1.651 ms. In subsequent ordinary
graph churn even **first** position cost 55.32 µs per frame versus 43.67 after rolling drops.
Releasing the last lease before setup restored 43.52. At 126,976 entries the corresponding front
penalty was just 0.6%. The physical range controls incremental work. A Full can stop at the last
live entry. Both can report few emitted roots. Count occupied spans, historical range, charge and
last reader separately before tuning the pace.

## Decision and unresolved work

1. Correctness first. Resolve the H2 test-coverage contract for both optimized routes. Keep H1
   under validation. H3 measures deferred attachment cleanup, H4 and H5 measure reachable policy
   cliffs. None of these observations imply ordinary data corruption. In the separate
   [lifecycle study](lifecycle.md) cancellation and lost wake cleanup have actual failing
   assertions.
2. Keep the current [heap contract](../../plans/proposals/architecture/managed-memory.md),
   one-survival promotion and the dirty-edge protocol as controls. Test pacing and temporary loss
   of JIT specialization separately. A cheap reservation loop cannot remove a collector's
   obligation to retain a reachable graph or a runtime's obligation to respect changed
   dependencies. A slower allocation implementation after a safe call, the exact order of sweep
   service and the use of absolute managed charge for unrelated literals are policy choices.
3. For memory pressure, fix the workload before changing layout. Compare the same live identities,
   initialized tails, exact-limit behavior, finalizers, dirty cards and sweep completion. Include
   a low-survival counterexample, long idle period, leased backings and a destination with all
   dead weak rows. Model-only improvements in poll count or short reservation streams do not
   justify a second allocator or a blanket exact prepass.
4. Remaining work includes the guard/loan implementation and equal-completion test of 09a, very
   large Native finalizer cohorts, mixed Future tables at real allocation failure, broad malformed
   lowering and card-base tests, independent reachability-fault injection and unsupported-platform
   checks in the [GC review](../../review/gc.md). No production collector change or exhaustive
   stress qualification was part of this baseline.
