# Startup: which boundary did the work?

[Evidence index](../performance-baseline.md) · [Large deployment](scale.md) · [Warm calls](runtime.md)

A fresh process, a second engine using installed providers, a verified
artifact, and a bound call are different starting states. Preserve file
identity, feature set, publisher and consumer versions, and check the
returned value. These are observations of earlier readers, **not** current
file sizes, trust rules or commands.

## Cold startup and attribution

December 2026 Compact comparison at `1465b8773`, Windows 11 build 26300,
i9-12900K, 24 logical CPUs, Rust 1.100.0 MSVC LLVM 23.1.5, workspace
release O3, default jobs and features, no JIT. Compare `fn main() -> i32
{ 42 }` with a variant printing 42 first. Launch source and stripped
bytecode separately, fresh processes with warm files, shuffled cases,
two warmup rounds then 24 retained per case. Verify zero exit and either
empty stdout or `42` plus newline. Exclude builds.

| Median ms | Scalar | With print |
| --- | ---: | ---: |
| CLI KBC | 84.75 | 85.02 |
| CLI source | 217.66 | 219.16 |

Separate SDK process probe, 24 observations per case: for scalar KBC,
23.77 ms user admission, 42.29 bundled installation, 4.21 link, 0.02 actor
and entry. For source, 44.24 bootstrap, 63.61 analysis, 43.87 combined
preparation, 42.30 installation. A third probe on the two embedded images
found 7.05 decode, 27.77 independent verification and 5.85 canonical encode.
Do **not** add stage medians or substitute them for CLI elapsed time.

**P0.1–3 vs that revision.** Alternate order for 24 fresh pairs per case
after two warmups. Source scalar 219.41 → 176.97 ms, ratio 0.805
[0.778–0.830]; print 222.33 → 176.83, 0.800 [0.782–0.816]. Source had
verified both images twice. Reuse the successful embedded seal in process,
not a failed/cancelled attempt, mutable input or registry authorization.
The two adapter changes were not exercised. Both KBC ranges crossed
parity (87.89 → 86.45 and 88.20 → 86.39 ms). In a different SDK workload
the first engine cost 46.06 ms vs later 3.13; this is **not** a fresh
launch. The historical Windows strict-provenance integration attempt timed
out at 160 s, not a Miri pass. No Windows Lua CLI comparison.

### CLI stage isolation

The post-P0 Windows comparison used an ordinary release process for total
wall time and a separate instrumented copy for stages. Same two programs,
JIT off, warm files, shuffle each round, two discarded and 24 retained
fresh processes per case and binary. Attribute decodes in order: Core then
Std on source, application then Core then Std on bytecode. Framing includes
decode; fingerprinting is outside the three inner artifact intervals.

| Stage (median ms) | Scalar `.kgr` | Std `.kgr` | Scalar `.kbc` | Std `.kbc` |
| --- | ---: | ---: | ---: | ---: |
| Uninstrumented process total | 179.70 | 179.50 | 86.84 | 87.35 |
| Source bootstrap (includes Core/Std checks) | 44.58 | 44.32 | — | — |
| Frontend analysis/check | 64.11 | 64.58 | — | — |
| Checked input admission | 1.96 | 1.97 | — | — |
| MIR lowering and its verification | 25.68 | 25.72 | — | — |
| Compact emission | 1.53 | 1.57 | — | — |
| Independent check of emitted Compact | 15.79 | 15.70 | — | — |
| App envelope + decode | — | — | 3.71 | 3.76 |
| App independent verification | — | — | 16.91 | 16.92 |
| App canonical encoding | — | — | 3.08 | 3.19 |
| Provider install (includes first Core/Std checks on `.kbc`) | 1.58 | 1.54 | 42.32 | 42.75 |
| App link | 3.92 | 3.84 | 4.32 | 4.37 |

