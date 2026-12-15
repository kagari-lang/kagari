# Kagari native compilation and managed execution

**Active design and acceptance.** This plan owns the compiler, managed
execution and Cranelift performance review. [The roadmap](implementation-roadmap.md#cranelift-synchronous-execution)
separates it from synchronous coverage, CI and [LLVM deployment](llvm-aot-design.md).
The last numbered series ends at `911b55711`. Its detailed JV00–JV105
experiments remain in Git at that revision. The [original controls](#historical-controls-before-jv00),
[initial study](#jv07-final-evidence) and [compiler audit](#compiler-and-jit-audit)
below retain their original machines, inputs and scope.

## Optimizing compiler and managed JIT

A fresh design would keep a checked portable executable, ownership by
the installed image and explicit transfer points. It would not let a
bounded code expansion decide whether another operation can call a
compiled target. Three different questions already have different
answers in a single invocation. How much can the caller reserve? What
did this edge actually stage? What can the collector inspect if control
leaves here? Keep those answers distinct across the [pipeline](#execution-ownership).

### Acceptance and working order

| Phase | Exit evidence |
|---|---|
| A · Audit and baseline | Current revision and owners, full checked suite, native kernel controls, paired shape perturbations, actual text and dynamic routes. |
| B · Reference systems | Pinned primary implementations and matching mechanisms, dependencies, differences and rejected transfers. |
| C · Fact ownership | Map source through machine code, mark proof lifetimes and loss, separate independent validation from repeated semantic inference. |
| D · Alternatives | Compare sealed facts, bound MIR input, reconstructed SSA and a separate optimization view on one checked computation. Isolate window policy, call admission, state publication and allocation hypotheses. |
| E · Migration | Replace selected mechanisms at their owner. Recover exact inputs, roots, leases and fault origins through observation, GC, pressure, reentry and cancellation. Remove obsolete paths. |
| F · Integrated evaluation | Recheck all official inputs and kernel controls, Go and matched managed controls, stability, reload, Host and game workloads. Report preparation, code size, memory, throughput and tails separately. |
| G · Independent acceptance | Independent safety and evidence review, repair findings, run affected scenarios and repository gates. For every missed target state the measured gap, causal limits and next decision. |

Use elapsed time divided by the named reference. The first engineering
targets are 1.10 for the equivalent hand-CLIF geometric mean and
1.30 / 1.80 / 1.50 for full AWFY micro / macro / all against warmed
HotSpot. The longer-term overall ambition is 1.20. Keep the per-kernel
screens of 1.10 for computation, 1.15 for proved fields and arrays,
1.30 for irreducible calls and recursion. A surviving call requires
machine evidence. Preserve the [paired worker protocol](../benchmarks/README.md#jit-isolation-controls).
Check unused Host registration and compatible reload at 1.10, investigate
repeatable VM increases above 3% overall or 5% individually. Do not change
a workload or recovery contract to meet a score. An unsupported or noisy
comparison remains open. Full workspace tests, exhaustive feature matrices
and other platforms including actual Windows DLL execution belong to CI.

Classify a delta by its actual cause. Distinguish required semantics (A),
removable checks (B), ABI or state protocol (C), lost facts (D), Runtime
and collector (E), target generation (F), a local defect (G) and the
control or measurement (H). Use a single change with matched inputs to
establish causality. Code size, counters and samples alone do not establish
a time saving. Do not extrapolate a kernel result to a whole program.

## Baseline and active findings

The starting point on 2026-12-15 is `911b55711`, two commits after the
supplied Windows result. The intermediate fixes preserve intrinsic
operators without imports and move the constant-column decision before
expansion. The separate October `codex/gc-direct-references` history
contains a direct-reference migration and a Native provider entry
proposal. It diverges at `47a2d8292`. No live checkout of that branch
owned the current heap. Work here starts with the [actor-owned collector](architecture/runtime.md#values-and-roots),
respects its reservation and pressure contracts, and leaves the provider
project and LLVM implementation separate. No local history directories
or private benchmark edits are required.

### Full checked controls

Apple M1 Max, 10 logical CPUs, 32 GiB, macOS 26.6.2 arm64, Rust and
Cargo 1.100.0, LLVM 23.1.5, Cranelift 0.137.1. Locked workspace release,
default parallelism, SDK source, stdlib and JIT, default cancellation
off, normal GC, no affinity or thermal control. Zulu 17.0.7+7, `-Xss16m`
and default compilation. Serial fresh processes, rotating engine order.
Run the following from a clean checkout after building the worker.

```sh
cargo build --locked --release -p kagari-bench --bin kagari-bench
uv run python scripts/bench.py run awfy --full --engines jit,java-jit --runs 2 --warmups 30 --samples 11 --overflow-checks on
```

All 28 Kagari probes ran only JIT frames. Observation disables private
machine calls and substitutions. The unobserved actor supplies timing.
All oracles passed. Setup 2.85 s including warm Cargo 0.10 s and 14 cold
KBCs with four producers 1.67 s. Workers 154.78 s. Median of process medians
in ms, ratio of those medians and individual round ratios, geometric
means across all named rows. [Port differences](../benchmarks/suites/awfy/README.md#what-is-comparable)
and [JVM warmup sensitivity](#jv82-defer-java-reporting-until-after-measurement)
matter.

| Case | JIT | Java | Ratio | Round 1 | Round 2 |
|---|---:|---:|---:|---:|---:|
| sieve | 33.621 | 31.238 | 1.076 | 1.076 | 1.076 |
| mandelbrot | 38.471 | 37.768 | 1.019 | 1.017 | 1.020 |
| nbody | 27.083 | 15.168 | 1.786 | 1.766 | 1.805 |
| queens | 22.842 | 11.154 | 2.048 | 2.063 | 2.032 |
| permute | 27.696 | 17.608 | 1.573 | 1.566 | 1.580 |
| list | 31.724 | 17.594 | 1.803 | 1.815 | 1.792 |
| towers | 45.550 | 17.419 | 2.615 | 2.620 | 2.610 |
| bounce | 26.025 | 10.932 | 2.381 | 2.400 | 2.361 |
| storage | 151.589 | 18.195 | 8.331 | 8.117 | 8.555 |
| json | 126.236 | 53.154 | 2.375 | 2.339 | 2.412 |
| richards | 90.552 | 72.795 | 1.244 | 1.246 | 1.242 |
| deltablue | 36.763 | 10.581 | 3.475 | 3.723 | 3.256 |
| cd | 89.713 | 25.193 | 3.561 | 3.557 | 3.565 |
| havlak | 161.747 | 28.762 | 5.624 | 5.650 | 5.598 |
| Micro | 36.884 | 18.155 | 2.032 | 2.027 | 2.036 |
| Macro | 90.581 | 31.221 | 2.901 | 2.936 | 2.870 |
| All | 50.838 | 22.033 | 2.307 | 2.314 | 2.302 |

Every aggregate misses its target. A roughly similar total on another
machine does not identify the same bottleneck. The supplied Windows
11 i9-12900K result at `1ab4973a8` with the same Rust, Cranelift and
JDK versions gave 1.98 / 3.01 / 2.30 and Storage 4.80. The reported
earlier `6bac58dae` overall was 3.11. Three same-host pairs reported
21.9% less elapsed time. These are historical controls only.

### An untaken reference-array arm

Use the [Random](../benchmarks/suites/awfy/som/random.kgr) and
[Storage](../benchmarks/suites/awfy/micro/storage.kgr) sources in that
order, then `fn main() -> i32 { run(200) }`. Insert a zero arm with a
literal containing 16 or 17 copies of `e` before the first arm. The
masked nonnegative seed makes `next() % 10 + 1` fall in 1 through 10.
Keep the random calls, checks and allocation pattern unchanged. Build
with `kg build` and use the saved worker with
`awfy jit full 2 5 0 false storage 0 FILE.kbc`. The 1000 label is
from the harness. Exclude this diagnostic from official scores.

Four alternating fresh pairs on the baseline machine gave 44.425 vs
376.331 ms, paired median 8.467 (8.208–8.493). Both observed 1,912,002
JIT frames and zero interpreted frames. In the separate [dump](../benchmarks/README.md#inspect-jit-code)
the recursive body's eight local roots stay fixed. Its outgoing capacity
changes by one. Two direct candidates (one expansion and one recursive
edge), seven enum constructions and eleven allocation plans disappear.
Effect sites rise from one to nineteen. The body text shrinks from 4400
to 1468 bytes. No execution of the new arm is needed. The original
Windows 10.49 ratio is not a local timing.

The verifier checks the exact inputs and logically consumes the
**whole** outgoing window. A high slot written on just one predecessor
can still hold a root even when it is absent from the current argument
list. A private descendant can overwrite a wider ancestor's suffix.
The carrier counts alone cannot justify a shorter clear. Test a bounded
physical clear independently of a more precise staging model, including
joins, observers, reentry and recovery. Keep the original resource
limits, stack and code-owner guards on each taken path.

### Prior decisions still relevant

| Earlier evidence | Consequence for this review |
|---|---|
| JV09–10 removed an unused Host registration penalty and permitted epoch-bound reservations. | Issuing even one handle and merely installing a schema have different meanings. Preserve real Host storage and scoped access checks. |
| JV18 made overflow a program and installation property. JV21 and JV98 validated original checked operands, trapping paths and poll order. | Keep [specified integer behavior](spec/value-semantics.md#explicit-integer-arithmetic) in every primary comparison. |
| JV24, JV42 and JV61 established overlapping Scratch banks, delayed publication and a shared pending scalar stage. JV93 proved packed admission. | Preserve the [complete admission and return contract](architecture/runtime/calls.md#same-image-machine-calls). Reassess physical initialization and storage separately. |
| JV28, JV50, JV75 and JV101 recovered executable proofs, physical identity and loop roots. In the 45-local rotation control JV101 reduced 1020 to 332 µs. | A slot index is neither a cost nor an SSA identity. Preserve current sparse mirrors until measured alternatives supersede them. |
| JV45 and JV63 calibrated the [raw controls](../benchmarks/README.md#jit-isolation-controls) with multiple loop shapes, optimization settings and folded versus called forms. | Compare against the strongest measured legal control and separate absent runtime obligations. |
| JV67, JV83 and JV103 isolated allocation and GC. A stopped-actor page queue slowed CD mark 12.42 to 20.21 ms. Unlimited threshold retention reduced full Storage 174.76 to 153.39 ms with 1500 to 1000 sweeps, sometimes retaining more idle memory. | Keep [quota and pacing](architecture/runtime.md#execution-policy-and-allocation-boundaries) unchanged for the ABI comparison. Reopen collector changes with measured graph and pause evidence. |
| JV104–105 fixed bare intrinsic operators and moved constant selection to the verified projection. The checked palette helper fell from 155.02 to 26.44 µs with 0.998 over three full AWFY pairs. | Preserve the earlier selection without claiming a broad improvement. All previously monitored call controls folded. |

### JV18 Script integer overflow

The [policy](spec/value-semantics.md#explicit-integer-arithmetic) is a verified
program property. Keep checked and wrapping comparisons separate, including
[future AOT lowering](llvm-aot-design.md#integer-overflow-policy).

### Selective Cranelift optimization

[Cranelift's optimization sequence](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/context.rs#L160-L199)
can merge repeated address computations but also
[expands constant remainders](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/opts/arithmetic.isle#L156-L164).
With identical cold status handling, global speed improved packed i32
47.10 → 33.44 but regressed arithmetic 31.73 → 48.81 and calls 6.46 →
11.38. The latter replaces `udiv, msub` with a multiply-high, correction
and shifts. Enabling the e-graph on all loops without integer division
or remainder retained the gains, but increased JIT preparation for
the original suite by 23%. A full AWFY JIT screen (two opposite-order
pairs, one warmup and two samples) gave 0.998 overall, NBody 0.906,
Bounce 1.048. Even restricting to bodies with array or enum transfers
spent 6.9 ms in extra passes on 37 of 116 bodies linked for maps.

JV21 selected a bounded, converged JIT body with a loop,
at least two unsigned less-than tests, no direct machine call and
no surviving integer divide or remainder. These tests estimate
opportunities for reuse, never establish safety. A missed check can
still call Runtime. Calls remain memory barriers. Keep a single module
definition path for frame sizing, code ownership and relocations.
It repeats some CFG setup for selected bodies. Revisit the filter
when Cranelift changes its cost model or permits per-body optimization
at module definition. No change to the global ISA flags or AOT policy.

Four pairs against cold status alone. Checked packed 47.19 → 33.56
(33.38–34.54), reference 46.77 → 42.85, flat 31.23 → 31.25, Option
116.46 → 108.75, Result 155.17 → 131.98. Wrapping packed 41.35 →
32.12. Checked arithmetic / branches / calls / f64 31.77 / 213.67 /
6.48 / 46.67. Recursive Fibonacci still 116.21. Sums of per-workload
median native preparation for the original / source forms / 11-case
micro selections rose 3.7 / 2.9 / 4.8%, text within 0.6%. The shared
data module behind packed reads alone took 5.25 → 6.14 ms. The micro
selection adds tail recursion, two arrays, two field loops, both
chains, interface polymorphism, f64, step call and getter.

### JV82 Defer Java reporting until after measurement

The JV80 Java comparison is sensitive to the harness itself. On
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
[after the last invocation](../benchmarks/tools/AwfyRunner.java).
The report can still trigger class loading at that point. The JVM
cannot lose its warmed code to this output during measurement.
The existing runner source digest separates the products.

Alternate the old and new workers in separate processes using
identical upstream classes and the JV80 settings, without logging.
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

## Reference mechanisms and adaptation

### Managed calls and roots in production compilers

The following comparison uses Go 1.27.3, OpenJDK 17u 17.0.7+7, CoreCLR
9.0.0 and Cranelift 0.137.1. Target examples use AArch64. The sources
establish mechanisms and preconditions. They give no speed estimate for
Kagari.

Consider `f(x, make())`. The first argument is evaluated once. If
`make` can collect and `x` is its object's last owner, some discoverable
location must keep that value alive. After transfer, the callee may
own the only live copy. The reserved area for the largest call in this
function answers neither question.

#### Go

[ABIInternal](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/abi-internal.md#L115-L162) assigns groups
of scalar components to integer and floating-point registers, falls
back to the stack for a whole argument when necessary and reuses the
register sequences for results. The caller reserves uninitialized spill
space for register inputs. The [arm64 entry sequence](https://github.com/golang/go/blob/go1.27.3/src/cmd/internal/obj/arm64/obj7.go#L150-L297)
guards stack space, protects the check from preemption and preserves
register inputs across the growth-and-retry path. Stack copying uses
[frame maps to adjust pointers](https://github.com/golang/go/blob/go1.27.3/src/runtime/stack.go#L755-L790).
Kagari can reserve separately from initialization and pass several
words directly. Its native stack belongs to the embedding thread.
It still needs a physical stack bound and independent logical limits
on calls and banks, even for an [inlined call](spec/execution.md#optimized-synchronous-calls).

[Backward liveness](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/liveness/plive.go#L648-L852)
propagates union over successors, produces entry and call maps and
distinguishes map availability for stack growth from safe preemption.
[Separate argument, local and stack-object metadata](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/liveness/plive.go#L1393-L1455)
allow [PC lookup](https://github.com/golang/go/blob/go1.27.3/src/runtime/stkframe.go#L155-L247) and
[stack scanning](https://github.com/golang/go/blob/go1.27.3/src/runtime/mgcmark.go#L1074-L1150). Certain asynchronously
interrupted frames need conservative treatment including partially
prepared outgoing arguments. A Kagari root word can encode a null,
an immediate or a live object. Arbitrary uninitialized words cannot
satisfy the [heap's input contract](../crates/kagari-runtime/src/heap.rs).
Go itself [spills missing pointer components](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssagen/ssa.go#L7552-L7610)
for partially live aggregates with a coarser map and zeros ambiguous
slots. A widened observation set creates a real initialization duty.

[Escape summaries](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/escape/escape.go#L21-L82)
model address flow and lifetime across storage reuse. On one small
pointer-bearing heap path, a [per-P span](https://github.com/golang/go/blob/go1.27.3/src/runtime/malloc.go#L967-L1018)
supplies a slot, then [zeroing, pointer metadata and a publication
barrier](https://github.com/golang/go/blob/go1.27.3/src/runtime/malloc.go#L1510-L1597) protect concurrent discovery.
Allocation during marking produces black objects. The [hybrid write
barrier](https://github.com/golang/go/blob/go1.27.3/src/runtime/mbarrier.go#L22-L111) protects concurrent tracing.
[SSA](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/writebarrier.go#L82-L171) uses destination
and memory-state facts to avoid redundant work. Reuse the distinction
between fresh and observable storage. The concurrent publication
protocol belongs to that collector.

#### HotSpot

The [AArch64 Java ABI](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/aarch64/sharedRuntime_aarch64.cpp#L245-L357)
assigns typed registers and stack slots. [C1](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/c1/c1_LinearScan.cpp#L2403-L2479)
uses live intervals. C2 establishes [base and derived pairs](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/chaitin.cpp#L1856-L1955)
while it can still extend base lifetimes, then completes
[register allocation](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/compile.cpp#L2719-L2787) and
[scheduling](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/output.cpp#L402-L446).
[Backward liveness and forward reaching definitions](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/buildOopMap.cpp#L40-L64)
identify physical registers and slots, including narrow oops, derived
pointers and saved registers. [Ordinary outgoing argument ownership](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/buildOopMap.cpp#L210-L345)
passes to the callee. [Leaf calls](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/callnode.hpp#L809-L821)
cannot safepoint and are [excluded from map construction](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/buildOopMap.cpp#L112-L124).
[Explicit polls](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/aarch64/aarch64.ad#L16446-L16456) allow a
stop outside calls. Kagari cancellation and collection have different
triggers and should carry different obligations.

[Return-PC metadata](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/output.cpp#L999-L1166) associates
maps with calls and separately records logical scopes. A
[resolution stub](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/aarch64/sharedRuntime_aarch64.cpp#L2881-L2959)
saves registers and anchors the Java stack. During a walk,
[frame size, saved links and the stub's argument rule](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/aarch64/frame_aarch64.cpp#L461-L496)
determine the sender and register locations. The runtime
[visits derived and base references](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/compiler/oopMap.cpp#L278-L399)
and can [recover pending arguments from the signature](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/runtime/frame.cpp#L901-L978).
This exception is central for a transfer that has yet to reach the
callee. Kagari admission failures, callback replay and Host reentry
must likewise preserve the pre-transfer state. A root map alone cannot
recreate the logical PC, already completed effects or selected provider.

C2 expands [TLAB capacity and bump operations](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/shared/c2/barrierSetC2.cpp#L701-L782),
[initialization and the slow transfer](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/macro.cpp#L1314-L1397).
The allocator [decides whether to refill or bypass a TLAB](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/shared/memAllocator.cpp#L268-L334).
G1 uses a [snapshot pre-barrier](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/g1/c2/g1BarrierSetC2.cpp#L179-L237)
and a [filtered card post-barrier](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/g1/c2/g1BarrierSetC2.cpp#L371-L466).
C2 can also [replace an allocation with field values](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/macro.cpp#L674-L845)
when it can preserve virtual state at safepoints. [Deoptimization](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/runtime/deoptimization.cpp#L183-L243)
can allocate again and restore fields and locks. Extend [Kagari's existing getter substitution](spec/jit.md#non-collecting-reservation)
only for objects whose identity, fields and recovery state never require
materialization across a transfer. Keep layout authority, borrow checks,
alias effects and visible failure order at their existing owners.

#### CoreCLR

The [outgoing area size](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/jit/gcencode.cpp#L3985-L3987)
is frame metadata. On [fixed-area non-x86 targets](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/jit/gcencode.cpp#L4471-L4522),
pending outer arguments can reside in temporaries until their turn.
The partially interruptible encoder uses call offsets, lengths and
register masks. The [fully interruptible path](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/jit/gcencode.cpp#L4790-L4855)
records an outgoing reference when written and retires it after the
call. [Arm64 emission](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/jit/emitarm64.cpp#L12186-L12289) tracks
object and interior references. [Slot IDs](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/gcinfo/gcinfoencoder.cpp#L507-L584)
and [interned call live sets](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/gcinfo/gcinfoencoder.cpp#L1755-L1794)
encode physical state. The [code manager](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/vm/eetwain.cpp#L1397-L1456)
accounts for active, suspended and aborted execution. The
[decoder](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/vm/gcinfodecoder.cpp#L711-L810) and
[explicit managed frames](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/vm/gcenv.ee.cpp#L196-L213) complete the
walk. A [portable allocation helper](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/vm/jithelpers.cpp#L1218-L1278)
checks thread-local capacity, installs the method table or transfers
to the slow allocator. [Store lowering](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/jit/codegenarm64.cpp#L4313-L4334)
separates a barrier from an ordinary store. Kagari can delay staging
if it retains the exact original operand through intervening writes,
including a root for any copy surviving a collection.
Its verified arbitrary move order means it must also handle a physically
partial window. Fully asynchronous interruption maps would add a
contract its cooperative collector does not need.

#### Cranelift and Wasmtime

At [this Cranelift revision](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/ir/instructions.rs#L315-L321),
all non-tail calls count as safepoints for its automatic spill pass.
A client [marks values or variables](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/frontend.rs#L426-L448).
At [finalization](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/frontend.rs#L734-L744)
the frontend [computes liveness before adding ordinary argument uses
in its reverse traversal](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/frontend/safepoints.rs#L421-L464)
and [rewrites marked values through stack slots](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/frontend/safepoints.rs#L890-L967).
An argument used for the last time by the call can therefore be absent
from the caller map. The [callee must protect inputs](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/ir/user_stack_maps.rs#L85-L121).
The backend [emits the call](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/aarch64/inst/emit.rs#L3028-L3037)
and [finalizes SP-relative offsets at the return PC](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/machinst/buffer.rs#L1858-L1877).

Wasmtime additionally requires [preserved frame pointers and guest
entry and exit state](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/wasmtime/src/runtime/vm/traphandlers/backtrace.rs#L1-L22),
[code-section maps for its 32-bit references](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/cranelift/src/compiler.rs#L1776-L1791),
[typed offsets](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/environ/src/stack_map.rs#L72-L126)
and [a PC registry plus separate continuation, instance and Host roots](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/wasmtime/src/runtime/store/gc.rs#L721-L935).
A Kagari native walker would need target-specific unwind rules across
nested Rust entries, root discriminants, return-PC maps held by the
exact code lease and explicit roots for parked state. Automatically
marking native words would also spill across non-collecting reservation
calls. Measure spill traffic and map size against publication before
paying this cost. For LLVM, share the logical set and transfer contract.
[Statepoints](https://llvm.org/docs/Statepoints.html) handle backend
relocation requirements. A moving Scratch allocation independently
invalidates bank addresses even when every heap object stays put.

#### Boundary for Kagari

Keep the [actor allocator](../crates/kagari-runtime/src/heap.rs)
responsible for class rounding, occupancy, page supply, collection pacing
and quota. [Existing-slot reservation](../crates/kagari-runtime/src/heap/storage.rs)
can decline without consuming a slot or weak registration. On success,
complete the verified header and tails and protect the result before
retiring inputs and transferring control. On an ordinary miss,
publish the chain and replay the same operation
once at the exact PC. [Collection](../crates/kagari-runtime/src/vm.rs)
occurs under exclusive heap access at an admitted boundary.
The [physical quota](spec/runtime.md#collection-pressure-and-failure)
charges each actual allocation. A concurrently marked or generational
heap would require a new barrier contract and the corresponding store proofs. Copying the TLAB bump
alone would bypass current page accounting and weak closure ownership.

Separate three decisions. Verification defines legal reads and the
consumption of the staging window. Native lowering decides which
copies actually occur, which words need initialization at an observation
point and how to emit a bounded clear. Runtime owns the observed slice,
the selected bodies and admission of the complete overlapping chain.
Publish an exact valid representation before collection, reentry or
bank growth. Keep a distinct recovery description for exceptions,
cancellation and failed transfers. A no-GC leaf can read only explicitly
allowed inputs from an incomplete bank. It must neither grow storage
nor reenter script. Every path that can promote a private frame into
a visible one must meet the same root and recovery invariants.

## Current design boundaries

The interpreter is Tier 0. Eager and [background](spec/jit.md#optional-background-compilation)
preparation share one native tier. The [JIT](spec/jit.md), [AOT](spec/aot.md),
[backend](spec/codegen-backend.md), [execution](spec/execution.md) and
[activation](spec/module-activation.md) contracts govern both routes.

| Owner | Facts and lifetime |
|---|---|
| MIR | Optimize typed SSA before Compact emission. An ordinary inner call must still select the current implementation when a retained body runs. |
| Bytecode | Verify source and source-free products independently. Derive bounded [expressions](../crates/kagari-exec/src/inline.rs) and [receiver origins](../crates/kagari-bytecode/src/verify/receiver.rs) on the seal. [Project](../crates/kagari-bytecode/src/native/jit.rs) body slots, unsupported entries, bank operands, access, width, control flow and exact word PCs. No producer can serialize an inline proof or a native address. |
| Runtime | Consume the seal into [prepared functions](../crates/kagari-runtime/src/code.rs), authenticate [installed operations](../crates/kagari-runtime/src/code/compiled.rs) at link and own the actor's leases, roots, admission and fallback. |
| Exec and Codegen | Define the [projected input and execution ABI](../crates/kagari-exec/src/jit.rs) and the [native compiler boundary](../crates/kagari-codegen/src/compact.rs). [Offline AOT](../crates/kagari-bytecode/src/native/bundle.rs) requests canonical calls. |
| Cranelift | [Compile](../crates/kagari-codegen-cranelift/src/jit/compact.rs) an immutable batch. A per-caller [plan](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs) selects expansions and machine edges before [lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs). Drop the plan after the body. Final machine bounds, code and immutable [selection data](../crates/kagari-codegen-cranelift/src/jit/compact/column.rs) stay with the image. |
| SDK | Select [preparation policy](../crates/kagari/src/engine/jit.rs). A required entry needs eager validation at link or update. The interpreter, the compiler-free AOT loader and the bounded [ARM64 segment](../crates/kagari-runtime/src/vm/dispatch/arm64.rs) remain independent. |

### Admission and observable effects

Consider `consume(make_object())`. The object can be dead in the caller
after the call but still needed at the child's first allocation.
[Root handoff](architecture/runtime/calls.md#same-image-machine-calls)
must include arguments, temporaries and exceptional paths. Scratch owns
initialized lengths and growth. Publish pending frames in order before
collection, reentry or error inspection. Renew bank addresses after
successful transfers and restore guards, limits and exact leases on
every exit. The nonmoving collector preserves live object addresses. A pointer
into a growable bank has a different lifetime.

- **Logical admission.** [Frame placement](../crates/kagari-runtime/src/vm/call.rs)
  and [Scratch](../crates/kagari-runtime/src/vm/scratch.rs) account for both
  complete bank windows, frames, retained images and cleanup under
  [the actor's limits](spec/embedding-api.md), including after expansion.
  With one frame left, `if enabled { extra() + 1 } else { 42 }` must
  succeed when the branch is disabled. A conservative miss can
  select the original edge. Only a taken call can fail there.
- **Machine admission.** [Runtime](../crates/kagari-runtime/src/vm/jit.rs)
  checks headroom before native entry and reentry, including helper
  margins, adapters and Windows probes. Unknown or insufficient headroom
  raises `NativeStackOverflow`. The first CLIF block can run after a
  machine prologue. Measure final machine frames.
- **Failure and return.** [Call lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs)
  may transfer to the [ordinary call](../crates/kagari-runtime/src/vm/jit/call.rs)
  with already evaluated inputs before any commit. Preserve exact fault
  origins, left-to-right order and completed writes. A reentry failure takes
  precedence over later provider success. Contain panics before leaving Rust. At the
  [external entry](spec/jit.md#runtime-abi-and-safepoints) validate
  a successful return's actual origin, opcode and scalar or rooted value.
  A Wide extension or stale sentinel cannot supply a PC.
- **Selection.** [Publication and adoption](architecture/runtime/reload.md)
  are separate. A v1 closure can still read its v1 literal and exact helper
  while calling ordinary v2 `damage()`. Preserve the same distinction for
  captured, queued, parked and admitted bodies, including their providers
  and type environments. Respect [current selection](spec/module-activation.md#live-installations-and-call-selection),
  exclusions, stale-candidate rejection and lazy static poison state. See
  [OC09](compiler-mir-modernization-plan.md#oc09-native-projection-and-eligibility)
  and the [last-owner probe](performance-baseline.md#oc10-reload-and-retirement).
- **Execution.** Preserve the [integer policy](spec/value-semantics.md#explicit-integer-arithmetic).
  At a fused back edge commit the step before deciding whether to poll.
  [Cancellation](spec/execution.md#opt-in-execution-cancellation) checks
  calls and taken back edges when enabled. Keep explicit provider checks,
  ingress and terminal arbitration independent. Only fresh synchronous
  bodies can enter native code, including eligible unobserved scheduled
  entries. Retain interpreted async resumes, observed scheduled drives
  and original backend selection through synchronous reentry.

### Managed memory

[Runtime storage](../crates/kagari-runtime/src/heap/storage.rs) and
[array representations](../crates/kagari-runtime/src/heap/arrays.rs)
own physical layout. Exact application and access authority come from
verification. Header tags alone cannot prove them. A readonly view may
alias another writer. An immutable tuple can carry a borrowed Host
capability. Preserve the [storage check](../crates/kagari-runtime/src/vm/host.rs)
and [field](../crates/kagari-runtime/src/vm/aggregate.rs) and
[array](../crates/kagari-runtime/src/vm/arrays.rs) fault order.
Parking, storage and external result checks have different reachability
rules.

[Heap limits](spec/runtime.md#collection-pressure-and-failure) charge
physical storage. A direct `Some(node)` can reuse an existing root.
A nested sum may still require a box under the [layout rules](compiler-mir-modernization-plan.md#oc10-integrated-decision).
Before eliminating a physical object prove identity, escape, effects,
aliases and lifetime. Keep the [collection boundary](spec/execution.md#allocation-driven-collection)
on each remaining allocation and backing growth. A pure call, return or
loop does not check heap pressure. A 4,096 B page with a 128 B prefix
has 248 sixteen-byte slots. Complementing the last occupancy word would
expose eight invalid bits. The [allocator](../crates/kagari-runtime/src/heap/page.rs)
owns masks, free bits, page lists, pacing and the single charge. No
callback or failure can intervene between reservation and publication.

### Reference mechanisms

- Cranelift 0.137.1 defines [internal calling conventions](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/call_conv.rs)
  and [machine frame construction](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/machinst/abi.rs).
  `Fast` is unstable. Keep its use inside compatible generated code. Check
  the actual target lowering before relying on register returns or stack checks.
- Wasmtime 53.0.0-dev documents [guest stack limits and host headroom](https://docs.wasmtime.dev/api/wasmtime/struct.Config.html#method.max_wasm_stack)
  and [scoped root lifetimes](https://docs.wasmtime.dev/api/wasmtime/struct.RootScope.html).
  Kagari additionally accounts for split VM banks and retained versions.
  Scoped roots alone cannot describe references in suspended script frames.
- The [Rust unwinding contract](https://doc.rust-lang.org/nomicon/ffi.html#ffi-and-unwinding)
  applies even to a shortened Rust bridge.

## Historical controls before JV00

Windows used a separate product and runtime. Retain the matched Java
method and inputs to distinguish algorithmic differences from runtime
cost. Here A denotes `66e8a0ac5`, preceding IE14–23 and OC01–10.

### Same-machine Java controls

2026-12-14 Windows session A vs Zulu OpenJDK 21.0.11+10 defaults,
independent sessions. Times in µs per invocation, medians and ranges
across three fresh JVMs. A higher ratio means more Kagari time.

| Workload | Tier 0 A | JIT A | Java default (range) | Tier 0 A / Java | JIT A / Java |
| --- | ---: | ---: | ---: | ---: | ---: |
| `arithmetic` | 393.80 | 175.30 | 45.27 (45.23–45.28) | 8.70× | 3.87× |
| `branches` | 830.40 | 418.90 | 246.57 (246.48–248.01) | 3.37× | 1.70× |
| `calls` | 381.10 | 1,585.50 | 26.84 (26.84–28.20) | 14.20× | 59.07× |
| `fibonacci` | 808.60 | 3,499.00 | 24.36 (24.27–25.18) | 33.20× | 143.65× |
| `forms_direct` | 55.00 | 38.10 | 20.29 (20.27–20.31) | 2.71× | 1.88× |
| `forms_helper` | 193.90 | 736.70 | 20.34 (20.32–20.40) | 9.53× | 36.22× |
| `forms_interface` | 458.20 | 964.50 | 20.34 (20.32–20.60) | 22.52× | 47.41× |
| `forms_field` | 96.90 | 631.10 | 20.51 (20.48–20.56) | 4.72× | 30.77× |

Port the [same kernels](../benchmarks/suites/matched/) to static `int`
methods with exact checked Java arithmetic, signed remainder, original
helper, local counter and single interface implementation. No Kagari
admission or reload. Sizes 50,000, 30,000, 10,000, 20 then 5,000 per
form. Checksums 2,398,830, 775,385, 8,283,268, 6,765 and 569,840.
Compile once with `javac`, use one workload thread, `IntUnaryOperator`,
volatile size and sink. Double batches to at least 20 ms, warm six,
time eleven with `System.nanoTime()`, verify `long` totals outside timing.
Separate `-XX:+UnlockDiagnosticVMOptions -XX:+PrintCompilation -XX:+PrintInlining`
showed hot `mix`, `step` and interface expansion plus bounded recursive
`fib` inlining. It cannot identify all eliminated checks or allocations.
The [earlier official AWFY round](performance-baseline.md#awfy-windows-2026-12-13)
used JDK 17 with mixed DeltaBlue. JIT vs Java default took 32.09/35.80 ms
on Mandelbrot and 2,812.05/9.53 ms on NBody. Keep the sessions separate.

### Performance objectives

These were the JV00–JV07 proposal's original comparison thresholds.
The [final local review](#jv07-final-evidence) reports the outcome under
that protocol. The [active plan](#optimizing-compiler-and-managed-jit)
owns subsequent gates.

| Scope | Proposed v2 target | What to check on a miss |
| --- | --- | --- |
| Eight Java controls above | At most 1.5× Java elapsed time per case, stretch goal 1.0×. | Compare optimized IR and machine code for checked arithmetic, remainder, loop branches, surviving calls, stores and spills. Separate recursion from inlineable leaves. |
| Equivalent 5,000-step forms | Helper, concrete generic, local field and exact-receiver interface each within 10% of optimized `forms_direct`. Meet the external Java target for the direct loop too. | Count surviving dispatch, logical admission, root traffic and field operations. Recheck aliasing, trapping, depth and reload semantics before removing work. |
| Packed arrays, collections and allocation | Target parity with equivalent Java operations. Establish separate matched controls before setting interpreter multiples. | Separate prebuilt random reads, construction, updates, lookup, escaping allocation and scalar replacement. Match representations and check overflow behavior. |
| Polymorphic and external calls | Compare three-receiver dispatch separately from an exact receiver. Reach at least interpreter throughput on Native and Host callbacks. | Split unavoidable adapter work from repeated preparation and measure the script loop separately. |
| Full official-size AWFY | Aim for at least 10× Tier 0 throughput and at most 2× Java default elapsed time, each as a 14-case geometric mean. Stretch to Java parity. | Show every case, native coverage, port differences and regressions. Analyze the largest gaps even when the mean passes. |

## JV00 Controls and attribution

The following controls predate the [active goals](#acceptance-and-working-order).
See the plan at `6bac58dae` for the full historical experiment matrices.

### JV00 Reference mechanisms

Cranelift 0.137.1 at `c307ec81de02852d815e9849f7c89d955c03c30d`
builds the CFG and dominators, eliminates unreachable code and constant
phis and resolves aliases in all three settings. The
[optimizer](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/context.rs#L156-L197)
uses the same e-graph for both speed settings. Its
[remainder rules](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/opts/arithmetic.isle#L129-L171)
permit reciprocal multiplication and folding signed remainder by −1.
Guard MIN % −1 even for unused results. [C2 in 17.0.7+7](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/library_call.cpp)
can retain JVM state for uncommon-trap reexecution. Kagari can repeat
only private, uncommitted work. C2's [inline policy](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/bytecodeInfo.cpp)
considers frequency, size, depth and recursion. Charge each expansion
including repeated uses of the same leaf.

### JV00 M1 Max control

Clean `c3f7c69a75cac9b71761f84f3fefbcbf6e2e9a0f`, macOS 26.6.2
ARM64, Apple M1 Max, 10 logical CPUs, 32 GiB. Rust/Cargo 1.100.0,
LLVM 23.1.5, Cranelift 0.137.1 `none`, locked workspace Release,
default parallelism, SDK source, jit and stdlib, PUC Lua 5.4.9,
normal GC, automatic cancellation off. Sequential single-threaded
workers. No affinity, thermal or clock control. Warm Cargo cache,
26.19 s build. Host load 4.20 → 39.16 across build. Worker hash
matched OC10. [JV07](#jv07-final-evidence) retains both worker and
artifact hashes.

### JV00 Cranelift settings

Change only `opt_level` in [host_isa](../crates/kagari-codegen-cranelift/src/lib.rs).
One worker, A `none`, B `speed`, C `speed_and_size`, fresh ABCCBA
processes with reversed case order in the second half. JV00 matched
protocol and identical frozen micro inputs. Times in ns per unit,
preparation including link in ms, text in bytes.

| Case | A | B | C | Prepare A / B / C | Text A / B / C |
|---|---:|---:|---:|---:|---:|
| Direct | 4.675 | 5.287 | 5.333 | 23.62 / 27.32 / 27.25 | 57,788 / 54,680 / 54,680 |
| Helper | 111.196 | 110.688 | 109.233 | same forms image | same |
| Generic | 4.717 | 5.333 | 5.333 | same | same |
| Field | 56.379 | 56.217 | 56.758 | same | same |
| Calls | 112.475 | 111.635 | 111.402 | 48.59 / 59.09 / 59.06 | 130,532 / 123,676 / 123,676 |
| Getter | 160.937 | 160.946 | 164.189 | 55.42 / 68.05 / 70.00 | 151,756 / 143,780 / 143,780 |
| Packed array | 54.782 | 54.555 | 55.777 | 51.33 / 62.61 / 65.08 | 139,440 / 131,996 / 131,996 |
| Option | 351.034 | 363.908 | 351.786 | 51.02 / 63.54 / 63.21 | 139,440 / 131,996 / 131,996 |
| Stateless closure | 149.642 | 149.007 | 147.707 | 49.65 / 60.72 / 60.12 | 133,332 / 126,316 / 126,316 |

For diagnostics use `set_disasm(true)`, `Context.func.display()` before
and after `define_function`, VCode, frame metadata and `code_buffer()`.
Map wire IDs to functions. For relocation-free text wrap bytes in
Mach-O with clang and inspect with `xcrun llvm-objdump -d`. SHA-256
over concatenated text in filename order agreed between B and C for
forms, calls, array, closure and getter. Option B 351.825–375.992 ns.
Identical code cannot demonstrate different lowering quality.

A's direct loop used 45 instructions and 240 B including `sdiv` and
`msub` after zero and MIN/−1 guards. B used 40 and 208 B, with a longer
dependent chain of multiply, shifts, correction and `msub`. Both were
frameless. Direct A 4.600–4.750 ns, B 5.242–5.333. This supports a
latency hypothesis without a hardware cycle claim. `calls.run` grew
from 80 to 96 B SP-to-FP with extra saves of x26 and x27 and the same
16 B argument/result area. Field and packed array retained four and
six indirect sites with 112 B offsets. Keep `none` as the baseline on
this target. Reassess on different IR or CPUs. Later
[selective optimization](#selective-cranelift-optimization) uses a
separate decision.

### JV00 Matched HotSpot controls

See [MatchedRunner](../benchmarks/tools/MatchedRunner.java) and the
[reproduction protocol](../benchmarks/README.md#java-controls-for-matched-workloads).
Same M1 Max, Zulu 17.0.7+7, default JVM and `-Xint` in that order three
times, fresh sequential JVMs, one workload thread, normal GC and default
compiler thread policy. Compile with `javac -encoding UTF-8 -Xlint:all -Werror`.
All 28 sizes and expected results matched the three original Rust worker
runs. All 1,848 measured batches passed. Compare medians of process medians
in µs per invocation. Ranges are JVM default process medians. These sessions
were separate from the baseline Kagari processes. Use live alternating
pairs for acceptance.

## JV02 Rooted transfers and compact tails

Lower field accesses and array tails through the verified representation.
The storage and authority checks for a reference store differ from a
scalar load. A failed fast path uses the original operation and PC.
Keep the value protected through the handoff. See [managed memory](#managed-memory)
and the [current transport](architecture/runtime/calls.md#same-image-machine-calls).

### JV04 · Actual call edges and calling conventions

**Why direct calls matter.** Count physical entries by selected body in
a separate JV03 diagnostic worker, two unobserved full-size invocations
per frozen KBC. In the second List invocation, 4,213,500 of the 8,511,002
JIT entries executed `is_shorter_than` and another 4,213,500 executed
`tak`. Towers split 19,668,002 entries almost equally between push, pop,
move and recursion. Queens spent 8,760,000 entries in `get_row_column`
out of 12,081,002. Permute called swap 10,078,000 times and permute
8,660,000 times. NBody had only 250,017 entries with 9,500,052 mixed
bank transitions. Its frequent work needs installed Native operations
investigated separately. All fourteen warm probes recorded zero VM
entries. The original full JV00 DeltaBlue measurement remains mixed.

**Mechanisms and owners.** Wasmtime 50.0.1 at the locked Cranelift
[revision](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/cranelift/src/func_environ.rs#L1828-L1885)
can call local functions with a shared context and obtain a separate
target context for imports. Its [entry ABI](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/wasmtime/src/runtime/vm/vmcontext.rs)
distinguishes host array calls and internal calls. The
[stack limit](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/cranelift/src/compiler.rs#L498-L546)
can rely on trap handling unavailable here. Check headroom before
consuming the generated frame. Use the [final frame layout](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/machinst/abi.rs)
including clobbers, explicit slots, spills and outgoing arguments,
plus the existing 128-byte allowance per three-pointer call. Keep
Windows inline probing. Count actual text separately from the
[16-byte reservation per branch relocation](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/jit/src/compiled_blob.rs#L50-L69).
The linker may need a veneer for a distant target.

CoreCLR v10.0.0 [Windows x64](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/jit/targetamd64.cpp#L164-L198)
shares ordinal positions across integer and floating arguments. Its
[Arm64 classifier](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/jit/targetarm64.cpp#L148-L169)
uses separate queues for ordinary calls. An [unmanaged transition](https://github.com/dotnet/runtime/blob/v10.0.0/docs/design/coreclr/botr/clr-abi.md#L191-L209)
activates a frame and protects returned references.
[GCInfo](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/jit/gcencode.cpp#L4640-L4674)
relates live pointers to offsets for the Runtime decoder. HotSpot's
[compiled oop maps](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/buildOopMap.cpp)
assign argument roots to the callee. V8 13.8.258.6
[Maglev frame iteration](https://github.com/v8/v8/blob/13.8.258.6/src/execution/frames.cc#L2157-L2192)
distinguishes tagged slots, outgoing arguments and pushed registers.
Kagari collects only at explicit transitions. Before any such transition,
publish all live roots into Scratch. JV04 measured a caller-owned
shadow. [Same-image calls](architecture/runtime/calls.md#same-image-machine-calls)
describe the replacement.

Chaining then used one 32 B link per suspended ARM64 parent plus bounded
child storage. Publication reversed the links and installed frames
without allocation. This historical representation was superseded by
[JV24 and JV42](#prior-decisions-still-relevant). First bounds were 16 blocks,
64 operations, four exits, 16 words per bank and eight outgoing roots.
Keep the 128-unit caller budget and checked slow edges. Test both bank
ends before charging the displacement. With two 128 KiB stack margins,
the largest full native frame provided conservative machine credit.

Four independent counters took Option 114.15 → 14.02 ns and Vec
iteration 453.84 → 164.20, but enum match rose 5.84 → 7.23 and module
text 121,612 → 191,284 B. Packing four lanes took preparation 70.34 →
66.36 ms, text 191,284 → 178,540 B and enum match 7.14 → 6.08 ns.
JV05 set the high bit of each 16-bit lane before subtraction.
[JV93](#prior-decisions-still-relevant) reverses that
encoding and preserves the four independent 15-bit resource limits.

### JV06 Tiered preparation and publication

The [preparation policy](spec/jit.md#optional-background-compilation)
owns asynchronous publication and the lifetime of image leases. Retain
source-free and interpreter-only installations independently.

### JV07 Fixed allocations

Like [OpenJDK 17.0.7+7 MemAllocator](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/shared/memAllocator.cpp#L246-L344),
separate local reservation from refill and initialization. Kagari uses
swept pages with holes and physical quotas. Link the
[actual layouts](../crates/kagari-runtime/src/heap/storage.rs) for up
to twelve tail words. After a successful reservation initialize the
header and edges and publish the root before any callback, safepoint or
fallible operation. [JV10](#prior-decisions-still-relevant)
addresses the original epoch-zero restriction.

| JV00 ABBA screen | Isolated result | Interpretation |
|---|---|---|
| Immediate enum cleanup bound 8 → 16 | Storage 1,286.57 → 858.53 ms, 15,017,000 callbacks removed. | 5,461,000 escaping array effects remained. |
| GC reservation leaf with wider bound | Storage 877.30 → 267.20 ms (264.51–269.89), Bounce 146.62 → 132.27. Storage 5,374,001 reservations, 88,000 ordinary allocations, 346,432,016 B charged, 1,500 collections, 524,384 B peak charge. Publications 5,463,001 → 310,001 at same direct count. | Keep the GC as sole allocator. Timing preceded moving the identical header and class calculation into it. |
| Same leaf on short-lived Struct, boxed enum and Vec iteration | 41.055/41.246/52.412 → 6.490/7.845/30.892 ns. Allocations 50,003/50,004/6,254, charged bytes 800,048/800,064/200,160, collections 3/3/1 and peak 262,144 B each. | Struct prepare 66.81 → 71.51 ms and text 179,280 → 192,172 B. |
| Lend a seven-word mutable page cursor. Consume a free bit only when another remains. ARM64 `rbit`, `clz` and three accounting stores. | Single class avoided 48,785/49,796 calls. Struct 6.473 → 4.331 ns, boxed enum 7.857 → 5.072. Storage avoided just 1,287,001/5,374,001 calls, 268.15 → 264.99 ms. Bounce and Vec iteration gained 0.4% and 1.9%. | Reject. Struct loop 496 → 604 B at 224 B stack, enum 73.74 → 80.59 ms and 196,792 → 214,652 B. |

The mixed-tail witness filled an 80 B quota before a reference array.
Alternate Runtime and native reservations over all seven page strides
through the last valid slot, collection and reuse.

### JV07 Ordinary provider handoff

Reuse the published checked record, retain exact provider admission
and one result decoder. Keep aggregate encoding behind the direct
codec. Preserve Host authority, sticky reentry failure and panic
containment. ABBA took Native recurrence 49.83 → 38.18 ns and Vec
for-each 186.02 → 173.66. Subsequent balanced screens in ns per step
separated the costs.

| Comparison | Time | Decision |
|---|---|---|
| Dedicated single-word vs standard slice | 38.29 / 38.01 | Keep the slice. |
| Force Runtime banks on every body with a Native call | 36.01 | Reject. Interferes with scalar self-tail admission. |
| Ordinary / force whole handoff / duplicate scalar path / inline codec | 37.88 / 38.13 / 33.13 / 33.65 | Delete the duplicate. |
| Split reference work, ordinary / direct codec hint / also force call / force adapter | 37.97 / 34.19 / 33.89 / 32.30 | Keep the focused codec hint. VM 21.48 → 18.33. |

For the actual Host loan, use the SDK Driver and a non-reentering
`HostCtx` increment returning the matching i32 recurrence. 50,003 calls
per loop, 14 invocations with varying starting state, first observed,
discard first three, check Rust results and entries in four processes
each. VM/JIT 112.96/125.85 ns, lease trial 113.86/125.31, selected
110.74 (110.57–118.14) / 110.33 (110.01–110.58). This is separate
from the two source-form labels using one ordinary Native adapter.

## JV07 Final evidence

**Scope.** Local production changes through `fa09851ee` (Z), compared
with `c3f7c69a7` (A). The comparison below uses the
[JV00 M1 Max configuration](#jv00-m1-max-control). Both trees were
clean. Same lock file and workload digest, workspace release defaults,
Cargo default parallelism, one workload thread and sequential workers.
No competing builds, profiling or benchmark jobs during timing.
Normal GC and default cancellation policy. No core pinning, fixed clock,
temperature control or isolation from other macOS tasks. The one-minute
load average at start and end of full AWFY was 7.81 to 2.19 in A and
4.21 to 1.88 in Z. No thermal warning reported. These samples support
large changes better than close rankings.

SHA-256 of the original worker is
`8d6a3d8fd871d87d20eecf3d807c7be5a5ccccbe74fc28686dada49d606e3f3c`.
Final worker
`298ab274b393186a0ee6287d7e87d2f24f7bc4fa6b812cf753ab90f934ed5d74`.
Both full suites have byte-identical KBC, 19,309,334 bytes across
14 files, set hash
`1f08147a8b093dac90d1ef4045bab5f9f331a68c462114f4dd4248c467da2836`.
A used 14 cached products. Z rebuilt all 14 with four compiler processes.
Total Z wall time 502.62 s including 2.90 s setup. For micro use
`--micro-ops --interpreter-only --emit-kbc=DIR`. Hash the sorted UTF-8
lines `stem SPACE lowercase_sha256 LF` as in JV00. A has 60,926,051 bytes
and digest `adc56c7d86b880c32484b90623a5ea98db0f53ad12f40fd7947eca42800f3e1e`.
Z has 60,921,155 bytes and digest
`101e42ed82c02061979a7e099b83b1d35a5651694f4925e095dc0c03cc2eaf19`.
Seventeen of 46 products changed. Keep regenerated source and frozen
execution controls distinct.

See the [original performance summary](performance-baseline.md)
for full-size interpreter and default Java comparisons with two warmups
and three samples. Use the longer warmup below for HotSpot attribution.

### Independent full-scale pairing

Keep both release binaries. Verify the input, lock, artifact and
binary hashes. For each name in [case order](../benchmarks/suites/awfy/cases.csv),
invoke each saved binary with `awfy ENGINE full 1 2 0 false NAME 0 A_KBC`.
Use JIT then VM and AZZA for the first case, VM then JIT and ZAAZ
for the next. Alternate until all fourteen are complete. Each process
runs its observed probe, one warmup and two samples. Use the median
of each process, then the median of the two adjacent A/Z pair ratios
per case. Each row reports ms and ratios. Both pure excludes DeltaBlue
from both columns. Recheck the two entry counters separately.

| AWFY | VM A | VM Z | A/Z VM | JIT A | JIT Z | A/Z JIT | Z VM range | Z JIT range |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| sieve | 313.543 | 316.595 | 0.990 | 1358.679 | 106.455 | 12.769 | 313.82–319.37 | 104.24–108.67 |
| mandelbrot | 186.130 | 188.630 | 0.987 | 38.949 | 39.106 | 0.996 | 186.18–191.08 | 39.00–39.22 |
| nbody | 367.654 | 363.362 | 1.012 | 2809.845 | 95.620 | 29.385 | 361.68–365.04 | 95.54–95.70 |
| queens | 488.294 | 500.004 | 0.977 | 3069.112 | 103.947 | 29.526 | 498.17–501.83 | 103.89–104.01 |
| permute | 612.666 | 625.145 | 0.980 | 4401.844 | 148.598 | 29.625 | 623.62–626.67 | 147.45–149.74 |
| list | 567.942 | 562.095 | 1.010 | 6221.516 | 227.666 | 27.329 | 561.48–562.71 | 225.73–229.60 |
| towers | 905.344 | 925.374 | 0.978 | 5966.589 | 205.924 | 28.975 | 916.63–934.12 | 205.80–206.05 |
| bounce | 525.395 | 531.751 | 0.988 | 3617.814 | 130.962 | 27.625 | 531.10–532.41 | 130.87–131.05 |
| storage | 973.034 | 969.272 | 1.004 | 3418.649 | 270.020 | 12.661 | 966.43–972.12 | 269.29–270.75 |
| json | 619.510 | 647.612 | 0.957 | 2672.307 | 618.738 | 4.319 | 646.80–648.42 | 618.66–618.82 |
| richards | 1654.052 | 1700.491 | 0.973 | 9561.251 | 483.789 | 19.764 | 1695.80–1705.18 | 481.46–486.11 |
| deltablue | 434.585 | 458.654 | 0.948 | 2215.284 | 209.365 | 10.581 | 457.14–460.16 | 209.19–209.54 |
| cd | 1193.255 | 1216.741 | 0.981 | 6286.010 | 403.090 | 15.595 | 1214.59–1218.90 | 402.64–403.54 |
| havlak | 1771.048 | 1803.975 | 0.982 | 8057.924 | 989.631 | 8.142 | 1803.56–1804.39 | 986.32–992.95 |
| Micro | 491.938 | 496.045 | 0.992 | 2135.158 | 129.431 | 16.498 |  |  |
| Macro | 987.932 | 1020.847 | 0.968 | 4914.572 | 478.177 | 10.278 |  |  |
| All | 631.043 | 641.895 | 0.983 | 2875.647 | 206.412 | 13.932 |  |  |
| Both pure | 649.411 | 658.708 | 0.986 | 2933.942 | 206.186 | 14.230 |  |  |

The 112 processes and 224 timed samples gave 13.932× for the requested
policy, 14.230× on thirteen pure pairs. Only the old DeltaBlue probes
were mixed (56 VM entries in both). JIT won thirteen cases. Permute
improved 29.625×. Mandelbrot regressed 0.4%, a smaller change than
the difference between the sessions. The recorded one-minute host
load range was 1.34 to 5.39. VM improved on three, with a geometric
mean time increase of 1.72%. The largest increases were DeltaBlue
(434.58 to 458.65 ms) and JSON (619.51 to 647.61). See the separate
VM attribution in the matched controls. These are real paired costs, even though
there is no JIT instrumentation in the VM loop.

### Longer Java warmup

Use the same compiled [AwfyRunner](../benchmarks/tools/AwfyRunner.java)
and Java environment. Run three more fresh JVMs per case with
`java -Xss16m -cp CLASSES AwfyRunner CLASS SIZE 30 11 0 0`, reversing
case order on the middle pass. This tests sensitivity to warmup and
has no simultaneous Kagari timing. Compare Z official medians with
these new Java medians in ms. Do not assume all methods reached C2.

| AWFY | Java 2+3 | Java 30+11 | Z JIT / Java 30+11 | 30+11 range |
|---|---:|---:|---:|---:|
| sieve | 28.877 | 30.974 | 3.416 | 30.861–31.187 |
| mandelbrot | 38.099 | 37.884 | 1.030 | 37.881–38.071 |
| nbody | 15.078 | 14.925 | 6.526 | 14.919–14.936 |
| queens | 11.289 | 11.211 | 9.380 | 11.118–11.548 |
| permute | 17.337 | 17.186 | 8.497 | 17.129–17.200 |
| list | 17.487 | 17.359 | 13.133 | 17.267–17.868 |
| towers | 17.508 | 17.378 | 12.044 | 17.367–17.413 |
| bounce | 11.235 | 10.475 | 12.658 | 10.451–10.784 |
| storage | 83.854 | 34.833 | 7.804 | 22.888–36.858 |
| json | 54.932 | 53.857 | 11.473 | 53.616–54.995 |
| richards | 73.110 | 72.897 | 6.595 | 72.826–73.032 |
| deltablue | 17.376 | 11.091 | 18.846 | 9.749–11.257 |
| cd | 59.724 | 25.277 | 15.922 | 25.195–25.911 |
| havlak | 42.055 | 27.727 | 35.916 | 26.246–29.466 |
| Micro | 21.388 | 19.299 | 6.737 |  |
| Macro | 44.539 | 31.398 | 15.216 |  |
| All | 27.794 | 22.963 | 9.012 |  |

All 462 measured batches passed. The longer reference raises Z/Java
to 9.012 overall and 15.216 on the five macro workloads. No wins
against this reference. Mandelbrot at 1.030 is closest. CD's Java
median fell from 59.72 to 25.28 ms. Storage varied from 22.89 to
36.86 even in this longer run. A longer warmup changes compilation,
collector and scheduling history. It does not isolate any one cause.
Use this sensitivity when deciding what to optimize next.

### Matched controls and abstraction costs

Run `uv run python scripts/bench.py run` with `matched --group forms --runs 3`,
`matched --runs 3` and `micro --runs 3` separately. Recompile the sources
at each revision. Three processes each, three warmups, eleven samples
per process and the original checksums. Divide by batch and N, then take
the median of the process medians. Units are ns per size unit, including
the driver amortized over N. Fibonacci uses input 20 as N even though
the recursive call count is much higher. Multiply by N to recover a complete invocation. Entry uses one.
J/I means observed JIT and interpreted frames in a canonical preflight.
All A probes were pure except maps (22,073 JIT and 4,000 VM). Java is
the independent [matched comparison](#jv00-matched-hotspot-controls)
with all 28 result and size oracles checked again against Z. Dashes
mean no matched port. Neither a benchmark name nor an entry count
alone proves elimination.

| Kernel | N | VM A | VM Z | JIT A | JIT Z | A/Z JIT | VM/JIT Z | Java | Z/Java | Z JIT range | Z probe J/I |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `forms_concrete_generic` | 5000 | 21.842 | 24.550 | 4.633 | 4.667 | 0.99 | 5.26 | — | — | 4.408–4.667 | 5001/0 |
| `forms_direct` | 5000 | 11.967 | 11.342 | 4.617 | 4.767 | 0.97 | 2.38 | 5.290 | 0.901 | 4.675–4.983 | 1/0 |
| `forms_field` | 5000 | 13.442 | 11.358 | 56.508 | 4.892 | 11.55 | 2.32 | 5.294 | 0.924 | 4.858–4.900 | 1/0 |
| `forms_helper` | 5000 | 32.083 | 28.567 | 110.975 | 5.083 | 21.83 | 5.62 | 5.288 | 0.961 | 5.042–5.092 | 5001/0 |
| `forms_interface` | 5000 | 52.467 | 48.492 | 131.175 | 5.250 | 24.99 | 9.24 | 5.293 | 0.992 | 5.242–5.275 | 5001/0 |
| `arithmetic` | 50000 | 7.129 | 5.592 | 1.560 | 0.917 | 1.70 | 6.09 | 0.772 | 1.188 | 0.916–0.919 | 2/0 |
| `branches` | 30000 | 28.856 | 24.532 | 8.249 | 7.918 | 1.04 | 3.10 | 8.301 | 0.954 | 7.862–7.933 | 2/0 |
| `calls` | 10000 | 33.383 | 28.558 | 112.088 | 1.762 | 63.60 | 16.20 | 2.160 | 0.816 | 1.762–1.817 | 10002/0 |
| `fibonacci` | 20 | 30731.250 | 31275.000 | 117929.150 | 5739.550 | 20.55 | 5.45 | 924.550 | 6.208 | 5731.250–5745.850 | 21892/0 |
| `maps` | 1000 | 2258.417 | 2165.959 | 7096.875 | 1385.083 | 5.12 | 1.56 | 18.447 | 75.084 | 1383.166–1386.125 | 26073/0 |
| `array_i32_rw` | 50003 | 10.116 | 10.028 | 54.853 | 3.101 | 17.69 | 3.23 | 0.502 | 6.172 | 3.069–3.168 | 2/0 |
| `interface_poly` | 50003 | 36.881 | 36.738 | 198.216 | 117.074 | 1.69 | 0.31 | 3.746 | 31.252 | 115.624–119.910 | 50005/0 |
| `vec_each` | 50000 | 228.382 | 234.603 | 1141.924 | 53.627 | 21.29 | 4.37 | 0.566 | 94.788 | 53.519–53.708 | 243755/0 |
| `vec_iter` | 50000 | 153.278 | 155.171 | 941.623 | 30.325 | 31.05 | 5.12 | 0.805 | 37.666 | 30.301–30.328 | 187505/0 |

On the eight specified Java controls, Z/Java ratios for arithmetic,
branches, calls, Fibonacci, direct, helper, fixed interface and local
field were 1.188, .954, .816, 6.208, .901, .961, .992 and .924.
Geometric mean 1.209. Seven met 1.5 individually, six met parity.

**VM impact.** In a separate release diagnostic use the same JSON and
DeltaBlue artifacts and the VM worker only. Sweep A, four intermediate
workers and Z, then reverse. Use one warmup in each, one sample forward
and four backward. Subtract whole-process `/usr/bin/time -l` instruction
and cycle totals and divide by three to estimate additional work per
invocation, including any variation in startup. These are not hardware
events attributed to individual functions.

| VM case | A median of four ms | Z median of four ms | A/Z instructions B | A/Z cycles B |
|---|---:|---:|---:|---:|
| JSON | 620.21 | 651.21 | 11.612/11.549 | 2.001/2.104 |
| DeltaBlue | 439.12 | 446.12 | 7.689/7.716 | 1.403/1.440 |

The intermediate four-sample medians were 631.64, 644.15, 648.86,
648.24 ms for JSON and 442.30, 455.56, 445.91, 445.76 for DeltaBlue.
They bracket linked primitive specialization, Native return changes
and final call eligibility. VM dispatch still uses the existing ARM64
handlers. Tier sampling requires a tiered installation. Constant,
layout, provider, closure and scalar summary handling did change.
The added cycles exceed the instruction growth. This rules out a
simple increase in work proportional to the time loss. The experiment
does not separate code placement, register pressure, memory stalls,
frequency or scheduling. Carry these two regressions into any future
shared Runtime change. We accept the observed small overall VM cost
for the measured cross-engine wins, without claiming a VM speedup.

### Actual execution in Z

Separate release instrumentation of emitted operations and Runtime transitions.
One checked first and one checked warm invocation on a new actor
after observed preflight. No wall times from these workers. Ingress
counts entries via Runtime, Linked counts physical native children
sharing their caller's context and Published counts newly exposed
pending frames. The first two sum to the measured change in the
public native entry counter. Inline and Region count successful
outer substitutions and their following Miss columns count fallbacks.
Bridge counts classify ordinary JIT calls by the original opcode.
Lookup counts non-collecting generated-closure identity checks.
These categories overlap. They must not be summed into an instruction
count. Observed J uses a separate canonical invocation. Warm I is
the unobserved interpreter count.

| Case | Observed J | Warm I | Ingress | Linked | Published | Inline | Miss | Region | Miss | Direct bridge | Closure bridge | Interface bridge | Native | Lookup |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| sieve | 9002 | 0 | 1 | 6001 | 3001 | 3000 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| mandelbrot | 4 | 0 | 1 | 3 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| nbody | 250017 | 0 | 1 | 250016 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| queens | 12082002 | 0 | 1 | 12081001 | 11001 | 1000 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| permute | 18740002 | 0 | 1 | 18739001 | 1001 | 1000 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| list | 8511002 | 0 | 1 | 8509501 | 6001 | 0 | 0 | 1500 | 0 | 0 | 0 | 0 | 0 | 0 |
| towers | 19668602 | 0 | 1 | 19668001 | 138 | 600 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| bounce | 10393502 | 0 | 1501 | 7651501 | 1893 | 1500 | 0 | 2739000 | 0 | 1500 | 0 | 0 | 0 | 0 |
| storage | 9560002 | 0 | 1 | 5463001 | 310001 | 1000 | 0 | 4096000 | 0 | 0 | 0 | 0 | 0 | 0 |
| json | 6895004 | 0 | 355001 | 6480101 | 4386701 | 0 | 0 | 59900 | 0 | 355000 | 0 | 0 | 3558000 | 0 |
| richards | 24074702 | 0 | 1 | 24074701 | 1021 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 6579000 |
| deltablue | 7694296 | 0 | 144179 | 6061670 | 601296 | 96146 | 0 | 1392257 | 0 | 72016 | 12000 | 60162 | 108443 | 1980233 |
| cd | 26428626 | 0 | 27115 | 19492335 | 797443 | 0 | 0 | 6854946 | 0 | 27114 | 0 | 0 | 368350 | 280559 |
| havlak | 28797038 | 0 | 3500 | 19131289 | 5698310 | 0 | 0 | 7970882 | 88 | 3462 | 37 | 0 | 2276326 | 1506566 |

### Compile cost and scale

Three fresh official processes per suite. Median per image, then median
among images within each group. All preparation columns are ms.
Source includes the frontend, MIR and artifact production. Verify is
artifact preparation. VM link and JIT preparation are alternative linking
paths. Do not sum them.

| Image | Source A/Z | Verify A/Z | VM link A/Z | JIT prepare A/Z | Text bytes A/Z |
|---|---:|---:|---:|---:|---:|
| Shared forms | 183.44/188.95 | 24.63/25.23 | 4.44/4.26 | 23.50/28.98 | 57788/64724 |
| Seven original | 324.20/313.84 | 52.56/49.95 | 7.74/7.31 | 50.44/70.41 | 130532/191796 |
| 46 micro | 360.72/354.81 | 51.40/50.96 | 7.88/7.65 | 51.72/73.98 | 139440/201394 |

## Compiler and JIT audit

**Phase 1, 2026-12-14.** Production revision `bd3476406` with the benchmark
additions in this tree. No production path changed. The largest controlled
difference is in a program with **no Host operation**. Registering a Host
type moved a 5,000-call loop from 7.19 to 547.25 µs. The direct expression
stayed near 7 µs. Start by separating eligibility for a pure call from
unrelated installation state. Treat the [older full AWFY comparison](#longer-java-warmup)
as historical. It was measured on `fa09851ee`, before the SDK and delivery
changes. No new AWFY aggregate or speedup prediction follows from this audit.

### Execution ownership

```mermaid
flowchart TD
    S[Checked source] --> M[MIR SSA and bounded passes]
    M --> K[Compact product]
    D[Source-free package or application] --> K
    K --> V[VerifiedCompactProgram and InlineTarget]
    V --> P[PreparedFunc and VM InlineAction]
    V --> J[JitBody projections]
    P --> L[Link installed operations in place]
    J --> L
    L --> B[Temporary call plans, root copies and entry obligations]
    B --> F[CLIF with scalar and root SSA, guarded expansions and recovery edges]
    F --> C[Bounded SSA proofs, selective optimization and native image]
    P --> I[Portable VM with bounded ARM64 segments]
    I --> R[Runtime admission, roots and version selection]
    C --> R
```

The [linker](../crates/kagari-runtime/src/code.rs) projects before consuming
the seal, builds prepared functions and [specializes](../crates/kagari-runtime/src/code/compiled.rs)
eligible operations in those projections. The arrows show data dependencies.
VM and JIT can call each other through Runtime. Interpreter-only installations
do not need native preparation.

| Fact or representation | Owner and lifetime | Boundary to keep |
| --- | --- | --- |
| [Verified MIR](../crates/kagari-mir/src/passes.rs) | Compiler, one checked transformation sequence | Existing promotion, memory, CSE and loop passes can use permanent local proofs. Reverify results and preserve source and update obligations. |
| [InlineTarget](../crates/kagari-bytecode/src/verify/inline.rs) | Verifier, exact sealed product | One checked expression plus depth and bank demands serves two consumers. A new implementation can invalidate the choice of callee. |
| [PreparedFunc](../crates/kagari-runtime/src/code.rs) and [JitBody](../crates/kagari-exec/src/jit.rs) | Runtime installation, selected code image | VM actions and native projections have different consumers. Installed provider identity and layout belong at link. Do not push backend policy into the wire format. |
| [JitBanks and Scratch](architecture/runtime/calls.md#same-image-machine-calls) | Running activation and suspended native parents | Publish loop copies before any observer. Preserve fault PCs and completed effects. Reborrow banks after successful helpers. |
| [CLIF](../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs) | Backend, one compilation | Choose instructions, registers and cold paths from supplied proofs. No type resolution or independent reload policy. |

For example, a parked v1 Future resumes its old body after publication, but
its ordinary `helper()` must run v2, even within one module. Unconditional
source-level inlining would freeze v1. A replacement needs permanent proof
or a current-image guard and the original call with already evaluated inputs.
Preserve logical admission, cancellation, ordered traps and the
[retained-body rules](spec/module-activation.md#live-installations-and-call-selection).
Source-free installations must retain the optimization opportunity.

### Embedding and publication

[Reproduction](../benchmarks/README.md#jit-isolation-controls). Each cell
is µs for a complete 5,000-iteration loop **before → after** one successful
update. Four fresh processes per feature build, alternating build order and
swapping plain/registered on the second and fourth runs. Both installations
load identical bytes from the same export per version. The actor and bound
handles survive publication. Direct and helper change from `i + 1` to `i + 2`.
Neither allocation loop changes. The struct loop carries the preceding item.
The array loop repeatedly wraps one mutable cell in a new reference array.

| Environment | Direct | Through helper | Struct | Reference array |
| --- | ---: | ---: | ---: | ---: |
| Plain | 7.05 → 6.99 | 7.19 → 7.22 | 31.67 → 298.59 | 51.01 → 207.12 |
| Unused Host registration | 6.96 → 7.02 | 547.25 → 547.82 | 211.42 → 311.28 | 238.49 → 238.41 |
| Cancellation | 27.85 → 27.80 | 559.35 → 560.39 | 229.30 → 327.97 | 230.21 → 229.66 |
| Both | 27.76 → 27.71 | 559.05 → 556.83 | 233.66 → 332.40 | 261.26 → 261.41 |

**Host.** Unobserved JIT entries per helper loop changed from 1 to 5,001
in all three restricted configurations. Ranges before publication were
7.16–7.24 µs plain and 544.82–549.84 registered. [Actor creation](../crates/kagari-runtime/src/vm.rs)
installs a HostStore. [Native entry](../crates/kagari-runtime/src/vm/jit.rs)
already selected JIT when it checks Host access. It then supplies zero
fast-call capacity and withholds several hooks. [Inline admission](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs)
sends the helper to the original call. The separate canonical probe
recorded 5,001 JIT frames and zero VM/AOT in every helper case. Using that
probe for timing would hide the difference. Cancellation also changes
[projection](../crates/kagari-bytecode/src/native/jit/substitute.rs) and
link specialization, so its cost cannot be assigned entirely to polling.

**Actual access.** A separate scoped package uses the same signature for
both kernels and checks the field against a distinct argument before timing.
Without a field read it took 7.24 → 6.58 µs, with one read per iteration
211.49 → 211.96. With cancellation the corresponding pairs were
27.98 → 27.85 and 259.98 → 254.86. The update changes the starting total.
These rows include scope setup. They cannot be subtracted from the
ordinary helper loop to price a Host borrow.

**Reload.** The plain struct and reference array loops cost 9.43× and
4.06× as much after publication. Both still entered JIT once. The reserve
hook requires epoch zero. [Struct provenance](../crates/kagari-runtime/src/heap/structure_origins.rs)
also adds weak generation tracking for later structs. The allocation plan
shares one gate across structs, enums and reference arrays. Separate
generation recording from reservation eligibility before considering a
different allocator. The experiment does not partition GC, provenance and
fallback costs. The shared script has no source changes to those two loops.

For the plain installation, median v1/v2 exports took 54.30/52.58 ms,
SDK load including verification, linking and JIT 1.91 ms, update preparation
2.07 ms and publication about 4 µs. Registration yielded 1.90 ms load and
2.00 ms preparation. Export excludes engine construction. Publication
excludes later actor adoption. Timings exclude these setup steps from loops.

### Matched execution and preparation

Apple M1 Max, 10 cores, 32 GiB, macOS 26.6.2 arm64, Rust/Cargo 1.100.0,
Cranelift 0.137.1, Zulu Server 17.0.7+7. Locked workspace Release,
default parallelism, benchmark package defaults (source, Std and eager
JIT), normal GC, default limits, cancellation off unless shown. Fresh
processes, one workload thread, sequential timing without concurrent builds
or profiling. No CPU affinity, thermal isolation or forced OS cache flush.
One-minute load average declined from 34.00 after builds to 8.06 during
the main series. Treat small differences cautiously. Recompile script
products from source, no frozen KBC. Use medians of process medians, time
per invocation after dividing by batch. Compare rows individually.

Build `cargo build --locked --release -p kagari-bench --bin kagari-bench --example script_collections`.
Run three rounds. Rotate the first engine in Java / raw none / raw speed,
then rotate the first suite in `target/release/kagari-bench` with no arguments,
`--source-forms` and `--micro-ops`. Run `target/release/examples/script_collections`
once per round. Reverse case order in round two. Use [the isolation commands](../benchmarks/README.md#jit-isolation-controls)
for raw and Java. All use 11 samples after 6 calibrated warmup batches for
raw/Java or 3 warmups for Kagari. A separate Java diagnostic saw level 4
compilations for all seven methods. All 64 Kagari case probes saw JIT
and no interpreted frames. Batch checksums and sizes agreed across the
seven shared rows. The embedding experiment above uses its own four pairs.

| Complete call, µs | N | HotSpot | CL none | CL speed | Kagari JIT | JIT process range |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Integer sum | 50000 | 39.36 | 31.62 | 47.47 | 46.83 | 46.83–46.88 |
| Branches | 30000 | 258.35 | 227.00 | 255.66 | 245.58 | 243.71–249.00 |
| Calls | 10000 | 22.21 | 13.96 | 24.75 | 18.04 | 18.04–18.21 |
| Fibonacci | 20 | 19.05 | 29.85 | 29.77 | 118.46 | 117.21–119.63 |
| Direct recurrence | 5000 | 27.03 | 22.87 | 26.67 | 23.88 | 23.88–23.96 |
| Helper recurrence | 5000 | 26.89 | 24.29 | 26.88 | 24.21 | 24.21–24.21 |
| Packed i32 | 50003 | 25.79 | 31.82 | 31.94 | 156.42 | 156.21–160.96 |

[Raw CLIF](../benchmarks/examples/raw_cranelift/main.rs) executes ordinary
native calls, while HotSpot and Kagari may inline. Hand-inlining `mix`
gave 13.55–13.65 µs at none and 23.00–23.21 at speed. Expanding one
recursive level gave medians of 28.75 and 23.42. Raw module construction,
verification and compilation of all eleven bodies took 0.95 and 1.30 ms.
The raw and Java array cases clear reused storage. Kagari creates a managed
array. Raw code has no reload, roots, logical frames or recoverable traps.
This is a kernel control, not a general performance ceiling. The
[Cranelift and C2 reference mechanisms](#jv00-reference-mechanisms) explain
why global optimization flags alone do not predict throughput.

| Per image, ms except bytes | Source to artifact | Decode and verify | VM link | Link with JIT | Native bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Arithmetic | 180.97 | 0.174 | 0.053 | 0.428 | 584 |
| Maps | 246.79 | 16.396 | 2.775 | 31.936 | 80324 |
| Shared forms | 163.02 | 13.576 | 2.345 | 24.865 | 64052 |
| Median of 46 micro images | 261.40 | 14.005 | 2.324 | 24.733 | 64660 |

Take each image's median across runs first. Source includes encoding,
excludes SDK construction. VM link and native preparation are alternative
paths after artifact verification. Neither is charged to steady execution.
The [BL06 tiny-package issue](bytecode-size-and-loading-plan.md#open-result-for-small-inputs)
has different inputs and remains open.

### Collection attribution

The [collection example](../benchmarks/examples/script_collections/main.rs)
checked 37 cases in VM and JIT plus its Rust and Lua controls. N = 1,000.
Each row below reports complete JIT µs, with fresh actors, untimed observed
preflight and unobserved samples. All observed script frames were native.

| Vector | Reserved | Growth | Map | Full | Clustered |
| --- | ---: | ---: | --- | ---: | ---: |
| Raw array | 7.58 | — | Expanded open table | 31.13 | 56.83 |
| Expanded | 15.08 | 20.71 | Open with methods | 48.29 | 77.54 |
| Methods | 23.63 | 29.29 | Chains | 53.96 | 83.88 |
| Standard | 215.04 | 218.04 | Open with hash protocol | 473.08 | — |
| | | | Standard | 1429.25 | 1421.54 |

Standard map reuse still took 1395.46 µs. The [restricted table](../benchmarks/examples/script_collections/maps.kgr)
uses positive integer keys, zero for vacancy, no deletion and 2,048 initial
buckets. Full uses `i * 17 + 1`. The methods/expanded difference includes
Option handling and control flow. The 45.9× standard/expanded ratio cannot
be assigned to missed inlining. Hashing also changes collision distribution.

**Hold the buckets fixed.** In two temporary copies of the same example,
add `val codes: [i64]` to `Open` and initialize it from one lazy static
array of 17,002 zeros populated with `codes[key] = key.hash()` for all
1,000 full-case keys. First access is in preflight. In B only, replace both
`key.hash()` expressions in `insert_hashed` and `get_hashed` with
`self.codes[key]`. Keep the original mask, probing, method calls and keys.
Run `--only map_hashed_full` in four alternating A/B pairs, reversing
backend order every second pair. Both returned 47,995 with 4,004 observed
JIT frames and zero VM frames on the native route.

| Hash source | VM µs | JIT µs | JIT range |
| --- | ---: | ---: | ---: |
| Recompute at each use | 458.27 | 472.52 | 471.96–474.67 |
| Read the same code through the table | 401.02 | 75.33 | 74.54–77.08 |

A separate direct static lookup control took 423.88 µs JIT versus 475.71
for the original. Where the replacement load occurs matters. The
[projection](../crates/kagari-bytecode/src/native/jit.rs) sends HashValue
through an effect, [Runtime](../crates/kagari-runtime/src/vm/hashing.rs)
performs the scalar hash and cancellation checks, and the effect can
also preclude region expansion. The 6.27× difference covers the whole
path, including changed optimization eligibility. Precomputation is a
diagnostic only. It would be invalid for arbitrary keys and replaceable
implementations.

### Code footprint and removal candidates

From the repository root, run the [inventory](../scripts/measure_jit_sources.py).

```sh
uv run --with tree-sitter==0.25.2 --with tree-sitter-rust==0.24.2 python scripts/measure_jit_sources.py
```

885 tracked Rust files, 233,373 physical lines. Use the structure checker's
lexical comment handling, test module reachability and cfg analysis. Mask
test items inside mixed files before counting non-test lines. Integration
tests include their Rust fixtures. Other includes examples and build scripts.
Static estimate across features. No macro expansion, generated OUT_DIR
content, assembly or Kagari source. The benchmark package is separate.

| Crate | Non-test src | Tests | Other | Effective Rust |
| --- | ---: | ---: | ---: | ---: |
| kagari-runtime | 32522 | 27050 | 0 | 59572 |
| kagari-exec | 23626 | 11165 | 9 | 34800 |
| kagari-compiler | 22450 | 20214 | 357 | 43021 |
| kagari-bytecode | 18570 | 8904 | 0 | 27474 |
| kagari-mir | 12556 | 8071 | 0 | 20627 |
| kagari | 6069 | 13062 | 3614 | 22745 |
| kagari-codegen-cranelift | 3678 | 1284 | 0 | 4962 |
| kagari-codegen | 67 | 0 | 0 | 67 |
| Total | 119538 | 89750 | 3980 | 213268 |

No measured deletion budget follows from source volume. Review by ownership.

- **Legacy registration.** The audit found no outside constructor for
  Exec's structured Script expressions or ModuleDecl. The SDK's authored
  text model has independent consumers. [JV28](#prior-decisions-still-relevant)
  follows the remaining proof and application edges through production.
- **Separate MIR operations from canonical identity.** [Lowering](../crates/kagari-compiler/src/source/lower/expr/calls.rs)
  constructs a typed Closure for a checked value call. Investigate deleting
  the untyped MIR Value arm after checking all producers. DynamicCall still
  normalizes real edges in [canonicalization](../crates/kagari-mir/src/program/updates/canonical.rs).
  Numeric operations serve [unary and binary expressions](../crates/kagari-compiler/src/source/lower/expr/operators.rs)
  and [compound assignment](../crates/kagari-compiler/src/source/lower/place.rs).
  A shared operation must preserve once-only place evaluation and writeback.
- **Keep independent evidence.** Exec updates, MIR program/updates, Bytecode
  evidence and Compiler source/provenance/update, including their root Rust
  modules, contain 7,543 non-test and 6,090 test lines. Wire paths overlap.
  [BL02 delivery](../crates/kagari-exec/src/updates/wire/delivery.rs) already
  omits reconstructible facts. The [verifier](../crates/kagari-bytecode/src/evidence.rs)
  reuses decoded instructions. [Publication](../crates/kagari-runtime/src/code/demand.rs)
  needs classification, targets and selections. [Regression cases](../crates/kagari-exec/src/updates/tests.rs)
  show an eliminated closure retaining outgoing obligations and identical
  instructions with changed initializer tokens. Scanning surviving calls
  alone loses information. Try sharing field traversal at one record first,
  following [the existing macro](../crates/kagari-exec/src/updates/references.rs).
  Keep wire budgets, identity remapping and verification separately testable.
- **Retain small boundaries.** The [codegen interface](../crates/kagari-codegen/src/compact.rs)
  owns an unsafe stack, root and executable-lifetime contract. Keep Windows
  AOT, SDK conversion surfaces and the bounded macOS ARM64 interpreter
  segment. [IE12](performance-baseline.md#ie12-arm64-segments-on-m1-max)
  measured 21.37% lower elapsed time on eight selected inputs. No portable
  speedup or new assembly coverage is assumed.

### Audit outcome

The initial observations determined the order of experiments. JV09–13
addressed unused Host state, post-update provenance, hashing and polling.
JV24 and JV42 replaced the linked frame chain. Count published frames
separately from callbacks. Neither constitutes an elapsed time measurement.
For a mutable object, a stable address does not imply immutable header
bits. [Cranelift 0.137.1 memory flags](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/ir/memflags.rs#L296-L360)
require separate proofs for speculation and immutability across Runtime.
