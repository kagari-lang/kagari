# Whole applications: control the denominator and execution route

[Evidence index](../performance-baseline.md) · [AWFY protocol](../../benchmarks/suites/awfy/README.md)

The December 2026 **interpreter** score is Lua elapsed / VM elapsed
(higher is better). It is not the native HotSpot score. Keep original
sizes, checked results and all 14 cases. Equal-weight geometric means
cannot replace individual regressions. Preparation, orchestration, counters
and first-round frame probes are outside execution.

## Portable Windows versus ARM64

14 December, Windows `677e0adb2`, portable Rust interpreter only, no
observed native frame in the separate probe. Warm execution, 14 cold
KBC preparations, not an A/B against the Mac segment implementation.

Windows 11 Pro build 26300, i9-12900K (24 logical CPUs), 64 GiB, Rust/Cargo
1.100.0, LLVM 23.1.5, `x86_64-pc-windows-msvc`, workspace Release opt-level 3,
default Cargo parallelism. SDK `source,jit,stdlib` linked, normal GC,
cancellation off, vendored `lua-src` 551.0.2. CPU load was 6% in a single
pre-run reading; no continuous load, affinity, clock or temperature control.
Wall 299.32 s including 25.02 s setup (Cargo 18.45 s, KBC preparation 4.60 s,
14 misses, four compiler processes). Setup and frame probes are not scored.

