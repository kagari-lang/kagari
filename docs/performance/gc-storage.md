# GC storage comparisons

## Local controls

Windows 11 x64 10.0.26300, i9-12900K (24 logical CPUs), 64 GiB,
rustc 1.101.0 (4fe83d837, LLVM 23.1.8), locked workspace Release with
fat LTO and default Cargo parallelism. Ordinary kagari-bench features
unless noted. Serial fresh processes, warm files, no affinity, uncontrolled
background load. [AWFY pairs](../../benchmarks/tools/awfy_pair.py) use full
inputs, checked arithmetic, full-native JIT, four alternating process pairs,
three warmups and seven measured samples. Preparation, loading and JIT
compilation are outside warm times. Report process medians in ms and
median paired B/A with range. No inference from tiny changes within noise.

## Whole change against W6

Compare `f5a502993` with the Stage 2 Release build. The checked producers
emitted identical artifacts for all seven inputs. The final diagnostic
cleanup after building the worker does not affect successful x64 runs.

| Workload | W6 ms | Stage 2 ms | Paired change | B/A range |
| --- | ---: | ---: | ---: | ---: |
| Storage | 136.064 | 127.956 | −5.22% | 0.912–0.990 |
| Havlak | 139.117 | 134.938 | −5.23% | 0.891–1.029 |
| DeltaBlue | 27.736 | 24.390 | −12.01% | 0.876–0.896 |
| JSON | 102.472 | 45.651 | −55.21% | 0.440–0.460 |
| CD | 52.850 | 54.771 | +2.41% | 1.016–1.070 |
| Richards | 38.059 | 38.131 | +0.47% | 0.994–1.014 |
| List | 20.131 | 19.967 | −0.38% | 0.973–1.001 |

