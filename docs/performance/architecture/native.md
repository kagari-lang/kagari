# A · Warm native execution against HotSpot

**Finding.** The official 14-case wrapping run missed both scorecards. The most repeatable large
gaps were Storage and Havlak. Five cases crossed the paired-median limit, with considerably less
separation in CD and DeltaBlue. Richards and Sieve were faster on Kagari. Full-native entry
therefore gives neither a uniform advantage nor a uniform penalty.

## Conditions and acceptance

- Revision `5400d80c9017b1615a23a5a8eb33ec5c94f1a0fa`, clean. macOS 26.6.2 arm64, Apple M1 Max (8
  performance, 2 efficiency), 32 GiB. AC, automatic power, no thermal warnings at the start or
  end. Unpinned desktop, no simultaneous review job, build or profiler. Ordinary system
  applications remained open. Last one-second idle samples 91.0% and 94.6%. Swap used was
  unchanged at 1,375 MiB.
- Stable Rust and Cargo 1.100.0, aarch64-apple-darwin, uv 0.12.19, Python 3.14.7. Locked workspace
  Release, opt-level 3 and fat LTO, default Cargo jobs, ordinary GC. Default kg with JIT.
  Benchmark SDK source, jit, stdlib, vendored Lua 5.4 in binary. No census, dump, public-call
  forcing or private call counter in scored binary. [Worker fingerprints](../architecture.md#reproduction-and-provenance).
  Release target initially empty, CLI build 185.76 s, bench build 154.45 s with shared dependencies. These wall
  times include Rust compilation. They are outside execution scores.
- Java identities and VM were Zulu OpenJDK 17.0.7+7, javac 17.0.7 from the active JAVA_HOME,
  despite a different macOS default installation. Default server VM with -Xss16m, G1, compressed
  references, 512 MiB initial heap and 8 GiB maximum on this host. No compiler pinning. Rust
  benchmark thread 64 MiB and 32 MiB Compact stack limit. Kagari's ordinary managed heap has no
  configured finite quota. These are real default systems with distinct memory policies.
- Standalone 07/11/12 passed 25 Rust tests, 2,880 transition scenarios and 16 intended negatives.
  Storage smoke verified the reduced check input on both engines, one full-native JIT probe and no
  timed samples. Separate KBC. Same Java classes were reused and all class hashes matched. Full
  run built 14 cold KBCs with four compiler processes joined before measurement. Setup 1.12 s
  includes 0.13 s Cargo and 0.71 s KBC. Workers 185.57 s including setup inside each fresh
  process. The latter is not the sum of sample latencies.
- The official run rotated two isolated processes per case per round. Each executed 30 warmups and
  11 unbatched verified samples. Second parser cross-checked manifest sizes, order, binary,
  per-input sources, cache keys, KBC bytes, all 112 worker logs against JSON, 1,232 CSV timings
  and the process medians. All 56 JIT probes had positive JIT entries and zero VM or AOT entries.
  The observed probe uses its own actor and runs before timing. It establishes the driver's route
  criterion. It cannot count every private call or certify every instruction of the later
  unobserved actor. Java JIT here denotes JVM defaults after warmup, without assuming C2 for every
  frame.

## Primary measurements

K/J divides the median of four Kagari process medians by the corresponding HotSpot median. The
paired columns divide within each round first. Each process median is over its 11 samples. Lower
is faster for Kagari. All cases remain in the score, including the least stable ones.

| Case | Full input | Kagari ms | Java ms | K/J | Paired median | Paired range | ≥2× / 4 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| sieve | 3,000 | 29.661 | 31.042 | 0.956 | 0.954 | 0.951–0.960 | 0 |
| mandelbrot | 500 | 38.862 | 37.766 | 1.029 | 1.029 | 1.027–1.030 | 0 |
| nbody | 250,000 | 20.594 | 14.929 | 1.379 | 1.379 | 1.351–1.418 | 0 |
| queens | 1,000 | 21.797 | 11.046 | 1.973 | 1.972 | 1.949–1.994 | 0 |
| permute | 1,000 | 19.742 | 17.327 | 1.139 | 1.140 | 1.137–1.140 | 0 |
| list | 1,500 | 24.983 | 17.436 | 1.433 | 1.435 | 1.428–1.441 | 0 |
| towers | 600 | 26.357 | 17.410 | 1.514 | 1.516 | 1.507–1.524 | 0 |
| bounce | 1,500 | 18.823 | 10.870 | 1.732 | 1.730 | 1.716–1.762 | 0 |
| storage | 1,000 | 97.613 | 18.412 | 5.302 | 5.289 | 3.307–5.437 | 4 |
| json | 100 | 121.846 | 53.863 | 2.262 | 2.267 | 2.125–2.269 | 4 |
| richards | 100 | 41.867 | 72.748 | 0.576 | 0.576 | 0.574–0.577 | 0 |
| deltablue | 12,000 | 21.842 | 10.548 | 2.071 | 2.088 | 1.856–2.218 | 2 |
| cd | 250 | 50.558 | 25.152 | 2.010 | 2.010 | 2.006–2.016 | 4 |
| havlak | 1,500 | 143.880 | 32.437 | 4.436 | 4.432 | 4.285–5.403 | 4 |

| Group | Cases | Geometric mean K/J | Geometric means of each round's pairs | NA07 / NA09 ceilings |
| --- | ---: | ---: | --- | --- |
| Micro | 9 | 1.578 | 1.502, 1.577, 1.577, 1.582 | 1.30 / 1.30 |
| Macro | 5 | 1.889 | 1.879, 1.839, 1.881, 1.989 | 1.80 / 1.80 |
| All | 14 | 1.683 | 1.627, 1.666, 1.680, 1.717 | 1.30 / 1.20 |

All three aggregate bounds failed. The strict
[per-case requirement](../../plans/native-execution.md#scorecard) of paired median below 2× also
failed on Storage, JSON, DeltaBlue, CD and Havlak. DeltaBlue breached in only two rounds. CD was
close on all four. Queens stayed below the line by a narrow margin. Across cases the geometric
mean of the two-pair medians with Kagari first was 1.666, with Java first 1.683. The four
per-round values rose, so process order and temporal drift deserve independent controls. With four
rounds these spreads describe this run and are not confidence intervals.

## Matched controls and stability

All secondary rows retain the official inputs. No secondary result replaces a scored observation.

- In the first four rounds Kagari Storage medians were 98.04, 97.21, 97.54 and 97.68 ms. Java ran
  29.65, 18.32, 18.51 and 17.97 ms. Even the slowest Java process left a 3.31× gap. Havlak had the
  same pattern of much wider Java process variation (26.63–33.72 vs 143.48–144.49 ms on Kagari).
  This does not identify a compiler tier, GC or thermal cause.
- Identical-binary A/A rotated AB/BA on the ordinary wrapping worker, all 14 inputs with four
  rounds of 30+11 per side, same verified KBCs. All 112 processes were full-native. Geometric mean
  of paired medians 1.00074. Per-case medians ranged from 0.9991 to 1.0064, individual pairs
  0.9762 to 1.0197. This quantifies ordinary repeatability here, without setting a universal noise
  threshold.
- Checked A vs wrapping B also used the same executable, inputs, rotation and 112 verified native
  processes. Every source matched and all 14 artifact hashes changed. B/A geometric mean of case
  paired medians 0.98764. Bounce 0.893, Queens 0.952 and Storage 0.969 were more sensitive than
  Havlak 0.997, JSON 0.993, DeltaBlue 0.994 and CD 1.001. Towers **slowed** to 1.030
  (1.028–1.035), Permute to 1.011. Changing policy can alter downstream code shape as well as
  checks. The semantic cost is workload-specific. Every primary gap already occurs under wrapping.
- [Independent second full block](replication.md) had 14/14 cache hits, 112 fresh results and
  1,232 verified samples. Four new rounds gave micro 1.583, macro 1.951 and overall 1.706. The
  same five cases failed. Storage 5.393, Havlak 4.895, JSON 2.299, CD 2.007 and DeltaBlue 2.207
  were the new paired medians. Across eight pairs the first four had 8/8 at or above 2×, DeltaBlue
  had 6/8 and Queens 0/8. Neither block is a cross-machine result.

## Preparation and first result

Four fresh process triplets per input, alternating case order, produced 168 successful
observations and a [complete phase table](cold.md). The Kagari witness links the ordinary locked
Release libraries, with the same benchmark SDK and artifact routines. The compile process rebuilds
the source including helpers and the size wrapper in memory and asserts byte equality with the
scored KBC. The load process reads that KBC, verifies it, links the eager backend, creates a fresh
actor, runs its **first** unobserved entry, checks result 1, then checks a separate actor's
full-native route. Java runs the original class with 0+1 and checks its oracle. Page caches are
warm or uncontrolled. First-call numbers exclude process launch, Javac, SDK setup, link and actor
construction. Interpreter and compiler work inside that first Java invocation is included. The
Kagari load process wall time also contains a second actor's probe, so do not use that wall time
as time to first result.

| Case | Source→KBC ms | Verify ms | Eager link ms | First K / J ms | Warm K / J ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Storage | 62.37 | 0.06 | 3.29 | 100.53 / 69.17 | 97.61 / 18.41 |
| JSON | 84.17 | 1.04 | 56.37 | 122.77 / 78.11 | 121.85 / 53.86 |
| DeltaBlue | 85.36 | 0.81 | 69.09 | 69.16 / 81.94 | 21.84 / 10.55 |
| CD | 103.53 | 1.33 | 84.50 | 51.66 / 74.97 | 50.56 / 25.15 |
| Havlak | 86.39 | 0.97 | 62.41 | 142.24 / 150.87 | 143.88 / 32.44 |
| Richards | 71.04 | 0.27 | 13.13 | 42.03 / 87.13 | 41.87 / 72.75 |

The load actor's median SDK setup over 56 processes was 18.63 ms, backend enablement 0.090 ms and
actor creation 0.292 µs. Source SDK setup was 17.95 ms. For CD the eager link alone exceeds one
warm invocation. Caching the KBC still leaves that expense on this eager route. The three macro
cases where the first Kagari **invocation** looks faster can reverse order after setup or warmup.
A cold-service study needs request-level end-to-end timing, matching deployment, heap and reuse
policies. The wall clocks here answer a narrower question.

## What reached the machine

The standard
[per-case diagnostic](../../../benchmarks/suites/awfy/README.md#native-transfers-and-managed-storage)
has a blind spot. Ten cases emitted four groups, including the probe. JSON, DeltaBlue, CD and
Havlak returned correct results on full-native probes but emitted no outer JIT group. The
corresponding census, rest, CD and Havlak coverage checks failed. Direct export recovered JSON
only among these four. The export check failed on the other three. Missing groups cannot be read
as zero work.

Two independent invocations of the same implementation resolve this ambiguity.

1. A public Release witness opens `measure_invocation` around the exact benchmark entry. After a
   separate observed probe, three unobserved calls on one actor must return 1 with a JIT first
   entry and no AOT.
2. A test-only observer inspects the real publication directory in a source-checked Runtime mirror
   and opens the original thread-local census over each whole call. The Core-only attempt failed
   on CD for absent Std math. The completed observer uses the genuine math registration and exact
   checked-in image and map, with the Runtime installer checking authority. Debug test profile opt
   1, same eager Cranelift backend, GC stress feature present but off. The Release build used
   `jit-dump,gc-stats`, including call controls with defaults. All clocks in those observers are
   discarded.

Cross-check compared all 42 calls. Text size between these diagnostic builds, entries, helpers,
physical object counts, bytes, collections, Native leaf attempts, GC transaction kinds and count
fields, pacing, survivors and release rows agreed. The first parser incorrectly required a space
sample on Mandelbrot, which collected nothing. Missing samples now remain absent.

The [admission traversal](../../../crates/kagari-runtime/src/compact/jit/tier/index.rs#L363)
bounds transitive proof work by the smaller of its global work limit and 32 times the root's own
assumptions. Each size wrapper has one. The observed graphs require 51, 142, 165 and 165 uses
respectively, all without a current private proof. Richards fits at 29 and Storage at 7. The JSON
export has 50 uses under 96 and is eligible. The other three exports exceed their budgets. The
[automatic scope](../../../crates/kagari-runtime/src/vm/jit.rs#L404) requires an active private
entry at depth one. The verified general native entry still runs. On warm JSON the wrapper adds
one Runtime transfer over the export. Raising the proof bound to fix logging would enlarge
admission work with no demonstrated execution benefit. Scope observations at the owner of the
requested operation and report route selection separately.

### A third unobserved call after two calls

These work counts describe the third of three invocations. Multi-invocation GC phase alignment can move
considerably. An observed route check cannot estimate these costs. DeltaBlue's probe saw 132,073
JIT entries from Runtime. Its first unobserved invocation also had 132,073, then **4** each in the
next two. JSON's 1,019 on first use became 2. Havlak stayed at 3,340. The diagnostic API also
reports raw calls and events outside ordinary helper sites. Several columns can cover the same
operation.

| Case | Runtime / direct JIT entries | Ordinary helpers | Chain publications / frames | Native general / leaf attempts | Managed objects | Charged MiB | Individual blocks |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Storage | 1 / 5,463,001 | 23,733 | 23,733 / 82,727 | 0 / 0 | 5,462,001 | 330.38 | 0 |
| JSON | 2 / 6,774,400 | 259,017 | 258,074 / 583,591 | 241,975 / 87,000 | 1,606,100 | 39.04 | 241,000 |
| DeltaBlue | 4 / 2,076,624 | 2,380 | 2,340 / 4,619 | 296 / 196 | 780,388 | 24.13 | 136 |
| CD | 405 / 6,322,596 | 8,172 | 7,347 / 36,962 | 2,986 / 106,952 | 2,511,577 | 87.15 | 1,707 |
| Havlak | 3,340 / 11,854,598 | 29,765 | 22,459 / 214,091 | 8,627 / 180,644 | 6,123,522 | 241.81 | 2,064 |
| Richards | 1 / 6,580,701 | 838 | 325 / 426 | 0 / 0 | 3,600 | 0.17 | 0 |
| Queens | 1 / 1,141,001 | 40,004 | 10,001 / 11,001 | 0 / 0 | 40,005 | 1.22 | 0 |

Publication counts include nested materialization. Published frames and finishes balance in all 42
observations. [Transfers](../../../crates/kagari-runtime/src/compact/jit.rs#L50) exclude absorbed
calls. Leaf counts omit raw array fast paths. Managed charge measures object storage, including
rounding, and is separate from retained space or process memory.

| Case | Inline slot hits | Remembered appends | Old-parent slots visited | Dirty cards scanned | Traced objects | Edge slots | Collection commits / rooted stops |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Storage | 1,328,433 | 915 | 262,030 | 0 | 951,812 | 4,858,214 | 185 / 165 |
| JSON | 1,149,467 | 139 | 41,347 | 25 | 152,013 | 326,845 | 22 / 49 |
| DeltaBlue | 653,201 | 50,403 | 167,899 | 154 | 254,431 | 770,293 | 4 / 4 |
| CD | 2,252,101 | 11,661 | 81,329 | 9 | 90,750 | 462,872 | 48 / 43 |
| Havlak | 3,998,554 | 51,750 | 2,956,421 | 1,890 | 2,484,274 | 8,112,454 | 62 / 111 |
| Richards | 2,699 | 0 | 0 | 0 | 0 | 0 | 0 / 0 |

[Remembered counts](../../../crates/kagari-runtime/src/heap/barrier.rs#L46) are successful parent
appends. They omit stores to young parents and already logged parents, including header checks on
the generated path. Even zero dirty cards can coexist with old-parent scans. One stop can include
several collection transactions, and a sweep step need not commit liveness. Storage had 165 Minor,
20 start, 20 finish and 20 sweep transactions here. Havlak had 46 Minor, 9 start, 51 mark, 8
remark, 8 finish and 22 sweep transactions. A window can straddle a cycle. A per-commit mean would
lose the user-visible combination of work.

**Specific interpretations and counterexamples**

- [Storage](../../../benchmarks/suites/awfy/micro/storage.kgr) builds a depth-seven tree 1,000
  times. 4,096,000 dynamic reference-array leaves, 1,365,000 fixed arrays, 1,000 Random objects
  and one Storage explain the entire physical count. There are 5,460,000 recursive child
  assignments from source, yet only 915 parent appends. The only slow helper sites were
  `build_tree_depth` PC 18 (`ArrayRepeatRef`, 18,992) and PC 35 (`MakeArrayRef`, 4,741). The
  generated
  [dynamic repeat](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs#L76)
  can use a [non-collecting Runtime fill](../../../crates/kagari-runtime/src/heap/arrays.rs#L107).
  Those successes are neither ordinary effect callbacks nor fixed-stride inline hits. A zero
  general Native count cannot rule out millions of short crossings. No Storage object used an
  individual block. Tuning large-array admission has no direct target here.
- [JSON](../../../benchmarks/suites/awfy/macro/json.kgr) had 173,900 and 66,900 general Native
  helper calls in `read_string` PC 82 and `read_number` PC 74. The source uses string slicing at
  token boundaries. Together those sites are 99.5% of CallNative helpers. The index array alone
  had 15,700 scalar-repeat effects. The sites establish where to measure provider checks, copies
  and publication, without claiming every Native invocation allocated an individual object. JSON
  has fewer managed bytes than CD but 15.8 times as many published frames and about 141 times as
  many individual blocks.
- [Havlak](../../../benchmarks/suites/awfy/macro/havlak.kgr) copied 10,063,688 bytes through bulk
  moves and flat writers. Hot helper sites include DFS construction, dictionary `at_put`, a
  closure in `chase_predecessors` and vector capacity and growth. Its 2.96 million old-parent
  visits and 2.48 million traced objects make survival a distinct hypothesis from short-lived
  fill. CD also has vector growth, plus tree inserts and arithmetic result objects, yet much less
  tracing. DeltaBlue and Havlak had similar log appends but an eighteen-fold difference in
  old-parent visits. Neither log size nor number of direct JIT calls ranks end-to-end cost.
  Richards wins with more direct calls than Storage. Queens is close to the score threshold with
  40,000 scalar-repeat helpers, even though no collection occurred in this call.
- The [workload manifest](../../../benchmarks/suites/awfy/cases.csv) selects SOM vector for JSON
  and CD, vector and dictionary for DeltaBlue, and vector, dictionary and set for Havlak. The
  scripts also use buffers, Core operations and their own algorithms. These observations do not
  measure the standard collections implementation. Source and identity maps disambiguate repeated
  method names.

### Controlled construction and fill

[One auxiliary program](../../../benchmarks/tools/architecture_cases/fill.kgr) performs 131,072
reference-array constructions, replacing the same 1,024 ring positions. It saves the ring to an
escaping static, verifies every retained length and element, and returns the exact sum. For each
width the comparison changes a length supplied at run time to a repeated explicit literal. All
functions share one wrapping KBC. Census verifies public JIT without interpreted or AOT entries
and positive physical entries. Ordinary calls use the original frozen benchmark's `jit-calls`, one
priming invocation, calibration until at least 20 ms, six warm batches, eleven measured batches,
four fresh processes per side and width with alternating order. The checks and aggregation stay in
the batch. Sums are checked and GC may run.

| Length | Same charged bytes | Repeat ms | Literal ms | Literal / repeat median [range] | Literal inline hits |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 | 2,105,384 | 0.640 | 0.383 | 0.597 [0.595, 0.599] | 128,942 |
| 4 | 6,299,688 | 0.761 | 0.466 | 0.612 [0.611, 0.615] | 127,806 |
| 5 | 6,299,688 | 0.805 | 0.469 | 0.583 [0.565, 0.604] | 127,806 |
| 7 | 8,396,840 | 0.816 | 0.501 | 0.616 [0.611, 0.652] | 128,873 |
| 8 | 16,785,448 | 1.010 | 0.746 | 0.739 [0.738, 0.740] | 126,042 |
| 10 | 16,785,448 | 1.065 | 0.773 | 0.726 [0.724, 0.738] | 126,042 |

Every side made 131,074 objects, including setup. Dynamic repeat had one inline hit and zero fixed
reservation callbacks per invocation. At width four its hot construction site transferred to the
ordinary effect only 61 times. The faster literal already exploits known shape. The change also
changes code size, fill lowering and slow-path cadence. It cannot price a call in isolation. Equal
bytes and equal stores with unequal times contradict a pure allocation-volume account. The 7→8
jump also doubled charge at a stride boundary. Neither change licenses substituting a literal for
an arbitrary length, speculating past a trap, duplicating the element expression or projecting
this speedup onto recursive Storage.

### Independent stacks on the ordinary worker

These 32 isolated fresh processes were **only** for stack sampling. No other experiment ran with a
profiler. Every full-size wrapping worker verified its result and full-native probe. All its
timing output is excluded. The sampler waited 30 expected invocation times plus 0.5 s from launch,
then sampled for four seconds using macOS `sample` at requested intervals of 1, 2, 1, 2 ms. This
approximate positioning avoids attributing samples to particular scored iterations. The middle two
rounds reversed case order. Parsing selects the unique thread with `invoke_machine_entry`, removes
waiting threads, subtracts children to recover exclusive leaves and checks that the sum equals
that thread's sample count. Rust symbols were demangled with the system c++filt. The table gives
medians of four per-process percentages.

| Case | Samples | Collector | Repeat ref | Reserve or buffer | Publish or finish | Native call | Unsymbolized under machine entry |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Storage | 8,972 | 16.3 | 41.7 | 0.5 | 5.1 | 0.0 | 30.3 |
| JSON | 8,954 | 2.0 | 0.0 | 1.1 | 32.6 | 28.7 | 32.5 |
| DeltaBlue | 8,827 | 20.5 | 0.0 | 3.5 | 1.8 | 2.0 | 68.2 |
| CD | 8,913 | 3.1 | 0.0 | 2.9 | 5.5 | 2.2 | 81.8 |
| Havlak | 8,730 | 25.8 | 0.0 | 9.2 | 9.7 | 4.3 | 44.6 |
| Richards | 9,019 | 0.0 | 0.0 | 0.0 | 0.1 | 0.0 | 99.7 |
| Queens | 9,017 | 0.0 | 0.0 | 0.0 | 4.8 | 0.0 | 83.3 |
| Mandelbrot | 9,025 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | 100.0 |

The groups are mutually exclusive according to active stack ancestry, with collection taking
priority among symbolized leaves. For example a collector below an effect is counted once. The
unresolved column is compatible with execution in anonymous JIT memory. It does not identify a
specific operation, inlined instruction or branch. A rounded zero means little or no sampled
presence. Inlining into Rust symbols and missing unwinds limit attribution. Wall-clock sampling
includes system stalls. The percentages represent these stacks only.

Storage's `repeat_ref` group spanned 40.6–41.9%. The group contains reservation, initialization
and return bookkeeping below the Runtime callback. It does not isolate write bandwidth. JSON's
publication group spanned 32.5–33.6% and its Native call group 27.6–28.8%. Havlak's collector
group spanned 25.8–26.5% versus CD at 2.5–3.4%. CD has no demonstrated dominant Runtime helper.
Inspect relocated code and program algorithms before changing its collector policy. An aggregate
“full-native” bit would conceal every one of these differences.

### Does expansion buy execution time?

The saved worker pair ran wrapping, full, four 30+11 rounds per side. Both entrypoints are small
symmetric shell launchers that exec the same frozen Release binary built with only
`jit-call-controls` added. Hashes and settings include the two launchers that the driver hashes. A
defaults to ordinary planning. B sets `KAGARI_JIT_NO_INLINE=1` before process start. This disables
expansion, including recursive unfolding and guarded prefixes, while self-tail restart and local
scalar replacement remain available. Census with expansion disabled is independent of these
timings. Pair verification checks KBC equality, rounds, process order and full-native probes.

| Case | Disabled / default median [range] | JIT entries default → disabled (millions) | Extra managed objects in diagnostic call |
| --- | ---: | ---: | ---: |
| Storage | 1.055 [1.033, 1.057] | 5.463 → 9.560 | 0 |
| JSON | 1.000 [0.997, 1.008] | 6.774 → 6.895 | 0 |
| DeltaBlue | 1.087 [1.082, 1.093] | 2.077 → 7.574 | 140 |
| CD | 1.387 [1.382, 1.390] | 6.323 → 26.429 | 825,493 |
| Havlak | 1.088 [1.084, 1.092] | 11.858 → 28.797 | 392,424 |
| Richards | 1.563 [1.560, 1.566] | 6.581 → 24.075 | 0 |
| Permute | 2.070 [2.062, 2.080] | 3.621 → 18.740 | 0 |

The geometric mean penalty across 14 cases was 1.279×. Mandelbrot stayed at 1.001×. NBody improved
to 0.987× [0.964, 0.994]. CD lost both call expansion and downstream object elimination, so
dividing the time change by the extra calls would misprice transfers. Richards and Permute are
cleaner controls for call and surrounding code changes. The large original gaps respond less than
two of the already competitive cases. Removing current expansion does not measure the marginal
benefit of a larger budget.

Two partial budget comparisons verify another 72 full-native rows per cap, four fresh 30+11 pairs
across nine cases at default 256 vs 128 and 64. The diagnostic 128 and 64 calls used the same
setting as their respective paired runs. These are selected interventions with no suite score. CD
took 1.078 [1.072, 1.079] and 1.133 [1.132, 1.135]. Both lower caps raised object count by
825,236. Bounce was 1.010 then 1.409, Richards 1.018 then 1.164, DeltaBlue 1.011 then 1.046.
Storage, JSON and Havlak stayed within 1% in paired medians at both caps. Some budget changes
alter emitted bytes without changing transferred work. The binding evidence for CD is a reason to
keep a profitable expansion and its downstream scalar facts together. It does not justify a
universal higher threshold.

## Which HotSpot work matters?

The separate JVM logs use the identical classes and 30+11 protocol with compilation, inlining, GC
and safepoint logging. Parsed logs identify level-4 compilations in every application. For example
Storage had 3 level-4 compilation records outside JDK prefixes, JSON 29, CD 62 and Havlak 71, with
2, 2, 17 and 30 respectively marked non-entrant somewhere in those processes. This includes
terminal protocol work. Storage's recursion showed both hot inlining and depth refusals. G1 logged
23, 20, 11 and 17 pauses respectively, summing to 15.25, 18.68, 7.62 and 27.92 ms across each
entire process. Richards and Mandelbrot had no logged GC pauses. Neither clock nor retirement
event is synchronized to scored samples. A logged compilation establishes availability, without
establishing the tier of every call.

Three single-switch controls each used seven cases including computational and allocation-light
controls, four fresh alternating pairs, 30+11, -Xss16m and the original AwfyRunner and class
hashes. Ratios are disabled/default with full paired ranges. The defaults have all three switches
on. The last two columns come from **different** worker processes using the same benchmark class,
size, verification routine and 30+11 counts. Values are median bytes per complete invocation from
four JVM medians under default flags and allocation elimination disabled. The
[JDK counter](https://docs.oracle.com/en/java/javase/17/docs/api/jdk.management/com/sun/management/ThreadMXBean.html#getCurrentThreadAllocatedBytes())
approximates heap bytes on this thread, excluding native memory and other threads. Kagari counts
managed charge. These are distinct accounting boundaries.

| Case | Elimination off | TLAB off | Initial card reduction off | Default B | Elimination off B |
| --- | ---: | ---: | ---: | ---: | ---: |
| mandelbrot | 1.001 [0.998, 1.022] | 0.999 [0.971, 1.000] | 0.998 [0.997, 1.022] | 0 | 0 |
| storage | 3.979 [2.785, 5.299] | 26.638 [26.349, 27.248] | 1.441 [1.021, 1.990] | 213,672,000 | 239,880,000 |
| json | 1.000 [0.968, 1.011] | 11.517 [11.243, 11.810] | 0.995 [0.983, 1.013] | 151,322,400 | 151,322,400 |
| richards | 0.998 [0.995, 1.000] | 1.005 [1.004, 1.007] | 0.999 [0.999, 1.000] | 115,200 | 115,200 |
| deltablue | 1.120 [1.007, 1.269] | 4.340 [4.172, 4.575] | 0.999 [0.954, 1.168] | 12,338,088 | 16,946,848 |
| cd | 1.070 [1.061, 1.089] | 9.316 [9.157, 9.400] | 1.044 [1.037, 1.050] | 78,494,408 | 103,766,848 |
| havlak | 1.079 [0.899, 1.128] | 14.870 [14.847, 16.875] | 1.004 [0.840, 1.080] | 165,404,800 | 195,640,448 |

-
  [HotSpot's C2 escape graph](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/escape.cpp#L227-L306)
  handles escape, scalar replaceability and memory-graph splitting.
  [Macro expansion](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/macro.cpp#L973-L1006)
  requires further checks including safepoint treatment. Turning off `EliminateAllocations` is a
  broad code-generation intervention. JSON had identical allocation and almost identical time. CD
  allocated 32% more under the alternate flag but slowed 7%. Havlak default allocation alternated
  between 160,934,176 and 169,875,424, with its paired time range crossing 1.0. A median of those
  modes is not a new observed allocation shape.
- Disabling
  [thread-local allocation](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/macro.cpp#L1069-L1188)
  also changes placement, synchronization and collector interaction. It penalizes the allocating
  cases far more than Richards and Mandelbrot. W6 already has inline slot reservation and
  existing-page leaf paths. The 26.6× Storage penalty is the cost of removing a JVM fast path in
  this configuration. It gives no estimate of the return from moving Kagari objects or adopting a
  global bump-pointer design.
-
  [G1 store handling](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/g1/c2/g1BarrierSetC2.cpp#L342-L449)
  distinguishes initialization from general mutation. Disabling `ReduceInitialCardMarks` changed
  CD by 4.4% and Storage by 44% with a wide spread. JSON and Richards barely moved. This perturbs
  JVM code and policy as a whole. It cannot price one W6 barrier. The matched W6 fill study and
  dirty-parent counters give more direct Kagari evidence.

### Storage falsification on the reference side

Does the JVM avoid creating the tree? The following is **counterevidence to that broad
explanation**, with no change to the scored source or results.

Forced escapes put 16,384 objects at a time into preallocated escaping slots and require two equal
final current-thread deltas after four priming passes. Default and elimination disabled agreed.
Object arrays with one or two references used 24 bytes, lengths three and four used 32, continuing
to 56 at nine and ten. The measured Random and boxed result used 16 each, and a three-capture
closure of the relevant shape used 24. Replaying the upstream RNG for 4,096 leaves predicts
163,408 bytes. The 1,365 internal arrays add 43,680. With Random and boxing this predicts 207,120
per tree. One closure per internal node gives 239,880. The original
[Java Storage](../../../benchmarks/upstream/awfy/java/Storage.java) calls `Arrays.setAll` with a
capturing lambda.

The independent loop control retains the size, RNG, recursion, result object, array lengths,
reference writes and 5,461-node oracle but uses explicit stores. All four process medians in
**each** allocation arm agreed exactly in this second measurement. The loop allocated 207,120,000
bytes at either setting. Upstream allocated 213,672,000 by default and 239,880,000 with
elimination disabled. The residual over 207,120,000 is consistent with 273 and 1,365
twenty-four-byte captures per tree. Aggregate counter agreement cannot prove individual allocation
identities. The experiment gives no reason to assume all or most tree arrays vanish.

Separate timing used fresh processes, reversed class order, balanced flag order, equivalent 30+11
verification and the original AwfyRunner. The **lower** allocation loop took 88.75, 89.18, 143.00
and 166.75 ms under defaults, compared with 18.04, 18.15, 18.09 and 18.35 ms for upstream. The
median within-round ratio was 6.41 [4.91, 9.09]. Disabling elimination had an unstable impact on
the loop (1.07 [0.52, 1.87]) and worsened upstream (5.63 [5.15, 12.97], including a 234.67 ms
process). These variations are part of the result. This auxiliary program changes recursion shape
and compiler opportunities as well as captures. It cannot replace the official comparator or
establish a portable preference for lambda syntax.

Changing the C2 recursive inlining limit independently from default 1 to 0 kept other flags
unchanged. With four new process pairs each, upstream slowed by 4.73 [4.21, 9.13] and the explicit
loop sped up to 0.70 [0.37, 0.96]. Each observation includes a fresh 30+11 verifier. Separate
compilation logs showed hot inlining decisions referencing the recursive helper changing from four
to two for Storage and three to one for the loop. These are log lines, not dynamic calls.
HotSpot's
[size and frequency policy](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/bytecodeInfo.cpp#L108-L170)
operates in a profiled caller context. This controlled reversal and the unchanged loop allocation
are strong evidence that method shape matters to this reference. The exact compiled branch,
barrier, spill or allocation fast path responsible still requires emitted-code analysis. It would
be premature to transfer a recursive depth constant between these engines.

## Collector time under the actual AWFY input

Only `gc-stats` was added to the ordinary Release build. The timer witness used the same wrapping
KBC, separate successful full-native probe and **four** fresh 30+11 actors per case.

Rows show the median and range of four **actor averages**, in ms per invocation, across all 41
calls after dropping the probe. The worker does not label warmups separately on stderr. Count each
`GC_POLL` once, including preparation and any contiguous transactions and excluding diagnostic
writes. Publication before the poll, mutation, allocations, bank renewal and teardown are outside.
Transaction trace and sweep columns cut across ages. The Minor column instead selects transactions
by kind and includes their own trace and sweep. Do not add it again. The final maximum is over
individual whole polls.

| Case | Whole GC ms [range] | Trace ms | Sweep ms | Minor transaction ms | Polls / 164 calls | Max poll ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Storage | 18.394 [18.361, 18.429] | 15.972 | 2.308 | 16.804 | 27,088 | 0.362 |
| JSON | 5.581 [5.571, 5.609] | 2.241 | 3.310 | 4.655 | 7,212 | 0.434 |
| DeltaBlue | 5.019 [4.998, 5.058] | 4.492 | 0.513 | 3.433 | 2,108 | 1.592 |
| CD | 2.069 [2.053, 2.077] | 1.472 | 0.547 | 1.819 | 7,144 | 0.159 |
| Havlak | 42.087 [41.950, 42.492] | 36.710 | 5.222 | 24.666 | 18,816 | 1.732 |
| Richards | 0.002 [0.001, 0.002] | <0.001 | 0.001 | 0.002 | 12 | 0.048 |

No Full occurred in these 56 timed actors. Richards had no collection on its third diagnostic call
but 12 polls over this longer window. The short census alone would miss them. The trace-heavy time
in Havlak and DeltaBlue and modest GC in JSON align with the independent stacks in direction. JSON
spends more collection time in sweep than traversal even though overall GC is small. A typical ~42
ms of GC service on Havlak is material relative to a ~111 ms cross-engine gap. Storage's ~18 ms is
well short of its ~79 ms gap. These are checks of scale across **different processes, builds and
windows**. Subtracting a timer value from the ordinary median would not estimate a GC-free
execution.

## Architecture verdict and next discriminating experiments

**What the language commits to.** A returned tree or array must present the right type, length,
identity, elements and aliases. A committed reference write that precedes a trap must still be
visible. Charge and GC must respect the configured quota, roots, weak state, failure and reentry.
Materializing every child bank on an effect-free path is a representation choice. The same
distinction applies to publication at effectful calls. A comparison may collapse banks or avoid
some allocation work only while it proves all live inputs, return destinations, identity, trap
positions and observable decisions. A new preparation can consume checked facts. Revocable
ownership, current body selection and remaining capacity can change between uses.

**Proposals.** The independent [07](../../plans/proposals/architecture/execution-engine.md) and
[12](../../plans/proposals/architecture/native-backends.md) counterexamples require exact
transfers and recovery. Measurements show the cost of publication in particular paths, especially
JSON. They provide no general argument for merging VM and private frames or rewriting every
transfer. The missing-outer case is an immediate instrumentation issue, separate from the
correctness of the private proof cap. For
[11](../../plans/proposals/architecture/native-optimizer.md), the CD budget cliff is consistent
with a joint effect on calls and downstream object optimization. The measured behavior supports
preserving valid facts after rewriting. No runtime test here establishes the cost or correctness
of the proposed optimizer transaction. For
[08](../../plans/proposals/architecture/object-and-value-model.md) and
[09](../../plans/proposals/architecture/managed-memory.md), the fixed-literal difference and
stride boundary motivate measuring storage, transport and publication separately. They do not
validate a new default allocator, pointer width or promotion age. No comparison with a changed
production implementation was authorized.

### Ranked experiments

| Rank | Intervention to isolate | Integrated evidence | Counterexample that must remain |
| --- | --- | --- | --- |
| 1 | Hold storage and pressure fixed while changing how dynamic reference runs are initialized. | Escaping arrays and [stack attribution](#independent-stacks-on-the-ordinary-worker) | Equal charge did not give equal time. [Fewer Java bytes](#storage-falsification-on-the-reference-side) did not reliably improve time. |
| 2 | Hold operation and input fixed while varying required bank publication. | [JSON work](#a-third-unobserved-call-after-two-calls) and [Native stack groups](#independent-stacks-on-the-ordinary-worker) | Disabling expansion barely moved JSON. A Host call that allocates or reenters still needs complete roots. |
| 3 | Hold allocation fixed and vary age-crossing reachability, then dirty writes. | Whole-poll service and [W6 lifetime controls](memory.md#fixed-churn-graphs) | CD and JSON have small poll totals relative to their elapsed gaps. Shorter first service can leave more work in later calls. |

1. **Separate dynamic reference fill from storage in the generated path.** Hold layout, bitmap
   supply and pressure policy fixed. On the same escaping workload, compare a proven short run
   with a shared helper supplying an initialized slot and separately measure a no-claim dry pass
   on preexisting storage. Count class exhaustion, ceiling misses, initialization bytes and slow
   transfers explicitly. Test varying and opaque lengths, immediate vs managed elements, a
   retained old ring, a large array, failure and a held-out non-tree workload. Primary support
   comes from the 41.7% sampled group, equal-charge paired control and zero individual Storage
   blocks. The result could favor a local lowering change. A new storage owner would require
   distinct evidence on refill and fragmentation.
2. **Price precise publication at a checked Native boundary.** At the two JSON token sites
   separate registry/argument work, construction, copies and bank publication. Vary only the need
   for materialization using an installed, immutable non-reentrant operation and a separately
   rooted allocating control. Compare saved-callee state and root maps to the normal path under
   collection, failed admission, typed bounds errors, synchronous reentry and replacement. Check
   Richards, CD and real string-heavy clients. The sampled 32.6% publication and 28.7% general
   invocation groups are targets for decomposition. Converting every string operation to a
   noncollecting leaf would violate the premises.
3. **Separate tracing and surviving edges from escape opportunities.** Preserve the age policy.
   Match allocated bytes and change retained ring/alias topology and old-parent writes
   independently. Compare total rooted stop time, surviving bytes by site, revisit work, peak
   charge, idle backlog and full recovery under quota. Include Havlak and DeltaBlue and a
   long-lived graph, with CD and JSON as negative controls. Establish whether fewer escaping
   objects actually shorten marking or simply shift costs to another stop. [B](memory.md) tests
   the baseline dimensions. K=2 needs an independent old-to-young and weak-state proof, even after
   a positive timing result.

Keep the paired smoke, exact artifacts, all full-native checks, A/A, repeated full score, held-out
applications and the [reload and cancellation failures](lifecycle.md) in the acceptance design.
Explicitly compare setup, code footprint, pressure and tail regressions. The existing synchronized
versus incremental collector, alternative stack ABI, changed GC algorithms, other CPU
architectures, AOT/LLVM and cross-vendor JVMs have no matched treatment in this study. The prior
[performance results](../native-workloads.md) are context only.
