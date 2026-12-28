# What limits a large build and its first call?

[Evidence index](../performance-baseline.md) · [Measurement guides](#measurement-guides) · [Edits](edits.md)

**Step 20 is incomplete.** One split game built at 10M. It missed both
build-memory and first-result goals. This does not qualify the other layouts,
backends, machines or sustained operation. The step numbers identify the
questions, not certification. Timings below are historical, not CLI recipes.

## Measurement guides

The roadmap defines the [three build routes](../implementation-roadmap.md#cross-package-build-measurements),
[scoring](../implementation-roadmap.md#proposed-operating-targets) and
[remaining acceptance](../implementation-roadmap.md#scale-and-sustained-operation).
The studies below describe specific revisions. Recreate the input and check the result
before applying any timing or failure to a later implementation.

| Question | Study |
| --- | --- |
| How should the controls differ? | [Cost model and independent inputs](scale/method.md), including a shared dependency and two roots. |
| Is the compiler doing less work? | [Source acquisition and trait search](scale/source-analysis.md), [peak memory and parallel scheduling](scale/build-memory.md). |
| What did a cache hit avoid? | [Incremental builds](scale/incremental-builds.md) and [library reuse](scale/library-reuse.md). Compare against a forced build, including stale suppliers. |
| Can the product be admitted and run? | [Verification](scale/verification.md), [backend preparation](scale/backend-startup.md) and [memory after installation](scale/runtime-memory.md). |
| How can a smaller case reveal a regression? | [Regression cases](scale/regression-cases.md) for duplicate edges, a second application, switches and provider selection. |

For each root verify both `main_checksum` and the broad trace, not just exit
status. Vary one dimension at a time. Compare bytes within one layout and
behavior across layouts. Test cumulative edits, rejection and recovery against
fresh builds. One actor cannot establish staggered adoption: vary retained
owners, rotate updates and follow memory through teardown.

## Step 20 on Windows

First integration sample for [step 20](../implementation-roadmap.md#scale-and-sustained-operation).
CLI and VM/JIT workers at `78fa956ab` with the driver fixes below.
The AOT comparison identifies the subsequent SDK change. Windows x64,
i9-12900K, 24 logical CPUs, 64 GiB RAM, Rust 1.100.1 MSVC.
Release tools, default Cargo jobs, dev script profile,
one build job, serial fresh processes, standard providers, reused Cargo
cache and uncontrolled filesystem cache. Each clean route starts with
an empty product cache shared by its two successive root invocations.
No Rust builds, input generation or output hashing in the build intervals.
These are single samples. The 10M targets are provisional. Measure launch through exit, child kernel
plus user time and peak working set (GetProcessTimes and GetProcessMemoryInfo).
Do not add nested spans or concurrent peaks.

### Input and controls

Use [the six-archetype generator](../../scripts/scale04_inputs.py), source
seed 42 and execution seed 1234567. The 1,000,592 business lines include
343 modules each of combat, inventory, quest and codec and 342 each of
pipeline and table rules. A single root has 1,003,774 lines in 2,410 files
(32,689,049 bytes). Game and viewer have separate copies. The split
workspace and explicit libraries use the same five packages with six edges,
1,003,882 lines including 3,290 glue lines, 2,437 files and 32,691,800
bytes across both roots, counting shared sources once.

[The driver](../../scripts/scale04_build.py) removes each explicit supplier
after producing its pair and removes the working source tree before
running either application. Validate the main result and the broad trace
across layouts. The second root must change the broad result by one.
Game returned 1,526,563,063 and 563,366,227,646. Viewer returned the same
checksum and 563,366,227,647. Exclude the aborted Windows drive-prefix and
staging rename attempts, not a successful run that happened to be slow.

### Clean build and source-free VM

Charge every producer and root through verified KAPP output. Wall time
is the sum of non-overlapping child wall intervals including startup
and exit. CPU is the corresponding sum. Peak is the largest child
working set, excluding the Python harness. No external linker runs
in these three builds.

| Layout | Suppliers s | Game s | Viewer s | Total s | CPU s | Peak MiB | Cache bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Single | — | 47.557 | 47.858 | 95.415 | 93.781 | 4,585 | 138,283,061 |
| Split | — | 61.610 | 60.621 | 122.231 | 120.703 | 4,556 | 131,531,492 |
| Explicit pairs | 23.899 | 52.195 | 55.974 | 132.068 | 129.500 | 4,596 | 618,597,955 |

Split includes supplier processing in the two invocations. Explicit
rules, combat and inventory took 0.379, 13.716 and 9.803 s. Their pairs
occupied 4,402,877, 291,777,075 and 267,250,432 bytes. Total disk use
including caches after each supplier was 8,805,802, 592,360,000 and
1,126,860,912 bytes. Even with pairs ready the two downstream commands
accounted for 108.17 s. A cold comparison alone cannot attribute the
difference to upstream replay, IO or code generation.

Each fresh VM host reported 71,509 functions including 6,432 with
type arguments and 5,319,927 Compact words. Single had 2,440 modules,
split and explicit pairs 2,465. Cells show game / viewer. First result
starts before disk read and includes verification, providers, linking,
binding and the checksum. Broad traversal follows separately. The peak
covers the full host process through exit.

| Layout | KAPP bytes | Verify ms | Link ms | First result ms | Broad ms | Peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Single | 29,296,148 / 29,299,191 | 1,174 / 1,145 | 616 / 605 | 1,817 / 1,777 | 57.9 / 55.0 | 711 / 710 |
| Split | 27,662,916 / 27,662,396 | 1,132 / 1,103 | 666 / 626 | 1,825 / 1,756 | 54.3 / 53.9 | 706 / 707 |
| Explicit pairs | 27,583,190 / 27,584,157 | 1,130 / 1,150 | 603 / 635 | 1,759 / 1,812 | 58.9 / 57.2 | 707 / 706 |

The single game checksum took 0.711 ms. Verification and linking
accounted for 1,790 ms of its 1,817 ms first result. Keep those
independent checks when interpreting the gap to a warm call.

### Independent bytecode and eager JIT

The observed single-root `kg build` without `--app` produced a
29,296,148-byte KBC. It has the same size as the game KAPP but a
different digest. Build wall / CPU was 50.900 / 49.891 s and peak
4,583 MiB. The CLI recorded 48,288 function checks (12.617 s self),
71,499 MIR lowerings (9.201 s self) and one MIR link (12.016 s
inclusive, 4.298 s self). Link includes 4,880 verify spans and
143,018 analysis spans with one worker. Delivery encoding and
verification took 0.463 and 1.579 s inclusive. Nested times overlap.

Both [fresh hosts](../../crates/kagari/examples/mega_scale.rs) reproduced
both game values. VM loaded the standalone KBC. JIT loaded the sealed
clean game KAPP. These are observed diagnostic samples with distinct
artifacts, not paired estimates of steady-state speed.

| Route | Verify ms | Link ms | First result ms | Checksum ms | Broad ms | Peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| VM KBC | 1,192 | 639 | 1,858 | 0.714 | 57.502 | 711 |
| Eager JIT KAPP | 1,183 | 196,426 | 197,638 | 0.755 | 37.372 | 3,186 |

The observed checksum and broad runs entered JIT 62 and 6,175 times.
Of 196.426 s linking, 173.811 s covered 138,805 definitions. Counting
slots alone misses general entries needed after rebinding. See the
[controlled separation](#eager-jit-startup-attribution) below.

## Windows split build through 10M lines

Exploratory sizing for [Steps 21 and 22](../implementation-roadmap.md#scale-and-sustained-operation)
after `9912349a9` with the eager JIT changes below. Windows x64, i9-12900K,
24 logical CPUs, 64 GiB RAM, rustc 1.100.1 MSVC. Release tools, default
Cargo jobs, dev script profile, 8 compiler jobs, serial fresh processes,
standard providers and no JIT. The filesystem cache was uncontrolled.
Each cell is one observation. The [targets](../implementation-roadmap.md#proposed-operating-targets)
require repeated trials and more layouts.

Use the same generator's split layout at requests 2,000,000, 5,100,000
and 10,300,000. Count physical source newlines in game and its three
suppliers, excluding viewer and manifests. The largest has 10,096,035
business lines and 24,199 L2 evaluators. Run offline, empty target per
size, no incremental state, observer enabled. At 10M check separately first.
Launch a fresh VM from the output, checking a narrow call and then every
L2 evaluator. No compiler or source in the host timer.

| Source lines | Files | Source bytes | Build s | CPU s | Peak GiB | KAPP bytes |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,983,215 | 4,864 | 64,517,522 | 25.211 | 100.828 | 7.38 | 54,208,326 |
| 5,047,432 | 12,393 | 164,400,914 | 67.908 | 259.125 | 18.99 | 138,154,097 |
| 10,123,337 | 25,020 | 330,898,730 | 141.806 | 545.219 | 38.02 | 280,501,491 |

At 10M the independent cold check exited clean in 47.744 s (239.984 CPU s,
17.33 GiB peak). It spent 13.67 s in analysis and 28.06 s in checking.
The build also checked from scratch. Both observations fall within the
60 s and 180 s time budgets, but the build used 3.17 times the 12 GiB
memory budget. Even the 5M build exceeded that budget.

| Source | Functions | Compact words | Verify s | Link s | First result s | Checksum call ms | Broad ms | Process peak GiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1.98M | 142,555 | 10,464,631 | 2.295 | 1.215 | 3.545 | 0.855 | 128.33 | 1.34 |
| 5.05M | 363,836 | 26,706,980 | 5.795 | 3.320 | 9.173 | 0.726 | 354.07 | 3.38 |
| 10.12M | 727,607 | 53,143,619 | 11.723 | 7.235 | 19.058 | 0.932 | 766.47 | 6.71 |

At 10M, 72,862 functions had generic arguments. The read took 70 ms.
Verification and linking account for nearly all of the wait and already
exceed the 10 s deployment goal. The VM peak includes the broad call
and teardown. The three checksum / broad pairs were 429001812 /
1206661597830, 385220298 / 3218372982134 and 946864695 / 6569498066219.

A [fresh edit](edits.md#isolating-cli-cache-limits-at-10m) can cost almost
the whole build even when only one literal changed. These samples do not
measure 10M JIT, offline publication or repeated edits with live actors.

## Multicore builds at 1M

At `94f2d5bcd`, same Windows release CLI defaults and split game, run
untraced offline dev app builds without incremental writes, separate empty
targets, fixed source paths, warm filesystem, no pinning. No execution.

| Run order | Jobs | Wall s | CPU s | Average logical CPUs | Peak MiB |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1 | 47.524 | 46.516 | 0.98 | 4532.5 |
| 2 | 8 | 37.020 | 58.625 | 1.58 | 4561.6 |
| 3 | 24 | 39.135 | 96.766 | 2.47 | 4630.9 |
| 4 | 4 | 38.371 | 54.516 | 1.42 | 4540.1 |
| 5 | 12 | 36.596 | 72.688 | 1.99 | 4588.8 |
| 6 | 24 | 40.926 | 97.219 | 2.38 | 4636.3 |
| 7 | 8 | 41.340 | 65.781 | 1.59 | 4564.4 |
| 8 | 1 | 47.787 | 46.906 | 0.98 | 4533.1 |

All three KAPPs matched by path and bytes across these runs and two traced
controls. Four and twelve jobs have one sample each. Even the fastest
missed 30 s and every peak exceeded 4 GiB. Adding workers cost CPU without
proportional wall gains. Do not infer an optimal default.

## Eager JIT startup attribution

After `9912349a9`, same Windows machine, release SDK with `stdlib` and
`jit-entry-counts`, Cranelift 0.137.5. Warm files, serial fresh images,
no machine cache. Separate 5k policy diagnostics from 1M uninstrumented
replay. For the former use single game, 200 warm checksums before six
supplied patches and recovery, verify retained closure and rejection.
Three processes per arm, reverse middle order, backend pass timers on,
medians in ms. These were temporary controls.

| Policy | Initial SDK compile and install | Warm checksum |
| --- | ---: | ---: |
| Original | 1,552.8 | 0.1365 |
| Reuse context only | 1,518.7 | 0.1298 |
| Check completed IR once only | 1,292.3 | 0.1325 |
| Both changes | 1,272.2 | 0.1299 |
| Both with single-pass allocation | 1,117.8 | 0.1609 |
| Both with Cranelift speed optimization | 1,404.1 | 0.1302 |
| Both with only rebindable entries | 921.4 | 0.7452 |
| Both without the explicit e-graph | 1,192.8 | 0.1322 |

General-only and single-pass allocation reduced setup but harmed warm
execution. One final IR check and reusable scratch do not imply permission
to drop independent Compact admission. The same 1M KAPP, one fresh run
per binary without probes, shows where the difference appeared:

| 1M KAPP | Before | After |
| --- | ---: | ---: |
| Bytecode verification | 1.154 s | 1.141 s |
| Link with eager JIT | 196.451 s | 143.858 s |
| Through first checksum | 197.632 s | 145.026 s |
| Process CPU at last live sample | 193.88 s | 142.97 s |
| Peak process working set | 3,044 MiB | 3,057 MiB |
| First checksum execution | 0.727 ms | 0.652 ms |
| Broad execution | 34.229 ms | 34.892 ms |

## Reloadable Cranelift AOT

Start with the exact independent single-game KBC. The first
`AotBuild::publish` failed at `lld-link` 16.0.4 with
`too many exported symbols (got 71509, max 65535)`. The publisher
ran 47.892 s (46.781 s process CPU, 1,603 MiB peak). No bundle
was published. The [directory change](../spec/aot.md#bundle-and-trust-contract)
affects the reloadable DLL and its loader. Rebuild both tools against
the same changed native contract. Keep the original KBC.

The second publisher took 48.103 s (47.203 s process CPU, 1,603 MiB
peak). Reading and verifying the input took 1.357 s, preparing the
object 46.420 s and publishing including the linker 0.269 s. This is
a separate offline stage after producing KBC. Process CPU excludes LLD.
Sampling aggregate working sets every 25 ms saw the linker and peaked
at 1,603 MiB. This can miss short peaks and count shared pages twice.
Publication left the KBC byte-identical. The manifest and DLL were
1,430,432 and 83,281,408 bytes. `llvm-readobj --coff-exports --sections`
found one export in read-only `.rdata`. Reading its rows independently
confirmed all 71,509 consecutive slots, 14,435 requiring Core, and
every relocated target in `.text` after subtracting the image base.

Use two release SDK tools built separately with `--no-default-features`,
`stdlib,aot-build` for production and `stdlib,aot-load` for hosting.
Build costs of the Rust tools are excluded. Read with
`CompactArtifact::from_bytes`, prepare `AotBackend::Cranelift` with
one job and publish to a fresh path. In a fresh process install the
standard providers and use `Engine::load_file` on the standalone KBC
or `AotBundle::load` on the absolute immutable directory and
`Engine::link_aot` with `AllowFallback`. Bind both i64 functions to
one actor. Alternate `main_checksum` and `broad_trace` with seed
1234567 for twelve pairs, checking both values every time.

In one instrumented process per route, backend observations reported
2,566 / 264,204 interpreted frames for VM and 2,610 / 271,750 AOT
frames with zero interpreted frames for AOT on every pair. Neither
used JIT. Peak working sets were 710 / 719 MiB. During the last ten
pairs the maximum working sets were 330 / 362 MiB; requested live Rust
allocations were 245 / 252 MiB. Neither measures the other.

Repeat without frame or allocator instrumentation, in AOT, VM, VM,
AOT process order. First result starts before provider setup and
includes loading, binding and the first checksum. Each warm value
is a median of the last ten calls in that process.

| Process | First result ms | First checksum ms | Warm checksum ms | First broad ms | Warm broad ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| AOT 1 | 2,377 | 1.471 | 0.867 | 128.950 | 111.599 |
| VM 1 | 1,761 | 0.703 | 0.440 | 52.569 | 55.889 |
| VM 2 | 1,790 | 0.643 | 0.420 | 54.155 | 52.226 |
| AOT 2 | 2,329 | 1.273 | 0.890 | 116.970 | 113.668 |

Actual AOT entry did not guarantee faster traversal. Do not project this
single graph onto other backends or include offline compilation in startup.

## Mixed package AOT memory

Why retain the smaller control? Cold bodies can own metadata without
bringing all their machine pages into the working set. At `76167f898`,
before a directory reader change, use the earlier mixed generator (six
archetypes, execution seed 1234567), 97,490 / 247,708 / 494,852 lines.
Match a reloadable Cranelift DLL to KBC, load with standard providers and
`AllowFallback`, compare against VM checksums 976577927 / 1956299864 /
110860058. Exclude source, production and JIT from this host.

Windows 11 x64, i9-12900K, 24 logical processors, 64 GiB, Rust 1.100.1 MSVC,
workspace release, default parallelism, `--no-default-features --features stdlib,aot-load`.
No cache flush. The machine was shared. Timing medians cover five fresh
processes through the first checksum, excluding teardown and tracing.

| Artifact and host metric | 100k | 250k | 500k |
| --- | ---: | ---: | ---: |
| KBC / DLL / manifest, MiB | 2.75 / 5.95 / 0.11 | 6.93 / 14.94 / 0.27 | 13.78 / 29.98 / 0.55 |
| Startup, ms | 274.80 | 613.40 | 1194.92 |
| Peak working set, MiB | 101.48 | 228.46 | 435.54 |
| Working set after call, MiB | 57.78 | 122.12 | 213.21 |
| Rust heap peak during load, MiB | 81.60 | 199.87 | 393.51 |
| Rust heap at load return, MiB | 74.02 | 181.75 | 356.84 |
| Rust heap peak during link, MiB | 87.36 | 213.66 | 420.37 |
| Rust heap after link, MiB | 36.23 | 82.90 | 159.80 |
| Rust heap after call, MiB | 36.27 | 82.94 | 159.84 |
| Rust heap after actor and program release, MiB | 4.25 | 4.25 | 4.25 |

Working sets are medians of three fresh validation processes using
`GetProcessMemoryInfo`. Separately, one profiling build with symbols per
size tracked live requested bytes by allocation stack, replacing the old
size on successful resize and retiring frees. Exclude profiler storage.
Independent counters agreed within 0.03 MiB. The heap excludes mapped code
and allocator slack. The two peaks can occur at different times.

**Coverage.** A separate native entry trace counted 285 of 28,599 bodies
at 500k (0.9965% by distinct entry). After the call, `QueryWorkingSetEx`
found 368 KiB of 29.15 MiB DLL text resident, including 157.33 KiB of
unentered bodies sharing pages with entered code. Loading hashes the
whole DLL. Mapped page counts cannot measure file cache use. The other
28,314 native bodies account for 27.87 MiB of PC origins, 16.47 MiB of
prepared instructions and 12.75 MiB of function boxes. Some of those
57.09 MiB may still serve other consumers. The study covers one short
execution per process. Do not budget those bytes as reclaimable without
checking fallback, return, GC, debug and reload uses.

## Step 04 on macOS

21 December 2026, `39b84b5d5`, before `733eb293d` corrected source reload.
The Core panic anchor initially mismatched; regenerate matching LF Core and
Std for this historical comparison. Keep this series separate from Windows.

macOS 26.6.2 arm64 (native), MacBookPro18,2 M1 Max 8P + 2E, 32 GiB,
355 GiB free, AC, 1,387.5 MiB swap in use, 72% reported system-wide
free, no thermal warning. Rust 1.100.0 aarch64-apple-darwin, Cargo
1.100.0, uv 0.12.19, Python 3.14.7. Release CLI defaults, Cargo default
parallelism, dev scripts, Core/Alloc and six standard groups. OS file
cache uncontrolled. Keep this series separate from Windows.

Same two-root seeds and layouts as [Windows](#input-and-controls). Fresh
unobserved processes, one job, empty product caches. CPU and maximum RSS
are for the two single-package publishers; Darwin wait4 reports bytes.
Verify results from a fresh VM after removing sources. First includes read
through checksum. KBC and game KAPP were produced independently.

| Size | Check | KBC | Game KAPP | Viewer KAPP | CPU s / max GiB | KBC first ms | KAPP verify / link / first ms | Checksum / broad ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100k | 4.39 | 7.21 | 7.11 | 7.10 | 14.04 / 0.69 | 162 | 89 / 52 / 155 | 0.54 / 4.26 |
| 250k | 13.02 | 20.00 | 19.98 | 19.62 | 39.44 / 1.68 | 364 | 221 / 138 / 374 | 0.59 / 11.94 |
| 500k | 30.42 | 44.57 | 45.13 | 44.42 | 89.34 / 3.21 | 719 | 465 / 292 / 781 | 1.55 / 28.30 |
| 1M | 82.85 | 113.70 | 114.39 | 112.90 | 226.76 / 6.20 | 1,438 | 926 / 556 / 1,507 | 1.62 / 51.98 |

### Fresh edits and shared suppliers

Graph wall seconds, first unobserved trial. All three rows per size
produce two applications. Clean includes incremental record creation.
Exact restores the whole clean tree and issues all producer commands.
Leaf changes one combat module. Forced starts with empty outputs and
disables incremental work. Prebuilt starts with pairs alone. Delivery
also restores consumer caches and skips supplier commands.

| Size | Layout | Clean | Exact | Leaf | Forced leaf | Private helper | Prebuilt | Delivery |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100k | Single | 14.21 | 0.49 | 14.37 | 13.20 | 14.12 | — | — |
| | Split | 14.25 | 0.49 | 14.08 | 13.09 | 14.06 | — | — |
| | Pairs | 19.17 | 1.14 | 17.55 | 19.07 | 19.17 | 13.72 | 0.78 |
| 250k | Single | 39.60 | 1.08 | 39.33 | 36.43 | 39.36 | — | — |
| | Split | 38.33 | 1.05 | 38.02 | 35.45 | 38.07 | — | — |
| | Pairs | 50.58 | 2.49 | 45.99 | 50.03 | 50.17 | 36.60 | 1.88 |
| 500k | Single | 89.55 | 2.06 | 88.99 | 83.64 | 88.94 | — | — |
| | Split | 86.26 | 2.00 | 85.73 | 79.72 | 85.94 | — | — |
| | Pairs | 108.35 | 4.89 | 100.49 | 107.63 | 108.19 | 78.82 | 3.74 |
| 1M | Single | 227.29 | 3.97 | 226.35 | 215.08 | 226.10 | — | — |
| | Split | 227.20 | 3.93 | 227.32 | 215.06 | 232.18 | — | — |
| | Pairs | 260.32 | — | — | — | — | — | 7.60 |

### Repeatability and scope

At 100k, three fresh trials per group, two roots, seconds. The first
trial was in the main pass. The later two reversed and restored edit
order with the same clean prime. The spread includes machine drift.
Very small deltas cannot establish a speedup.

| Graph | Wall median [min–max] | Median CPU |
| --- | ---: | ---: |
| Single clean | 14.209 [14.188–14.658] | 14.058 |
| Single unchanged | 0.488 [0.486–0.506] | 0.450 |
| Single leaf | 14.615 [14.370–15.098] | 14.477 |
| Single forced leaf | 13.483 [13.204–13.626] | 13.352 |
| Pairs clean | 19.310 [19.167–19.931] | 19.144 |
| Pairs prebuilt | 13.873 [13.721–14.263] | 13.816 |
| Pairs delivery | 0.786 [0.784–0.805] | 0.756 |
| Single clean, observed | 15.130 [14.557–15.163] | 14.949 |

With observation enabled the median single clean time changed by
+6.5%. Keep traced cases separate. Without tracing,
the median leaf rebuild cost 8.4% more than forced with
incremental disabled, while an exact hit avoided 96.6% of clean time.
Prebuilt pairs saved 5.44 s of graph time against producing them afresh.
These are ratios and differences of medians on this workload.

The reduced selection covered 747 cases, only 46 at 1M. The longer manifest
still had 263 pending cases including nine capacity probes. No Mac 2–10M
acceptance follows. For a small counterexample to counting hits:

### Four-package results

The [fresh CLI control](../../benchmarks/README.md#fresh-cli-processes)
uses the named-function fixture and the printing CLI entry. Median wall
ms [min–max], three fresh processes per column, two requested jobs.
Cold incremental publication took 205.6 [199.6–213.4] ms. Each valid
artifact printed the expected 42, 43 or 41. The last two columns use
separate diagnostic processes. A dash indicates an exact delivery hit.

| Input | Primed | Forced | Session checked / rebound | MIR rebound / retained |
| --- | ---: | ---: | ---: | ---: |
| Unchanged | 52.0 [50.6–53.1] | 189.9 [189.7–196.8] | — | — |
| Body | 190.4 [184.9–191.2] | 194.1 [188.0–197.6] | 1 / 4 | 2 / 2 |
| Signature + caller | 188.5 [186.2–190.0] | 193.8 [193.2–199.0] | 5 / 0 | 2 / 2 |
| Additional specialization | 186.6 [182.2–187.1] | 190.4 [189.5–192.9] | 1 / 4 | 2 / 3 |

The body edit still entered 456 body checks including providers and
non-session work. Six retained records matched previous keys and payloads.
The signature edit entered 460 checks. The scheduler saw seven packages
and twelve directed edges including one reciprocal pair. No package was
ready, so all 55 files ran in the serial residual. Project shape alone
does not establish worker activity.

A session hit is not a count of all checks avoided. Compare supplier work,
forced builds and final bytes, not the cache label alone.