The source route does not serialize/re-read the application artifact. The new
split locates its cost in front-end checking, provider bootstrap, MIR and
independent verification, not instruction emission (~1.5 ms). Core/Std first
verification sits under source bootstrap or under bytecode provider installation,
not both. On scalar `.kbc`, the Core/Std verification medians are 11.42/16.16 ms,
decode 3.16/3.39 ms and canonical encode 2.69/2.95 ms inside the 42.32 ms install.
Those measurements inform A1's order but do not authorize an admission shortcut.
No Windows Lua CLI startup comparison was run.

The **separate Apple M1 Max** control on `1465b8773` used release without
JIT, 24 fresh launches per path with warm files and checked 42. Source
186.67 ms vs Lua 5.4.9 at 3.77 ms; precompiled 66.42 vs 3.71 ms. In the
warm suite (seven processes, three warmups, eleven samples) minimal entry
was 88 vs 30 ns and the same Rust callback workload 184 vs 175 µs. The
review did not record all build and scheduling details for that control.
Do not apply its Lua ratios to the Windows timings.

## A1 and P0.4: why pruning was withheld

At that revision the checked prelude brought 36 library modules into the
scalar application's publication set. Its 37 modules, one body and three
words occupied 401,703 B, of which 263,824 B were module contracts. An
experimental 2,119 B projection ran source-free but failed as an unchanged
successor with `MissingModule(kagari-alloc::string)`. The reverse direction
added primitive trait implementations. A dead call still needed an exact
Native binding even after its instructions disappeared. This is a negative
reload witness, **not** an achieved deployment size or current defect.

Before reconsidering the old A1a design against today's [artifact](../spec/artifacts.md)
and [activation](../spec/module-activation.md) contracts:

1. Distinguish visibility from executable/proof closure and lineage members.
   Keep application modules, exports, declared reflection, all selected Script
   bodies and their contracts, including Core specializations, and retained
   demands after DCE. Standalone inspection, AOT and artifact-only Wasm
   must still verify without a compiler or missing provider bodies.
2. Only an exact installed official seal could supply historical Native
   coverage. Package names do not authorize it. Do not expose dependency
   evidence as application reflection or disable future Std installation on
   a reloadable engine. Current Native slots and coverage must both work;
   relaxing a missing-module check is insufficient.
3. Use A → B → C with C **actually missing** an old Native import, retaining
   A/B closures. A two-generation source update can silently re-emit it.
   Run `Iterator::count` source-free and across replacement; reject a
   standalone successor missing a retained Script target. Test scalar ↔ Std
   both ways, source and KBC, DCE demands, tampered cohort, genuine missing
   application module and a new application primitive impl.
4. Test installation skipping (A1b) and canonical re-encoding (A1c)
   independently. Preserve fresh external verification, cancellation and
   canonical errors. A deployment-only policy is a separate decision.

## Warm entry and Host costs

On the same `1465b8773` Windows setup, seven fresh VM/PUC Lua 5.4.9
processes, three warmups and eleven checked samples excluding preparation:
entry 98 vs 37 ns (2.63×), Host callback workload 218.2 vs 180.7 µs
(1.21×). Neither isolates a field setter. Compare a bound call with
entry lookup and actor adoption separately. For setters count allocation
requests in typed commit creation and again at payload erasure; preserve
fallible preparation before mutation, scoped access and exactly-once commit.
Measure parking permission separately from rejection of durable Host storage.
A closure can capture an empty mutable cell and gain a Host edge later;
absence of an inline tail does not prove the absence of traced edges or
proxies. Test alias mutation, reentry, cancellation and stale generations
before crediting a removed scan. These are hypotheses, not priced savings.

### Return framing and other negative controls

Same host, warm release products, seven alternating fresh pairs per suite,
three warmups and eleven samples, no JIT. For calls require both primaries
at least 2% better and five wins each, all median guards ≤1.05. A4a capacity
fit vs post-P0 gave 0.9728 calls and 0.9672 Fibonacci. Dedicated cast
variants lost direct 1.0696 and field 1.0569; exact pair cases (A2a)
reduced the paired cast delta by 3.42 ns without those misses.

