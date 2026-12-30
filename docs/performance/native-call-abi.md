# Private JIT calls on Apple Silicon

The final 14-case paired geometric mean fell 6.94% against Phase 1 and
6.26% against Phase 2. List beat both. Bounce, Queens and Richards still
cost more than Phase 1. Root scanning and table storage recovered part
of the Phase 2 increase. Keep these [acceptance gaps](../plans/proposals/native-call-abi.md)
open.

## Measurement

Apple M1 Max, 10 cores, 32 GiB, macOS 26.6.2 arm64, Rust 1.100.0,
Cranelift 0.139.1, workspace release profile and default build parallelism.
One fresh `kagari-bench` process at a time, default JIT build with
wrapping arithmetic. Four rounds in alternating forward and reverse
revision order. No OS cache flush or CPU pinning. Each process linked
the same hash-checked P1 KBC files from disk. Source compilation and file
I/O precede the load timer. No reuse of JIT images across processes.

[AWFY](../../benchmarks/suites/awfy/cases.csv) used the 14 bench sizes
with five Havlak passes. Full JSON (100 iterations) ran separately.
Each case first checked the native route and result, then used a fresh
actor for one warmup and five samples with a 30 ms target batch.
Full JSON used two warmups and five single runs. Warm times are the
median of four process medians in ms per invocation. Relative time is
the median of within-round ratios per case. The suite aggregates those
14 ratios geometrically. Lower is better.

P1 is `e4abdf99b`, P2 is `16258e196`, S2 is `25057ecb3`, S3 is
`9bd872243`, S4 is `0c530c0cb` and S5 is `5ba48313b`. The all-sites
control guards every framed recovery. S5 guards only clearing loops.
The final build packs the output flag into available context padding.

## Warm execution

| Build | Bounce | List | Queens | Storage | Full JSON | Geo 14 | vs P1 | vs P2 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| P1 | 5.169 | 3.662 | 6.796 | 15.862 | 128.493 | 8.884 | +0.00% | +0.52% |
| P2 | 5.708 | 3.599 | 7.943 | 15.053 | 128.855 | 8.813 | -0.51% | +0.00% |
| S2 | 5.657 | 3.602 | 7.476 | 13.868 | 117.601 | 8.646 | -2.64% | -2.05% |
| S3 | 5.706 | 3.592 | 7.384 | 14.752 | 111.737 | 8.654 | -2.65% | -2.01% |
| S4 | 6.153 | 3.157 | 7.158 | 13.343 | 107.419 | 8.306 | -6.61% | -5.99% |
| All sites | 5.642 | 3.423 | 7.235 | 14.122 | 108.498 | 8.359 | -5.88% | -5.24% |
| S5 | 5.573 | 3.147 | 7.166 | 13.898 | 107.214 | 8.267 | -7.05% | -6.33% |
| Final | 5.592 | 3.123 | 7.158 | 14.249 | 107.192 | 8.271 | -6.94% | -6.26% |

The per-case controls below include bench JSON in the geometric mean
and exclude full JSON. Small percentage changes can reflect noise.

| Case | P1 ms | P2 ms | Final ms | vs P1 | vs P2 |
| --- | ---: | ---: | ---: | ---: | ---: |
| sieve | 7.400 | 7.428 | 7.378 | -0.39% | -0.58% |
| mandelbrot | 21.395 | 21.364 | 21.380 | -0.15% | +0.05% |
| nbody | 8.298 | 8.276 | 8.259 | -0.47% | -0.21% |
| queens | 6.796 | 7.943 | 7.158 | +5.33% | -9.88% |
| permute | 5.422 | 4.892 | 4.519 | -16.58% | -7.65% |
| list | 3.662 | 3.599 | 3.123 | -14.11% | -13.33% |
| towers | 4.630 | 4.485 | 4.107 | -10.90% | -9.06% |
| bounce | 5.169 | 5.708 | 5.592 | +8.97% | -1.12% |
| storage | 15.862 | 15.053 | 14.249 | -10.27% | -5.37% |
| json | 19.648 | 19.414 | 16.240 | -17.06% | -16.46% |
| richards | 4.249 | 4.662 | 4.592 | +7.85% | -1.71% |
| deltablue | 8.687 | 8.275 | 7.849 | -10.09% | -5.18% |
| cd | 21.303 | 19.765 | 18.488 | -14.45% | -7.19% |
| havlak | 18.359 | 16.268 | 15.056 | -18.44% | -8.20% |
| json-full | 128.493 | 128.855 | 107.192 | -16.65% | -16.81% |

## Compilation, storage and collection

Load covers KBC verification, linking and eager JIT compilation. First
is the observed route probe. Table is the actual `JitImage::table_bytes`
charge and text is native code size. The benchmark harness recorded both
in isolated source copies. Each column is the median across rounds of
the per-process total, except the two p99 columns, which use the median
of within-process nearest-rank percentiles.

Separate `gc-stats` builds ran one route probe and one invocation per case,
with no warmup. The walker includes its visitor and is part of the total
root phase. P1 has no such walker. P2 and S2 used equivalent diagnostic
timers around segment enumeration. GC measures the collector stop.
Poll includes diagnostic output. The timings are sensitive to system
activity and are unsuitable for inferring a tail-latency guarantee.

