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
HotSpot. The [successor scorecard](native-execution-architecture-design.md#scorecard)
uses these as intermediate milestones and requires ≤1.20 overall at NA09.
Until handoff, keep the per-kernel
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

## Shared JIT and AOT design

**Proposal after `1e9a79d0f`.** The [backend contract](spec/codegen-backend.md)
and [current boundaries](#current-design-boundaries) still govern shipped
code. The next migration should separate what a verified operation means,
which implementation an activation can use and how a particular target
will execute it. JIT versus AOT decides when code can be prepared and which
bindings are available. Static versus reloadable decides how long the
bindings hold. A deployment may independently require a native entry or
allow mixed execution.

### Where the current paths diverge

The [JIT linker](../crates/kagari-runtime/src/code/compiled.rs) asks for
`CallPolicy::Inline`, then specializes linked operations. During
[projection](../crates/kagari-bytecode/src/native/jit.rs), a 128-unit
budget in block discovery order already decides whether a call can even
reach [Cranelift planning](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
as a direct candidate. That planner has its own growth budget. By contrast,
the [AOT build](../crates/kagari/src/program/aot.rs) and the
[manifest verifier](../crates/kagari-bytecode/src/native/bundle.rs)
both use canonical calls. The [current Windows DLL](spec/aot.md) can
execute both bodies via Runtime without emitting a direct call between
them. The [invocation gate](../crates/kagari-runtime/src/vm/jit.rs) also
requires a current unobserved JIT frame for private calls. Changing one
projection flag cannot safely grant this ability to a DLL.

For eager and [background JIT](spec/jit.md#optional-background-compilation),
keep compilation local to the available body set. A target absent from
the current batch retains its ordinary binding. AOT can spend more build
time on whole-program analysis, but the object may depend only on
declared symbols and validated layout assumptions. Bind metadata to the
exact artifact, target and native image. Verify it before loading and
check providers before publication. Ship neither the build process's
addresses nor its assumption that a particular actor has no Host handles.
Keep [bundle trust](spec/aot.md) explicit. Metadata validation cannot
prove the behavior of arbitrary machine code.

Use a zero marker, N−1 distinct `if marker == -k` arms and then 15,000
loop iterations. Each arm and the loop body apply `value = op(value, delta)`
with initial value zero, delta three and `op(a,b) = a + b`.
At N = 128 and 129 the result must be 45,000. Inspect the last edge,
not just the number of native entries. On the checked arm64 baseline
the 129th site lost the substitution even though its target and inputs
were unchanged. Reverse the placement too, with a required first call
and the other calls in an untaken loop. Giving every loop priority
merely moves the loss. Removing all limits can multiply cold recovery
code and preparation time. Keep a compact ordinary edge available when
an expansion loses on cost. Charge duplicated work, including the
argument moves needed only on a miss, separately from resolving a target.

### Information and authority

```text
Source -> checked MIR and SSA -> Compact
                                   |
Source-free Compact ---------------+-> independent verification
                                            |
                                 verified operations and use facts
                                   /                         \
                      interpreter preparation         native planning
                                                      /             \
                                 JIT with linked targets       AOT with symbols
                                           |                          |
                                    owned code pages        object + manifest + KBC
                                           |                          |
                                           +---- Runtime admission ---+
```

| Owner | Keep or derive here | Lifetime and failure rule |
|---|---|---|
| Checked compiler | Specialization, typed control flow, semantic simplification and precise origins | Emit a portable program. A proposed MIR hint must bind to the exact verified operations and be independently checkable. |
| Bytecode verifier and projection | Typed operands, slot definitions at a use, declared access, call identity and placement, effects, exits and original PCs | Attach reusable sparse proofs to the verified product. Losing an optional proof keeps the checked operation. Invalid input still fails verification. |
| Shared executable contract in `kagari-exec` | The ordinary operation and what a legal replacement must preserve, including recovery inputs and outstanding ownership | Extend the current [projection](../crates/kagari-exec/src/jit.rs) where a consumer needs a fact. No serialized SSA graph, target addresses or frontend dependencies. |
| Runtime linker and loader | Installed layout, provider, type environment, literal owner, code identity, entry policy and resource bounds | Resolve symbols and validate dependencies before publication. A failed installation leaves the old one usable. A missing optional native target keeps its checked route. |
| Backend | Inline choices, private calling convention, physical liveness after transformations, register allocation, final stack bounds and PC locations | Tie code and maps to the same owner. Recompute physical locations after any transformation that changes them. |
| Actor | Adopted image, actual receiver, loans, roots, remaining resources, cancellation and observation | Check an activation invariant once where valid. Check changing inputs at use. A failed guard may fall back only before commitment. |

For example, the [length experiment](#entry-experiment-results-on-arm64)
recovered the same three uses through either MIR or reconstructed definitions
when both arms had length eight. A third length broke the proof. Prefer the
verified use fact for this case. Local reconstruction after inlining can
add new facts. Reconsider a second input only when a measured loss survives
that reconstruction and a source-free equivalent remains available.

### A call through both backends

Keep the existing public C adapter for Runtime entry, mixed execution and
external returns. Inside an owned compilation, let the backend choose its
private ABI. [Cranelift already passes short acyclic scalar inputs in
registers](../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs).
A private call within one LLVM object can use a different convention.
Both must implement the same argument order, result protection, fault
origin and admission rules. Crossing a code owner needs a verified adapter
or an explicitly compatible ABI and a pinned callee.

For `compute(x) = add(x, 10)`, preserve the checked declaration, argument
sources, result destination and call PC even if the planner declines to
inline. In a current JIT image the linked target can justify a private
call. A future [Static AOT](llvm-aot-design.md#call-selection-and-live-updates)
producer can bind a fixed symbol. A reloadable producer must prove the
binding for the actor's adopted image or select the current target.
A retained closure keeps its old captured environment. Its ordinary
`add` can acquire a new implementation that allocates or calls a Host.
An old proof of arithmetic-only behavior expires with that target.
A receiver or alternative selected at run time still needs a guard.

Derive independent effects at each operation. Summarize callees across
recursive groups conservatively, including every possible target of
unguarded indirect calls. Distinguish successful and exceptional edges.
A checked add can trap without collecting. A reservation miss leaves
storage and accounting unchanged. A successful poll need not publish
roots. Avoid an entry variant for every combination of effects.

| Event | Required state |
|---|---|
| Ordinary private call | Admit the actual frame, storage and machine demand. Keep a recoverable call position. A successful non-collecting path can keep scalar values private. |
| Guard or reservation miss | Use the original operation with already evaluated inputs and its exact PC. No prior write or Host call may repeat. |
| Collection or reentry | Publish the complete required chain and live roots, including suspended callers and partially staged arguments. Renew bank addresses on return. |
| Checked trap or cancellation | Preserve the exact failing operation, completed effects and cleanup obligations. Unwind the correct scopes and leases once. |
| Suspension | Keep the scheduler's owned continuation and type environment. Synchronous native bodies currently cannot suspend. |

In the [handoff fixture](../crates/kagari/tests/fixtures/embedding/jit/reference-mixed.kgr),
`make(17)` must survive `make(3)` and then `consume`, even though it is
absent from `consume`'s arguments. With divisor zero, `consume` has
already added 3 to `spare[0]` when division traps. Replaying the call
would add 3 twice. A root list alone cannot identify that continuation.
Keep today's scanner and publication protocol until a replacement
demonstrates both live roots and recovery on this example. If using
[physical maps](#cranelift-and-wasmtime), keep the logical obligations
shared. [LLVM stack maps](https://llvm.org/docs/StackMaps.html) describe
locations and [statepoints](https://llvm.org/docs/Statepoints.html) support
relocation. Neither defines Kagari's scope cleanup or selected code lease.

### First migration decision

In phases C–E, start with the same ordinary scalar call in the existing
JIT and offline Cranelift paths. Keep canonical verification and the
current AOT dispatch policy. Preserve the site until planning, then
compare guarded expansion, a surviving private call where authorized and
the original Runtime route. Inspect real calls and cold recovery bytes,
time preparation separately and repeat the two cold placements above.
Prove checked overflow at the callee PC, low-limit failure at the caller,
a changed ordinary target from a retained closure, and clean actor reuse.
Then apply the same obligations to the rooted fixture before permitting
additional managed substitutions. Do not introduce another backend or a
general deoptimizer to run this test. Actual DLL execution remains a
Windows acceptance gate.

The [call depth decision](native-execution-architecture-design.md#call-depth-and-storage)
retires `RuntimeLimits.frames` across all backends. The [current execution
rules](spec/execution.md#optimized-synchronous-calls) still apply to baseline
measurements. Migrate the SDK, interpreter, native admission, specs and
tests together. Keep actual storage and machine bounds. Separate the
[zero-credit exclusions](../crates/kagari-exec/src/jit.rs) for retained
code, observation and active guards before removing the depth lane.
Measure the change independently from other ABI changes.

Follow the [shared optimizer scope](native-execution-architecture-design.md#scope-of-the-shared-optimizer)
during migration. Preserve array facts and ordinary targets independently
of the projection budget. Test platform helper signatures before any Fast
trial. Compare diagnostic counting separately from private call changes.
[Execution decisions](native-execution-architecture-design.md#product-decisions)
apply when migrated. Keep the historical controls on their original
arithmetic, observation and admission policies.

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

### Go controls at the nine official micro sizes

The [upstream status](https://github.com/smarr/are-we-fast-yet#current-status)
does not list Go. No matching implementation was identified in the
pinned suite. The [local controls](../benchmarks/suites/awfy/go/README.md)
follow the [pinned Java files](../benchmarks/upstream/awfy/java/) and
[porting guidelines](https://github.com/smarr/are-we-fast-yet/blob/6ef79b27efc13f34bcccc9615035e29fdcf328b7/docs/guidelines.md)
with the original notices. Every invocation checks the exact oracle,
including both List results and the binary64 energy of NBody. Products
are explicitly rounded before addition as permitted by the
[Go floating-point rules](https://go.dev/ref/spec#Floating-point_operators).
The independent Storage check rejected a deliberately shifted RNG range
even though the official node count still passed.

Use the [full checked environment](#full-checked-controls), the saved
`f7ddc26a2` normal Kagari worker and Go 1.27.3 darwin/arm64, standard
optimizations and default GC, no GOMAXPROCS or memory-limit override.
Build outside measurement with default parallelism. The driver uses
warm Go and KBC caches for timing, fresh serial processes alternating
AB/BA by round and case, four pairs, two warmups and three samples.
Go has one benchmark goroutine and may run concurrent GC. JIT verifies
each case on a separate observed actor. Go and Java arithmetic do not
trap integer overflow. The paired Kagari samples keep integer checks on.
Use the nine-case result for local diagnosis only. Do not combine with
the AWFY Java or Lua score.

```sh
cargo build --locked --release -p kagari-bench --bin kagari-bench
W=target/release/kagari-bench
uv run python benchmarks/tools/go_awfy.py --check "$W"
uv run python benchmarks/tools/go_awfy.py --check --refs "$W"
uv run python benchmarks/tools/go_awfy.py --check --windows
uv run python benchmarks/tools/go_awfy.py "$W"
uv run python benchmarks/tools/go_awfy.py --refs "$W"
uv run python benchmarks/tools/go_awfy.py --windows
```

Median of process medians in ms, and median and range of JIT/Go
ratios within pairs. All nine checks passed on both `911b55711` and
`f7ddc26a2`. Only the latter was timed with Go. All 36 timed pairs
had full-native JIT probes. These ratios do not estimate the delta
between Kagari revisions.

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

For the [cold arm](../benchmarks/suites/awfy/go/README.md#differences-that-affect-attribution)
use 200 trees, two warmups and five samples. Across four fresh
pairs the 16 and 17 pointer cases took 33.604 and 33.474 ms,
paired ratio 0.993 (0.972–1.004). The recursive edge and write
barrier survived in both binaries. The two layouts also illustrate
why time per tree cannot rank collectors. In independent untimed
checks the ordinary Go version allocated about 682 MB across 5.46
million allocations per full invocation. The pointer version used
about 364 MB across 10.92 million. Kagari charged 346 MB across
5.46 million objects under [its own accounting](#actual-transfers-and-allocation).

For a call control, Go List passes the receiver and three list
references in registers, preserving live inputs across four recursive
calls in an 80-byte frame. In Towers the recursive call survives
but the top move is inlined. Count both the surviving calls and the
work inside the callee before comparing stack protocols. See the
[compiler audit commands](../benchmarks/suites/awfy/go/README.md#audit-the-compiler-separately).
The five macro cases remain outside this control. A different input
tree, an index graph in place of linked tasks or a different number
of loop searches would change the work under measurement.

### Checked scalar and managed controls

Use the same Release configuration as the AWFY baseline, prebuilt
plain workers, warm file caches, default workspace parallelism and
serial measurement. The [reference driver](../benchmarks/tools/jit_reference.py)
checks matching input and checksum, tries three compiler settings with
two loop latch shapes, and selects the fastest legal comparison for
each case across four rounds.

```sh
cargo build --locked --release -p kagari-bench --example raw_cranelift
uv run python benchmarks/tools/jit_reference.py target/release/kagari-bench target/release/examples/raw_cranelift --rounds 4
```

| Workload | JIT µs | Selected hand CLIF | Median ratio | Range | Existing screen |
|---|---:|---|---:|---:|---:|
| arithmetic | 31.209 | none/arithmetic | 1.005 | 1.004–1.006 | 1.1 |
| float_f64_loop | 46.667 | speed_and_size-latch/float_f64_loop | 1.004 | 1.003–1.004 | 1.1 |
| branches | 189.188 | speed/branches_divisible_bounded | 1.055 | 1.027–1.081 | 1.1 |
| nested_loop | 18.209 | none-latch/nested_loop_bounded | 1.040 | 1.040–1.042 | 1.1 |
| calls | 6.438 | none-latch/calls_specialized | 1.037 | 1.033–1.061 | 1.1 |
| forms_concrete_generic | 20.292 | speed_and_size-latch/forms_specialized_bounded | 1.092 | 1.092–1.127 | 1.1 |
| forms_interface | 20.375 | speed_and_size-latch/forms_specialized_bounded | 1.097 | 1.094–1.131 | 1.1 |
| array_i32_rw | 23.792 | none-latch/array_i32_rw | 1.131 | 1.021–1.165 | 1.15 |
| array_ref_rw | 27.459 | speed_and_size/array_ref_rw | 0.884 | 0.881–0.909 | 1.15 |
| struct_field_flat_rw | 15.729 | speed_and_size-latch/struct_field_scalarized | 1.013 | 1.012–1.041 | 1.15 |
| struct_field_rw | 15.729 | speed_and_size-latch/struct_field_scalarized | 1.014 | 1.012–1.015 | 1.15 |
| fibonacci | 15.229 | speed_and_size/fib_depth_4_bounded | 1.027 | 1.019–1.047 | 1.3 |
| switch_call | 29.291 | speed/switch_dispatch_bounded | 0.944 | 0.943–0.945 | 1.1 |
| switch_dispatch | 29.250 | speed/switch_dispatch_bounded | 0.943 | 0.942–0.944 | — |
| delta_call | 47.666 | speed-latch/delta_scalarized_bounded | 1.645 | 1.603–1.648 | 1.1 |
| delta_pair | 57.396 | speed/delta_pair_scalarized_bounded | 1.746 | 1.718–1.793 | 1.1 |
| delta_window | 67.876 | speed_and_size-latch/delta_window_scalarized_bounded | 1.944 | 1.941–2.004 | 1.1 |
| palette_call | 26.438 | none-latch/palette_flat_bounded | 0.917 | 0.913–0.942 | 1.1 |
| forms_direct | 20.584 | speed_and_size-latch/forms_specialized_bounded | 1.108 | 1.089–1.125 | — |
| forms_helper | 20.313 | speed_and_size-latch/forms_specialized_bounded | 1.093 | 1.092–1.127 | — |
| forms_field | 20.270 | speed_and_size-latch/forms_specialized_bounded | 1.091 | 1.089–1.127 | — |
| forms_capture_cell | 31.959 | speed_and_size-latch/forms_specialized_bounded | 1.720 | 1.715–1.780 | — |
| array_ref_rw_host | 27.375 | speed_and_size/array_ref_rw | 0.882 | 0.881–0.910 | — |
| interface_poly | 31.459 | none-latch/interface_poly_scalarized | 1.348 | 1.292–1.349 | — |

The geometric mean over 17 rows with an existing numerical screen
was 1.121. Including the seven other distinct diagnostics gave 1.128.
Alternative inline denominators for the same work do not count twice.
Both exceed 1.10. These are descriptive, not an ABI acceptance result.
Two entries per invocation in all three delta cases, and one in the
palette case, mean the intended loop call has folded. The driver
therefore withholds its ordinary-call aggregate. The scalarized controls
do not reproduce every managed admission, precise exit or mutable alias.
Investigate checked induction, scalarization and an actual surviving
call separately. Include a matched managed reference before assigning
the residual to the backend.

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
The carrier counts alone cannot justify a shorter clear. The [staging experiment](#outgoing-capacity-and-site-admission)
isolates physical clearing from eligibility, including joins, observers,
reentry and recovery. Original resource limits, stack and code-owner
guards still apply to every taken path.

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
Protect that stack and the actual storage consumed by materialized
frames and banks. Inlining will consume no logical frame credit.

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

### Installation selection, invalidation and ordinary calls

The relevant unit is an admitted execution. Suppose revision 1 returns
`helper(x) + 10` from a generated closure and the replacement changes the
bias to 20 and the helper from `x + 1` to `x + 2`. A retained closure called
on 7 after adoption owes 19. Calling its original direct target would give
18 and rebinding the closure would give 29. The same split applies to a
Future created before publication but first run afterwards, an admitted
queued invocation and a suspended frame. A computed value from before a
suspension remains old. An ordinary call made after resume selects current.
See [call selection](spec/module-activation.md#live-installations-and-call-selection).

**What HotSpot pays and when.** In OpenJDK 17u
[`jdk-17.0.7+7`](https://github.com/openjdk/jdk17u/tree/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48),
[JVMTI redefinition](https://docs.oracle.com/en/java/javase/17/docs/specs/jvmti.html#RedefineClasses)
preserves existing active method bodies and changes subsequent invocations.
Thread state, class metadata and generated code participate together.

* [Tier policy](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/compiler/compilationPolicy.cpp#L967-L1090)
  uses invocation and backedge counters plus queue pressure. C1 can
  collect profiles for C2. A profiled receiver can be
  [guarded with a fallback or uncommon trap](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/opto/doCall.cpp#L229-L291).
  A [unique concrete target](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/opto/doCall.cpp#L1120-L1172)
  can instead carry a hierarchy dependency. Where evolution is possible
  [parsing a method](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/opto/parse1.cpp#L493-L498) records
  [evolution dependencies](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/code/dependencies.hpp#L98-L154)
  even for inlined bodies. [Installation](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/ci/ciEnv.cpp#L962-L1029)
  validates assumptions under compilation locks before exposing code.
* [A direct Java call](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/opto/callGenerator.cpp#L143-L174)
  initially targets a resolution stub.
  [Resolution](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/runtime/sharedRuntime.cpp#L1256-L1337)
  pins code, takes the patching lock and rechecks currentness.
  [Static call patching](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/code/compiledIC.cpp#L610-L655)
  targets the verified entry or an interpreter adapter.
  [AArch64 Java ABI](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/cpu/aarch64/sharedRuntime_aarch64.cpp#L267-L345)
  has integer/reference and floating registers with stack overflow
  arguments. [Interpreter trampoline updates](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/cpu/aarch64/compiledIC_aarch64.cpp#L90-L117)
  require instruction cache maintenance. The resolved steady edge can avoid
  repeating this work.
* [Class and call-site dependency indexes](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/code/nmethod.cpp#L601-L620)
  support selective invalidation. Redefinition has different coverage.
  At [the safepoint](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/prims/jvmtiRedefineClasses.cpp#L237-L282),
  [incomplete historical recording](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/prims/jvmtiRedefineClasses.cpp#L4074-L4124)
  can require broad invalidation. Otherwise a
  [code-cache scan](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/code/codeCache.cpp#L1105-L1163) also checks
  [evolving metadata and call relocations](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/code/compiledMethod.cpp#L741-L770).
  [Non-entrant code](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/code/nmethod.cpp#L1414-L1462)
  stops accepting new calls. [Threads are inspected](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/runtime/deoptimization.cpp#L897-L918)
  and [sweeping](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/runtime/sweeper.cpp#L478-L523)
  requires a later proof that no frame or lock still owns the code.
* [C2 final emission](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/opto/output.cpp#L1000-L1062)
  associates GC maps with machine PCs including call returns. Reconstructing
  an inlined stack also takes [per-scope values, object descriptions,
  bytecode positions and reexecution flags](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/opto/output.cpp#L1132-L1163).
  [Deoptimization](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/runtime/deoptimization.cpp#L330-L423)
  can rematerialize scalar-replaced objects and
  [unpack virtual frames](https://github.com/openjdk/jdk17u/blob/22cdf79dce8b2ec7c68e3ba71550d70e4eeb2c48/src/hotspot/share/runtime/vframeArray.cpp#L561-L614).
  A root map alone cannot recover which effects were already committed.

**An alternative publication boundary.** In
[Erlang/OTP 27.3.4](https://github.com/erlang/otp/tree/c388a2d1b3f9918652276d4798692dd4d8ef97fc),
[code indices](https://github.com/erlang/otp/blob/c388a2d1b3f9918652276d4798692dd4d8ef97fc/erts/emulator/beam/code_ix.h#L26-L49) allow a
[staged publication](https://github.com/erlang/otp/blob/c388a2d1b3f9918652276d4798692dd4d8ef97fc/erts/emulator/beam/code_ix.c#L100-L140).
The AArch64 JIT emits [local label calls](https://github.com/erlang/otp/blob/c388a2d1b3f9918652276d4798692dd4d8ef97fc/erts/emulator/beam/jit/arm/instr_call.cpp#L67-L69)
and [external dispatch](https://github.com/erlang/otp/blob/c388a2d1b3f9918652276d4798692dd4d8ef97fc/erts/emulator/beam/jit/arm/instr_call.cpp#L144-L157) through a
[code index cached in a register](https://github.com/erlang/otp/blob/c388a2d1b3f9918652276d4798692dd4d8ef97fc/erts/emulator/beam/jit/arm/beam_asm.hpp#L384-L399).
[Local references can stay old](https://www.erlang.org/doc/system/code_loading.html#code-replacement)
and [old code can obstruct another load](https://github.com/erlang/otp/blob/c388a2d1b3f9918652276d4798692dd4d8ef97fc/erts/emulator/beam/beam_bif_load.c#L438-L451).
Kagari needs current ordinary calls even from an old body in the same
module, with potentially many older selected bodies alive. The useful
idea is separating a pinned owner from an adopted dispatch table.

**Kagari at 911b55711.**

* [Named entries](../crates/kagari-runtime/src/code/entry.rs)
  bind a lineage, slot and introduction. The
  [publication owner](../crates/kagari-runtime/src/vm/publication.rs)
  checks the exact prepared base and reserves introduction records before
  replacing the committed image under a mutex. It publishes an epoch with
  release ordering. [Admission](../crates/kagari-runtime/src/vm.rs)
  checks the subscriber with an acquire load. A miss captures one committed
  snapshot, reserves actor static storage and commits that snapshot only
  after successful preparation. [Runnable drives](../crates/kagari-runtime/src/vm/driver.rs)
  adopt before execution. Neither an ordinary script edge nor a synchronous
  reentry can replace the current image of an admitted execution.
* [Generated closures](../crates/kagari-runtime/src/vm/closures.rs)
  keep the exact lease and live captures.
  [Tag ownership](../crates/kagari-runtime/src/code/closure_tags.rs)
  extends across sibling drafts. Releasing the last known script static
  does not establish that a GC ran or that every code and layout dependency
  was reclaimed. Old tasks and parked images also need explicit owners.
* [Native entry](../crates/kagari-runtime/src/vm/jit.rs) currently
  bundles dispatch, private stack and bank capacity, observation, prior
  reentry failure and exclusion state. A retained image gets zero credit.
  The [callback](../crates/kagari-runtime/src/vm/jit/call.rs)
  reads the original instruction and argument windows. `CallDirect`
  resolves the ordinary slot through the adopted image. `CallHelper`
  follows the defining lease. A retained scalar loop may enter Runtime
  for each ordinary call, even if no further publication happens.
  The default current case can already inline or branch to a private
  compiled entry. A slow retained case cannot establish a per-edge
  publication tax on current code.

**Decision and proof obligations.** Keep immutable verified code and
select once per activation or resumed drive. Bind any unconditional
ordinary direct edge or transitive inline body to its *installation*
and ABI. Reject a stale draft before installation. A retained body
requires a current target check or a current slot dispatch at its
ordinary edges. Its generated helpers, local type environment, original
PCs and committed effects stay pinned. A future shared JIT/AOT contract
can express exactly these dependencies independently of relocations.
A guard may send an uncommitted operation to its original handler.
Replaying a partially executed call requires reconstruction plus proofs
for all mutations, GC roots, cancellation and host borrows. No global
patching, speculative deoptimization, OSR, profiling compiler or blanket
credit for old code follows from these measurements. First test whether
a bound current target per retained activation can amortize dispatch
while covering target changes, ABI adapters, observations and old code
reclamation. Keep the canonical path for unsupported transitions.

## Proof ownership and native inputs

### Fact ownership from source to native execution

Baseline at `911b55711`. The [AST](../crates/kagari-syntax/src/ast/expr.rs)
owns syntax and the [HIR](../crates/kagari-hir/src/hir/expr.rs) owns
arena-qualified structure. Neither authorizes a call or layout. Only
[checked bodies](../crates/kagari-sema/src/compile_input/body.rs) bind HIR to
semantic types, names, completions and declarations. [Elaboration and lowering](../crates/kagari-compiler/src/source/lower/expr.rs)
select concrete operations. The [candidate](../crates/kagari-compiler/src/source/program/candidate.rs)
captures update obligations before optimization. [MIR passes](../crates/kagari-mir/src/passes.rs)
consume the seal, edit a private graph and reverify. The [source driver](../crates/kagari/src/engine/source/driver.rs)
drops MIR after [emission](../crates/kagari-compiler/src/bytecode/compact_emit/function.rs).
Both in-memory and [stripped artifacts](../crates/kagari-bytecode/src/artifact.rs)
need [independent verification](../crates/kagari-bytecode/src/verify.rs).
A diagnostic text attachment conveys no authority.

The table distinguishes four lifetimes. **S** denotes language meaning,
**P** one exact checked product, **I** one linked installation or code
image, **D** a live object, actor or taken path. A change to MIR, physical
code or links requires a new proof in its own domain. A retained body
can keep its old exact proofs while an ordinary call needs current
selection. The right column describes the common JIT/AOT input.
A portable image cannot assume a live adapter or an active lease.
Work estimates are structural. A pass or map walk adds preparation work.
A missed optimization can leave execution work on each visit.

| Fact and first reliable owner | What survives and what has to be recovered | Cost, loss and shared contract |
|---|---|---|
| Concrete types and generic selections. Sema checks applications, [instance scheduling](../crates/kagari-compiler/src/source/program.rs) closes reachable bodies. S/P | [MIR](../crates/kagari-mir/src/function.rs) has semantic types plus carrier overrides. [Compact](../crates/kagari-bytecode/src/program.rs) has closed identities, exact slot and signature types. Projection reduces these to operation domains and physical banks. | Validate every imported application and table once per graph. Carrier equality cannot recover the type or grant member access. Keep verified operations, supplying module and dispatch kind. No backend trait solver. |
| Physical representation. MIR semantic slots then verified [layout](../crates/kagari-bytecode/src/verify/layout.rs). P/I/D | Field shape, array kind, tag strategy and ordinal survive [projection](../crates/kagari-bytecode/src/native/jit/managed.rs). Exact header and allocator class can depend on the linked epoch. | Recompute offsets for the target. Read the live discriminant where required. Repeated layout discovery at use would lose precision, while a payload address cached across a helper could become invalid. |
| SSA identity. Verified MIR temps, block parameters and edge arguments. P | [Intervals](../crates/kagari-compiler/src/bytecode/compact_emit/liveness.rs) and [linear scan](../crates/kagari-compiler/src/bytecode/compact_emit/slots/scan.rs) coalesce equal types. [Edge copies](../crates/kagari-compiler/src/bytecode/compact_emit/slots.rs) serialize parallel assignments. CLIF rebuilds SSA from physical variables. | Original temp IDs are gone. Reaching definitions on the emitted CFG are recoverable. A unique physical writer rule misses disjoint definitions. Carry proved uses keyed by body and word PC. Recompute joins after expansion. |
| CFG and dominance. Typed control flow then verified [SSA](../crates/kagari-mir/src/verify/ssa.rs). P | Physical layout, copies, fusion and fallthrough can change the graph. [Verifier flow](../crates/kagari-bytecode/src/verify/flow.rs) checks block entries then discards the CFG. [Projection](../crates/kagari-bytecode/src/native/jit.rs) rediscovers targets and schedules reachable blocks. | Verification must analyze physical edges. The later scan plus binary searches cost O(instructions + targets × log instructions) before expansion. Consume verifier edges for common proofs while available. Redo dominance on newly emitted control flow. |
| Induction and invariants. MIR rotation, promotion and [literal LICM](../crates/kagari-mir/src/passes/licm.rs). P | [Fusion](../crates/kagari-compiler/src/bytecode/compact_emit/fusion/loops.rs) keeps some steps, predicates and the distinct back-edge origin. Other loops retain ordinary instructions. CLIF threads eligible empty latches again. | Fusion retains the operation. Bounds and absence of overflow still require proof. Keep the taken edge and committed step explicit. Invariants of an expanded graph need a new dominance and mutation proof. |
| Ranges and overflow. Sema knows widths and constants. The program fixes policy. P/D | Checked results may refine later uses. [CLIF intervals](../crates/kagari-codegen-cranelift/src/jit/compact/lower/ranges.rs) reason over actual successful edges, including fallback. General interval proofs are absent from the MIR seal. | Up to eight scans within entity and edge budgets. Losing convergence keeps checks. Share pre-expansion bounds only when established, distinguish signed and unsigned, and retain the original fault PC. Do not infer a fallback result from a speculative hit. |
| Array extent and bounds. Fixed literal length at MIR construction, repeat count at execution. P/D | Compact preserves count and element type. [Receiver analysis](../crates/kagari-bytecode/src/verify/receiver.rs) requires one reachable writer to bind an extent. [Lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs) otherwise reads the live header. | One full sweep for definitions, one for sites. A second writer can remove all bindings even when lengths agree. Preserve an immutable length per proved use and still check the full index. Growable buffers, mutable contents and element addresses require separate proofs. |
| Constants. Sema evaluates required expressions, [MIR propagation](../crates/kagari-mir/src/passes/constants.rs) joins values. S/P | Literal operands, exact bits and folded branches survive. Equality of values through copies, block parameters and removed edges does not. | Revisit changed uses up to the MIR work bound. Expose exact immediates and typed operator semantics. A backend can refold after substitution, preserving NaNs, signed zero and checked failures. |
| Object identity and allocation provenance. MIR constructor result. P/D | [Promotion](../crates/kagari-mir/src/passes/memory/constructors/private.rs) removes some private fields. Compact preserves constructor PCs. The verifier counts physical writers and follows up to eight copies at dynamic calls. | Multiple writers lose the origin. A loop can produce distinct objects at one PC. Preserve definition and use separately. A construction site alone never justifies identity equality or forwarding a payload pointer. |
| Reference lifetime. [MIR points](../crates/kagari-mir/src/analysis.rs) and [point verification](../crates/kagari-mir/src/verify/analysis.rs). P/D | Emission builds slot intervals. [Await analysis](../crates/kagari-bytecode/src/verify/liveness.rs) computes backward masks for saved references and debugger watches only when needed. The synchronous route retains no complete per-PC last-use relation. | Separate bitset work at joins is justified by physical copies, temporary writes and watches. A synchronous root plan needs the actual publishing PCs and the live versions at each. A dead MIR temp does not authorize dropping a published bank slot. |
| Aliases and memory order. [MIR memory pass](../crates/kagari-mir/src/passes/memory.rs). P/D | Exact locations reuse proved values. Potential aliasing stores kill affected facts. Calls and suspension are barriers. Compact encodes the operations, losing the dependence relation. [Native regions](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs) check pending stores against later reads again. | Snapshot above 32 facts drops the entire edge summary. Native checks scale with reads times pending writes within a budget. Share affected location classes, require fresh proof after expansion. Readonly access does not exclude mutation via another alias. |
| Escape and observability. MIR use graph plus observable effects. P/D | Private promotion survives as removed work. The verifier's adjacent, single-read outgoing constructor case is narrower and drops out for an unrelated local array range, even in dead code. | Whole-body scan misses independent lifetimes. A reference slice can preserve use counts and range membership per definition. A value transferred to a host, closure, static, watch or Future requires separate escape and recovery reasoning. |
| Field and array effects. Typed MIR operation. P/I/D | Exact read, write, element or ordinal survives in a verified opcode. Native field and array operations retain access kind. Generic Effect reduces the operation to PC and scalar carriers. | Runtime can recover the operation by PC at link or callback. Other optimization consumers see a barrier. Retain operand roles until selecting helpers, including temporary writes, aliasable stores and fault order. |
| Function purity and call effects. [MIR effects](../crates/kagari-mir/src/instruction.rs) and [effect domain](../crates/kagari-exec/src/effects.rs). P/I/D | These are conservative operation effects. No stable general purity summary follows an ordinary function identity through reload. [Restricted inline expressions](../crates/kagari-bytecode/src/verify/inline.rs) prove a subset from executable instructions. | Up to four depth sweeps. A failed proof keeps the call. Summaries of substituted bodies require exact selected dependencies, actual storage bounds and precise trap behavior. Do not infer purity from a signature. |
| Direct call target. Sema selects an item, MIR closes an instance. S/P/I | The checked target and signature survive. [Substitution](../crates/kagari-bytecode/src/native/jit/substitute.rs) tests the image and calling constraints. Runtime resolves ordinary calls against current implementations. | Keep the exact source body, requested target and selection rule independent. Residual [callbacks](../crates/kagari-runtime/src/vm/jit/call.rs) pay frame and selection work per execution. A retained caller need not target a retained callee. |
| Interface and closure targets. Checked contract, verified receiver origin, image candidate set and live tag. P/I/D | Projection groups eligible closures by signature and interface suppliers by interface. An extra entry detects overflow past eight candidates. A single-function projection lacks the image index. | One image scan plus bounded dispatch. Adding an unused matching implementation can defeat specialization. Preserve exact origin where proved. Require guard and fallback for dynamic receivers and old captures. A bounded list cannot silently become exhaustive. |
| Runtime intervention. MIR requests a semantic operation. [Linked specialization](../crates/kagari-runtime/src/code/compiled.rs) knows the installed implementation. P/I/D | Layout and target may allow a native operation. Authenticated primitives and allocator classes depend on the installation. A reachable unsupported instruction can reject an entire body. | One preparation walk plus any surviving helper on every visit. Distinguish always-required callbacks, guarded native operations and cold repair. Preserve host ownership, borrowing and reentry. No portable assumption about an installed provider. |
| Allocation, collection, traps, cancellation and suspension. MIR effects and control edges. P/I/D | Compact retains allocation, call, await, trap and taken back-edge sites. Async bodies decline synchronous projection. Allocation success, collection, storage exhaustion, cancellation requests and pending Futures are dynamic. | Keep each continuation kind separate. Charge actual polls and slow paths. A check-free successful path does not remove its miss behavior. A no-allocation fast path can still call or poll. Restrict assumptions to the execution configuration. |
| Outgoing staging. Emission knows sources, bank-relative bases and arity. [Flow validation](../crates/kagari-bytecode/src/verify/flow.rs) knows initialized slots. P/D | The join intersects guaranteed types and unions possible dirtiness as one bit. Consumption requires only its inputs, then resets the entire abstract window. Local ranges and back edges require clean windows. | The verifier scans window width at joins and consumes. Capacity is also used as a clearing bound and code selection switch downstream. Preserve a separate may-dirty bound at consumption. Include child overlap, partially staged slots, failed or unpublished calls and reentry. |
| GC roots and safepoints. MIR classifies potential boundaries. Physical roots depend on execution. P/I/D | [JIT ABI](../crates/kagari-exec/src/jit.rs) defines pending calls and banks. [Native direct calls](../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs) can defer publication. [Runtime](../crates/kagari-runtime/src/vm.rs) needs valid roots on every observable collection. | Per-boundary publication and per-collection scanning differ. Share logical reference sets and recovery requirements. Register allocation, spills, PC maps and the stack walker must agree before removing any bank guarantee. |
| Reload assumptions. Source update evidence, verified [executable evidence](../crates/kagari-bytecode/src/evidence/canonical.rs), [linked dependencies](../crates/kagari-runtime/src/code/reload.rs). S/P/I/D | A body can own exact literals, helper bodies and a type environment. A closure or admitted frame retains that body. Its ordinary inner call still selects current code. | Validate the product graph and installation at their owners. Guard substitutions whose selection can change. Compare published generations only where they establish the required selection. No permanent current-code proof in a portable artifact. |
| Precise exceptions and recovery. Source spans, MIR operation ordering, emitted [origins](../crates/kagari-bytecode/src/verify/origins.rs). S/P/D | Verified word PCs survive projection, including distinct step and back-edge locations. A [packed trap](../crates/kagari-exec/src/jit.rs) preserves kind and PC. [Pending frames](../crates/kagari-runtime/src/vm/jit/direct.rs) need materialization at observable exits. | Validate origins during admission. Keep the exact continuation and committed effects, including already executed writes, before transferring control. Recovery after a commit must never restart an effectful prefix. Machine return addresses and unwind metadata are backend-specific. |

For example, feed one arm of a branch an extra staged reference, then
call a function using only the common first parameter. The verifier
must accept the common initialized slot but cannot infer a clean tail
from the missing type agreement. Conversely, a maximum reservation
for a disjoint construction does not establish that this tail ever
received a value. While a native child runs, its banks may overlap
the parent's outgoing storage. Before shrinking a clear, account for
both writes before the call and slots dirtied by private descendants.
The [partial-join test](../crates/kagari-bytecode/src/verify/tests/park_cases.rs)
and [await tests](../crates/kagari-bytecode/src/verify/tests/async_cases.rs)
exercise different boundaries. The [projection test](../crates/kagari-bytecode/src/native/jit/tests.rs)
also distinguishes a stale copy, a fused temporary and a dead writer.

### Consequences for native preparation

Keep the independent executable seal. While verified control edges,
writes and window transfers are in scope, produce only facts with an
actual consumer. Bind a use to the exact product, function, word PC,
operand role and physical definition where necessary. Failure or
exhaustion of optional analysis leaves the original checked operation.
It cannot turn malformed input into valid code. Give both JIT and AOT
these product facts. Link-dependent rewrites belong to installation,
and guards, precise faults and root publication to generated execution.
Keep physical bounds of the expanded CFG and machine locations in the
target pipeline. The current AOT canonical call policy remains distinct.

Three different limits illustrate the distinction. The packed fault
PC width is tied to checked decode bounds. Guarded 15-bit capacity
lanes restrict a private admission and fall back to full admission.
A 16-slot unroll budget restricts emitted instructions but cannot
establish call eligibility. Audit other shared heuristics separately.
Projection spends a 128-unit substitution budget across discovered
blocks. A different 128-unit region budget and depth three bound
nested replay. A 32-lane direct bank cap also dimensions scalar staging
and limits some mirrors. Whole-body managed staging is selected by any
reference local or reserved reference output. Record why an operation
declined and scope the fallback to its actual dependency. Preserve
resource and representation bounds until their replacement is proved.

### Which representations survive optimization

* Go 1.27.3 [orders inlining and escape before SSA](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/gc/main.go#L259-L285).
  [Devirtualization](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/devirtualize/devirtualize.go#L25-L106)
  accounts for concrete types and dictionary restrictions. The
  [escape graph](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/escape/escape.go#L18-L92)
  relates storage locations and dereference counts, distinguishes
  loop lifetimes and publishes parameter flow summaries. Go has a
  closed build and a runtime that understands stack objects. A Kagari
  summary crossing a mutable call target needs an installation proof.
  Preserve declaration identity and observable uses early. Require
  root and lifetime support before choosing stack storage.
* Go keeps [typed SSA and memory dependencies](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/README.md)
  through [generic rewriting and proof before ABI expansion](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/compile.go#L455-L519).
  A [bounds operation with a panic edge](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssagen/ssa.go#L5479-L5540)
  gives [prove](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/prove.go#L1573-L1710)
  a chance to propagate dominating facts and undo them on exit.
  [Induction analysis](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/loopbce.go#L117-L250)
  checks update dominance and wrap conditions.
  [Dead code](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/deadcode.go#L56-L106)
  and [argument decomposition](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/expand_calls.go#L21-L105)
  then operate on the changed graph. Adopt separate control,
  immutable extent and mutable element facts. Preserve Kagari's
  checked overflow edge even if a later use would be safe.
* OpenJDK 17.0.7+7 C2 builds a new graph from
  [method flow and execution state](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/parse1.cpp#L391-L550).
  [Block parsing](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/parse1.cpp#L633-L708)
  handles late predecessors and [merges memory slices and values](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/parse1.cpp#L1644-L1885).
  [Call selection](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/doCall.cpp#L161-L374)
  can specialize with a receiver test and fallback or uncommon trap.
  [Graph optimization](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/compile.cpp#L2061-L2277)
  combines iterative value numbering, escape analysis, loop transforms,
  propagation and late macro expansion. The
  [escape graph](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/escape.cpp#L240-L358)
  separately checks eligibility for scalar replacement.
  [Recoverable object fields](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/macro.cpp#L547-L810)
  feed state reconstruction. After [machine selection and register allocation](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/compile.cpp#L2685-L2771),
  [scope records and physical OopMaps](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/output.cpp#L998-L1167)
  serve different consumers. Adopt executable-derived joins and
  explicit state at observable boundaries. Kagari lacks arbitrary
  deoptimization with reconstructed objects. Retain original operations
  on misses before effects commit.
* Rust 1.90.0 can drive native compilation through
  [optimized MIR queries](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/lib.rs#L648-L782),
  [reachable concrete instances](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_monomorphize/src/collector.rs)
  and [per-local representation decisions](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_codegen_ssa/src/mir/mod.rs#L173-L248).
  That pipeline owns its compiler inputs. Kagari also admits KBC
  without the source compiler. Test a bound MIR-derived hint against
  the same independently verified executable before treating MIR as
  a second native input. Exact bytes identify the product but cannot
  prove a source-derived claim.

### Native entry experiment

Use one fact whose effect can be isolated. An eight-element array
selected from two different constructors still has length eight.
A read or write must use the actual base and full index. A constant
length can replace a header load. It does not permit omitting the
check. An otherwise identical join of lengths eight and nine loses
the constant. A late shorter loop-carried array must trap at the
original read. A fused secondary write kills the old definition.

| Candidate | Native input and validation | Distinguishing test or limitation |
|---|---|---|
| Existing projection | Keep the constructor-side single-writer binding as the control. | Disjoint writes to one physical slot can defeat it. Dynamic repeat lengths can still succeed. |
| Additional local verified facts | Within one verified block propagate literal lengths through reference moves and kill unknown writes. | Cheap, source-free, deliberately fails across joins. |
| Bound MIR input | Propagate literal extents through sealed temp definitions and edge arguments. Bind single-instruction accesses to final word PC and physical receiver in the same emission. Intersect with independently reconstructed executable facts. | Charge both analyses. A stale or stripped product supplies no hint. This conservative experiment measures the value of this hint. Direct MIR code generation could behave differently. |
| Shared reconstruction | While verifier effects exist, name incoming references, fresh definitions and merge definitions by block and slot. Apply moves, transfer all writes and temporary kills, merge equal lengths, revisit late edges and emit use records only after convergence. | Tests a reference SSA slice. Excludes scalars, full def-use lists and heap locations. The same derivation must work after stripping and reloading KBC. |
| Separate optimizing input | Consume a sparse per-use table after admission and discard temporary graph state. Preserve the original portable instruction and cold exit. | This is an independent design choice shared by the trials. It measures a side table with an existing consumer. A standalone retained native graph would need additional evidence. |

Record source checking, MIR lowering, emission plus verification,
encoding, decoding plus verification, projection alone, full link
including projection, executable fingerprint, KBC size, executable
code bytes, process peak RSS, use-site counts and actual frame route.
Never add standalone projection time to link. Compare the same Release
binary with modes chosen before preparation, three unobserved warmups
on a fresh actor and balanced process ordering. Use an independent
interpreter for the precise fault code, concrete function and word PC.
Inspect separate diagnostic machine dumps for changed loads, calls and
register spills. Distinguish product equivalence and path coverage
from measurable execution benefit. Reject an additional long-lived
representation if the only demonstrated effect is a larger proof table.

#### Entry experiment results on arm64

Measured on the baseline M1 Max configuration above. The experimental
Release worker used the standard source SDK, checked arithmetic, default
cancellation off, eager required-entry JIT and normal GC. One binary
selected the additional proof before preparation. The control retained
the original binding logic and the new optional field set to unknown.
Every process checked source, lowered once, emitted and independently
verified, encoded stripped KBC, decoded and reverified, projected once
for counts, then linked the in-memory product including normal projection.
File I/O was outside the check timer. Repeated this without a product
cache in eight rounds of fresh processes, rotating the order
`base local ssa mir` across all four positions and reversing the second
cycle. Each used a separate observed actor for frame counts, then three
warmups and fifteen checked samples. The ratios below are medians of
paired process medians. No concurrent benchmark or build.

The loop applied `k = i & 7`, `values[k] = (values[k] + i) & 255`,
`sum += values[k]` for 250,003 successive indices starting at zero.
A was `[3, 5, 7, 11, 13, 17, 19, 23]`. B was
`[2, 4, 6, 8, 10, 12, 14, 16]`. C appended one element of value
one to B. Every invocation processed two arrays. The control used
two calls with A. The joins called the same function once for each
choice. The disjoint version used two consecutive loops in the same
body with A then C. Expected sums from an independent integer model
were 61,996,624 for the control and 61,809,017 otherwise.

| Shape | KBC bytes | Native bytes base → SSA | New use proofs local / MIR / SSA | Base µs | Local ratio | MIR ratio | SSA ratio |
|---|---:|---:|---:|---:|---:|---:|---:|
| One writer A | 1,204 | 1,132 → 1,132 | 0 / 3 / 3 | 372.67 | 1.0004 | 1.0001 | 1.0003 |
| A or B | 1,341 | 1,716 → 1,428 | 0 / 3 / 3 | 622.42 | 1.0005 | 0.6508 | 0.6505 |
| A or C | 1,362 | 1,748 → 1,748 | 0 / 0 / 0 | 620.71 | 1.0000 | 0.9999 | 1.0002 |
| A then C | 1,393 | 1,752 → 1,204 | 0 / 6 / 6 | 620.06 | 1.0001 | 0.6210 | 0.6196 |

Each row had identical executable fingerprints and native-only probes
across modes. The control already bound its length. At the A/B join,
the baseline arm64 loop had 29 instructions per successful back edge.
Each access loaded header offset four, compared the full-width index
and branched on unsigned failure. The recovered constant let the backend
prove all three comparisons against the masked index. The resulting
19 instructions retained both checked additions, the actual element
loads and store. Core body size fell from 936 to 648 bytes. With A/C,
the two counts disagreed and this experiment retained all checks.
Both invalid-index variations matched independent interpreter traps
in every mode, including after a stripped reload. Using mask 15 on
A/C failed at PC 47. Reading index three on the second iteration
after replacing four elements by three failed at PC 16.

A/B median preparation in µs, in control / local / MIR / SSA order,
was 303.5 / 301.9 / 303.3 / 302.7 for emission plus verification,
157.5 / 156.2 / 157.7 / 158.4 for decode plus verification, and
1,302 / 1,304 / 1,158 / 1,160 for link. Standalone projection
was 7.6–7.7 µs. Process peak RSS medians were 70.3–70.6 MiB,
including frontend and serialized products. This does not resolve
small differences in proof memory. Count native bytes independently.
The pure local proof covered two operations in a separate same-block
case. In a nested-array join, only the outer fixed extent was recovered.

On the 14 full-input AWFY sources, a **static preparation** sweep
found 43 projected fixed-array operations. The local trial bound
none. MIR and SSA recovered two uses in NBody and one in Bounce,
where existing bindings already supplied the count. Only SSA found
one additional use in Storage. Its emitted image shrank by four bytes.
All other sizes were unchanged. Stripped re-verification reproduced
SSA coverage. The source-side trial deliberately omitted paths
through local storage, so its result does not imply that MIR lacks
the information. The execution gains above are specific to the new
cases. This sweep gives no AWFY timing claim.

Prefer a verified use fact as the shared contract. Keep the sparse
projection separate from portably encoded instructions. For this fact
a source-side path paid for two analyses and recovered no extra precision.
A full new retained SSA graph is unnecessary. Preserve successful
dynamic count snapshots and argument propagation. Any smaller production
solver needs its own timing, negative and checked-reload tests.

## Execution experiments and migration

### Outgoing capacity and site admission

At `911b55711` the new 16- and 17-element literals both exceed
the [fixed constructor](../crates/kagari-runtime/src/code/compiled.rs)
limit of twelve input words. Either compiles to one cold effect.
The difference on the hot path comes from three conflated decisions
(C, D, G). The [projector](../crates/kagari-bytecode/src/native/jit/substitute.rs)
and linker use the caller's maximum for unrelated sites. The
[planner](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
uses one surviving cold copy to suppress private suffixes. Both banks
use the pending scalar array's width even though reference storage
is already in Scratch.

| Baseline limit | Reason and chosen scope |
|---|---|
| 8 outgoing roots on banked substitutions, 16 on other direct sites, enums and installed operations | Heuristics for clear expansion. Remove the eligibility checks. Retain the original 16-word code budget only on *actual clears*. Above it pay one counted loop with no call, safepoint, allocation or failure edge. |
| 12 fixed payload words | Local copy and replay budget. The argument recognizer shares that bound. A longer constructor retains its original effect. |
| 32 private bank words | The scalar array requires a real bound at this checkpoint. Root storage has no such array. Keep 32 as a variable budget for complete mirrors and expanded regions. Larger root extents can still enter machine code. A recurrence proof owns its own local table. |
| Four 15-bit lanes | Packed, non-borrowing admission for logical depth, physical depth and both bank ends. Check all four for the actual operation. Unrepresentable requests use the original checked handler. No change to the script or machine stack limits. |
| Maximum inline depth and ends over all sites | A common guard reduced comparisons but could reject every hot operation. Compute a full predicate per selected chain. The original call owns admission failure. |
| Largest machine frame in the image | A conservative stack bound. Per-target accounting would require final frame bytes after register allocation and alignment. Retain this safety boundary pending a separate test. |

The [new physical invariant](architecture/runtime/calls.md#same-image-machine-calls)
separates reservation, verified partial staging, omitted copies, private
machine slots and public roots. Flow already walks every incoming edge.
It retains a maximum instead of a dirty bit, including a distinct dirty
scalar-only state. The product stores a sparse sorted triple of function,
instruction ordinal and count at nonempty joins or block entries.
Projection looks up one record per block. No KBC field, new trust,
machine dirty bit or independent native dataflow pass. The backend
accounts for omitted copies, gaps and alternate guard exits. The existing
Runtime publication path still initializes skipped ancestor gaps and
publishes the youngest complete bank before any stateful helper. A public
parent still retires the whole suffix logically after a private machine
return. The C adapter cleans its renewed bank before returning to Rust.
The full semantics of each case apply even at zero actual arity.

**Controls.** Same machine and release policy as the baseline. Build
the compiler once and save normal workers outside Cargo's build output
names before switching versions. The [perturbation driver](../benchmarks/tools/storage_windows.py)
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

The rejected intermediate control removed the 8/16 site checks and
used an inline zero loop above 16. It retained whole-window clears,
the original planner and the 32-word cap on both banks. It reduced the
17/16 ratio to 1.347 (1.339–1.351). Crossing 24 to 25 then lost the
recursive machine call as eight locals pushed the extent past 32.
The measured implementation below changed the staging and extent
contracts, before the independent inline predicate change.

| Untaken width | Baseline ms | Clear loop only ms | Staged prefix ms | Relative to no arm | Text bytes with prefix |
|---:|---:|---:|---:|---:|---:|
| 0 | — | — | 31.664 | 1.000 | 3524 |
| 12 | — | — | 31.608 | 0.996 | — |
| 13 | — | — | 31.704 | 1.004 | — |
| 16 | 44.425 | 44.461 | 31.891 | 1.011 | 3612 |
| 17 | 376.331 | 59.911 | 31.744 | 1.005 | 3616 |
| 24 | — | 73.552 | 31.909 | 1.009 | — |
| 25 | — | 174.591 | 32.054 | 1.012 | 3648 |
| 32 | — | — | 32.272 | 1.024 | — |
| 33 | — | — | 32.141 | 1.013 | — |
| 64 | — | — | 32.754 | 1.036 | 3804 |
| 128 | — | — | 34.797 | 1.103 | — |

Each column is a separate series. Median paired ratios within the
prefix series were 0.9971 (0.9766–1.0025) for 17/16 and 1.0036
(0.9871–1.0137) for 25/24. The 128-slot row still costs more. A wider
public window remains observable, and admission still covers its size.

**Machine evidence.** Wrap the dumped recursive `.bin` in a `.text`
section with `.incbin`, assemble for arm64 and disassemble with
`xcrun llvm-objdump -d`. Use the wire ID and the planned edge in the
projection to select the core, since internal symbol numbers change.
The 16-slot baseline prologue saves FP/LR and five register pairs and
reserves another 16 bytes. Before its recursive `bl` it writes two
arguments and zeros six locals plus sixteen outgoing words. It writes
the scalar argument to the stage, saves the site PC, advances pending
depth and switches the root base. After return it increments the physical
entry count, combines status with the depth decrement, restores the
parent and protects the result. Sixteen more stores clear the outgoing
window. The 17-slot baseline has no `bl` and reaches Runtime via `blr`.
The first staged-prefix prototype at both widths zeros only six locals on ingress,
keeps the PC, result and status protocol, and branches to the complete
clear only for a public caller. Both have one `bl`, 27 static `blr`
sites and 29 SP-relative instructions. Most helper sites are cold.

Use three fresh pairs per cell with `/usr/bin/time -l` around the saved
worker, changing only the sample count from one to ten (one to four
for the slow baseline at 17) and reversing the middle pair. Subtract
within each pair, divide by added samples and take the median. This
estimates incremental *process* work, including GC, harness and output,
after removing the common probe and preparation. It cannot count cache
misses or attribute cycles to a particular instruction.

| Worker, width | Million retired instructions per run(200) | Million cycles | Peak footprint MB of longer process |
|---|---:|---:|---:|
| Baseline 16 | 472.49 | 143.43 | 35.91 |
| Baseline 17 | 5399.97 | 1184.74 | 35.62 |
| Clear loop 17 | 796.76 | 192.46 | 36.06 |
| Staged prefix 16 | 359.33 | 102.45 | 35.96 |
| Staged prefix 17 | 359.47 | 102.57 | 35.83 |
| Staged prefix 25 | 361.31 | 102.74 | 35.96 |
| Staged prefix 64 | 369.68 | 105.60 | 35.90 |

**Where to pay for a public root window.** The first combined prototype
used eight stores before switching to a loop and tested the parent's
pending count at every private-child return. In three full AWFY pairs
it took 1.010 times baseline overall. Bounce rose to 1.098 and Storage
to 1.026. The former has 102 local roots and a one-word outgoing area.
It now enters its large caller by machine call. An array construction
publishes that caller before its loop. On returning from a physical
child, the new `cbz` sends an already public parent to a distant cold
block just to clear a single root. The warmed call mix changes from
1,501 Runtime JIT entries and 2,146,501 direct children to 1 and
2,148,001. The 153,000 allocations, 1,890 reservation misses and 32
collections stay constant. Calling more children directly cannot
compensate for that extra work.

Four fresh pairs on each original full input with two warmups and
seven samples isolated that decision. The median of per-process ratios
for Bounce was 1.108. Deferring the branch to the return of the whole
core gave 0.932 (0.915–0.947). Storage still paid on recursive returns
at 1.046 (1.033–1.054). Unrolling 16 words alone in a separate control
gave 1.023 (0.978–1.035) for Storage. A small saving is uncertain.
Keep its original local code budget. Move the remaining return clear
to the C adapter. A stateful transfer or a trap within a core still
completes the bank. A published child's non-collecting completion
restores the caller's window. Neither private return needs a test
just to decide whether to clear. A native regression replaces the
whole bank in a callback and poisons the old one. A child dirties 40
slots and the adapter must clear the new suffix without touching the
old bank, pending count or surviving local.

The resulting four-pair `run(200)` control took 30.734 / 31.216 ms
for 16 / 17 with the untaken arm, versus 44.276 / 372.472 ms on the
same KBC at baseline. The 17/16 ratio fell from 8.395 to 1.016
(1.005–1.028). With the rare arm the new ratio was 1.026
(1.012–1.032). This distinguishes a small change in generated work
from the original loss of machine calls.

For the integrated control run
`uv run python benchmarks/tools/awfy_pair.py BASE WORKER --full --engines jit --runs 3 --warmups 2 --samples 5`.
All 84 observed routes were full native. Geometric mean of median
paired ratios 0.989. Bounce 0.892 (0.870–0.961), unmodified Storage
1.010 (0.993–1.019), Permute 0.978, CD 0.985. Other per-case medians
were between 0.994 and 1.008. The ordinary suite has little of the
perturbation's lost-call cost. This establishes stability on this
sample, with the larger managed execution gap still open.

**Independent inline limit.** A loop sums `helper(i)` where the helper
adds one. On zero its caller evaluates either `helper(n) + 1` or an
equivalent `offset(n)` wrapping it. Baseline admission merges the
cold depth two and four scalar slots with the hot depth one and two
slots. Warming only the positive path can leave the larger demand
forever unsatisfied. Even at default limits this takes 5,001 JIT entries
instead of one on 5,000 iterations, all still native. Warming the zero
case once restores one entry. A two-frame cap keeps the cold case
failing at the original `offset` call to `helper`. The interpreter
agrees on that PC. The next positive call must succeed.

At baseline the nested AArch64 loop tests the larger admission and
branches to a callback with word PC 12. We compared sharing predicates
by exact demand at entry with emitting each comparison at its use.
Both alternatives gave identical text on this example, 488 bytes flat
and 492 nested (baseline 488 and 496). The backend moved the smaller
packed subtraction and mask out of the loop. Only the conditional branch
remained inside. Choose the local expression. It removes one body scan
and its shared state. A substituted region still covers its entire
transitive demand. Compare repeated demands on the full suite.

Six balanced process rounds, detached fresh actors, 10 ms calibrated
batches, three more warmups and eleven samples per row. All positive
checksums were 12,502,500. Paired nested/flat ratio ranges were
153.16–159.09 at baseline and 0.9985–1.0284 with local comparisons.

| Build | Flat / nested µs | Untaken nested/flat | After zero | Two frames | Nested verification + link + JIT µs |
|---|---:|---:|---:|---:|---:|
| Baseline | 3.218 / 510.996 | 158.646 | 0.9989 | 158.649 | 540.0 |
| Exact demand at entry | 3.218 / 3.218 | 1.0003 | 0.9995 | 0.9996 | 544.8 |
| Local comparison | 3.218 / 3.217 | 0.9996 | 0.9996 | 0.9991 | 542.2 |

The combined build, paired with the original normal worker on the same
KBC, gave 44.31 / 371.33 ms at baseline and 31.73 / 31.85 ms at 16 / 17.
Its paired 17/16 ratio was 1.0037 (0.9974–1.0345), compared with 8.3872
(8.3610–8.4493) in the paired baseline. In the separate rare run the
combined worker took 31.60, 31.68, 32.37 and 32.79 ms at widths 16, 17,
25 and 64. The 17/16 ratio was 1.0025 (0.9933–1.0134). All probes
used only native frames and all invocations verified the tree count.

**Checkpoint coverage.** Focused verification includes scalar-only
dirtiness rejection, a one-sided high write followed by a no-argument
call, and loss of the definite type at a join. Actual Cranelift tests
exercise both incoming paths after a wider sibling dirties 40 words,
the exact trap and pending sites, a high root beyond the selected
primitive arguments, and the larger sibling's miss and smaller sibling's
hit. The [SDK collecting scenario](../crates/kagari/tests/compact_jit/pending.rs)
now reserves 41 roots, moves one reference and scalar before an
intervening effect and verifies the returned array and alias changes.
Targeted SDK coverage also includes observation, synchronous Host
reentry, checked failure, quotas, machine stack recovery, guarded stores
and current call selection. The selected Cranelift and pending-argument
cases passed in both cancellation configurations. Workspace Clippy,
formatting, structure and diff checks passed. Other platforms, full
workspace tests and exhaustive combinations remain CI work.

### Actual transfers and allocation

Use the [diagnostic worker](../benchmarks/suites/awfy/README.md#native-transfers-and-managed-storage)
for every full input in the checked [arm64 environment](#full-checked-controls).
The following sample is `f7ddc26a2` plus instrumentation. Use a fresh
process per case, the same already exported input, two warmups and one
sample without batching. Every observed probe was full native. In the
unobserved samples the site totals agreed with the opcode totals and
each published frame had a finish. Counts exclude work in an expanded
expression. A callback is a call or effect transfer. Reserve counts
include misses and exclude Native leaves. Bytes are charged allocation
traffic, independent of retained size. Traced edge slots include nulls.
Pauses include diagnostics. Never subtract them from ordinary timings.

| Case | Runtime entries | Direct children | Frames published | Callbacks | Reserve | Miss | Native leaves | Objects | Charged B | Collections | Edge slots | Pause ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| sieve | 1 | 6,001 | 3,001 | 3,000 | 0 | 0 | 0 | 3,000 | 15,024,000 | 58 | 0 | 0.054 |
| mandelbrot | 1 | 2 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0.000 |
| nbody | 1 | 250,003 | 0 | 0 | 7 | 0 | 0 | 7 | 384 | 0 | 0 | 0.000 |
| queens | 1 | 1,141,001 | 11,001 | 40,004 | 1 | 0 | 0 | 40,005 | 1,280,112 | 5 | 20 | 0.007 |
| permute | 1 | 3,621,001 | 1,001 | 1,001 | 1 | 0 | 0 | 1,002 | 32,048 | 0 | 0 | 0.000 |
| list | 1 | 4,296,001 | 6,001 | 387 | 46,501 | 387 | 0 | 46,501 | 1,488,016 | 6 | 47 | 0.009 |
| towers | 1 | 9,830,401 | 136 | 72 | 9,002 | 72 | 0 | 9,002 | 288,048 | 1 | 17 | 0.002 |
| bounce | 1 | 2,148,001 | 3,391 | 3,390 | 151,500 | 1,890 | 0 | 153,000 | 8,436,000 | 32 | 0 | 0.070 |
| storage | 1 | 5,462,001 | 162,496 | 44,999 | 5,462,001 | 44,999 | 0 | 5,462,001 | 346,432,016 | 1,000 | 14,319,000 | 29.204 |
| json | 1 | 6,150,601 | 581,393 | 257,504 | 1,175,900 | 363 | 3,558,000 | 2,055,300 | 48,121,600 | 101 | 1,749,026 | 8.943 |
| richards | 21 | 13,240,701 | 407 | 860 | 2,820 | 60 | 0 | 3,600 | 176,000 | 1 | 99 | 0.005 |
| deltablue | 72,227 | 1,573,291 | 28,412 | 134,785 | 672,365 | 2,107 | 108,443 | 840,748 | 27,218,896 | 8 | 1,548,575 | 4.341 |
| cd | 927 | 6,109,574 | 54,807 | 61,987 | 3,126,598 | 6,743 | 318,350 | 3,337,070 | 117,780,104 | 664 | 5,853,048 | 13.401 |
| havlak | 3,488 | 9,350,662 | 140,353 | 23,170 | 4,501,813 | 8,198 | 2,276,326 | 6,515,947 | 264,920,648 | 54 | 15,158,287 | 41.250 |

Towers has 9.83 million private entries with 136 frame publications.
A faster collector alone cannot eliminate that call traffic. Storage
runs a reservation leaf per object and traces over fourteen million
slots. Accelerating a successful reservation and reducing the number of
collections exercise different contracts. Inspect both. CD, JSON and
Havlak also need analysis of short Native operations. Link PCs to the
exact image used for a run. For example in JSON, body 116 PC 78 and
body 120 PC 74 account for 173,900 and 66,900 `CallNative` transfers.
DeltaBlue makes 60,162 interface callbacks, 12,000 closure callbacks and
60,160 tuple callbacks. These explain where to intervene. Event counts
alone do not rank the latency of different callbacks.

### Stateful game tick and sensitivity to past Host use

[Reproducer](../benchmarks/examples/game_tick/README.md), source under test
`911b55711` plus the benchmark, Apple M1 Max 32 GiB, macOS 26.6.2 arm64,
Rust 1.100.0, workspace defaults in Release with source, JIT, stdlib,
checked arithmetic and default cancellation off, Go 1.27.3,
Zulu HotSpot 17.0.7+7, default build parallelism. Default warm Cargo
and Go caches and a fresh Java class directory. Build serially before
timing. Four rounds in alternating forward and reverse order, fresh
processes, one execution thread, seed 271, 128 players per actor,
one cold round, 16,384 warmups and 8,192 measured rounds. Each process
retained every actor score and all final player fields. All 112 process
traces including the source controls matched Rust. Separate 64-tick
probes also matched the independent expiry and energy model including VM.
Kagari's observed eight-actor probes ran 66,048 JIT frames for either
scalar route and 66,560 for Host, with zero interpreted frames.
Observation changes call lowering and was disabled for timing.

Medians across processes. Latencies in ns per serial round across all
actors. Throughput in millions of player updates per second.

| Actors | Measure | Rust | Go | HotSpot | JIT | After scope | Host |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | p50 | 167 | 208 | 875 | 1,792 | 20,312 | 20,729 |
| 1 | p99 | 209 | 209 | 1,105 | 3,833 | 22,167 | 22,626 |
| 1 | Rate | 742.1 | 629.9 | 149.7 | 70.2 | 6.29 | 6.16 |
| 8 | p50 | 1,375 | 1,583 | 6,333 | 15,042 | 163,271 | 166,792 |
| 8 | p99 | 1,417 | 1,688 | 7,083 | 32,292 | 178,250 | 181,730 |
| 8 | Rate | 749.0 | 642.5 | 164.2 | 66.8 | 6.24 | 6.11 |

JIT at eight actors took 27.43 ms for the engine, 64.27 ms to export
8,962 bytes, 9.14 ms to load and bind, 0.70 ms to prepare all actors
and 35.42 µs for their first round. Actor count measures residency and
serial pressure. Different headers, field widths, integer checks,
execution limits and call boundaries preclude attributing the full
peer gap to code generation. Separate Go counters saw zero bytes
allocated during the full eight-actor sequence, and G1 reported no
collections. The diagnostic Rust allocator for the shorter eight-actor
64-tick probe requested 2,186,768 bytes in 575 requests on JIT and
2,186,672 bytes in 573 requests after the scope. These counters cannot
identify managed object counts or pauses. The p99 difference alone
does not establish GC as its cause.

Go's compiler inlined `(*player).resolve` at cost 74. Persistent players
escaped. The optimized arm64 `(*actor).tick` has no nested call, spill
frame or index panic edge. Constant remainder uses multiplication and
shifts and the updates use a paired store. HotSpot initially declined
the 90-byte callee at tier 3, inlined it at tier 4 and recorded allocation
elimination for the Update record within the compiled tick.

Kagari's [MIR promotion](../crates/kagari-mir/src/passes/memory/constructors/private.rs)
requires local field-only uses. The constructor in `resolve` ends in
`ReturnRef`. The caller sees three field reads but no constructor.
The verified [getter substitution](../crates/kagari-bytecode/src/native/jit/substitute.rs)
handles the opposite direction. The projected `tick` at PC 12 fully
expands `resolve`, then asks for a 32-byte slot **after** checked
arithmetic. The generated arm64 code tests the reservation callback,
calls it indirectly, writes the header, three fields and a root,
then reloads all three words to update the player and total. A null
callback or refused slot transfers to the original PC, replaying the
callee through Runtime before those commits. The allocation is still
physical and the ordinary length and index checks remain distinct.

The old Host store treated any issued handle as a permanent restriction,
even after revocation. It withheld both the allocation callback and
installed primitives. The latter affects length once per actor tick.
The former transfers every player to Runtime despite the Update having
no reference payload. Across 196,616 actor ticks, unobserved JIT entries
rose from 405,222 to 25,363,464, exactly 129 per tick after revocation.
The Host route had another 196,616 entries. Paired median p50 ratios
for after-scope over JIT were 11.335 (11.041–11.347) at one actor and
10.854 (10.680–10.889) at eight. Host over after-scope was 1.021 and
1.022. The large cost arose without any timed callback.

A separate worker accepted the original script and the three
[diagnostic edits](../benchmarks/examples/game_tick/README.md#separating-physical-allocation-from-call-admission)
during setup. At eight actors, returning points after the same two
ordered player writes reduced median p50 from 15,104 to 8,438 ns on
JIT and 162,771 to 8,771 ns after scope. Paired ratios were 1.794
(1.778–1.803) and 18.584 (18.159–18.691). The remaining after-scope
ratio was 1.040. Source inlining with the constructor left in place
produced identical 796-byte arm64 tick text to removing it manually.
Their after-scope ratios were both 1.030. These are sensitivity controls.
They change call and failure boundaries and cannot replace production
measurements. The differences include materialization, memory traffic,
admission, miss recovery and altered machine layout. They cannot be
added as independent costs.

### Publication, admission and retained code

Build the [embedding example](../benchmarks/examples/embedding_jit/main.rs)
in a separate worker per candidate. `--check` exercises results and
routes. Omit it for measurement. Use `--reverse` to alternate order.
The admission comparison reproduces the [mixed demand experiment](#outgoing-capacity-and-site-admission).

```sh
cargo build --release --locked -p kagari-bench --example embedding_jit
target/release/examples/embedding_jit --admission --check
target/release/examples/embedding_jit --reload --check
target/release/examples/embedding_jit --reload
```

Apple M1 Max, arm64 macOS 26.6.2, Rust and Cargo 1.100.0, Cranelift
0.137.1, `911b55711`, workspace Release and default parallelism.
Use the eager JIT, default cancellation feature off, checked arithmetic
on, no diagnostics, one thread driving each process and no concurrent
build or benchmark. Export KBC at startup, outside steady measurements.
Each process uses fresh actors, code and heap. File system caches
remain warm. Keep observations in a separate correctness run. Each
unobserved row doubles the batch until 10 ms, warms three more batches
and takes eleven independent batches. Divide by batch before taking the
median per process. The tables give medians across processes and paired
elapsed ratios taken within each process before final aggregation.

**Retained execution.** A matched pair of actors retained a closure,
unclaimed cold Future, queued entry and parked async frame. One set was
selected before publication and one afterwards. Running current code
with the old state still live took one JIT entry for 5,000 calls, as did
the fresh state. Invoking the retained callback instead took 5,002 JIT
entries against one for its current counterpart. Both used the current
helper. The old callback added 10 and the current one added 20 after
the loop, giving 12,507,510 and 12,507,520. The queued invocation, cold
Future and suspended frame separately checked selected body, admission
identity where exposed, pre-suspension values and current inner calls.

The generated current dispatcher compared the exact closure tag before
entering the expanded scalar loop. In this run it compared against tag
two, tested the packed region demand, executed checked arithmetic with
no loop calls and added the current bias. An old tag must miss. The
retained body was itself compiled, including its original inline helper.
Its zero credit forces the handler at each ordinary call so the active
version supplies the new helper. Giving that body current credit would
be incorrect. A proposal must bind the *new* target even inside the
old callback, preserve its captures, old error locations and local
helpers, respect storage limits, GC and cancellation, and release bindings
with the owners of both images. Repeated epoch lookup on every active
call does not follow from this case.

**Publication.** Use the [embedding procedure](../benchmarks/README.md#jit-isolation-controls)
with `--reload`. As a control change the detached
`Vm::dedicated` initializer from `dedicated: Some(Box::default())` to
`dedicated: None` so both actors borrow the same thread-local Scratch
pool. Build once per configuration. Run four independent pairs in
base/control, control/base, control/base, base/control order, swapping
actor order with `--reverse` on pairs two and four.

| Base comparison, numerator / denominator | One inner call, ns | Ratio | 5,000 inner calls, µs | Ratio |
| --- | ---: | ---: | ---: | ---: |
| Subscribed / fixed | 149.47 / 93.67 | 1.5962× | 3.276 / 3.218 | 1.0181× |
| One update / none | 149.38 / 149.47 | 0.9996× | 3.279 / 3.276 | 1.0009× |
| Repeated / one update | 149.45 / 149.38 | 1.0005× | 3.279 / 3.279 | 0.9999× |
| Current call with old / fresh state | 149.56 / 149.36 | 1.0015× | 3.280 / 3.279 | 1.0001× |
| Invoking old / fresh closure | 376.95 / 153.82 | 2.4481× | 535.337 / 2.592 | 206.5682× |
| Control, both borrowing Scratch | 149.06 / 148.59 | 1.0021× | 3.278 / 3.327 | 0.9853× |

The controlled single-call ratio ranged from 1.0006× to 1.0673×,
compared with 1.5488× to 1.5980× in the base build. Scratch management
explains most of the public entry difference here. The residual does not
isolate the hardware cost of an acquire load. The old closure ratio on
5,000 calls ranged from 206.20× to 206.66×, also present in the control.

Median first update preparation, publication, first call including
adoption and immediate second call took 10.163 ms, 82.71 µs, 16.69 µs
and 271 ns. Repeating fourteen alternating updates on the same actor and
handle, with the first two as warmup, gave 8.507 ms, 81.44 µs, 21.25 µs
and 250 ns. Old / fresh queued drive took 9.29 / 6.65 µs, cold drive
10.00 / 9.75 µs, and parked resume 3.67 / 3.29 µs. Each drive has just
one observation per process, a varying scheduler and cache history and
no tail-latency claim. The async bodies are interpreted. Their helpers
were separately confirmed native. All checks preserve the original code
versions, call selection rules and input size.

**Coverage of the controls.** The oracle checked all seven workers at
both actor counts. The admission and retained workloads checked exact
faults, recovered values and observed execution in default and cancellation
builds. A separate diagnostic Clippy run, workspace Clippy, structure,
formatting, local links and diff checks passed. The measurements use
default cancellation only. Full suites and other platforms remain with CI.

### Host history and typed storage checks

At `a4247bae6`, the [game control](#stateful-game-tick-and-sensitivity-to-past-host-use)
shows why installation identity, invocation state and storage permission
must stay separate. Once a handle existed the installation withheld the
reservation leaf and all installed primitives. Even the length of a script
array went through Runtime. The restriction was stronger than the actual
[storage checks](../crates/kagari-runtime/src/vm/host.rs).

Use the [verified tail](../crates/kagari-bytecode/src/verify/layout.rs)
to classify struct fields and each variant while assigning their banks.
For a reference array use the destination's element type, independently
checked for both a local run and an outgoing window. Apply the same
[carrier rule](../crates/kagari-exec/src/abi/representation.rs) as field
stores. Projection keeps one bit on the selected constructor until the
[linker](../crates/kagari-runtime/src/code/compiled.rs) supplies the exact
allocation. A zero-length reference input needs no graph walk. The
ordinary construction case never uses transitive opacity. In particular
a captured root and a new reference in a Buffer always require the
activation's stronger exclusion or the full retention check. Revocation
does not reset this proof. These are product, installation and activation
facts respectively. They do not change KBC or introduce a per-call
permission lookup. The [execution contract](spec/jit.md#non-collecting-reservation)
applies to either native backend.

In the same eight-actor environment compare `a4247bae6` with only this
change. Keep the game driver's 128 players, seed, warmups, samples,
per-round checks and fresh processes. Run four alternating forward and
reverse orders over mode and build. Check all scores and final states
against Rust. A second source control adds `val owner: Player` as the
first field of `Update`, constructs it with `owner: p` and uses
`update.owner` as the destination of both writes. This preserves a real
reference edge even if later passes replace scalar-only returns.
The independent observed probes of this shape still executed 66,048
native frames and zero interpreter frames.

| Operation | Before / after p50 ns | Before / after p99 ns | Paired p50 ratio and range |
|---|---:|---:|---:|
| Registered only | 14,833 / 15,104.5 | 32,042 / 32,458 | 1.0183 (1.0084–1.0336) |
| After scope | 163,062.5 / 14,979.5 | 178,666.5 / 32,333 | 0.0919 (0.0916–0.0922) |
| Scoped callbacks | 166,395.5 / 18,083.5 | 181,583.5 / 34,854 | 0.1084 (0.1082–0.1169) |
| Owner, registered only | 16,542 / 16,687 | 34,208.5 / 34,395.5 | 1.0076 (1.0000–1.0277) |
| Owner, after scope | 170,437.5 / 16,645.5 | 186,603.5 / 34,041.5 | 0.0977 (0.0975–0.0982) |

The scalar route after scope now makes 405,222 JIT entries instead of
25,363,464. The scoped route drops from 25,560,080 to 601,118. A separate
first prototype guarded *every* nonempty reference constructor even when
the inputs were statically opaque. It recovered scalar-only allocations,
but still introduced a redundant guard on every Storage array. Three
full pairs for that version gave 1.016 for Storage and 1.008 for CD.
The small registered-only increase above needs integrated remeasurement.
No time difference between scoped and unscoped rows isolates just the
cost of an SDK callback.

Projection checks distinguish array element opacity from capture.
An installed Buffer write with a present child, in-range index and
permitted primitives still reaches the original adapter before mutation
when the Host exclusion is absent. The same operation with that exclusion
commits and clears its roots. Existing SDK tests check rejected direct
Host inputs at their original array and struct PCs, retained caller
values, vacancy, post-commit recovery, reentry, pending roots and
cancellation. These selected tests, structure, formatting, workspace
Clippy and diff checks passed. Full CI and platform matrices remain open.

### What the isolated trials rule out

These are design constraints from discarded prototypes. Use the
[checked arm64 setup](#full-checked-controls), warmed artifact caches,
fresh alternating workers and the unmodified inputs. The ratios below
are medians within pairs. The trials have different baselines and their
savings cannot be added.

* **Call state.** Against `f7ddc26a2`, a trial on `a4247bae6` passed
  pending depth and root displacement in a private argument and kept
  the exact PCs in admitted storage. The child reported whether it had
  published. Four pairs with two warmups and seven samples gave Towers
  0.920, List 0.932 and Permute 1.010. Subtracting one-sample from
  seven-sample process totals under `/usr/bin/time -l` and dividing by
  six estimated 1,028 to 960 million retired instructions for Towers,
  but 610 to 632 million for Permute. Permute's recursive frame grew
  from 128 to 144 bytes. Three pairs on NBody, Bounce and Richards
  gave 0.977, 1.028 and 0.904. Check spills and argument pressure
  before adding a mandatory context word to the private ABI.
* **Allocation.** A trial on `e80e98efb` let generated code consume
  a vacant bit in the active page word and charge its stride up to the
  smaller of the hard quota and one byte below collection pressure.
  Runtime retained the last bit, refill, closure metadata and misses.
  Three full pairs with two warmups and five samples gave Storage 0.907
  and CD 0.920, but Bounce 1.068, List 1.009 and JSON 1.009. The run
  stopped before the remaining cases. Matching object counts, charged
  bytes, collections and traced edge slots did not establish safety
  under rollback or an advantage over a smaller shared reservation leaf.
* **Reload.** In the [retained control](#publication-admission-and-retained-code)
  a linker trial retained the current verified scalar expression for
  old generated closures and queued entries. Four pairs on the 5,000-call
  `+1` to `+2` update fell from 535.39 to 5.73 µs. A changed operator
  or loss of the current consumer could still force the original callback.
  Four single scheduler transfers per condition could not exclude a
  regression. Compare invoking the current compiled entry across these
  changes before selecting any permanent specialization.

### Scalar staging remains open

Repeat the [window diagnostic](../benchmarks/tools/storage_windows.py)
with `--scalars --widths 26 27`. The extra call is unreachable for this
RNG. Six locals plus the cold call's arguments cross the 32-word private
stage. On `f7ddc26a2` the **other**, recursive call lost its machine
route. Direct sites dropped from three to two. At the same checked
Release settings as the [root experiment](#outgoing-capacity-and-site-admission),
four alternating pairs with two warmups and five samples per process
gave 30.61 and 141.73 ms, ratio 4.634 (4.519–4.668). One confirmation
pair on `e80e98efb` gave 4.619. Add `--rare --widths 25 26 64` to take
the extra arm once per tree. These shapes have eight locals. The tree
oracle checks the node count and the probe checks frames. Neither
proves preservation of partially staged values.

An isolated trial lent already admitted Scratch capacity after the
last published scalar locals to the youngest pending child. It moved
the live stage before zeroing any gap at publication. The same four
pairs gave 30.85 and 31.04 ms, ratio 1.002 (1.000–1.009). With
`awfy_pair.py BASE TRIAL --full --engines vm --only permute,towers,queens,bounce --runs 3 --warmups 1 --samples 3`
the median ratios were 1.016, 1.052, 1.024 and 1.000 respectively.
Towers ranged from 1.048 to 1.092. The trial changed the interpreter's
bank length and initialization path. The contribution of each change
is unresolved. Discard the implementation. Keep the reproducer and
require a comparison with unchanged interpreter storage before revisiting
the private calling convention.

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

- **Current admission before the [frame quota migration](native-execution-architecture-design.md#call-depth-and-storage).**
  [Frame placement](../crates/kagari-runtime/src/vm/call.rs)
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
  entries. Initially retain interpreted async resumes, observed scheduled
  drives and original backend selection through synchronous reentry.
  [Async native lowering](native-execution-architecture-design.md#async-native-lowering)
  requires compiled JIT entry and resume in NA08, with tracked parked
  roots and retained code across adoption. Recheck the integrated JIT in
  [NA09](native-execution-architecture-design.md#closing-the-plan).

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