CD slowed in all four pairs. The Havlak and Richards ranges include parity.
These differences include every change to the worker. For the isolated
barrier comparison see [G3](#g3).

## String-only page classes

Isolate just the string suffix on `f5a502993`, including the effect of
the shorter class array on each scan. Identical checked artifacts in each
pair. B uses all four classes (12, 20, 24 and 28 bytes).

| A | Workload | A ms | B ms | B/A | Range |
| --- | --- | ---: | ---: | ---: | ---: |
| General only | Storage | 136.567 | 134.431 | 0.985 | 0.935–1.019 |
| General only | JSON | 105.169 | 104.625 | 0.995 | 0.987–1.005 |
| 20 and 24 | Storage | 134.526 | 137.611 | 1.025 | 0.991–1.043 |
| 20 and 24 | JSON | 105.626 | 105.070 | 0.997 | 0.994–1.006 |

[Hold one leaf each](../../crates/kagari-runtime/src/heap/strings/tests.rs)
of length 4, 8, 12, 16, 20 and 24 in each of 32 actors. Select the allowed
classes in the real page allocator, Full, then drop the roots and Full
again. General, two and four classes respectively charge 160, 140 and
132 bytes per actor, attach 256, 512 and 768 KiB total, and release all
pages after the second Full. These are physical counts, excluding metadata
and process RSS. Keep all four. The two-class Storage benefit reverses in
one pair, neither pruning control improves median JSON, and pruning raises
the exact-fit quota for this mix. Sparse retention remains a cost.

## Small allocation controls

The x64 standalone replay uses the same rustc, `-C opt-level=3 -C lto=fat`,
one application thread and no external dependencies. Run the
[counterexamples](../review/gc.md#allocator-counterexamples-i1i12) before
timing. The replay uses real aligned allocations, immutable extents,
separate object and line marks, independent request and reachability
inventory, synchronous old marking, whole-owner freezing and a byte-capped
sliced Sweep. It measures allocator geometry and reclamation in isolation.
It cannot establish machine instruction counts, integrated JIT timing,
incremental marking latency or production eligibility.

| Replay | Original W6 | W6 with 80/96 | Immix 128 | Immix 256 |
| --- | ---: | ---: | ---: | ---: |
| I1, attached MiB across 1,024 actors | 4 | 4 | 32 | 32 |
| I2, one actor charge B | 256 | 176 | 176 | 176 |
| I2, attached MiB across 1,024 actors | 4 | 8 | 32 | 32 |
| Storage tree charge B | 346,416 | 294,032 | 294,032 | 294,032 |
| Tree backing B | 368,640 | 315,392 | 294,912 | 294,912 |
| Tree backing and metadata B | 384,432 | 330,976 | 352,144 | 352,144 |

I1 keeps one 16-byte object per actor. The unchanged 16-byte W6 class uses
one page in either layout. I2 keeps reference arrays of lengths 8 and 10.
I3 holds every 248th of 126,976 eight-byte strings. At 8,192 bytes live
per actor, W6 attaches 2,097,152 bytes with 131,072 bytes of metadata
(65,536 in page headers). Both Immix variants attach 2,031,616 bytes plus
770,016 bytes of metadata, with 57,344 and 122,880 stranded bytes respectively.
Replacing 63,488 eight-byte leaves on that actor reuses the same backing.
On a fresh peer the total becomes 3,145,728 vs 3,047,424 bytes. For
nine-byte leaves on the original actor W6 needs 3,411,968 bytes while
Immix stays at 2,031,616. This cross-class reuse does not offset I1.
Count page headers once. Include owner and supply vector capacity and extent
records. Exclude roots, weak tables, oracle, trace scratch and system allocator
overheads. The I1 increase alone disqualifies both uniform block sizes.
The 80/96 pair saves 15.1% charge per tree but doubles I2 backing. Keep
the general W6 geometry and use it for inline repeats.

After one four-arm warmup, balance order and predecessor across twelve
rounds of 64 depth-seven trees (seed 74755, 5,461 arrays). Set the quota
to one full tree in each geometry. Each tree survives Minor as a unit,
then drops all roots for Full. Median microseconds per tree follow.
The total is a separate median. Check the safety oracle outside timing.

| Arm | Allocation | Minor | Full | Total | Paired total / 80–96 |
| --- | ---: | ---: | ---: | ---: | ---: |
| W6 | 180.441 | 164.890 | 26.328 | 371.518 | 1.029 |
| W6 with 80/96 | 169.588 | 163.404 | 22.338 | 357.424 | 1.000 |
| Immix 128 | 288.070 | 171.617 | 40.721 | 502.173 | 1.349 |
| Immix 256 | 286.016 | 167.529 | 44.370 | 502.407 | 1.370 |

With unchanged production geometry, compare a null inline row table
(finished Runtime leaf) against the populated table in the same Release
worker. Six full JIT Storage pairs give 132.374 → 123.223 ms, paired
ratio 0.924 (0.891–0.946). This measures the whole claim and fill path,
including removal of the leaf call. It does not isolate call latency.

## Stress coverage

With the [stress witness](../../benchmarks/architecture.md#integrated-witnesses)
and 1,024 fixed or dynamic allocations, the interpreter, public JIT and
optimized JIT agree on 1,024 opportunities and the stop ordinals. Every
request completed. The optimized JIT recorded these traced fast claims.

| Schedule | Stops per input | Fixed | Dynamic |
| --- | ---: | ---: | ---: |
| Every allocation | 1,024 | 999 | 1,010 |
| Every second | 512 | 499 | 505 |
| Seed 42 | 240 | 234 | 237 |

With every allocation traced the remaining 25 and 14 claims were page
misses completed by fallback. No uncovered paths or over-limit claims.
The quota refusal tests exercise admission separately. These counters
do not measure ordinary throughput.

## Collector controls

The [frame runner](../../benchmarks/tools/gc_frames.py) uses one checked
artifact per comparison, eager JIT, fresh actors, unbounded heap, checksums
and alternating order. Separate ordinary elapsed time and `gc-stats`
rooted poll clocks. Include frames with no GC and every emergency stop.
Require 2,000 observations for P99 and 20,000 for P99.9. Report managed
charge separately from backing. Windows has no RSS lane in this runner.

Use offline switches on a common Stage 2 worker for policy comparisons.
The worker predates final cancellation precedence and diagnostics fixes.
These runs exercise successful x64 operations without cancellation.
The G0 **policy** control triggers synchronous Full at 256 KiB initially,
then doubles live charge with the same minimum and G0 hysteresis. It uses
the current allocator and poll boundary, so it is not a historical G0
binary. Only its Full-only barrier-off variant omits generated post-store
recording. The Sync control keeps the current Minor, visits, triggers and
charges, but does a synchronous Full at known volume pressure, otherwise
Minor and then Full when due. No control switch is in production.

### G3

The 150 MiB run [below](#g6) gives a Minor-only pause P99 of 0.0288 ms
across 145,912 rooted stops (max 0.6270 ms), under 2 ms. Including
Minor transactions inside Major pauses gives a transaction P99 of
0.0347 ms across 154,696 samples. The isolated barrier comparison uses six AWFY pairs under the same G0
Full policy on both sides. A omits generated barriers and B emits them.

| Case | A ms | B ms | Paired change | Range | Under 3% |
| --- | ---: | ---: | ---: | ---: | --- |
| Richards | 36.352 | 37.790 | +4.36% | +2.09 to +5.23% | No |
| List | 20.375 | 20.426 | +0.72% | −1.62 to +5.23% | Yes |
| DeltaBlue | 27.043 | 27.766 | +2.68% | −0.40 to +7.60% | Yes |

For graph inputs use 16,384 allocations per frame. At 8 MiB with a
1,024-slot ring (four pairs of 25,000 after 256 warmups), mixed frame GC
P99 falls from 1.1030 to 0.1363 ms, **8.09×** against a 5× target.
P99.9 falls from 1.3533 to 0.4226 ms and max from 2.6714 to 0.8815 ms.
Peak charge at a stop falls from 16,837,376 to 10,794,368 bytes. Full
stops fall from 3,116 to zero. Ordinary elapsed ratio is 0.725 (0.719–0.738).

With zero resident graph and one ring slot (six pairs, same frame counts),
elapsed ratio is **1.1539** (1.143–1.234), above the 1.05 churn limit.
Ordinary frame P99 rises from 0.0742 to 0.2505 ms. G3 misses both this
and the Richards gate, regardless of the mixed result.

Three additional six-pair controls use the same one-slot workload.
The regression against Full also occurs with the pre-change worker.
Changing the collector alone still costs time with the barrier enabled.

| A | B | Paired B/A | Range |
| --- | --- | ---: | ---: |
| Full, barriers off | Pre-change W6 | 1.1725 | 1.153–1.259 |
| Full, barriers on | Incremental | 1.1995 | 1.147–1.224 |
| Pre-change W6 | Stage 2 | 1.0016 | 0.952–1.013 |

### G6

Retain 150 MiB and 1,024 ring entries. Allocate 16,384 nodes per frame.
Each lane has four pairs with 2,048 warmups and 310,000 measured frames
per process. Ordinary elapsed B/A is **0.9883** (0.9856–1.0091), under
the 1.08 limit. Maximum install and setup times are 8.46 and 136.39 ms
outside the ordinary samples. Ordinary frame P99 rises from 0.0684 to
0.1806 ms and max drops from 25.1759 to 0.9657 ms.

| Timer lane | Sync | Incremental |
| --- | ---: | ---: |
| Whole Major pauses | 512 | 71,736 |
| Major P99 ms, target <3 | Insufficient samples | 0.2840 |
| Major max ms | 23.3207 | 1.5838 |
| Frame GC P99 ms | 0.0195 | 0.1381 |
| Frame GC P99.9 ms, target <2 | 0.0363 | 0.2185 |
| Frame GC max ms | 23.3207 | 1.5838 |
| Peak charge at a stop B | 164,425,776 | 164,966,448 |
| Highest last post-stop charge B | 161,624,112 | 161,755,184 |

All three G6 criteria pass. The incremental worker spreads work over
more frames. Sync's 512 spikes are rarer than one in a thousand frames,
so even its P99.9 misses them. Incremental completed 488 cycles without
an emergency Full, forced drain, positive measured debt or immediately
due wakeup. Neither run exhausted the heap.

### Large replacements

Keep 32 MiB and a 1,024-slot ring. Replace an 8 MiB u64 array each
frame while retaining the previous array through admission. Use four
pairs of 160 frames without warmup. For ordinary elapsed time, Stage 2
over pre-change W6 gives 0.992 (0.954–1.017), max frame 6.8181 → 5.1280 ms.

Separately, Sync → incremental reduces maximum frame GC from 6.6576
to 4.3160 ms but increases peak charge from 67,138,992 to 134,247,920
bytes and highest last post-stop charge from 58,750,376 to 83,916,224.
Sync ran 212 Full stops. Incremental ran none but recorded up to
8,650,776 bytes of debt, 12 steps and 40 immediately due wakeups.
There are only 640 frames on each side. Keep this memory and pacing
cost separate from the ordinary G6 gate.
