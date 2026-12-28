# Native controls: execution, deployment and scale

These are revision-specific controls for the [Native plan](../native-execution-architecture-design.md).
Use [workload evidence](native-workloads.md) for W6 and the
Windows wrapping score. Do not splice workers, arithmetic policies or
hardware. Commands describe reproductions, not validation of this document.
Use the current [benchmark guide](../../benchmarks/README.md) when flags change.

## JV00 and JV07

JV00 at `c3f7c69a7` used macOS 26.6.2 arm64, M1 Max (10 logical CPUs,
32 GiB), Rust/Cargo 1.100.0, LLVM 23.1.5, Cranelift 0.137.1, locked
workspace Release, default build parallelism, source/JIT/stdlib, normal GC,
cancellation off, warm Cargo cache and sequential unpinned workers.
With frozen micro inputs, vary only `opt_level` (`none`, `speed`,
`speed_and_size`) in fresh ABCCBA order, reversing case order halfway.
Direct took 4.675/5.287/5.333 ns per unit, preparation including link
23.62/27.32/27.25 ms. The smaller 40-instruction loop replaced a 45-op
path with a longer dependent chain. The two optimized settings emitted
identical text on several kernels. No universal compiler setting follows.

JV07 compared that build (A) to `fa09851ee` (Z), same configuration and
lock. Full KBC matched across all 14 files (19,309,334 B; SHA-256 over
sorted `stem SPACE lowercase_sha256 LF` records:
`1f08147a8b093dac90d1ef4045bab5f9f331a68c462114f4dd4248c467da2836`).
A used cached artifacts; Z rebuilt with four producers. In regenerated
micro inputs 17 of 46 products differed. Do not mix them with frozen runs.

Alternate JIT then VM and AZZA, VM then JIT and ZAAZ by official case,
one warmup and two samples per fresh worker after the observed probe.
Use adjacent A/Z ratios of process medians. Across 112 processes JIT A/Z
was 13.932×, or 14.230× excluding old mixed DeltaBlue (56 VM entries).
VM elapsed **rose 1.72%**, including DeltaBlue 434.58 → 458.65 and JSON
619.51 → 647.61 ms. `matched --group forms`, `matched` and `micro` used
three fresh processes each, 3+11, divide by batch and N. The helper at
N=5,000 fell from 110.975 to 5.083 ns/unit, but logical entry counts
cannot demonstrate that a machine call survived. Separate Java controls
used Zulu 17.0.7+7, default and `-Xint`, three processes per mode, normal
GC and one workload thread. Do not treat those sessions as paired.

## Java reporting

