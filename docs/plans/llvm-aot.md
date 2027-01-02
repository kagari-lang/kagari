# LLVM AOT for Kagari

## Status and links

LA07–LA09 cover optimization, portability and scaling. See the
[deployment contract](../spec/aot.md), [native architecture](../architecture/native.md#reloadable-native-images)
and [open platform checks](../implementation-roadmap.md). The
[unified migration](native-execution.md#migration-and-acceptance) owns
shared execution contracts and [NA06](native-execution.md#na06-llvm-integration)
protects existing consumers.

## Goal and non-goals

Measure steady-state native performance alongside startup, update latency,
build resources and retained code. Keep compiler dependencies off the
serving host. A new packaging option must preserve the Runtime, GC and
mixed execution contract. Compiled async execution remains coordinated
with [NA08](native-execution.md#async-native-lowering).

## Key decisions and invariants

Consume verified SSA and shared physical facts. Preserve integer policy,
trap and effect order, real receiver and environment checks, cancellation,
roots and exact generation leases. Require independent evidence for
machine changes, in particular transformed calls and frame bounds. Avoid
cross-image code reuse without a complete dependency and lifetime proof.

## Implementation and evidence

| Phase | Scope | Evidence before advancing |
| --- | --- | --- |
| LA07 | Measure escape analysis, scalar replacement, loop transforms and SIMD. | Count eliminated physical allocations and remaining checks. Compare escaping controls, overlap, first fault and committed prefix. Measure any remaining loss before experimenting with a bound MIR fact. |
| LA08 | Extend deployment to Linux (after Windows execution acceptance) and assess additional targets/packaging. | Prove ELF/DWARF ABI, stack bounds, symbols, loader isolation, native execution and retirement on each supported platform. No implied cross-compilation support. |
| LA09 | Evaluate profile-guided optimization and [ThinLTO](https://clang.llvm.org/docs/ThinLTO.html) for large programs. | Compare held-out workloads, build memory and time, text growth and update latency against one-module O2. Keep profiles tied to their exact inputs. |

Build on the [deployment test](../../scripts/check_aot.py), [standalone host](../../crates/kagari/examples/aot_host.rs)
and [publication cases](../../crates/kagari/src/program/aot/tests.rs). Preserve
independent oracles and inspect actual native entry counts. A successful
answer alone can hide fallback. Record observed coverage separately from
unobserved timed runs. Run focused tests locally. CI owns exhaustive
feature, backend and platform matrices.

### Performance objectives

These are proposed steady-state targets for comparable native work.
No LLVM AOT speedup has been measured. Use optimized Rust with matched
widths, overflow policy, inputs, results and comparable memory semantics.
Explain any unmatched Runtime or GC cost. Report Static and Reloadable
separately. LA owns the LLVM reload comparisons. Require Reloadable /
Static ≤1.05× for the same warm native business tick. Apply the three
[shared current-code comparisons](native-execution.md#hot-reload-acceptance)
at ≤1.05× each for unrelated updates, repeated adoption and live old
computations. Match work and live state, report paired medians and
ranges by platform, and separate cold and first-use costs. For retained
handlers report surviving indirect call costs, Runtime transfers,
extra text and library lifetime through
the [server run](native-execution.md#sustained-server-run--closing-na09).
Keep bytecode-only successor measurements separate from native results.

| Workload | Target Kagari elapsed time / Rust elapsed time |
| --- | ---: |
| Numeric kernels | 1.0–1.2× |
| Small calls and concrete generics | 1.0–1.3× |
| Scalar arrays, field loops and removable temporaries | 1.0–1.5× |
| Managed graphs and genuinely dynamic dispatch | 1.5–3.0× |

Extend the [matched protocol](../../benchmarks/README.md#beforeafter-workflow)
and [official AWFY suite](../../benchmarks/suites/awfy/README.md#official-size-comparison)
with an explicitly identified LLVM producer before scoring it.
Compare whole programs with warmed Java default, the interpreter and Lua.
Report each case and coverage. Preserve official scoring rules and exclude
mixed execution from pure native claims. Compare checked and wrapping
runs independently. Record toolchain, machine, CPU features, build profile,
parallelism, cache state, heap and cancellation settings. Separate source
compilation, LLVM optimization, emission, link, load, first call, warm
throughput, update cost, retained bytes and peak build memory. Investigate
misses by mechanism before further tuning.