Two rounds, alternating engine order, sequential single-threaded fresh
processes per case and engine, two warmups and three unbatched samples each.
Times are medians of process medians. [Scoring](../../benchmarks/suites/awfy/README.md#official-size-comparison)
takes the median of the two within-round Lua/VM ratios per case, then the
equally weighted geometric mean. Higher is faster. Summary rows use geometric
means of the respective columns, not ratios of aggregate times.

| Case | VM ms | Lua ms | Lua/VM | Round 1 / 2 Lua/VM |
| --- | ---: | ---: | ---: | ---: |
| Sieve | 528.414 | 543.529 | 1.0286 | 1.0322 / 1.0250 |
| Mandelbrot | 225.900 | 192.293 | 0.8512 | 0.8502 / 0.8523 |
| NBody | 466.098 | 451.358 | 0.9683 | 0.9636 / 0.9731 |
| Queens | 512.000 | 432.032 | 0.8438 | 0.8653 / 0.8224 |
| Permute | 636.648 | 589.624 | 0.9259 | 0.9623 / 0.8895 |
| List | 771.118 | 557.905 | 0.7235 | 0.7245 / 0.7225 |
| Towers | 1209.165 | 691.471 | 0.5719 | 0.5732 / 0.5705 |
| Bounce | 605.261 | 673.141 | 1.1122 | 1.1067 / 1.1176 |
| Storage | 1076.048 | 1485.412 | 1.3804 | 1.3746 / 1.3863 |
| Json | 656.264 | 649.998 | 0.9904 | 0.9955 / 0.9853 |
| Richards | 1871.696 | 2490.973 | 1.3317 | 1.3701 / 1.2933 |
| DeltaBlue | 467.345 | 434.456 | 0.9301 | 0.9444 / 0.9158 |
| CD | 1274.575 | 1384.079 | 1.0860 | 1.0690 / 1.1031 |
| Havlak | 1810.799 | 2881.113 | 1.5910 | 1.6084 / 1.5737 |
| Micro | 605.948 | 550.397 | 0.9083 | 0.9139 / 0.9025 |
| Macro | 1057.882 | 1229.107 | 1.1621 | 1.1724 / 1.1516 |
| All | 739.375 | 733.311 | **0.9919** | 0.9989 / 0.9846 |

Median between-round spread (max/min − 1) was 0.64% for VM and 1.75% for
Lua; maxima were 6.42% on VM DeltaBlue and 9.60% on Lua Permute.

Against earlier Windows `4545d5235` (0.7808×), all VM medians fell:
elapsed GM 898.692 → 739.375 ms. Lua **rose** 701.631 → 733.311 ms.
Same workload hash, all 14 KBC hashes changed. Neither this comparison
nor a two-round 0.9919× establishes parity across machines.

A different 13 December x64 dispatch experiment used CPU 4 and fixed
validated scalar traces without PC/register checks or managed escapes.
Compare generated shared switch with a Win64 wrapper and indirect tail
handlers. Five fresh processes, two warmups and six interleaved samples,
median of medians: Rust 46.777, shared 46.220, tail 50.801 ms. Tail lost
all five processes. Thirty million steps returned without recursive growth,
but none of six functions had registered unwind data. This was not a
production backend or a general dispatch ceiling.

### M1 Max controls

AC M1 Max 32 GiB, macOS 26.6.2 arm64, Rust/Cargo 1.100.0 LLVM 23.1.5,
Cranelift 0.137.1, locked release O3, default jobs, source/jit/stdlib,
vendored PUC Lua 5.4.9. Warm Cargo, default GC, cancellation off, fresh
single-threaded workers, placement/load/clocks uncontrolled. Same full
protocol as Windows, independently checked on this host. IE06 `9f985d07f`
→ IE13 `53e16951b`: 0.6160 → 1.0343×, seven leads and seven deficits.
Towers, DeltaBlue and List remained behind. The final two rounds scored
1.0360 and 1.0324. A narrow lead on one machine is not a portable win.

### ARM64 segment control

Keep the Mac release environment, 12 B records and 24 B frames fixed.
Compare portable Rust against the IE12 segment worker (SHA-256 prefix
`5ff46a64d92b`), BAAB on the same products, two warmups, three samples,
fresh process medians in ms. The −21.37% reported here covers these eight
cases only. Low-coverage Havlak did not follow Sieve.

| Input | Portable | With segments | Elapsed |
| --- | ---: | ---: | ---: |
| Sieve | 627.97 / 627.44 | 316.15 / 312.36 | −49.94% |
| Mandelbrot | 255.40 / 260.44 | 186.86 / 186.69 | −27.59% |
| NBody | 524.80 / 524.69 | 409.44 / 410.97 | −21.83% |
| List | 866.34 / 857.30 | 682.35 / 688.17 | −20.49% |
| Towers | 1315.19 / 1313.88 | 1037.87 / 1022.07 | −21.65% |
| Json | 773.43 / 775.63 | 756.60 / 766.72 | −1.66% |
| Richards | 2182.99 / 2193.20 | 1847.80 / 1859.10 | −15.29% |
| Havlak | 1919.52 / 1917.87 | 1907.30 / 1906.21 | −0.62% |

Trace the continuing Sieve update `a[k - 1] = false; k += step` at word
PCs 12, 13, 14, 15 and 17. Count the subtraction, checked store, addition,
comparison and back edge including dispatch, cancellation disabled:
13 + 27 + 14 + 14 + 6 = 74 instructions versus 211 after borrowing
registers and 281 initially. Overflow, actual bounds, kind and canonical
value checks remain. Five indirect branches remain too. Instruction count
is not cycles or a reason to port the assembly to another platform.

### Counter and cost definitions

Count a separate Release build. For each full product run the ordinary
benchmark VM worker with zero warmups, one sample, no batching and no
observer. Count one entry at each original record after observation in
a portable build using the same KBC, including the four f64 primary
forms under NumericBinary. With segments enabled count fetches within
the leaf, subtract its final uncommitted fetch on each visit and add
one Rust step on return. Check both totals for every input. A Rust exit
can be a successful call or return. It need not be a trap. Count committed instructions,
not fetch attempts. Across all 14 products committed operations
fell 3,722,483,091 → 3,476,307,543. Word bytes 330,348 → 323,328;
prepared records alone 700,236 → 683,532. Repeated dependencies are
included; summed local counts do not measure peak stack use.

For the IE12 aggregate control (`48f874452` KBC; release image
`1901ffc414d5`, fresh BAAB, two warmups and three samples), Towers still
allocated 9,837,600 one-edge boxes and collected 603 times. Havlak charged
314,053,880 → 280,273,896 B with cycles 73 → 68, but CD 149,000,152 →
147,329,016 B moved **802 → 803**. Less charge can change the live set.

### Collection intervals

A separate release worker timed MarkCycle creation to completion through
weak processing, finalization and sweep. One fresh full invocation, no
warmups, match cycle counts independently. Exclude prior root release
and surrounding allocation; scheduling still contributes. Sparse P95s
are not latency guarantees.

| Case | Cycles | Sum ms | Median µs | p95 µs | Max µs |
| --- | ---: | ---: | ---: | ---: | ---: |
| Sieve | 57 | 0.053 | 0.88 | 1.12 | 2.25 |
| Queens | 4 | 0.008 | 1.50 | 3.54 | 3.54 |
| List | 8 | 0.014 | 1.48 | 3.46 | 3.46 |
| Towers | 603 | 0.955 | 1.54 | 1.71 | 4.50 |
| Bounce | 32 | 0.070 | 2.17 | 2.46 | 3.04 |
| Storage | 1999 | 81.534 | 58.21 | 59.08 | 79.42 |
| Json | 101 | 11.486 | 113.54 | 143.92 | 153.71 |
| Richards | 762 | 1.504 | 1.92 | 2.08 | 23.00 |
| DeltaBlue | 17 | 13.150 | 791.25 | 2089.62 | 2089.62 |
| CD | 803 | 25.891 | 30.71 | 52.75 | 60.46 |
| Havlak | 68 | 68.015 | 1402.52 | 1665.08 | 2546.96 |

## Paired interpreter effect

IE23 `b509dba64` → `9844580d7` and OC10 `7e0acd701` → `c313ad10e` used
the Mac settings above. In each comparison, verify the exact worker
and KBC hashes against the two live Lua sessions. Independently run each
case VM-only A B B A, two warmups, three singleton samples per fresh
process, no observer. Pair first A/B and last A/B, use the median of the
two process medians per worker. Compare old/new VM times; above 1 favors B.

| Study | Live Lua/VM A → B | Independent A/B micro | Macro | Overall | First / last overall |
| --- | --- | ---: | ---: | ---: | ---: |
| IE23 | 1.0441 → 1.0384 | 1.0143 | 0.9989 | 1.0087 | 1.0095 / 1.0080 |
| OC10 | 1.0452 → 1.1098 | 1.0556 | 1.0252 | 1.0447 | 1.0454 / 1.0440 |

IE23 Bounce −9.49% elapsed, CD +1.27%. A grouped short development run
instead gave +1.69% elapsed overall; two pairs do not establish a broad
improvement. For OC10, List +23.50% speed and Storage +8.43%, but
DeltaBlue +0.65% elapsed in opposite directions, Sieve +0.48% and NBody
+0.28%. Only List met its named challenge. Even the live overall score
missed 1.15×. Keep the complete independent comparison:

| Case | A ms | B ms | A/B | First | Last |
|---|---:|---:|---:|---:|---:|
| sieve | 313.3115 | 314.7999 | 0.9953 | 0.9897 | 1.0009 |
| mandelbrot | 186.5683 | 186.4172 | 1.0008 | 0.9989 | 1.0027 |
| nbody | 371.6479 | 372.6997 | 0.9972 | 0.9972 | 0.9971 |
| queens | 506.9427 | 490.6309 | 1.0332 | 1.0219 | 1.0446 |
| permute | 629.2952 | 613.7274 | 1.0254 | 1.0324 | 1.0184 |
| list | 692.7931 | 560.9724 | 1.2350 | 1.2378 | 1.2321 |
| towers | 1014.0396 | 909.2631 | 1.1152 | 1.1275 | 1.1031 |
| bounce | 542.9061 | 524.2389 | 1.0356 | 1.0422 | 1.0290 |
| storage | 1049.7584 | 968.1595 | 1.0843 | 1.0857 | 1.0829 |
| json | 631.9372 | 617.5542 | 1.0233 | 1.0202 | 1.0263 |
| richards | 1767.2877 | 1690.1296 | 1.0457 | 1.0291 | 1.0629 |
| deltablue | 441.9549 | 444.8407 | 0.9935 | 1.0148 | 0.9727 |
| cd | 1239.8917 | 1191.2534 | 1.0408 | 1.0420 | 1.0396 |
| havlak | 1812.8543 | 1770.9064 | 1.0237 | 1.0207 | 1.0267 |
| Micro | 519.8938 | 492.5077 | 1.0556 | 1.0567 | 1.0545 |
| Macro | 1020.9893 | 995.8636 | 1.0252 | 1.0253 | 1.0252 |
| All | 661.6001 | 633.3191 | 1.0447 | 1.0454 | 1.0440 |

### Physical work behind the OC10 ratios

Count one checked invocation per input on B, same KBC, separate release
diagnostic with ARM segments disabled, ordinary batching, no observer.
Count Rust fetches, completed writes and physical returns separately. A
successful expression can cover several logical calls. Self-tail restarts
are not returns. Count actual `CallNative`, not all Runtime helpers.

| Input | Steps | Closure calls | Dynamic hits | Returns | Max frames |
| --- | ---: | ---: | ---: | ---: | ---: |
| Captured immutable read | 300,029 | 50,003 | 50,002 | 3 | 3 |
| Captured cell | 600,047 | 50,003 | 0 | 50,005 | 3 |
| Option chain | 1,025,076 | 0 | 0 | 100,008 | 4 |
| List | 348,853,511 | 0 | 0 | 8,511,002 | 19 |

The Option chain still made 100,007 direct calls and 75,005 `MakeEnum`
steps. List still performed 119,959,500 projection reads. A smaller carrier
or a statically known closure body does not remove dependent reads or
make captured mutable state constant.

### Reload and reselection

OC10 A and B on the same Mac, separate release SDK diagnostic with source and jit,
warm Core session. Use 16 callers of `leaf(x) = x + delta`, 64 unrelated
functions, 198 bodies. A 4,096-iteration loop calls middle → leaf. Rotate
leaf, unrelated constant and `choose<T>` x/y edits (i32 instantiated),
five each per engine excluding bootstrap. Keep a lagging subscriber and
retained closure. Measure check-through-link separately from publication,
adoption ping less normal ping, and first vs steady execution. Stage and
its components are ms; last four columns µs. Native preparation is
part of link. Independent medians.

| Engine | Edit | Check | Admit | MIR | Emit | Verify | Link | Native | Stage | Publish | Adopt Δ | First | Steady |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| A.vm | leaf | 49.379 | 1.566 | 47.557 | 4.697 | 17.401 | 10.160 | 0.000 | 132.151 | 258.417 | 6.292 | 151.458 | 146.334 |
| A.vm | cold | 49.131 | 1.685 | 46.019 | 4.793 | 16.404 | 9.147 | 0.000 | 126.849 | 255.375 | 5.750 | 146.125 | 144.083 |
| A.vm | generic | 47.903 | 1.567 | 45.729 | 4.990 | 16.566 | 9.746 | 0.000 | 127.586 | 274.833 | 5.708 | 150.625 | 148.375 |
| B.vm | leaf | 46.216 | 1.412 | 43.858 | 4.489 | 16.180 | 8.800 | 0.000 | 120.985 | 229.250 | 3.917 | 55.750 | 54.833 |
| B.vm | cold | 47.634 | 1.482 | 44.701 | 4.617 | 16.242 | 8.888 | 0.000 | 123.874 | 231.500 | 4.666 | 56.083 | 54.791 |
| B.vm | generic | 46.807 | 1.424 | 43.882 | 4.532 | 16.142 | 8.758 | 0.000 | 121.207 | 225.916 | 3.292 | 55.625 | 54.750 |
| A.jit | leaf | 47.894 | 1.579 | 45.369 | 4.681 | 16.351 | 29.323 | 19.954 | 145.480 | 266.583 | 21.334 | 846.167 | 848.541 |
| A.jit | cold | 47.793 | 1.561 | 45.599 | 4.797 | 16.284 | 29.611 | 20.108 | 145.942 | 274.500 | 25.208 | 831.916 | 828.541 |
| A.jit | generic | 48.196 | 1.603 | 45.342 | 4.807 | 16.436 | 29.657 | 20.347 | 146.492 | 268.959 | 24.084 | 830.125 | 828.875 |
| B.jit | leaf | 46.183 | 1.429 | 43.736 | 4.363 | 15.873 | 28.609 | 19.804 | 140.225 | 231.875 | 22.125 | 6.291 | 5.917 |
| B.jit | cold | 46.084 | 1.422 | 43.625 | 4.349 | 15.794 | 28.544 | 19.789 | 139.955 | 230.250 | 19.916 | 6.250 | 5.916 |
| B.jit | generic | 45.891 | 1.413 | 43.582 | 4.371 | 15.832 | 28.582 | 19.792 | 139.746 | 228.708 | 24.959 | 6.250 | 5.917 |

Full rechecking, MIR and verification dominate, even for an unrelated
edit. All three edits replace the prepared image. No claim of incremental
compile or publication speedup across sessions. Verified answers include
the original and a fixed actor, changed leaf through a wrapper, different
generic selection, old closure with a current inner call, new closure,
retained static values, parked and queued results 42 and fresh result
100. Observing the last run still visits 8,193 frames. Native body count
remains 196 and generated text rises 60,124 → 61,404 B.

For a separate counting allocator, after bootstrap and 36 edits the
last retirement estimate after subtracting the actor is 271,072 →
276,183 B and live bytes at that point are 15,073,933 → 15,086,651. These are process allocator counts with
other state alive. A separate marker backend checks the retained-owner
sequence independently of code generation.

**Real code release.** In a separate diagnostic at `83cdd2f12`, keep a
weak reference to each actual JitImage code owner. Record creation and
the point immediately after the Cranelift module frees memory. Use
the same SDK workload with 16 callers, 64 fillers and two edit cycles.
Initial load, bootstrap and six updates created eight distinct owners.
198 bodies per image, 196 native and 61,404 text bytes on the edited
images. With a lagging actor the live set at the last publish was
{0, 6, 7}. Dropping it left {0, 7}, releasing the original actor left
{7}, dropping the program left the empty set. All eight frees observed.
This confirms native ownership independently of the synthetic marker
probe. It does not measure when an OS returns pages. The later VM unit
exits have no native projection. Neither timing workers nor production
code retain those weak references.

The **earlier** IE16–18 shadow-record control used the same workload
pattern but a different comparison. For the paired wide shape use 64
callers, 256 fillers, four edits of each kind, base/shadow/shadow/base.
The shadow rebuilt all variants even on the unrelated edit. A leaf edit
staged in 158.940 ms with shadow; no credible stage gain. Keep canonical
calls under observation. Do not attribute the OC10 ratios to that prototype.

## J06: entry does not imply speed

Measured on Windows 11 x64 (build 26300), Core i9-12900K, 24 logical CPUs,
Rust/Cargo 1.100.0, Cranelift 0.137.1, `lld-link` 16.0.4 and vendored PUC Lua
5.4.9 (`lua-src` 551.0.2). This is the J06 working tree over `63e641fbf`, not a
before/after comparison with J05. The workspace Release profile (`opt-level=3`),
default Cargo parallelism and a reusable workspace build cache were used. The
runner enabled Kagari `source,jit,stdlib,aot-build` and `mlua` `lua54,vendored`.

The original, forms and micro suites each ran in seven independent processes
with alternating order. Each route had three warmups and eleven timed samples
per process with rotating route order. The table gives medians of process
medians in µs per invocation, not per inner iteration. All four routes checked
the same Rust reference checksum. Kagari routes for a workload use the same
artifact bytes and installed providers. The eleven forms call named bindings
in one linked image without synthesizing `main`.

Backend coverage is from a separate untimed Runtime frame probe. The JIT and
AOT probes agree: 46 full-native, one mixed, zero unsupported for each backend.
Full-native refers only to **entered script frames**; it does not exclude
Runtime helpers, GC or Rust Native providers. In `maps`, both routes entered
3,002 native and 4,000 interpreter frames per probe. The interpreter control
entered no native frames. JIT and AOT medians were within 10% on all 47 cases;
this is not a per-process equivalence test.

| Suite | Workload | Interpreter µs | JIT µs | AOT µs | Lua µs | JIT/AOT coverage |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| original | `entry` | 0.092 | 0.107 | 0.105 | 0.037 | Full-native |
| original | `arithmetic` | 427.0 | 163.9 | 153.5 | 368.7 | Full-native |
| original | `branches` | 1040.4 | 302.0 | 299.5 | 687.5 | Full-native |
| original | `calls` | 349.4 | 992.4 | 987.0 | 204.0 | Full-native |
| original | `fibonacci` | 795.4 | 2311.4 | 2271.3 | 284.6 | Full-native |
| original | `arrays` | 1198.5 | 1624.7 | 1560.5 | 94.7 | Full-native |
| original | `maps` | 2762.3 | 3178.1 | 3180.8 | 88.6 | Mixed |

The same six cases beat the Kagari interpreter under both native routes:
`arithmetic`, `branches`, `forms_direct`, `switch_dispatch`, `float_f64_loop`
and `nested_loop`. JIT is about 2.25× faster than Lua on `arithmetic` in this
run; the Kagari interpreter is not. Native `calls` and `fibonacci` take about
2.8–2.9× interpreter time, and the reference multi-argument call takes about
5×. The contrast identifies short native calls, managed effects and allocation
as measurement priorities; it does not isolate helper, frame-admission and GC
costs or make performance parity a J06 acceptance condition.

Preparation is separate from hot execution. The middle column is the median
of the 37 per-image medians; the range spans those medians (not raw samples).
`native_prepare` links the verified artifact and compiles JIT code;
`aot_emit` produces the object, `aot_link` runs the external linker and
publishes the bundle, `aot_load` verifies and opens it, and AOT `program_link`
checks providers and mounts the image. These are not total cold-start timings.

| Stage | Median ms | Per-image range ms |
| --- | ---: | ---: |
| JIT `native_prepare` | 12.286 | 8.442–17.587 |
| AOT `aot_emit` | 12.270 | 8.916–18.656 |
| AOT `aot_link` | 67.316 | 64.037–75.392 |
| AOT `aot_load` | 34.846 | 22.916–37.123 |
| AOT `program_link` | 5.951 | 4.569–6.368 |