JV82 traced unstable full-suite Java timings in JV80 to a harness effect. On
Zulu 17.0.7+7, add `-XX:+UnlockDiagnosticVMOptions -XX:+LogCompilation`,
a separate log file per JVM, `-XX:+PrintCompilation` and
`-Xlog:class+load=info` to the full worker command for Storage.
C2 compiled buildTreeDepth at 24 ms. At 1353 ms loading
AsVarargsCollector broke the
[unique concrete subtype assumption](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/code/dependencies.cpp#L160-L165)
on MethodHandle. The log invalidates that compilation, setAll and
benchmark immediately before BATCH. The next buildTreeDepth compilation
follows BATCH. Three independent 30+11 diagnostics showed the same
transition. Havlak also recompiled findLoops. GC pause totals of
2.9–3.6 ms across eleven Storage samples cannot explain the variation.

Keep the same benchmark, oracles, invocations, settings and timers.
Allocate an array of durations before warmup and format all lines
[after the last invocation](../../benchmarks/tools/AwfyRunner.java).
The report can still trigger class loading at that point. The JVM
cannot lose its warmed code to this output during measurement.
The existing runner source digest separates the products.

Alternate the old and new workers in separate processes using
identical upstream classes and the same JVM settings, without logging.
Medians of process medians in ms.

| Warmups + samples | Pairs | Storage before / after | Havlak before / after |
|---|---:|---:|---:|
| 30 + 11 | 4 | 28.15 / 19.62 | 30.23 / 31.36 |
| 90 + 21 | 3 | 82.07 / 79.67 | 31.97 / 33.69 |
| 150 + 21 | 3 | 34.81 / 18.62 | |

Do not infer a speedup. In two 30+121 pairs both workers slowed
near invocation 60 and recovered around 110. The new worker's first
eleven Storage medians were 32.34 and 18.79, samples 60–70 gave
81.12 and 84.81 and the last eleven gave 33.00 and 18.59. In a
separate 90+21 diagnostic, Benchmark.innerBenchmarkLoop reached
level 4 during measurement. Neither warmup count nor that tier
guarantees convergence. Keep the 30+11 full comparison and report
sensitivity to the faster results. Do not substitute the 90+21
slow interval for the reference.

## Nine-case Go control

The earlier checked worker `f7ddc26a2` used the same M1 Max platform,
Rust 1.100.0, Cranelift 0.137.1 and Release features as JV00. Go 1.27.3
darwin/arm64 used default optimization, scheduling and GC. Use
[the local ports](../../benchmarks/suites/awfy/go/README.md), not an assumed
upstream implementation. Run `go_awfy.py --check --group micro` then
`--group micro` with the saved worker; keep `--refs` and `--windows`
separate. Four fresh AB/BA pairs, 2+3, warm Go and KBC caches, one
benchmark goroutine, all 36 JIT probes full-native. Go arithmetic wraps;
Kagari was checked. The independent tree oracle rejected a shifted random
range even when node count still matched.

| Case | Go | JIT | JIT/Go | Pair range |
|---|---:|---:|---:|---:|
| sieve | 27.320 | 33.760 | 1.235 | 1.221–1.248 |
| mandelbrot | 36.434 | 38.522 | 1.057 | 1.056–1.064 |
| nbody | 41.404 | 26.972 | 0.651 | 0.649–0.655 |
| queens | 10.204 | 22.226 | 2.179 | 2.176–2.184 |
| permute | 18.737 | 26.953 | 1.436 | 1.427–1.450 |
| list | 17.349 | 31.500 | 1.813 | 1.788–1.827 |
| towers | 13.479 | 45.265 | 3.358 | 3.355–3.462 |
| bounce | 25.197 | 24.912 | 0.984 | 0.950–1.006 |
| storage | 216.031 | 154.211 | 0.713 | 0.709–0.722 |

The local nine-case geometric mean of paired ratios was **1.310**.
Towers, Queens and List remain the largest gaps. NBody and Storage
favor Kagari in this pairing despite large deficits against HotSpot
on the same machine. Use both comparators. On the separate one-pointer
Storage layout, Go took 171.566 ms and JIT 155.011 ms for a paired ratio
of 0.904 (0.860–0.925). Keep this layout out of the nine-case mean.

## NA00 baseline and attribution

Run on Apple M1 Max, 10 logical CPUs, 32 GiB, macOS 26.6.2 arm64.
Rust and Cargo 1.100.0, LLVM 23.1.5, Cranelift 0.137.1, locked workspace
Release with default build parallelism, SDK source, stdlib and eager JIT,
checked script arithmetic, cancellation off and normal GC. Serial fresh
processes, one driver thread, no affinity or thermal control. Save
[release workers](../../benchmarks/README.md#jit-isolation-controls) before
changing the compiler. Keep diagnostics out of timed workers.

**Checked AWFY at `e6f933387`.** Repeat the [full protocol](../../benchmarks/suites/awfy/README.md)
with Zulu HotSpot 17.0.7+7, default compilation, `-Xss16m`, rotating
engine order, two rounds, 30 warmups and 11 samples. Setup took 11.61 s
including 8.59 s Cargo and 1.79 s for 14 uncached KBCs with four producers.
Workers took 156.87 s. All 28 independent probes saw only JIT frames.
These probes disable private dispatch. Timings use unobserved execution.
Median process medians in ms, ratio of medians, then paired ratios.
Micro **2.020×**, macro **2.881×**, overall **2.293×**. These exceed the
numerical thresholds but are not a wrapping score. The largest individual
gaps are Storage and Havlak.

| Case | JIT | HotSpot | Ratio | Round 1 | Round 2 |
| --- | ---: | ---: | ---: | ---: | ---: |
| sieve | 34.414 | 31.446 | 1.094 | 1.100 | 1.089 |
| mandelbrot | 38.655 | 38.328 | 1.009 | 1.009 | 1.008 |
| nbody | 27.295 | 15.029 | 1.816 | 1.823 | 1.809 |
| queens | 22.432 | 11.275 | 1.989 | 1.970 | 2.010 |
| permute | 27.565 | 17.430 | 1.582 | 1.587 | 1.576 |
| list | 32.072 | 17.607 | 1.822 | 1.815 | 1.829 |
| towers | 45.509 | 17.573 | 2.590 | 2.585 | 2.594 |
| bounce | 24.370 | 11.003 | 2.215 | 2.213 | 2.217 |
| storage | 156.531 | 18.432 | 8.492 | 8.586 | 8.400 |
| json | 126.135 | 55.265 | 2.282 | 2.302 | 2.262 |
| richards | 90.279 | 73.117 | 1.235 | 1.235 | 1.234 |
| deltablue | 38.374 | 10.281 | 3.732 | 3.731 | 3.734 |
| cd | 89.322 | 25.564 | 3.494 | 3.501 | 3.487 |
| havlak | 166.886 | 30.888 | 5.403 | 5.098 | 5.749 |

**Hand CLIF.** The frozen [reference suite](../../benchmarks/tools/jit_reference.py)
ran four rounds with checked arithmetic. Rotate nine worker groups by four
positions and reverse within-worker order on alternate rounds. The six raw
variants combine None, Speed and SpeedAndSize with header and latch tests.
Choose the lowest median legal control per kernel once across all rounds.
Use medians of within-round elapsed ratios and their ranges. Inputs, checksums,
worker digests and KBC digests passed. The driver paused between processes for
builds. Short CLI checks overlapped part of the session. Repeat in isolation
for acceptance.

| Workload | Selected level and kernel | JIT / CLIF | Range |
| --- | --- | ---: | ---: |
| `arithmetic` | `none/arithmetic` | 1.004 | 0.995–1.038 |
| `float_f64_loop` | `none-latch/float_f64_loop` | 1.004 | 0.998–1.035 |
| `branches` | `speed_and_size/branches_divisible_bounded` | 1.060 | 1.038–1.113 |
| `nested_loop` | `none-latch/nested_loop_bounded` | 1.042 | 1.041–1.071 |
| `calls` | `none-latch/calls_specialized` | 1.036 | 1.028–1.067 |
| `forms_concrete_generic` | `speed_and_size-latch/forms_specialized_bounded` | 1.109 | 1.085–1.125 |
| `forms_interface` | `speed_and_size-latch/forms_specialized_bounded` | 1.114 | 1.088–1.162 |
| `array_i32_rw` | `none-latch/array_i32_rw_proven` | 1.084 | 1.077–1.091 |
| `array_ref_rw` | `speed_and_size/array_ref_rw` | 0.879 | 0.869–0.882 |
| `struct_field_flat_rw` | `none-latch/struct_field_scalarized` | 1.011 | 1.006–1.013 |
| `struct_field_rw` | `none-latch/struct_field_scalarized` | 1.016 | 1.006–1.078 |
| `fibonacci` | `speed_and_size-latch/fib_depth_4_bounded` | 1.025 | 1.015–1.041 |
| `switch_call` | `speed_and_size/switch_dispatch_bounded` | 0.943 | 0.942–0.944 |
| `switch_dispatch` | `speed_and_size/switch_dispatch_bounded` | 0.944 | 0.939–0.944 |
| `delta_call` | `speed_and_size-latch/delta_scalarized_bounded` | 1.644 | 1.640–1.676 |
| `delta_pair` | `speed_and_size/delta_pair_scalarized_bounded` | 1.716 | 1.696–1.756 |
| `delta_window` | `speed_and_size-latch/delta_window_scalarized_bounded` | 1.943 | 1.936–1.945 |
| `palette_call` | `none-latch/palette_flat_bounded` | 0.918 | 0.912–0.926 |
| `forms_direct` | `speed_and_size-latch/forms_specialized_bounded` | 1.113 | 1.085–1.125 |
| `forms_helper` | `speed_and_size-latch/forms_specialized_bounded` | 1.109 | 1.083–1.126 |
| `forms_field` | `speed_and_size-latch/forms_specialized_bounded` | 1.106 | 1.083–1.125 |
| `forms_capture_cell` | `speed_and_size-latch/forms_specialized_bounded` | 1.748 | 1.710–1.820 |
| `array_ref_rw_host` | `speed_and_size/array_ref_rw` | 0.881 | 0.875–0.901 |
| `interface_poly` | `none-latch/interface_poly_scalarized` | 1.685 | 1.670–1.750 |

The 17 primary rows give 1.119× as a diagnostic geometric mean.
`delta_pair`, `delta_window` and `palette_call` all screened as folded.
Each chose its expanded control, shown once. The driver correctly withheld
a surviving-call score. The other seven rows are attribution controls.
Keep the delta history storage, capture cell and polymorphic receiver costs
open for SSA, effect and escape analysis. Check the surviving site separately with expansion off.

Reproduce with the [reference driver](../../benchmarks/tools/jit_reference.py).
Record the normal and entry-count workers independently; build without
competing jobs. Do not count alternative denominators twice.

```sh
cargo build --locked --release -p kagari-bench --bin kagari-bench --features kagari/jit-entry-counts
cp target/release/kagari-bench target/jit-entry-counts
cargo build --locked --release -p kagari-bench --bin kagari-bench --example raw_cranelift
uv run python benchmarks/tools/jit_reference.py target/release/kagari-bench target/release/examples/raw_cranelift --entry-counts target/jit-entry-counts --rounds 4
```

## Cranelift feasibility controls

At `d68388753` a standalone Windows x64 probe used Rust 1.100.0, Cranelift
0.137.1 with x86 and arm64 enabled, dev opt-level 1 for the driver and
Speed, verification, unwind info and frame pointers for generated code.
These were correctness and code-generation probes, not throughput tests.

* A platform wrapper called a six-integer private core, which called a
  Rust helper with the platform ABI. Return `(i64, i32)` through a value
  out-parameter and status. WindowsFastcall and Fast each matched the Rust
  oracle for 10,000 inputs on Windows.
* In a separate two-i64-result function, keep an I64 reference live across
  an indirect platform call by dereferencing it afterwards. With a Fast
  caller, the saved root was at SP+32 on Windows x64 and SP+0 in generated
  Apple arm64 code. Both emitted saves and reloads. Making the argument a
  **last use** removed its caller-map entry. The call-site `frame_offset`
  was absent even with frame pointers.
* Load one immutable metadata word on both sides of the helper. With
  aligned, nontrapping, region-tagged loads, `readonly` still emitted two
  loads; adding `can_move` left one. Code size changed 43 → 44 bytes on
  Windows and 60 → 52 bytes on Apple arm64. This does not establish that
  arbitrary metadata can move across a call.

Apple arm64 was cross-generated only. Neither this output nor the Windows
wrapper proves [mixed-stack GC and recovery](../native-execution-architecture-design.md#root-handoff-before-frame-retirement).
The offsets are observations, not platform constants.

## Width and call placement

**Controls.** Same machine and release policy as the baseline. Build
the compiler once and save normal workers outside Cargo's build output
names before switching versions. The [perturbation driver](../../benchmarks/tools/storage_windows.py)
uses identical checked KBC for both workers, fresh serial processes,
alternating direction, a separate observed actor, two warmups and five
samples per process. Use four rounds, with no concurrent builds. For
the zero-arm series, width 0 omits the arm. Add `--rare` to execute it
once at the first leaf of every tree without dropping an RNG update.
That version allocates a different number of words. Use it to check
cold execution and label its extra work separately.

```sh
cargo build --locked --release -p kagari-cli --bin kg
uv run python benchmarks/tools/storage_windows.py target/release/kg WORKER --baseline BASE --widths 16 17
uv run python benchmarks/tools/storage_windows.py target/release/kg WORKER --widths 0 12 13 16 17 24 25 32 33 64 128
uv run python benchmarks/tools/storage_windows.py target/release/kg WORKER --rare --widths 16 17 25 64
```

**Cold placements.** Use the [width and placement probes](../../benchmarks/README.md#cold-sites-and-reload).
The saved Release worker uses the same engine as AWFY. Four fresh alternating
pairs, two warmups, five samples, 10 ms target batches for call placement,
one tree workload per Storage sample. Times are medians of process medians
in ms. Ratios are the median and range of within-pair ratios.

| Shape | Smaller | Larger | Larger / smaller | Range |
| --- | ---: | ---: | ---: | ---: |
| Last hot, 128/129 | 0.00953 | 1.59737 | 167.909 | 166.255–168.282 |
| Last hot, one rare call | 0.00954 | 1.59388 | 167.384 | 165.051–167.816 |
| First hot, 128/129 | 0.06158 | 0.06453 | 1.044 | 0.543–1.055 |
| First hot, one rare call | 0.06223 | 0.06510 | 1.043 | 1.030–1.068 |
| Reference 16/17 | 31.058 | 31.397 | 1.011 | 1.002–1.024 |
| Reference 16/17, rare | 31.652 | 32.292 | 1.019 | 0.992–1.040 |
| Scalar 26/27 | 31.064 | 142.791 | 4.597 | 4.553–4.659 |
| Scalar 23/24, rare | 31.043 | 145.351 | 4.689 | 4.558–4.746 |

These are NA00 at `e6f933387`, not unresolved Storage failures. Repeat
`--scalars --widths 26 27` and `--scalars --rare --widths 23 24 25 26 64`.
The later rare fixture consumes every argument, nine locals instead of the
older eight. Check the first leaf and partial argument values, not just the
visit count. Keep both hot placements, helpers and counters independent.
See [why the fixes differ](../jit-v2-architecture-design.md#scalar-staging-and-expanded-inputs).

### Surviving calls and preparation controls

The [NA05 protocol](../native-execution-architecture-design.md#na05-c-p0-native-call-protocol)
counts actual transfers at each edge. In the historical [four-mode driver](https://github.com/kagari-lang/kagari/blob/d10614a18ac045421cd6ae4ccacbc15852554f73/benchmarks/tools/jit_calls.py),
run a fresh eager worker per row on identical stripped checked KBC. Set
only the listed variables to `1`; leave the others unset.

| Preparation | `KAGARI_JIT_NO_SUMMARY` | `KAGARI_JIT_NO_REGIONS` |
| --- | --- | --- |
| Normal | unset | unset |
| Summary substitution off | 1 | unset |
| Full and partial region expansion off | unset | 1 |
| Both off | 1 | 1 |

The direct increment lost its loop calls only with regions on; the getter
only with summaries on. With both off, direct and managed increments,
stable and alternating interface calls and captured closures each made
50,003 private calls per eligible loop edge, with zero Runtime script
dispatches. The coverage probes saw zero interpreted entries. Count the
one public entry and zero to three private wrappers separately. At
`d798e32e9` the ninth compatible closure and a cold allocation instead
caused 50,003 Runtime `CallClosure` transfers at wire 0 PC 11, **also**
with zero interpreted entries. Removing the branch hid the failure.

`0570b46b3` retired separate summary substitution. The [current probe](../../benchmarks/tools/jit_calls.py)
compares ordinary planning with `KAGARI_JIT_NO_INLINE=1` in fresh processes,
not four independent modes. Use [the documented commands](../../benchmarks/README.md#surviving-jit-calls)
with `jit-dump` for counts. The public probe forces canonical calls; use
the separate warmed actor's final `JIT_ENTRIES`, `PHYSICAL` and `JIT_HELPER`
records. Aggregate private counts cannot distinguish two hot edges or a
direct call from a guarded indirect one. Correlate with the actual loop
and callee in the dumps. For timings use `jit-call-controls` without dumps
or counters. Without that feature the switch has no effect. Local scalar
replacement and self-tail restart are independent. Neither the two modes
nor a growth-cap sweep reproduces the old four-way attribution.

### Expanded scalar inputs

The following isolated `jit_calls.py` comparison against `04121faaa`
varied expanded scalar inputs. On/off denotes expansion, not arithmetic.

**Measurement.** [Reproduction](../../benchmarks/README.md#surviving-jit-calls)
uses the same M1 Max arm64, Rust 1.100.0, warm file cache, workspace
release, default parallelism, checked arithmetic and 32 MiB actor in this control. Use jit-call-controls without counters for
timing. Four serial AB, BA, BA, AB process pairs, six warmups and
eleven samples of at least 20 ms. Median µs per 50,003 iterations,
paired range, median eager binding ms and whole-image text follow.

| Width | µs before → after | Paired range | Link ms | Bytes |
| --- | ---: | ---: | ---: | ---: |
| 26 on | 31.18 → 31.17 | .998–1.012 | 2.41 → 2.38 | 2484 → 2484 |
| 27 on | 245.07 → 31.17 | .127–.127 | 2.54 → 2.42 | 3776 → 2560 |
| 26 off | 237.99 → 237.95 | .999–1.000 | 2.44 → 2.44 | 3876 → 3876 |
| 27 off | 245.05 → 245.06 | 1.000–1.001 | 2.53 → 2.50 | 4000 → 4000 |

At 27 on the ARM64 loop loses the call and twenty stack argument
stores. Verification medians ranged from .358 to .392 ms. Two process
pairs at 27 on measured peak RSS 45.0–45.8 MiB before and 45.1–45.2
after. No separate compiler memory claim. With both substitutions off
both widths retain 50,003 private calls, zero Runtime dispatches and
zero interpreted entries. The per-iteration costs were 4.76 and 4.90 ns
against .62 ns expanded. After a two-order screen of three levels
and two loop forms, freeze speed_and_size with latch. Four fresh pairs
against [called CLIF](../../benchmarks/examples/raw_cranelift/pressure.rs)
gave 1.136 (1.134–1.136) and 1.126 (1.122–1.128). Match the context
argument, stack arguments, checked intermediates, status, PC and sum.
The hand caller uses a constant context and omits actor publication.
Check static machine call counts and both helper and caller overflow
outside timing. This passes the two pressure controls only.

All 80 historical four-mode cases passed locally, including the negative arm and
the independent Storage tree with 5,462 private calls on and 9,560
off at both widths. Storage timing ratios on were 1.024 (.996–1.081)
and 1.015 (.985–1.039). Full DeltaBlue at three warmups and seven
samples measured 25.11 to 25.12 ms. No application win claimed.

## Windows reload baseline

On `d68388753`, Windows x64, i9-12900K, Rust/Cargo 1.100.0 and Cranelift
0.137.1, run the [embedding example](../../benchmarks/examples/embedding_jit/reload.rs)
with the workspace Release profile, default build parallelism, eager JIT,
normal GC, checked arithmetic, cancellation off and one driver thread.
Use warm filesystem caches and fresh actors, code and heaps per process.
Export KBC outside the loop. Check results and routes separately.

```sh
cargo build --release --locked -p kagari-bench --example embedding_jit
target/release/examples/embedding_jit --reload --check
target/release/examples/embedding_jit --reload
target/release/examples/embedding_jit --reload --reverse
```

Run the timed pair twice, alternating normal and reversed actor order.
For allocation controls repeat without `--reload`. Each process doubles batches
to at least 10 ms, warms three batches and takes the median of eleven
per-invocation samples. Rows show the median and range of four within-process
ratios for 5,000 iterations. Each batch verifies the sum of all returned values.

| Elapsed time, numerator / denominator | Median | Range | JIT entries per invocation |
| --- | ---: | ---: | ---: |
| Subscribed / fixed, same current loop | 1.037× | 1.011–1.070× | 1 / 1 |
| Repeated updates / one update, same final helper | 0.985× | 0.969–0.992× | 1 / 1 |
| Current loop with old / fresh state alive | 1.007× | 0.976–1.125× | 1 / 1 |
| Invoking old / fresh closure | **385.75×** | 372.31–392.97× | **5,002 / 1** |
| Struct allocation after / before publication | 1.007× | 1.000–1.013× | 1 / 1 |
| Reference array allocation after / before publication | 0.995× | 0.979–1.009× | 1 / 1 |

The old closure took 566.313 µs against 1.477 µs for the fresh one
(medians across processes). Both called the new helper. The old closure
added 10 after the loop and the new one added 20. [Native admission](../../crates/kagari-runtime/src/vm/jit.rs)
denied private calls to the retained frame, sending each ordinary call
through Runtime. Native entry alone misses it.

First update preparation from KBC, publication and the first call including
adoption took 11.38 ms, 131.6 µs and 8.45 µs respectively in this small
program. These figures cannot predict server pauses. Fixed and subscribed
actors use different Scratch storage, and some arithmetic tests change
constants across publication. Neither comparison isolates the cost of
checking an epoch. Match those controls before scoring.
Async bodies here still ran in the interpreter. No LLVM result is implied.

## Checked AWFY baseline for Route B

The 2026-12-18 run used P0-5 revision `465dd6d58` with a clean
working tree. The final amendment changes only documentation.
The measured Git trees for `crates` and `benchmarks` are
`544a3519c0a627a28cc71b6d94cb740d57a79f54` and
`153f91afc15c31887d1c1b8757bc5f4551e7ecbd`.
Use the same host, Rust toolchain and release profile as NA00. Build the default worker without diagnostic features. This
enables Kagari source, JIT and stdlib. Cancellation is off. Each Kagari case
uses checked arithmetic and normal collection. The release build took
10.33 s. SHA-256 for both VM and JIT was
`5d62716ab24645b29859b28e0e13a9f441132e8226eea087dae8cc91f44ede0d`.

```sh
uv run python scripts/bench.py run awfy --full --engines vm --runs 3 --warmups 30 --samples 11 --overflow-checks on
uv run python benchmarks/tools/go_awfy.py --java target/release/kagari-bench
```

Run VM first, then the [three-engine rotation](../../benchmarks/suites/awfy/go/README.md#comparison-protocol).
Timed processes run serially. Use [all official arguments](../../benchmarks/suites/awfy/cases.csv),
including the 50 additional Havlak recognition passes, and the same result
checks in each round. Each case gets a fresh process per engine
and round, 30 warmups and 11 checked samples at one invocation per
sample. Go, Java and Kagari JIT each occupy each position once.
A separate actor probes routing before JIT warmup. VM probes use
round one. All 42 JIT probes executed only native script frames.
All 14 VM probes executed only interpreted frames. The 168 processes
supplied 1,848 validated samples.

Use [upstream AWFY](../../benchmarks/upstream/awfy/README.md) at
`6ef79b27` and Zulu OpenJDK 17.0.7+7 HotSpot with `-Xss16m`
and JVM defaults. Warmup alone cannot establish C2 compilation or
convergence. Go 1.27.3 targets darwin/arm64 v8.0 with its default
scheduler and collector and one benchmark goroutine. Use the ordinary
[Go layouts](../../benchmarks/suites/awfy/go/README.md#differences-that-affect-attribution).
For example, Storage uses three-word slice descriptors and JSON can
share substring bytes. Java and Go integer overflow wraps. Kagari
keeps its checks. These differences constrain comparisons of generated
code, allocation and GC costs.

The official harness spent 0.11 s
checking the warm release build and 2.00 s compiling all 14
uncached Compact artifacts with four preparation processes.
They exited before timing. JIT then reused the same 14 stripped
artifacts after digest checks. The Java class cache was warm.
The Go build used `go build -trimpath` and took 0.21 s.
VM workers took 1,583.00 s. The three-engine workers took
235.93 s. Both wall times include warmups and startup,
which are excluded from the sample medians.

The [scorecard](../native-execution-architecture-design.md#scorecard) columns divide process-median summaries.
Paired columns divide within each rotated round and show the median
and range of three ratios. The VM comparison is unpaired. Group rows
give equal-weight geometric means of the corresponding per-case
statistics. Below one favors the numerator.

| Case | JIT/Java | Paired Java (range) | JIT/Go | Paired Go (range) | VM/JIT |
| --- | ---: | ---: | ---: | ---: | ---: |
| sieve | 0.894 | 0.894 (0.861–0.922) | 1.049 | 1.049 (1.036–1.066) | 11.10 |
| mandelbrot | 1.026 | 1.026 (1.023–1.026) | 1.061 | 1.061 (1.036–1.061) | 4.84 |
| nbody | 1.380 | 1.380 (1.379–1.381) | 0.498 | 0.497 (0.497–0.498) | 19.00 |
| queens | 2.136 | 2.141 (2.128–2.153) | 2.350 | 2.350 (2.345–2.355) | 25.93 |
| permute | 2.450 | 2.448 (2.378–2.457) | 2.258 | 2.255 (2.206–2.267) | 19.30 |
| list | 2.630 | 2.633 (2.576–2.637) | 2.651 | 2.653 (2.648–2.657) | 14.58 |
| towers | 1.606 | 1.610 (1.595–1.610) | 2.075 | 2.073 (2.060–2.081) | 36.05 |
| bounce | 2.900 | 2.900 (2.841–2.938) | 1.335 | 1.335 (1.322–1.359) | 19.22 |
| storage | 6.604 | 6.561 (6.554–6.685) | 0.549 | 0.553 (0.549–0.554) | 7.76 |
| json | 2.313 | 2.313 (2.024–2.317) | 8.342 | 8.342 (8.320–8.422) | 7.75 |
| richards | 0.727 | 0.727 (0.726–0.727) | 1.180 | 1.181 (1.179–1.182) | 31.88 |
| deltablue | 2.207 | 2.208 (2.146–2.230) | 3.148 | 3.149 (3.113–3.207) | 26.26 |
| cd | 2.797 | 2.793 (2.784–2.798) | 1.526 | 1.529 (1.518–1.529) | 23.85 |
| havlak | 5.058 | 5.058 (4.992–5.094) | 2.165 | 2.173 (2.117–2.176) | 14.60 |
| **micro** | **2.010** | **2.010** | **1.316** | **1.317** | **15.070** |
| **macro** | **2.208** | **2.208** | **2.524** | **2.527** | **18.653** |
| **all** | **2.079** | **2.078** | **1.661** | **1.662** | **16.263** |

## Bounded repair and reload

**R4 results, 2026-12-18.** The baseline freeze used `a84b91afd` as A with
`quick awfy --save r3-local` using the runner from `9530c4649` in
development. Its release executable matched the existing R3 image
byte for byte. B was the clean integration at `dd8a24d01`. We ran
`quick awfy --baseline r3-local`, then
`accept awfy --baseline r3-local --references DIR` through
[bench.py](../../scripts/bench.py) with the completed [Go and Java
rotation](#checked-awfy-baseline-for-route-b) as DIR. Both used the default
locked release worker with source, JIT, stdlib and normal GC. The host
was an Apple M1 Max with 10 logical CPUs and 32 GiB, macOS 26.6.2,
arm64, Rust and Cargo 1.100.0, default build parallelism. Execution
was single-threaded and serial.

| Release worker | SHA-256 |
| --- | --- |
| A | `58f385f4696b311c3574a22c1f423e5bb8d45c3518ac2fada6cacb1facdf1e48` |
| B | `64bb801f6705e46d25cd39fd9bbdae71486fc0a46bdba3c80157dd8368a2df56` |

The daily B command took **82.79 s** with a warm build, including
1.83 s to prepare all 14 missing artifacts on four compiler workers.
Its unpaired B/A screen gave 0.972 VM and 1.009 JIT. The paired
command took **459.19 s** including 0.87 s setup, 398.38 s for the
AWFY workers and 59.87 s for controls. All 28 artifact cache
entries hit. The source and bytecode digests matched each other
across workers and also matched the R1 inputs. Independent
recomputation checked all 112 process logs in order, 560 samples,
28 VM probes and 56 fully native JIT probes. No precision run was
scheduled. Prior incremental release builds took 31.66 s for the
default executable, 17.96 s for the control group including the game
loop and 31.08 s for the cancellation build. Those builds and the
separate correctness and diagnostic checks are outside both commands.

The two round scores were 0.956 and 0.953 for VM, 0.993 and 0.999
for JIT. VM time fell about 4.5% overall. DeltaBlue was 1.7% slower
on both pairs. JIT was close to even. Storage and Bounce improved
while Permute and List were slightly slower. No AWFY case reached
the 5% investigation threshold. These results isolate integration
against R3. The original R1 comparison
used different sampling and feature settings. Do not multiply
the two sets of ratios.

**Cancellation and adoption.** Use the [embedding control](../../benchmarks/examples/embedding_jit/main.rs)
and its reload mode with off/on then on/off and reverse the actor
order on the second run. Each process uses calibrated 10 ms batches,
three warmups and 11 samples. Ratios use process pairs.

| Work | First / second ns | Ratio (range) |
| --- | ---: | ---: |
| Direct loop, on / off | 3,318 / 1,740 | 1.907 (1.903–1.910) |
| Call loop, on / off | 5,179 / 1,765 | 2.935 (2.889–2.981) |
| Scoped read, on / off | 250,206 / 247,075 | 1.013 (1.011–1.014) |
| Old / fresh handler, off | 2,684 / 2,508 | 1.070 (1.070–1.070) |
| Old / fresh handler, on | 5,543 / 5,263 | 1.053 (1.052–1.054) |
| Old / fresh single entry, off | 331 / 155 | 2.137 (2.133–2.142) |
| Old / fresh single entry, on | 361 / 192 | 1.877 (1.851–1.904) |
| Live / fixed loop, off | 1,747 / 1,678 | 1.041 (1.038–1.044) |
| Live / fixed loop, on | 5,213 / 5,124 | 1.017 (1.012–1.023) |

Both warmed 5,000-call handlers pass the 1.20 limit. The cold
selection through the adopted slot and the short old entry remain
observable costs. Current execution with old state / fresh, repeated /
once and unrelated / repeated loop ratios were 0.986–1.015 across the
two modes. Unused Host registration gave 0.985–1.025. The off-mode
live / fixed loop still exceeds the later [1.03 subscription target](../native-execution-architecture-design.md#hot-reload-acceptance).
Keep those costs separate from the warmed retained handler gate.

## Cold division counterexample

Use the NA00 M1 Max platform, Rust 1.100.0, Cranelift 0.137.1, workspace
Release, default parallelism, warmed products, unobserved checked execution.

**Rejected loop-sensitive Cranelift selection, 2026-12-17.** Compile checked standalone functions with
`kg build --release --overflow-checks on`. From zero to `n = 50003`
exclusive sum `inc(i) + 1` with `inc(x) = x + 1`. When `n < 0` return
`n`, `inc(n)` or `100 / n` before the loop. The reference answer for
the timed path is 1250225009. The division is unreachable for this
input only. Test its own path at −5 and check −20.

A cold division raised JIT median time from 23.90 to 28.92 µs. A cold
call or a second helper (`inc(inc(i))`) took 23.90/23.89 µs. VM took
710.92/715.15 µs without and with the cold division, 712.79 with the cold call, 1246.12 with two helpers
and 192.89 with plain `i + 2`. Keep the single-helper recovery rule.
Observation reports 50005 and 100008 logical entries. Neither the JIT
times nor observer counts establish a physical call per iteration.
Six fresh processes per case in alternating orders, one warmup then
five groups of twelve. Check routes separately. Exclude build,
verification, link and first call.

The [selector](../../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs)
rejected the entire function on any surviving integer division or
remainder. Temporarily suppressing that veto in the same binary took
29.04 → 24.36 µs but regressed `inc(i) % 97` from 31.81 to 44.43 µs.
The prototype kept the reciprocal cost control
for divisions on a loop path. For otherwise eligible loops with division,
it asked [Cranelift 0.137.1](https://docs.rs/cranelift-codegen/0.137.1/cranelift_codegen/loop_analysis/struct.LoopAnalysis.html)
for natural loop membership in the emitted CFG, including expansion and
recovery blocks. It reused the flow graph at pass entry. This is a cost
estimate. It cannot discharge a trap or identify execution frequency.
Non-loop and machine-call policy stayed unchanged. A temporary CLIF
control failed first on an exit remainder and then distinguished the
backedge. It tested the discarded policy and was removed with it.

Repeat at `92ef4a3c1` with the candidate, identical KBC per pair, six
fresh processes per version in balanced order, one warmup and five
batches of 24. The baseline has a diagnostic switch at planning only,
set to production policy. Medians include separate link plus eager
compilation times. Measure text for the whole image.

| Case | Warm µs before / after | Link ms before / after | Text bytes before / after |
| --- | ---: | ---: | ---: |
| One helper | 23.95 / 23.90 | 1.41 / 1.43 | 1060 / 1060 |
| Cold division | 28.59 / 24.09 | 1.19 / 1.47 | 1368 / 1172 |
| Cold call | 23.96 / 23.94 | 1.57 / 1.59 | 1276 / 1276 |
| Two helpers | 24.30 / 23.99 | 1.51 / 1.48 | 1196 / 1196 |
| Hot remainder | 31.22 / 31.21 | 1.00 / 1.05 | 1020 / 1020 |
| Packed increment | 24.17 / 23.81 | 0.97 / 0.95 | 1148 / 1148 |
| Packed helper | 24.08 / 23.83 | 1.43 / 1.78 | 1972 / 1784 |
| Player, cold division | 37.30 / 67.67 | 1.64 / 1.83 | 1976 / 1728 |
| Player, cold return | 67.69 / 67.76 | 1.74 / 1.69 | 1624 / 1624 |

Use [array_i32_rw](../../benchmarks/suites/matched/micro_ops/data.kgr)
with the same cold division and iteration argument. Compare `+= 1` with
`values[index] = inc(values[index])`. Both return 1366. For the independent
game control, create a player with 2000000 HP. For the same loop and
negative-input alternatives apply `player.hp -= calculate(i & 15)` where
`calculate(d) = d * 3 + 2`. Require 774985. The cold division improved
the scalar loop (28.47–29.04 to 23.87–25.27 µs), but the candidate
slowed the game loop from 36.69–37.74 to 67.16–70.72 µs. A single
alternating-order pass over the 14 checked AWFY products, both versions
fully native, gave 1.003× warm geometric mean and 765596/765600 text
bytes total. This aggregate hides the independent failure.

**Decision.** Reject the filter. On the original backend, disassemble
the expanded ARM64 entry with `jit-dump` separately from timing.
The fast cold-division product runs 14 instructions from the mask
through the backedge, loading HP after multiply-add. With the cold
return, the optimized path loads HP first and rematerializes 50003
inside the loop, 15 instructions. Both execute one field load, one
checked subtraction, one store and no loop call. This isolates code
generation sensitivity but does not establish a hardware stall cause.
The next experiment belongs in the [JIT scorecard](../native-execution-architecture-design.md#scorecard) work.
Separate exit ordering and range cleanup from e-graph rewriting and
measure loop-carried field dependencies, constant placement and cold
costs independently. Require all three workloads. Do not encode a
special case for HP or the immediate. Keep the original selector and
the known cold-edge sensitivity pending that evidence.

## NI01 local control

Windows 11 x86-64 MSVC, i9-12900K, Rust 1.100.1, workspace Release, default
parallelism and warm dependencies. Use one driver thread and one actor per
backend, source/stdlib/JIT and AOT build. Export a stripped package once;
run VM, eager JIT and Reloadable Cranelift AOT on the same bytes. Separate
export, preparation, publication and loading from execution. Use two warm
calls and eleven timed calls, rotate by eleven kernels, seeds 21–33.
Record routes independently. Compare exact results and numeric policies;
a valid input checksum cannot test an invalid clamp or misordered trap.

At `ffdd2fec4`, use [intrinsics](../../benchmarks/examples/intrinsics/measure.rs)
on this host with lld-link, normal GC, checked arithmetic and cancellation off.
Build `cargo build --locked --release -p kagari-bench --example intrinsics`.
Run `target/release/examples/intrinsics` once for each argument set.

* `1031`, `32768`, `65536`, `131072` for the original 39 controls.
* `65536 dynamic` for guarded and Native clamp with runtime bounds.
* `4096 ascii`, `4096 mixed`, `4096 emoji` for 8, 11 and 14 byte records.
  Buffer and array move 64 overlapping bytes. The original probes read
  the last slot. Current probes check both ends of the moved range.
* `2 large` for two consecutive 1 MiB appends, with and without reserve.

The median and third/ninth samples follow the same rotation as the audit.
Rebuild with `--features jit-dump` and repeat the 65536 and memory cases
for untimed counts. Route and result checks passed at all sizes, with
no VM fallback. Helpers count transfers at compiled sites. Native
invocations can occur inside helpers or leaf bridges. Current leaf counts
exclude raw callbacks, including memmove. Bulk byte counts
cover flat string writes and storage moves. Account for scalar copies
separately. GC live bytes refer to the last collection.

## NI06 library decisions

**Exploratory replacement, not the final implementation.** At `013d336b2`
add the [migration fixture](../../benchmarks/examples/intrinsics/migration.kgr)
and run `65536 migration` under the [NI01 protocol](#ni01-local-control).
Compare the installed definitions with a trial replacing **45** bodies by
Script under the same signatures. The table samples that trial, not 45
accepted replacements. Use [Rust char](https://doc.rust-lang.org/src/core/char/methods.rs.html)
for ASCII membership and the Rust 1.100.1 [f32](https://doc.rust-lang.org/src/core/num/f32.rs.html)
and [f64](https://doc.rust-lang.org/src/core/num/f64.rs.html) angle factors.
Round the f32 degrees factor directly, divide at matching width elsewhere
and keep both original lerp endpoint checks. Ordinary calls still observe
admission, cancellation and current selection.

| Median ns/iteration, installed → 45-body Script trial | VM | JIT | Reloadable Cranelift AOT |
| --- | ---: | ---: | ---: |
| i32 default | 41.2 → 34.5 | 65.2 → 0.20 | 64.6 → 163.1 |
| char default | 53.2 → 43.1 | 63.3 → 0.30 | 64.1 → 161.5 |
| integer min | 40.8 → 63.1 | 0.84 → 0.74 | 1.06 → 172.1 |
| String empty | 52.7 → 92.1 | 0.93 → 0.94 | 1.39 → 184.7 |
| ASCII digit | 74.2 → 78.5 | 69.7 → 1.54 | 71.8 → 172.4 |
| ASCII whitespace | 63.0 → 81.2 | 68.6 → 0.91 | 69.3 → 177.0 |
| UTF-16 width | 62.5 → 60.1 | 67.2 → 0.61 | 68.7 → 176.2 |
| degrees | 53.7 → 50.0 | 67.4 → 0.41 | 67.8 → 161.3 |
| lerp | 60.3 → 63.4 | 69.6 → 0.93 | 71.3 → 164.1 |

**What NI06 kept.** Constant defaults benefited VM and JIT; the JIT could
remove dead arithmetic in this loop. Repeated defaults cost 65,537 AOT
entries instead of one. Integer min and String emptiness regressed in VM
and AOT; both retained their installed scalar contracts. Empty-string
construction is a different operation: `String::default()` stayed in
Runtime for allocation and quotas. Std math kept its selectable provider;
these timings cannot establish offline identity or justify duplicating it.

The declaration audit started at `268d36d1a`. Match each authored Native
declaration once by package, module, enclosing impl and name, including
private functions, distinct widths and optional log, not instantiations
or Host adapters. Compare [Core](../../crates/kagari-core-image/core.map)
and the seven [Std maps](../../crates/kagari-stdlib/image/). These counts
are historical investigation classes, not machine operations or today's
inventory. Verification, not a name match, owns signature checks.

| Review class | Before → NI06 | Disposition |
| --- | ---: | --- |
| Source candidates | 47 → 34 | Move 12 unit, boolean and numeric defaults plus NUL to Core. Remove their generic scalar closure adapter. |
| Scalar | 96 → 96 | Preserve operation identity, width and policy. |
| Guarded | 17 → 19 | Retire `char_byte`; add `write_text`, `write_char` and `copy_prefix`. |
| Result shape | 157 → 157 | Preserve observable construction and faults. |
| Algorithms | 76 → 76 | Keep algorithm and precision policy. |
| Runtime | 72 → 72 | Include String allocation, Unicode tables and effectful services. |
| Previously conditional | 22 → 22 | Keep the declaration even where no transfer survives. |
| Private endpoints | 6 → 6 | Preserve exact caller and range authority. |
| **Total** | **493 → 482** | **487 → 476** unique map rows plus six private endpoints on each side. |

For the eight [ASCII predicates](../../crates/kagari-runtime/src/native/bundled/core/character.rs),
constant Rust evaluation supplies two words per predicate to the VM and
Cranelift. Test membership only below 128: U+00C1 must fail despite sharing
a bit position with `A`. Check vertical tab and form feed independently.
Width queries share lowering with distinct thresholds. Preserve explicit
char-to-u32 conversion. Rebuild both source crates, regenerate Core before
Std and recompile against completed image pairs; stale embedded sources and
mixed publication generations invalidated earlier trial setups. Recheck
independent bytecode, swapped providers, JIT, stripped AOT and reload.

## Same-machine replay

A checksum failure exposed misencoded Unicode literals in the committed
Rust oracle after the original timing executable had been built. Use the
corrected code point escapes in the [driver](../../benchmarks/examples/intrinsics/measure.rs)
on **both** revisions. A clean archive of af74b34df with only this oracle
correction reproduced all nine timing runs and six diagnostic runs.
The original KGR fixtures are unchanged. Use this replay for final ratios.

Use the corrected baseline and [NI01 protocol](#ni01-local-control).
The final NI06 timing recorded at `a00516a88` preceded one code change:
moving the same projection methods into the link module. All nine timing
sets and six diagnostic sets ran on both revisions. Each timing set checks
results and observed routes on the same exported bytes. No interpreted entries appeared in either
compiled route. These are warm medians in ns per iteration (before → after).
Selected rows follow. Small differences need repeated
processes to interpret. Names follow the [scalar](../../benchmarks/examples/intrinsics/scalar.kgr)
and [memory](../../benchmarks/examples/intrinsics/memory.kgr) inputs. The
helper and expression controls can have narrower input domains than
the library functions. A lower time does not establish fault equivalence.

| 65536 · ns per iteration | VM | JIT | AOT |
| --- | ---: | ---: | ---: |
| imin_lib | 67.84 → 38.68 | 67.97 → 0.83 | 68.53 → 1.04 |
| imin_fn | 60.75 → 59.78 | 0.74 → 0.73 | 175.76 → 176.27 |
| imin_expr | 31.91 → 34.52 | 0.74 → 0.74 | 1.06 → 1.05 |
| clip_lib | 68.26 → 40.03 | 68.22 → 0.94 | 69.33 → 1.22 |
| clip_fn | 64.50 → 65.79 | 0.83 → 0.81 | 181.53 → 174.44 |
| clip_expr | 35.89 → 40.05 | 0.84 → 0.84 | 1.16 → 1.13 |
| absval_lib | 66.01 → 39.06 | 67.21 → 0.83 | 69.01 → 0.99 |
| absval_fn | 69.24 → 70.18 | 1.06 → 1.03 | 175.24 → 172.70 |
| absval_expr | 44.20 → 48.41 | 1.06 → 1.06 | 1.45 → 1.44 |
| rotate_lib | 84.66 → 54.53 | 81.48 → 0.78 | 81.22 → 1.15 |
| rotate_fn | 74.00 → 74.78 | 0.81 → 0.78 | 170.12 → 167.88 |
| rotate_expr | 50.83 → 52.11 | 0.79 → 0.77 | 1.35 → 1.34 |
| saturate_lib | 70.68 → 47.88 | 70.49 → 0.88 | 69.97 → 1.06 |
| saturate_fn | 72.30 → 75.71 | 0.97 → 0.94 | 173.17 → 172.42 |
| saturate_expr | 49.74 → 52.51 | 1.89 → 1.80 | 1.08 → 1.07 |
| ascii_lib | 73.84 → 45.57 | 69.97 → 1.51 | 71.56 → 1.37 |
| ascii_fn | 77.98 → 77.18 | 1.80 → 1.72 | 179.37 → 180.56 |
| ascii_expr | 49.71 → 55.01 | 1.55 → 1.73 | 1.51 → 1.59 |
| empty_lib | 82.55 → 52.12 | 68.49 → 0.96 | 69.84 → 1.08 |
| empty_fn | 115.32 → 90.30 | 1.11 → 1.35 | 247.03 → 178.25 |
| empty_expr | 77.35 → 57.80 | 0.96 → 0.93 | 56.95 → 1.18 |
| sqrtval_lib | 62.95 → 37.10 | 1.23 → 1.23 | 64.24 → 1.23 |
| sqrtval_fn | 88.70 → 65.18 | 1.23 → 1.21 | 238.42 → 169.03 |
| sinval_lib | 78.26 → 78.42 | 83.56 → 81.05 | 82.14 → 82.21 |
| sinval_fn | 106.42 → 107.33 | 176.28 → 177.41 | 261.02 → 259.55 |

**Final supplemental replay.** Compare `013d336b2` plus the [fixture](../../benchmarks/examples/intrinsics/migration.kgr)
with the selected NI06 implementation, **not** the [45-body trial](#ni06-library-decisions).
Run `65536 migration` on both. The AOT regressions on `zero` and `nul` remain [NI09 controls](../native-execution-architecture-design.md#later-intrinsic-work);
the JIT improvement does not transfer to ordinary reloadable calls.

| Migration control, ns | VM | JIT | AOT |
| --- | ---: | ---: | ---: |
| zero | 41.20 → 34.07 | 65.21 → 0.22 | 64.57 → 161.59 |
| nul | 53.19 → 43.42 | 63.28 → 0.31 | 64.10 → 160.04 |
| blank | 116.97 → 109.15 | 107.80 → 111.82 | 107.72 → 110.72 |
| space | 63.01 → 31.80 | 68.57 → 0.88 | 69.29 → 1.24 |
| width | 62.49 → 31.74 | 67.17 → 0.61 | 68.73 → 0.82 |
| angle | 53.74 → 54.59 | 67.39 → 68.64 | 67.77 → 68.28 |
| blend | 60.31 → 60.74 | 69.55 → 69.13 | 71.28 → 72.38 |

Guarded clamp went from 65,537 compiled JIT entries to one, including
with runtime bounds. Ordinary reloadable AOT helpers still took 65,537.

### Throughput and storage

Effective decimal GB/s counts input bytes once, even on growth. The
64-byte tests repeatedly move a small overlapping range and read one
slot. They measure the whole loop on hot storage, not DRAM bandwidth.

| Payload GB/s | VM | JIT | AOT |
| --- | ---: | ---: | ---: |
| mixed bytescan | 0.005 → 0.007 | 0.006 → 1.141 | 0.003 → 0.004 |
| mixed charscan | 0.005 → 0.008 | 0.005 → 0.475 | 0.003 → 0.005 |
| mixed append | 0.011 → 0.045 | 0.012 → 0.044 | 0.007 → 0.018 |
| large append | 0.016 → 4.615 | 0.015 → 4.395 | 0.015 → 4.180 |
| large growth | 0.013 → 3.086 | 0.015 → 3.127 | 0.015 → 2.940 |

### Setup and size

| One run, ms | Export | VM load | JIT load | AOT prepare | Publish | Open | Link |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 65536 | 226.85 → 232.21 | 2.74 → 2.97 | 81.48 → 80.85 | 25.34 → 28.20 | 61.76 → 59.99 | 3.87 → 5.73 | 1.13 → 1.24 |
| mixed | 146.82 → 152.15 | 1.98 → 1.99 | 90.06 → 85.05 | 22.48 → 23.63 | 60.17 → 64.76 | 3.25 → 3.10 | 0.70 → 0.85 |
| large | 177.00 → 167.21 | 6.13 → 5.78 | 91.11 → 88.57 | 26.14 → 26.56 | 60.75 → 62.71 | 6.01 → 5.95 | 2.89 → 2.70 |

| Bytes | KBC | DLL | Manifest | Peak working set |
| --- | ---: | ---: | ---: | ---: |
| 65536 | 30312 → 34090 | 47616 → 49152 | 3092 → 3912 | 48529408 → 48701440 |
| mixed | 23090 → 22919 | 42496 → 40448 | 2872 → 2892 | 46280704 → 46522368 |
| large | 28282 → 28086 | 42496 → 40448 | 2872 → 2892 | 52862976 → 52957184 |

Setup is one observation per run. Export includes source compilation.
JIT load includes eager compilation. Publish includes linking the DLL.
Peak working set includes the driver and all engines, sampled every 50 ms.
Script defaults added 1,331 B to the NI05 scalar KBC (32,759 B). The wider
45-replacement trial reached 37,291 B. Across the eight standard images
KBC grew from 225,959 to 233,677 B while the mixed package and DLL shrank.
There was no uniform code size or startup improvement.

## Guarded call review replay

Same [review protocol](../architecture-audit/ni01-ni06.md#reproduction-and-handoff),
Windows x64 MSVC, i9-12900K, Rust 1.100.1 release, warmed dependencies,
default Cargo parallelism and one execution thread. Exclude compilation,
linking and loading. Three fresh processes at 65,536 iterations, median
ns per whole loop iteration in each process without `jit-dump`.

| Dynamic bounds | Review baseline | After repair |
| --- | --- | --- |
| No diagnostic parameter | 0.914 / 0.912 / 0.911 | 0.891 / 0.870 / 0.890 |
| Scalar parameter | 1.028 / 1.010 / 1.018 | 0.992 / 0.964 / 1.030 |
| String parameter | 205.118 / 202.647 / 212.329 | 0.888 / 0.873 / 0.888 |

## External demos and acceptance

All five external demos passed three release `--smoke` runs each
including reload. Compare the same local working tree snapshot of
`996b42bfdd3b2908441387ce3471c00894b36e82` (Git binary diff blob
`3ddeffa84a67c4807610e6b82739474a4cedb4a7`), built separately by
package with the local SDK patch. The external lock needed offline
resolution in a private copy. CI owns exhaustive tests and platforms.

The paired smoke runs used that same snapshot. Matched all 15 Rust and 59 KGR files byte for byte with the external
working tree. Built each package separately in release with its own
features, local SDK and default parallelism. Timed three sequential
`--smoke` processes per package on each build, taking the median of each
reported field. The reported compile times cover scripts. Physics and
server numbers are medians of per-run medians in microseconds. The
render and SQL rows report elapsed milliseconds. Reload is the first
shader, rules or UDF adoption. These demos use VM and JIT.

| Workload | VM | JIT | Reload ms | VM compile ms | JIT compile ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| ray-craft BVH 68 ms | 921.2 → 839.4 | 220.5 → 43.3 | 4.5 → 4.1 | 493.4 → 467.3 | 955.0 → 917.6 |
| planck-2d Tumbler us | 29516.3 → 27957.8 | 2038.8 → 960.1 | 16.8 → 17.3 | 959.1 → 924.1 | 1734.6 → 1660.6 |
| neon-pinball 120 us | 8584.7 → 8452.1 | 172.7 → 119.1 | 5.3 → 5.1 | 357.6 → 347.9 | 726.7 → 711.6 |
| arena-sim Swarm us | 23475.8 → 23294.5 | 2099.8 → 1031.1 | 7.1 → 6.0 | 473.3 → 454.2 | 1085.7 → 1052.5 |
| mini-sql 500 parses ms | 324.8 → 312.9 | 81.5 → 49.5 | 10.1 → 10.1 | 446.5 → 442.7 | 1895.5 → 1875.6 |

The BVH replay processed 83,794 rays each time. JIT times ranged from
217.6–224.4 ms before and 42.4–43.4 ms after. The separate Cornell scene
fell from 252.6 to 17.5 ms. Eight Arena actors went from 8,776 to 19,439
room ticks/s. Mini SQL's three-table join changed from 175.2 to 166.4 ms
and its mixed-lifetime queries from 184.1 to 175.8 ms. These are
end-to-end observations, not isolated estimates of any one optimization.
All 30 smoke runs passed, including live replacement, restoration and
the demos' state checks. Reload time did not uniformly improve.

## NI07 scalar math

Windows screening control against `be6d400a6`; no static LLVM conclusion.

One before/after run of the [NI01 driver](../../benchmarks/examples/intrinsics/measure.rs)
at 65,536, Windows x64 i9-12900K, MSVC Rust 1.100.1, default Cargo
parallelism, release, default features, fresh processes on a shared
machine with uncontrolled OS caches. Median within each invocation
(11 timed calls after two warmups), ns per iteration, excluding builds
and loading. Treat these as sizing samples.

| Case | VM | JIT | Reloadable AOT |
| --- | ---: | ---: | ---: |
| sinval_lib | 81.94 → 38.43 | 84.83 → 5.57 | 83.64 → 65.94 |
| sinval_fn | 110.85 → 79.73 | 183.48 → 5.59 | 270.98 → 245.00 |

With `--features jit-dump`, the first and second direct calls both
removed 65,536 Native bridges in VM and JIT. JIT had one actual entry,
zero Runtime helpers (previously 65,536) and no interpreted entry.
AOT still counted 65,536 bridges. All three had zero observed GC
allocations and agreed bitwise. The new stripped control also checks
signed zero, NaN, infinity and finite cos/tan against independent values.
Full backend and platform coverage remains with CI.

## Scale and delivery

These P2b-S samples through `8196a1c43` predate later verifier and build
changes. Keep the [integration contract](../native-execution-architecture-design.md#large-project-acceptance)
independent. At `98c7ad1ce`, 1,024 → 1,025 distinct `apply<T>(x:T)->T`
applications first failed lowering. Hold wrapper count fixed and reuse the
first type in the last wrapper. Also compare 4,097+0 vs 4,096+1 and
4,097+1 vs 4,096+2 across two functions. For N = 500, 1,000 and 1,500
assign the return of `inc` to one variable N times, calling N different
functions versus the first N times. Earlier distinct cases failed MIR
verification at 1,000 and demand summarization at 1,500. Keep declarations
constant. The separate 600,000 + 400,001 independent graph first failed
at word 1,000,001. These are historical barriers, not current quotas.

### Source-route measurements

Generate each case with ordinary declarations. For the 100,000 functions, emit
one flat file with `pub fn f000000() -> i32 { 20 }` and functions `f000001`
through `f099999` returning 22. Provide `low` and `high` wrappers calling the
first and last functions, `main` adding their results, and a static counter and
stored closure called by `visit`. The provider control calls `String.len` on
a static value from the stored closure. For the million lines, make 20 files with
100 ordinary functions each and cycle the functions across files. Each body
initializes a mutable scalar, performs repeated assignments, and returns the
scalar. Fill exactly 1,000,000 lines including module declarations and wrappers.
For 10,000 modules, make the root declare 9,999 sibling files, each with one
public `value` function, and call the first and last module from the wrappers.
For the mixed tree, make 256 sibling files with a static counter, a closure and
48 invoice functions each. Each file imports the same provider with a generic
struct, checked trait, concrete implementation and dynamic trait call. In the
separate generic case, declare 100,000 structures with one `i32` field. In the
original control call `apply<T>(x: T) -> T` with a structure of each type. In the
isolated specialization control call `apply<T>(x: i32) -> i32` with each
structure supplied as an explicit type argument and pass an `i32` value.
Group calls in batches of 250 and count the distinct emitted `apply` bodies.
Run the isolated control both flat and with four modules containing 25,000
applications each. In the split case the root calls the first and fourth
modules' public wrappers around their lowest and highest applications.

Compile through the SDK source session or the standalone module-tree capture
for file trees. Use default source, lowering and actor options. Verify MIR,
emit stripped Compact and write KAPP. In separate processes read and verify the
file, link, bind `low` and `high`, assert 20 and 22 and assert entry 42. Use VM
and tiered JIT, checking actual native entry counts. The measurements used
macOS 26.6.2, M1 Max with 32 GiB, Rust 1.100.0, workspace dev profile and
`jit-entry-counts`. Cargo had its default parallelism. Each generated case ran
serially, with integration builds elsewhere on the machine. No source or
artifact cache was used. Times below are wall seconds. Peak RSS is the
operating system's maximum for the compile process.

| Source case | Files / linked modules | Source bytes / lines | Compact bodies / words | Capture / check / verified MIR / verified Compact / KAPP encode | Compile peak RSS | KAPP bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 100,000 functions, original edit control | 1 / 1 | 3,100,256 / 100,007 | 100,008 / 200,030 | 0.0006 / 2.775 / 4.122 / 0.771 / 0.140 | 1,402,929,152 B | 5,292,054 |
| 100,000 functions, with bundled provider | 1 / 10 | 3,100,340 / 100,009 | 100,085 / 201,460 | 0.0007 / 2.155 / 3.765 / 0.654 / 0.147 | 1,499,283,456 B | 5,304,219 |
| 1,000,000 source lines | 21 / 21 | 15,990,081 / 1,000,000 | 2,003 / 995,993 | 0.536 / 8.065 / 13.570 / 0.943 / 0.056 | 3,183,198,208 B | 8,740,645 |
| 10,000 linked modules, after sparse source projections | 10,000 / 10,000 | 480,089 / 20,001 | 10,002 / 20,010 | 0.719 / 4.561 / 18.196 / 0.157 / 0.028 | 626,737,152 B | 638,050 |
| 10,000 linked modules, after owner-local lowering seeds | 10,000 / 10,000 | 480,089 / 20,001 | 10,002 / 20,010 | 0.531 / 5.008 / 0.388 / 0.104 / 0.024 | 628,015,104 B | 638,050 |
| Mixed project before sparse source projections | 258 / 258 | 793,800 / 14,349 | 13,061 / 66,591 | 0.061 / 39.442 / 2.276 / 0.204 / 0.025 | 3,920,609,280 B | 561,354 |
| Mixed project with sparse source projections | 258 / 258 | 793,800 / 14,349 | 13,061 / 66,591 | 0.037 / 0.441 / 1.078 / 0.115 / 0.021 | 343,588,864 B | 561,354 |
| 100,000 specializations before binder lookup fix | 1 / pending | 6,708,138 / 200,804 | Pending | 0.0012 / stopped in aggregate signature preparation | 714,375,168 B at stop | Pending |
| 100,000 explicit specializations before operand separation | 1 / 1 | 5,908,114 / 200,804 | Verified MIR, Compact operand table rejected | 0.0011 / 4.616 / 8.155 / failed / pending | 1,866,874,880 B | Pending |
| 100,000 explicit specializations split across owners | 5 / 5 | 5,908,463 / 200,815 | 100,407 / 400,832 | 0.345 / 3.346 / 5.193 / 1.279 / 0.219 | 1,833,222,144 B | 4,540,702 |
| 100,000 explicit specializations after operand separation | 1 / 1 | 5,908,114 / 200,804 | 100,403 / 400,816 | 0.0010 / 2.770 / 4.493 / 1.083 / 0.226 | 1,836,957,696 B | 4,515,751 |

| Completed source case | VM verify / link / peak RSS | JIT verify / link / peak RSS | Actual low / high JIT warmup |
| --- | ---: | ---: | ---: |
| 100,000 functions, original edit control | 0.354 / 0.138 / 353,058,816 B | 0.356 / 0.215 / 560,480,256 B | 0.127 / 0.116 |
| 100,000 functions, with bundled provider | 0.359 / 0.150 / 356,253,696 B | 0.357 / 0.247 / 567,721,984 B | 0.132 / 0.118 |
| 1,000,000 source lines | 0.173 / 0.026 / 189,431,808 B | 0.172 / 0.121 / 321,355,776 B | 0.086 / 0.085 |
| 10,000 linked modules, final | 0.063 / 0.019 / 76,578,816 B | 0.063 / 0.027 / 94,289,920 B | 0.099 / 0.098 |
| Mixed project before sparse source projections | 0.067 / 0.021 / 65,683,456 B | 0.100 / 0.036 / 94,830,592 B | 0.230 / 0.000003 |
| 100,000 explicit specializations split across owners | 0.647 / 0.218 / 428,081,152 B | 0.980 / 0.377 / 619,315,200 B | 0.286 / 0.167 |
| 100,000 explicit specializations after operand separation | 0.746 / 0.228 / 400,867,328 B | 0.602 / 0.324 / 587,923,456 B | 0.146 / 0.135 |
| Mixed project with sparse source projections | 0.061 / 0.018 / 62,554,112 B | 0.060 / 0.031 / 96,206,848 B | 0.086 / 0.000003 |

Retained process RSS includes allocator pages. After encoding, VM calls and
JIT calls respectively, samples in KiB were 1,372,976 / 302,576 / 554,416 for
the provider function case, 1,732,464 / 391,472 / 574,112 for flat generics,
592,864 / 74,784 / 92,080 for the module tree, 332,944 / 61,088 / 93,952 for
the mixed project, and 3,108,544 / 164,192 / 300,352 for the million lines.
The same VM low/high calls took 84, 34, 21, 35 and 25 microseconds.
Calls after JIT warmup took 1–2 microseconds in these samples.

The original edit replaced only `f099999`, at Compact body index 100,001.
A bound wrapper and the cached static closure observed 23 after publication.
The static call count advanced from one to two. A successor with a different
overflow policy was rejected, and the published result and static count held.
Edited source check, staging, publication and rejection took 2.588, 4.267,
0.077 and 0.134 s respectively, with 2,383,839,232 B peak RSS.
The provider control repeated those assertions and kept a direct typed handle
to `f099999`, at body index 100,078. The saved closure executed its verified
bundled `String.len` import before and after publication. The corresponding
edit times were 1.933, 5.988, 0.054 and 0.127 s, with peak RSS 2,465,218,560 B.

The actual struct operand control used `MakeStruct` on every declared shape
within one module. At 65,535 shapes it passed verified MIR, Compact, KAPP,
VM and JIT, with a 6,237,069-byte KAPP, 622,261 words and 1,484,161,024 B
compile peak RSS. At 65,536 shapes the same route reached verified MIR and
rejected the first out-of-range operand at its `MakeStruct` source span
with `CompileLimitExceeded` for `compact module struct operands`. The
adjacent compile attempt peaked at 1,452,408,832 B.

### Independent delivery routes

The independent word controls load 42 in bodies of at most 1,000 words.
Their root calls the last body. The 10-million-word case assigns 4, 3,
and 3 million words to three modules and shares one dependency. KBC
supplies two companions in reverse order. A separate program loads and
compares a 270 MiB printable string generated by Xorshift64 with seed
`0x940c3bae127f54d1` and ASCII bytes from `33 + state % 94`. This
references the stored data and returns true.

The following fresh dev processes used the same Mac and default Runtime
limits. Delivery load includes verification and fingerprinting. Times are
milliseconds. Memory is process RSS and includes allocator retention.
The 10-million-word KAPP run observed two actual JIT entries.

| Input / route | Verify draft | Fingerprint / encode | Load | Install | Call | Peak / after call (MiB) | Encoded bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 600,000 + 400,001, memory / VM | 76.0 | — | — | 20.4 | 0.108 | 119.7 / 119.7 | — |
| 600,000 + 400,001, KBC / VM | 74.9 | 32.5 / 31.3 | 127.6 | 19.6 | 0.029 | 138.8 / 138.8 | 31,082 |
| 600,000 + 400,001, KAPP / VM | 76.7 | 32.3 / 30.5 | 127.3 | 17.7 | 0.021 | 141.6 / 141.6 | 30,976 |
| 600,000 + 500,000, memory / VM | 82.7 | — | — | 20.8 | 0.026 | 131.1 / 131.1 | — |
| 600,000 + 500,000, KBC / VM | 82.8 | 35.7 / 34.3 | 139.5 | 20.4 | 0.028 | 168.2 / 168.2 | 34,115 |
| 600,000 + 500,000, KAPP / VM | 82.7 | 35.6 / 33.2 | 139.6 | 20.4 | 0.027 | 170.1 / 170.1 | 34,010 |
| 10 million, memory / VM | 760.0 | — | — | 223.2 | 0.030 | 1,128.7 / 1,128.7 | — |
| 10 million, KBC / VM | 773.4 | 331.4 / 322.9 | 1,280.7 | 182.8 | 0.025 | 1,255.9 / 1,255.8 | 319,224 |
| 10 million, KAPP / JIT | 754.6 | 329.3 / 307.1 | 1,290.9 | 8,943.8 | 0.084 | 3,426.2 / 2,649.8 | 318,967 |
| Large literal, KBC / VM | <0.1 | 379.7 / 280.5 | 488.7 | 94.2 | 0.033 | 1,630.2 / 1,630.1 | 283,132,994 |
| Large literal, KAPP / VM | <0.1 | 385.2 / 273.6 | 482.7 | 93.5 | 0.024 | 1,631.2 / 1,631.2 | 283,132,994 |

These samples preceded the final companion-header and in-place envelope
changes. The final codec repeated all eleven routes successfully. The
split KBC input expanded to 40,348,581 bytes across the manifest and
record pools. The large KAPP input expanded to 283,115,627 bytes. Its
270 MiB literal remains a single shared byte string after verification.
Retained process RSS after execution remains distinct from these expanded
lengths. Encoded sizes exclude filesystem allocation overhead.