**Reject A4b vs A4a+A2a**: re-read only return framing in the 24-byte frame,
keep call-site PC. Calls 0.9986 (4/7), Fibonacci 1.0112 (1/7), arithmetic
1.0384 (0/7). Wide, extension and async tests passed; they cannot establish
a win. Preserve `Await` resume, static retry, self-tail, step and Watch PCs.

Against `346af97b5`, borrowing the current target lease gave closure 0.8948
and capture 0.9410, both 7/7. Against that A3a image, signature classes
lost byte state 1.0780 and direct 1.0568. Duplicating debugger loops lost
calls 1.1472; moving Wide to a helper lost arithmetic 2.5696 (narrower
retry 1.0633), with extra stack traffic in the larger change. A combined
GC predicate lost arithmetic 1.0892. Historical polling differs from
[current execution](../spec/execution.md); none authorizes weaker checks.

## Modular bytecode measurements

MB00 (`4de7dc9ed`) → MB06 (`d585c4a5a`). The six Std groups alone fell from
5,493,988 to 1,358,629 KBC bytes (75.3% smaller). Counting Core/Alloc once,
platform KBC bytes fell 69.1% for Full and 53.7% for Math. The Full host
shrank 3,678,208 bytes. The Core-only host grew 456,704 bytes despite a
smaller image. Hosts include linker and codec code.

Windows 10 Pro 19045, i7-10700F, 16 threads, 64 GiB, Rust 1.100.1 MSVC,
dev O1, default jobs, warm dependencies. Compare embedded images/maps and
PE sizes excluding PDBs for no defaults, math, JSON + random and full Std
hosts. Export separately with source and Std. One VM actor, cancellation off.

## Bytecode size and loading