### AWFY totals across 14 cases

| Build | Table B | Text B | Load ms | First ms | Walk µs | Roots µs | GC p99 µs | Poll p99 µs |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| P1 | 268,748 | 888,984 | 387.82 | 175.36 | — | 60.8 | 847.8 | 1105.8 |
| P2 | 536,288 | 912,976 | 366.76 | 150.15 | 135.4 | 163.1 | 833.3 | 1102.6 |
| S2 | 458,656 | 915,040 | 370.16 | 146.10 | 95.8 | 118.6 | 837.5 | 1099.3 |
| S3 | 340,556 | 915,040 | 366.38 | 145.88 | 73.3 | 95.2 | 840.7 | 1108.8 |
| S4 | 340,556 | 838,624 | 353.36 | 139.63 | 67.5 | 92.2 | 838.6 | 1103.8 |
| All sites | 340,556 | 868,808 | 361.79 | 141.10 | 72.0 | 112.8 | 840.0 | 1108.9 |
| S5 | 340,556 | 843,660 | 353.78 | 140.13 | 67.1 | 92.6 | 835.5 | 1098.9 |
| Final | 340,556 | 843,660 | 352.81 | 139.84 | 70.5 | 98.7 | 841.1 | 1112.1 |

All builds recorded 156 collections. P2 and the final build both visited
278 segments and 1,168 frames with 510 empty maps. Reusing the validated
youngest frame cut lookups from 1,168 to 890. Contiguous visits cut root
runs from 1,684 to 998. There is no isolated evidence that repeated
identical PCs dominate the remaining time.

The selected-image lookup removes 77,632 bytes of directory charges
from P2. Merging maps into return sites saves another 118,100 bytes.
The final charge is 36.5% lower than P2 but still 26.7% above P1,
which had no FP walking metadata. Exact sites and per-function wide
pools remain charged even when many sites have no roots.

### Full JSON

| Build | Table B | Text B | Load ms | First ms | Walk µs | Roots µs | GC p99 µs | Poll p99 µs |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| P1 | 50,772 | 174,064 | 61.14 | 128.75 | — | 18.0 | 265.7 | 361.8 |
| P2 | 102,760 | 186,528 | 61.46 | 128.88 | 72.9 | 82.5 | 290.4 | 353.2 |
| S2 | 86,504 | 187,168 | 61.86 | 117.41 | 50.5 | 59.1 | 269.6 | 355.0 |
| S3 | 61,796 | 187,168 | 61.49 | 111.81 | 35.6 | 41.7 | 252.3 | 349.1 |
| S4 | 61,796 | 166,268 | 56.73 | 107.49 | 35.1 | 42.3 | 259.7 | 352.1 |
| All sites | 61,796 | 172,364 | 58.13 | 108.63 | 36.2 | 45.0 | 254.9 | 349.4 |
| S5 | 61,796 | 166,268 | 56.51 | 107.45 | 36.6 | 44.0 | 262.7 | 350.2 |
| Final | 61,796 | 166,268 | 56.57 | 107.59 | 38.8 | 47.4 | 262.7 | 356.3 |

Across 88 collections the walker visited 84 segments and 634 frames,
392 empty. P2 needed 634 lookups and 614 visits to individual roots.
The final build used 550 lookups and 246 runs. The median collector
p99 fell from 290.4 to 262.7 µs, while poll p99 rose from 353.2 to
356.3 µs.

## Recovery decision

The all-sites control saved work on Bounce but made List and Storage
slower than S4. In the AArch64 disassembly, Bounce body 13 has 101
direct calls. The first success used to clear 102 words in a loop.
An unchanged epoch skips the loop. In recursive List body 12 the same
comparison grew the core from 1,600 to 1,880 bytes, saved two more
register pairs and increased the local stack adjustment from 112 to 128
bytes. The hot sequence loads the epoch before and after the call,
clamps the saved value below saturation and branches around short
loads and stores. Storage body 2 grew from 1,376 to 1,468 bytes.

The emitter now decides from the actual gaps between live homes using
the existing clear-loop threshold. It emits one recovery sequence per
site. The choice changes neither the map nor the scope of a stop.

In the 14-case comparison, guarding every site increased paired time
by 0.95% against S4. The loop-only policy reduced it by 0.36%. This
small aggregate difference alone is weak evidence. The reason to keep
the guard on loops is the reproducible Bounce gain without the List
regression.

### Longer paired control

Six more alternating rounds used three warmups and nine samples per
case at a 60 ms target. The table gives final paired elapsed-time changes.

| Case | vs P1 | vs P2 | vs S4 |
| --- | ---: | ---: | ---: |
| Bounce | +7.51% | −0.54% | −9.61% |
| List | −13.80% | −13.21% | +0.01% |
| Queens | +6.40% | −9.41% | +0.25% |
| Storage | −9.69% | −5.08% | +8.42% |

Bounce remains close to P2. Storage lost part of S4's gain despite the
same 7,044 bytes of generated code in S4, S5 and the final build.
Its recursive restore has only short gaps. Changing context layout
did not recover the difference. Code size alone cannot identify the
cause. Keep this regression separate from the all-sites control.