The [modular bytecode workloads](#modular-bytecode-measurements) above compare MB00
(`4de7dc9ed`) with the initial modular reader. BL00 reproduces that reader at
`80354d108`. BL06 uses the same inputs against the revised compiler and reader from
the 2026-12-14 19:35 UTC+8 working tree. The measured candidate uses the final
layout. Later changes to unordered text map handling and rejection of out-of-order
export names are outside this snapshot.
The Diamond workspace path is fixed within this comparison. Path-dependent source
identities make its BL00 package 39 bytes larger than the earlier run.

Report decimal file bytes. Compile one loose document as `memory:///main.kgr`
with SDK `source,stdlib`, default release lowering, stripped source, once with Core
and once with `with_stdlib()`. Load both outputs and call `add(19, 23)` for 42.
One exports `pub fn add(a: i32, b: i32) -> i32 { a + b }`. The Use control adds an unused
`use core::cmp::PartialOrd;`. Small and Many add `step1` through `step9` or
`step99`, returning the argument plus the suffix. Ten imports `PartialOrd` and
exercises arithmetic, comparisons, a loop and recursive Fibonacci.

| Stripped files | BL00 bytes | BL06 bytes |
| --- | ---: | ---: |
| One, Core / Full | 1,466 / 677,890 | 486 / 486 |
| Use, Core / Full | 72,492 / 677,890 | 487 / 487 |
| Small, Core / Full | 7,994 / 685,512 | 1,273 / 1,273 |
| Ten, Core / Full | 81,546 / 687,381 | 1,643 / 1,643 |
| Many, Core / Full | 72,147 / 748,380 | 8,347 / 8,347 |

One Full also ran on a source-free Core host. The [nine size gates](../plans/bytecode-loading.md#size-controls)
distinguish byte ceilings from the requirement that One match across selections.

### BL06 latency comparisons

Use the Windows i7 configuration above with one interpreter actor, warm file
caches and five alternating fresh-process pairs per workload. Exclude build
and process launch. Install a fresh engine, load twice on that engine, then
stage the changed generation from memory. After publication the same handle
must return 44 for Diamond and 43 elsewhere, up from 42. Early Full and
Diamond rounds overlapped background work. Keep the five additional pairs
separate for those workloads and the two tiny packages.

Each entry is the median of within-pair BL06/reference ratios, not a ratio
of medians. Require ≤ 1.0 before rounding. Packages use **MB00**; the Diamond
application (one KAPP) uses **BL00**, not MB06.

| Workload | Install | First load | Repeat load | Stage |
| --- | ---: | ---: | ---: | ---: |
| Core | 0.849 | 1.089 | 1.019 | 1.002 |
| Math | 0.853 | 0.054 | 0.044 | 0.044 |
| JSON + Random | 0.811 | 0.689 | 0.679 | 0.703 |
| Full | 0.806 | 0.705 | 0.724 | 0.759 |
| Diamond | 0.803 | 0.686 | 0.677 | 0.723 |
| Host | 0.833 | 1.056 | **1.052** | 0.887 |
| Diamond application | 0.742 | 0.586 | 0.591 | 0.598 |
| Core, retest | 0.854 | 1.016 | 1.269 | 1.078 |
| Host, retest | 0.834 | 1.079 | **0.933** | 0.984 |
| Full, retest | 0.773 | 0.698 | 0.687 | 0.688 |
| Diamond, retest | 0.791 | 0.679 | 0.701 | 0.726 |

Host repeat load failed initially and passed on retest. Host first load and
Core first load, repeat load and staging [missed in both samples](../plans/bytecode-loading.md#open-result-for-small-inputs).

### Reader cost isolation

For reader costs use pre-read bytes in a fresh
single-threaded O1 diagnostic process per case, seed directories with the
original, then verify eight artifacts. Force intrinsic and canonical checks
in the fresh arm without changing decoder or directory cache. Reconstruct
the graph, check every function and require equal fingerprints. Diamond's
dependency edit replaces Rules' JSON parse with 21 and drops its import.

| Case | Modules/functions | Intrinsic checks reuse/fresh | Reader reuse ms | Reader fresh ms | Decode ms | Intrinsic ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Full unchanged | 23/213 | 1/23 | 73.50 (71.22–74.93) | 80.65 (78.96–83.10) | 12.34 / 15.92 | 0.008 / 3.89 |
| Full body edit | 23/213 | 1/23 | 74.02 (71.80–88.40) | 79.70 (78.58–84.25) | 12.52 / 16.03 | 0.008 / 3.93 |
| Diamond unchanged | 24/207 | 4/24 | 70.10 (68.13–70.81) | 84.16 (74.79–131.60) | 11.46 / 15.06 | 0.021 / 3.81 |
| Diamond body edit | 24/207 | 4/24 | 69.74 (68.15–74.74) | 77.70 (75.58–84.51) | 11.52 / 14.92 | 0.021 / 3.66 |
| Diamond drop JSON | 4/6 | 4/4 | 0.46 (0.45–0.62) | 0.48 (0.46–0.64) | 0.15 / 0.15 | 0.012 / 0.012 |

On Full, the warm reader still spends 30.50 ms in catalog admission, versus
1.67 ms in the function loop. Even eliminating the whole loop would recover
less than the observed difference between reuse and fresh controls. A body
cache would leave the dominant costs in graph checks and reconstruction.

### Browser products

Release wasm32, default source product vs no-default artifact product,
wasm-bindgen web 0.2.129, Node 24.15.0 Brotli quality 9. Compressed Wasm
fell 1,241,377 → 1,167,215 B artifact, 2,692,925 → 2,634,332 B source.

Run five alternating fresh headless Edge 159.0.4402.55 processes per product
and build, with JS, WASM and the Full package fetched into memory first.
Time module import plus WASM compilation and initialization, then
`BrowserSession` construction, `load_artifact`, and `start` plus `drive`.
Check the completed main result equals 1. Total excludes network and browser
startup. Values are medians in ms with observed ranges.

| Product | Init | Session | Load | Start and drive | Total |
| --- | ---: | ---: | ---: | ---: | ---: |
| Artifact BL00 | 11.3 (10.4–12.0) | 637.3 (586.9–661.3) | 169.5 (161.6–181.0) | 6.5 (6.2–6.6) | 815.8 (773.3–850.6) |
| Artifact BL06 | 9.0 (8.6–10.1) | 487.7 (478.9–500.5) | 101.7 (96.8–110.3) | 6.5 (6.2–6.8) | 604.9 (590.5–626.7) |
| Source BL00 | 42.7 (17.4–51.0) | 608.1 (593.6–676.2) | 165.0 (160.6–208.1) | 6.3 (6.2–6.5) | 830.5 (779.4–879.1) |
| Source BL06 | 53.4 (19.3–57.5) | 514.3 (498.0–558.8) | 99.8 (98.9–104.1) | 6.4 (6.3–6.6) | 673.3 (622.5–726.8) |

Both products reach a first result sooner. Source module initialization alone
has a higher sample median and overlapping ranges. The repeatable separation
is in session construction and package loading.

## Direct source preparation

21 October 2026, `77ef42e8` vs `48f3ba40`, an earlier browser and SDK.
Do not compare sessions to BL06 or mistake local products for network load.

macOS 26.6.2 (25G83), MacBookPro18,2, Apple M1 Max, 10 logical CPUs, 32 GiB RAM;
Rust/Cargo 1.98.1, rustc `48a229ceaefd4985c50990b14116b6d856af0985`, LLVM 22.1.8;
Chrome 155.0.8059.82; Node 22.20.0, npm 10.9.3; wasm-bindgen crate/CLI 0.2.129.
Standard Cargo release profile (opt-level 3), default target directories and build
parallelism, no wasm-opt or custom profile. All builds finished before timing;
no other task builds or benchmarks ran during sampling. Host/browser background
activity, CPU frequency and V8 code caching were not controlled.

The minimal source is `fn main()->i32{42}`. The generic-trait fixture defines
`Echo<T>`, `Pair { number: i32 }`, `impl Echo<i32> for Pair`, and
`read<U: Echo<i32>>(value: U) -> i32 { value.get() }`; main reads a Pair containing
42. It exercises generic trait dispatch, not a broad stress test. Both browser
executions assert 42. The external fixture asserts u64 max and `artifact hello 😀`.

Alternate five fresh contexts per workload in one Chrome process. After
Wasm init, construct a session, compile and execute twice, reset and free;
repeat on another session then compile again on that retained session.
Use one external artifact on both versions in fresh sessions. No discarded
warmup. Sum fresh construction and compile before taking medians. “Current”
in this table means the October candidate only.

All values below are milliseconds, median [minimum, maximum], with five samples
per condition. [Complete observations, product hashes and probe sources](../measurements/compilation-startup-2026-10-21.json)
retain every timing/memory sample, including first-process initialization and the
separate excluded profile. Zero browser execution samples reflect timer resolution,
not a zero-cost execution claim.

| Browser workload / revision | First compile/load | Fresh construction + compile/load | Retained compile/load | External artifact admission |
| --- | ---: | ---: | ---: | ---: |
| minimal / baseline | 2748.8 [2731.5, 2799.9] | 3554.6 [3538.7, 3623.6] | 2574.4 [2556.5, 2606.5] | 541.0 [539.2, 554.3] |
| minimal / current | 708.9 [702.8, 808.4] | 1458.2 [1448.3, 1646.4] | 587.0 [585.7, 688.7] | 142.4 [141.8, 159.4] |
| trait / baseline | 2743.1 [2733.8, 2755.2] | 3543.1 [3536.7, 3572.0] | 2569.4 [2566.6, 2580.2] | 541.9 [540.4, 546.4] |
| trait / current | 717.8 [713.9, 734.1] | 1461.3 [1459.9, 1478.2] | 600.9 [595.3, 611.7] | 142.6 [141.6, 148.3] |

The minimal fresh median met 1,500 ms but the 1,646.4 ms maximum did not.
The 500 ms compile/load target was missed even on a retained session.
First execution rose from 2.6 to 3.8 ms on minimal and 4.3 to 4.6 ms on
trait. Report those separately from compile savings.

### SDK control on the same source

Default SDK source and native features, interpreter without JIT, five
observations in one process per revision, baseline first, no discarded
warmup. With a fresh engine time source check/prepare separately from
runtime load and execution. Independently decode/prepare an external
artifact outside export timing. Old preparation included serialization
of native input. Rebind all URIs, even on the retained engine. Growth
adds 1, 8 or 32 modules calling a shared function returning 42. Check
the sum. Times are ms, medians [min, max].

| Native workload | Baseline source check/prepare | Current source check/prepare | Baseline external decode/prepare | Current external decode/prepare |
| --- | ---: | ---: | ---: | ---: |
| minimal | 4152.2 [4141.7, 4165.1] | 576.9 [570.6, 624.9] | 1536.5 [1526.2, 1553.4] | 181.0 [178.8, 185.9] |
| trait | 4160.5 [4147.0, 4265.1] | 575.7 [574.4, 581.8] | 1532.6 [1528.5, 1554.1] | 180.2 [179.6, 183.8] |
| growth1 | 4292.0 [4277.6, 4297.1] | 584.0 [582.4, 592.7] | 1585.3 [1579.6, 1602.0] | 180.1 [179.9, 180.5] |
| growth8 | 4847.5 [4842.7, 4857.8] | 689.9 [680.1, 739.9] | 1784.3 [1775.7, 1793.9] | 182.8 [181.7, 184.3] |
| growth32 | 6864.0 [6828.9, 6923.8] | 1128.1 [1125.8, 1129.5] | 2446.5 [2437.2, 2455.7] | 192.3 [189.3, 197.2] |

### Retained memory and remaining diagnosis

After source analysis/engine disposal, minimal prepared-program live requested heap
is 5,791,387 bytes baseline versus 2,382,713 current for samples 1-4. The first
minimal sample is 18,700,868 versus 15,292,194 bytes, including 12,909,481 bytes of
one-time global initialization in each executable. Generic-trait prepared retention
is 5,819,191 versus 2,394,746 bytes across all five samples. Old default artifact
preparation retains portable native input; current interpreter preparation does not
request MIR retention. These are whole-route comparisons, not a claim that the seal
representation alone saves those bytes.

All samples after the first return to zero net requested live heap after dropping
program, independent runtime and engines; the first retains that same global
initialization. Current minimal runtime+program median is 49,520,279 bytes versus
52,917,937 baseline (all five observations, including the first, are retained).
Browser minimal linear memory ends at 71,041,024 bytes baseline versus 70,975,488
current; generic-trait ends at 71,237,632 versus 71,106,560. These high-water page
counts do not shrink on reset/free and must not be interpreted as leaked live objects.

## Architecture review measurements, 2026-10-03

These probes use retired APIs. To reproduce the measurements, use a disposable
checkout of `9581f5ad2a754911d1edb92eb35e957a18d7b5df`. Restore just the
probe project from `478df5ff9548bb6980263981c16c65c84d0b872d` at its original
path and follow the README there. Use the baseline lockfile, not the current
SDK. Later changes to verification and registration make these numbers
unsuitable for estimating current startup costs.

```sh
git restore --source=478df5ff9 --worktree -- docs/review-support/architecture-2026-10-03
```

- Apple M1 Max / MacBookPro18,2, 32 GiB RAM, 10 logical CPUs,
  macOS 26.6.2 (25G83), `aarch64-apple-darwin`.
- Rust 1.98.1 (`48a229cea`, LLVM 22.1.8), Cargo 1.98.1; Cranelift 0.132.0 from
  the baseline lockfile. Workspace dev/test O1 profiles with debug information,
  default target directory and Cargo parallelism; default SDK source/native features.
- The isolated worktree initially needed compilation. Timed runs then used warm
  prebuilt executables, serially, with compilation excluded. The desktop was not
  reserved from user/OS activity. One brief standalone frontend harness compilation
  may overlap the first baseline process; it was never executed. New probe runs
  had no competing review build/test jobs.
- Three independent processes per original benchmark/probe. Table centers labeled
  median-of-medians summarize the three within-process medians, not confidence
  intervals.

### Fresh engine or fresh runtime?

At that October 3 revision, `fn main() -> i32 { 40 + 2 }` gave:

| Interval | Samples per process | Median of process medians | Range of process medians |
| --- | ---: | ---: | ---: |
| Fresh engine + source-to-artifact | 21 | 432.671 ms | 427.760–439.009 ms |
| Decode + native-input preparation/verification | 101 | 208.602 ms | 207.840–210.570 ms |
| Fresh runtime + shared-program link + disposal | 101 | 247.197 ms | 241.197–254.334 ms |
| Native compilation | 21 | 97.750 µs | 97.167–100.292 µs |
| Cached native preparation and installation | 101 | 1.750 µs | 1.709–1.833 µs |
| SDK interpreter call | 10,001 | 1.500 µs | 1.500–1.583 µs |
| SDK native call, actual `Native` asserted | 10,001 | 1.834 µs | 1.833–1.917 µs |

The tiny native entry does less useful work than its entry machinery; these numbers
do not predict loop or application speedups. Compilation/preparation and execution
are distinct intervals. Fresh-engine compilation is cold with respect to that
engine's analysis state, not a cold OS/registry cache.

| Live runtimes | Shared prepared program: retained requested Rust heap bytes | Independently prepared programs: retained bytes |
| ---: | ---: | ---: |
| 1 | 11,782,678 | 11,782,678 |
| 8 | 65,612,636 | 94,261,424 |
| 32 | 250,172,492 | 377,045,696 |

These include retained prepared programs, runtimes and links. They exclude RSS,
allocator overhead and executable page mappings. The result demonstrates useful
program sharing and substantial independent per-runtime cost at the same time.

### Construction versus linking: separate System-allocator probe

One warmup and eleven samples per process; fresh runtime each sample, shared
prepared program. Engine creation, compilation, preparation, validation execution
and all drops are outside both timers.

| Interval | Run 1 median | Run 2 median | Run 3 median |
| --- | ---: | ---: | ---: |
| `engine.runtime(default_context)` | 239.872 ms | 239.077 ms | 234.404 ms |
| `runtime.load_program(shared_program)` | 0.658 ms | 0.656 ms | 0.643 ms |

The root module has one function/four instructions and no native imports of its own.
The foundation module carries 53 imports at this baseline. All are linked;
linking remains small beside construction in this workload.

### Interface width: identical selected method, 1,000 interpreted calls

Five warmups and 21 samples per width/process. Each sample includes SDK execution,
one interface construction, 1,000 calls and return-report creation; preparation,
linking and report destruction are excluded. Every result is checked as `1,000`,
and bytecode is checked to retain dynamic interface dispatch.

| Methods in interface | Allocation calls per sample, excluding realloc | Median cumulative requested bytes, same median in all runs | Median of process medians | Range of process medians |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 75,099 | 3,931,475 | 6.181 ms | 6.021–11.254 ms |
| 8 | 243,358 | 13,718,643 | 12.060 ms | 11.952–15.805 ms |
| 32 | 820,246 | 47,460,629 | 31.936 ms | 31.906–58.759 ms |

Requested bytes are cumulative, not peak or retained. Changing interface
width with the selected method held fixed is the reusable control.
