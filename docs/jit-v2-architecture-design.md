# Kagari JIT v2 architecture design

**Active work.** Go to [acceptance and working order](#acceptance-and-working-order)
and the last implementation checkpoint under
[Optimizing compiler and managed JIT](#optimizing-compiler-and-managed-jit).
Use the [execution diagram](#execution-ownership) to locate each owner and the
[paired measurements](#jv38-preserve-paired-evidence-across-builds) to repeat a comparison.
The [roadmap](implementation-roadmap.md#cranelift-synchronous-execution)
keeps [J01–J07](cranelift-expansion-plan.md) and platform acceptance separate.

**Reading the evidence.** [JV00](#jv00-controls-and-attribution) through
[JV07](#jv07-final-evidence) cover the original local study from `c3f7c69a7`
to `fa09851ee`. The [post-BL06 audit](#compiler-and-jit-audit) diagnoses
`bd3476406`. Read results and limits against their named revisions.
See [historical objectives](#performance-objectives) when reading the old scores.
Use rejected experiments to identify which changed premise would justify
another comparison.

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
| Cranelift | [Compile](../crates/kagari-codegen-cranelift/src/jit/compact.rs) an immutable batch. A per-caller [plan](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs) selects expansions and machine edges before [lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs). Drop the plan after the body. Final machine bounds and code stay with the image. |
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

The figures below belong to the initial design. Use
[the current performance gates](#acceptance-and-working-order) for new work.

### Windows x64 review baseline

On 2026-12-14, A (`66e8a0ac5`) preceded IE14–IE23 and OC01–OC10.
B (`73c117858`) includes both studies. JIT beat the interpreter in
3 of 18 cases in A and 4 of 18 in B. These are independent sessions.
Use paired experiments to attribute changes to a specific mechanism.

For the [5,000-step recurrence](../benchmarks/suites/matched/source_forms.kgr)
B's generic add could inline. The entire helper could not. The field
version ran in one frame yet still cost 430.1 µs. Times exclude setup,
in µs per invocation, median of three process medians. B speed is VM/JIT
from unrounded times. Last column is observed JIT / interpreted entries.
Both sessions agree. The [SDK probe](../crates/kagari/tests/compact_jit/workloads.rs)
distinguishes 5,001 observed generic entries from one warm unobserved
entry with cancellation disabled.

| Workload | VM A | JIT A | VM B | JIT B | B speed | Observed frames |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `entry` | 0.124 | 0.154 | 0.127 | 0.160 | 0.80× | 1 / 0 |
| `arithmetic` | 393.800 | 175.300 | 416.300 | 175.200 | 2.38× | 2 / 0 |
| `branches` | 830.400 | 418.900 | 933.800 | 419.400 | 2.23× | 2 / 0 |
| `calls` | 381.100 | 1,585.500 | 388.600 | 1,630.500 | 0.24× | 10,002 / 0 |
| `fibonacci` | 808.600 | 3,499.000 | 815.600 | 3,812.100 | 0.21× | 21,892 / 0 |
| `arrays` | 1,228.900 | 7,369.100 | 1,171.000 | 7,495.800 | 0.16× | 20,028 / 0 |
| `maps` | 3,097.600 | 11,756.700 | 3,367.200 | 11,686.000 | 0.29× | 22,073 / 4,000 |
| `forms_direct` | 55.000 | 38.100 | 63.800 | 38.100 | 1.67× | 1 / 0 |
| `forms_helper` | 193.900 | 736.700 | 208.500 | 806.400 | 0.26× | 5,001 / 0 |
| `forms_concrete_generic` | 184.900 | 716.900 | 147.100 | 38.900 | 3.78× | 5,001 / 0 |
| `forms_interface` | 458.200 | 964.500 | 389.200 | 1,008.200 | 0.39× | 5,001 / 0 |
| `forms_capture_cell` | 543.600 | 1,684.400 | 543.300 | 1,666.000 | 0.33× | 5,001 / 0 |
| `forms_field` | 96.900 | 631.100 | 96.600 | 430.100 | 0.22× | 1 / 0 |
| `forms_native` | 166.500 | 299.300 | 184.600 | 306.700 | 0.60× | 1 / 0 |
| `forms_byte_state` | 377.600 | 571.800 | 471.900 | 569.600 | 0.83× | 1 / 0 |
| `forms_host_callback` | 165.900 | 301.400 | 183.400 | 305.400 | 0.60× | 1 / 0 |
| `forms_string_constants` | 180.200 | 555.600 | 246.300 | 541.800 | 0.45× | 1 / 0 |
| `forms_string_calls` | 303.300 | 1,421.100 | 387.600 | 1,411.200 | 0.27× | 5,001 / 0 |

**Preparation.** The seven original workloads each have their own image.
All eleven forms share one. `native_prepare` includes linking and code
generation. Body text excludes allocator and executable mapping overhead.

| Session | Original images, ms each | Body bytes each | Forms image, ms | Forms body bytes |
| --- | ---: | ---: | ---: | ---: |
| A | 83.90–90.14 | 155,023–166,839 | 40.61 | 68,181 |
| B | 82.80–88.36 | 154,333–165,917 | 40.77 | 67,880 |

In B the field form already lost 333.5 µs before compilation. Direct
saved 25.7 µs per call. Charge the incremental compile cost to that
body when estimating break-even on the shared image.

Windows 10 x64 build 19045, i7-10700F, 16 logical CPUs, 64 GiB,
Rust/Cargo 1.100.1, Cranelift 0.137.1, workspace Release opt-level 3,
default parallelism, `source,jit,stdlib,aot-build`, vendored PUC Lua
5.4.9, normal GC, automatic cancellation off. Reused A after a cold
3m 34s build. B used a warm Cargo cache (62.937 s forms rebuild,
0.380 s original check). Only docs differed. Three fresh single-threaded
workers per suite, three warmups and eleven samples. Checksums passed.
The [J06 AOT comparison](performance-baseline.md#j06-compact-interpreter-jit-and-windows-aot)
used a different host.

```powershell
$env:PYTHONIOENCODING = "utf-8"
uv run python scripts/bench.py run matched --group forms --runs 3
uv run python scripts/bench.py run matched --runs 3
```

### What the M1 Max experiments establish

The [OC10 measurements](performance-baseline.md#oc10-abstractions-and-native-projection)
report ns per benchmark unit on macOS ARM64. The table uses that study's
own before and after workers. Compare rows within each workload.

| Workload | Earlier JIT | Integrated JIT | Integrated VM |
| --- | ---: | ---: | ---: |
| `step_call` | 104.58 | 1.40 | 13.32 |
| `step_forward` | 416.55 | 1.42 | 13.23 |
| `forms_concrete_generic` | 105.62 | 4.62 | 21.80 |
| `forms_direct` | 4.61 | 4.61 | 11.93 |
| `forms_helper` | 107.20 | 109.39 | 32.02 |
| `field_getter` | 160.93 | 160.67 | 17.72 |
| `array_i32_rw` | 55.45 | 54.91 | 10.12 |
| `call_one_arg_ref` | 135.16 | 133.84 | 15.40 |

[IE18](compiler-mir-modernization-plan.md#ie18-native-lowering-controls)
isolated a fixed direct call at 4.44 ns with a stack packet, 1.56 ns
with `Fast` scalar arguments and status, 0.77 ns with expansion. It
omitted dynamic admission, updates and full fault recovery.
[OC10's 1.1098× Lua](performance-baseline.md#oc10-integrated-comparison)
and [1.0447× paired gain](performance-baseline.md#oc10-independent-pairing)
refer only to the interpreter.

### How much headroom is there?

The 2026-12-09 pilot used Zulu OpenJDK 21.0.11+10 on Windows and PUC
Lua 5.4.8 on WSL2. Each route calibrated its own batch to about 400 ms and
reported the median of five samples. Across eight kernels the geometric
mean speedup of Java default over `-Xint` was 23.42×.
Arithmetic 28.13×, `fib(24)` 14.79×, random reads 21.40× and dispatch
11.28× illustrate the effect of a whole JVM policy. Masked 64-bit math,
a prebuilt million-element array and boxed map keys differ from Kagari's
checked sum, [Vec workload](../benchmarks/suites/matched/arrays.kgr) and
Lua's positive integer keys. Java's 1.93× lead over Lua and 18.46×
lead over `-Xint` on maps measure different comparisons. The short-lived
field control at 0.235 ns can involve [HotSpot escape analysis](https://docs.oracle.com/en/java/javase/21/vm/java-hotspot-virtual-machine-performance-enhancements.html).
Require physical counts and escaping controls before attributing a gain.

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

### Measurement and release criteria

Use the [native regressions](../crates/kagari/tests/compact_jit.rs) for
[self-tail calls](../crates/kagari/tests/compact_jit/scalar_calls.rs),
[reference handoff](../crates/kagari/tests/compact_jit/reference_calls.rs)
and [reentry](../crates/kagari/tests/compact_jit/effect_calls.rs).
Retain separate source-free, cancellation and platform coverage.
[OC10 attribution](runtime-architecture-review.md#16-shared-optimization-and-physical-work)
motivated the original study. Compare positive warm savings against
incremental setup. Report mixed frames, physical native entries, guards,
substitutions and Runtime transitions separately. Local focused checks
leave full workspace and cross-platform matrices to CI. A Mac JIT timing
cannot establish Windows DLL or AOT acceptance.

## JV00 Controls and attribution

The JV00–JV07 study used the [official AWFY protocol](../benchmarks/suites/awfy/README.md#official-size-comparison)
at baseline and integration, plus adjacent paired screens. Matched
screens used frozen inputs, ABBA or balanced rotations in sequential
fresh processes, three warmups and eleven samples unless specified.
Full-size screens used one warmup and two samples per process. Keep
[regression comparisons](../benchmarks/README.md#beforeafter-workflow)
separate from attribution screens. Do not multiply ratios across screens.
No concurrent measurement, build or profiling. Observer probes force
canonical calls. Use an independent instrumented worker to count
unobserved first and warm work.

### JV00 Execution path and experiments

For `counter.value = (counter.value * 3 + 7) % 251` the original
[effect emitter](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs)
needed a 40 B packet with six CLIF stores for **each** field access.
[Runtime](../crates/kagari-runtime/src/vm/jit/effect.rs) recovered the
frame, cloned the lease, staged the scalars and dispatched by PC. The
[interpreter](architecture/runtime/scalar-execution.md) already had a
prepared bank-local index. A getter also admitted a real child frame.
Overflow must leave the old value intact. A later trap must preserve a
completed write. Measure transitions and fault recovery separately.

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

```sh
cargo build --release --locked -p kagari-bench --bin kagari-bench
uv run python scripts/bench.py run matched --group forms --runs 3
uv run python scripts/bench.py run matched --runs 3
uv run python scripts/bench.py run micro --runs 3
uv run python scripts/bench.py run awfy --full --engines vm,lua,jit,java-int,java-jit
```

All 64 matched cases checked. Selected ns per size unit, median of
three process medians with JIT range. Observed JIT / interpreted entries.

| Case | VM | JIT | JIT range | Observed entries |
|---|---:|---:|---:|---:|
| array_i32_rw | 10.116 | 54.853 | 54.741–55.223 | 2 / 0 |
| closure_stateless | 24.880 | 150.785 | 147.015–151.893 | 50005 / 0 |
| field_direct | 4.157 | 26.393 | 26.200–26.422 | 2 / 0 |
| field_getter | 17.807 | 160.550 | 160.414–163.517 | 50005 / 0 |
| field_methods | 32.021 | 288.537 | 288.464–290.936 | 100008 / 0 |
| forms_concrete_generic | 21.842 | 4.633 | 4.633–4.650 | 5001 / 0 |
| forms_direct | 11.967 | 4.617 | 4.617–4.625 | 1 / 0 |
| forms_field | 13.442 | 56.508 | 56.375–56.733 | 1 / 0 |
| forms_helper | 32.083 | 110.975 | 109.558–112.008 | 5001 / 0 |
| forms_host_callback | 20.683 | 46.833 | 46.783–46.933 | 1 / 0 |
| forms_interface | 52.467 | 131.175 | 131.133–135.042 | 5001 / 0 |
| forms_native | 20.675 | 46.817 | 46.775–46.867 | 1 / 0 |
| option_branch | 8.883 | 0.936 | 0.936–0.938 | 2 / 0 |
| option_chain | 86.182 | 351.773 | 351.670–359.213 | 100008 / 0 |
| step_call | 13.232 | 1.401 | 1.400–1.402 | 50005 / 0 |
| vec_each | 228.382 | 1141.924 | 1139.207–1144.102 | 243755 / 0 |
| vec_index | 73.236 | 414.982 | 414.679–416.996 | 100005 / 0 |

Direct and generic differed by 0.35%. Helper cost about 24× direct,
a one-frame field about 12×. Maps had 22,073 JIT and 4,000 VM entries.

Full AWFY took 1,131.77 s including 1.16 s setup, 14 verified cache
hits. Workload digest `bda1be1a72b3ba726fadd950063bd516e31feda136dcc74489bde3b9dd47c8e9`.
Artifact digest uses sorted UTF-8 `name SPACE artifact_sha256 LF`.
Zulu OpenJDK 17.0.7+7 with `-Xss16m`, defaults or `-Xint`. Two rounds,
fresh process per engine and case with two warmups and three verified
single invocations. Times in ms, median of process medians and JIT
range. Pair round ratios before taking the median. Separate actor for
the observed probe. JVM defaults here do not establish C2 convergence.

| Workload | VM | JIT | Lua | Java -Xint | Java default | VM/JIT | JIT/Java | JIT range | Probe JIT / VM |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| sieve | 318.094 | 1362.682 | 505.914 | 474.434 | 29.078 | 0.233 | 46.87 | 1360.148–1365.217 | 9002 / 0 |
| mandelbrot | 186.416 | 39.547 | 181.378 | 298.375 | 38.150 | 4.715 | 1.04 | 39.013–40.080 | 4 / 0 |
| nbody | 369.078 | 2820.284 | 390.811 | 1219.256 | 15.157 | 0.131 | 186.12 | 2813.426–2827.142 | 250017 / 0 |
| queens | 491.708 | 3078.727 | 472.868 | 394.071 | 11.398 | 0.160 | 270.21 | 3071.323–3086.132 | 12082002 / 0 |
| permute | 609.000 | 4392.862 | 627.796 | 513.510 | 17.401 | 0.139 | 252.45 | 4389.563–4396.160 | 18740002 / 0 |
| list | 560.107 | 6240.035 | 556.958 | 1083.004 | 17.214 | 0.090 | 362.49 | 6216.787–6263.284 | 8511002 / 0 |
| towers | 920.148 | 6069.669 | 677.732 | 919.662 | 17.359 | 0.152 | 349.66 | 5956.295–6183.043 | 19668602 / 0 |
| bounce | 522.867 | 3639.923 | 615.845 | 417.836 | 11.227 | 0.144 | 324.22 | 3623.606–3656.239 | 10393502 / 0 |
| storage | 961.731 | 3406.638 | 1360.571 | 1303.753 | 81.691 | 0.282 | 41.70 | 3402.177–3411.099 | 9560002 / 0 |
| json | 619.897 | 2670.938 | 597.635 | 2416.520 | 56.279 | 0.232 | 47.46 | 2669.136–2672.741 | 6895004 / 0 |
| richards | 1658.184 | 9557.574 | 2571.392 | 2589.192 | 73.013 | 0.173 | 130.90 | 9537.300–9577.847 | 24074702 / 0 |
| deltablue | 435.545 | 2213.125 | 357.655 | 386.771 | 16.766 | 0.197 | 132.31 | 2208.529–2217.721 | 7694240 / 56 |
| cd | 1198.744 | 6251.638 | 1229.300 | 971.050 | 61.031 | 0.192 | 102.44 | 6239.787–6263.489 | 26428626 / 0 |
| havlak | 1780.358 | 8115.763 | 2339.927 | 1738.073 | 47.616 | 0.219 | 172.74 | 8050.091–8181.435 | 28797038 / 0 |

VM 1.0886× Lua overall, micro 1.0790× and macro 1.1060×.
Java default 24.5907× Lua, `-Xint` 0.8260×. Only Mandelbrot beat the
VM on JIT. Both DeltaBlue probes included 56 interpreted frames.
There is no pure JIT aggregate for this revision.

### JV00 What actually runs

Use a separate unobserved Release worker with generated hit/miss
counters on the invocation context and Runtime counters by opcode.
Preflight canonically on another actor, run twice on a fresh actor,
reset between calls, check the Rust oracle and compare deltas to
`Runtime::jit_entries()`. Growth counts slow reservations. Resets
can have length zero.

| Unobserved case | First → warm JIT entries | Warm work in addition to the entry itself |
|---|---:|---|
| `forms_direct` | 1 → 1 | No callback |
| `forms_helper` | 5,001 → 5,001 | 5,000 snapshot calls and 5,000 copied scalars |
| `forms_concrete_generic` | 5,001 → 1 | 5,000 hits and no snapshot. First invocation had 5,000 misses and 10,000 copied scalars |
| `forms_field` | 1 → 1 | 5,000 field reads, 5,000 writes, one outgoing scalar and one constructor |
| `forms_interface` | 5,001 → 5,001 | One construction, 5,000 scalar stages and 5,000 banked interface calls |
| `forms_capture_cell` | 5,001 → 5,001 | 5,000 closure calls, 10,000 cell reads and 5,000 cell writes |
| `calls` | 10,002 → 10,002 | 10,001 snapshot calls, 10,001 copied scalars and 20,002 suffix resets |
| `step_call` | 50,005 → 2 | 50,003 hits after 50,003 first-invocation misses |
| `field_getter` | 50,005 → 50,005 | 50,003 receiver moves, banked calls, field writes and field reads each |
| `option_chain` | 100,008 → 100,008 | 100,006 banked calls, 150,010 scalar stages, 75,005 enum constructions, 100,006 tests and 50,004 projections |
| `closure_stateless` | 50,005 → 50,005 | 50,003 staged scalars and closure calls, one closure construction |
| `array_i32_rw` | 2 → 2 | One repeat, 50,006 reads including the checksum, 50,003 writes and 150,014 effect scalar inputs |
| `vec_index` | 100,005 → 100,005 | 150,021 banked calls, 50,018 Native calls and 100,000 reads each of scalar and reference fields |

Each micro entry includes a `main` wrapper. Capacity growth on the
first call left the invoking frame's admission snapshot unchanged.
Generic missed for one whole invocation and hit throughout the next.
Both `native` and `host_callback` used the same `native_step` adapter,
with 5,000 Native snapshot calls. Only the Lua controls differ. Use the
[actual Host loan](#jv07-ordinary-provider-handoff) for Host behavior.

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
Same host and JDK as above, default JVM and `-Xint` in that order three
times, fresh sequential JVMs, one workload thread, normal GC and default
compiler thread policy. Compile with `javac -encoding UTF-8 -Xlint:all -Werror`.
All 28 sizes and expected results matched the three original Rust worker
runs. All 1,848 measured batches passed. Compare medians of process medians
in µs per invocation. Ranges are JVM default process medians. These sessions
were separate from the baseline Kagari processes. Use live alternating
pairs for acceptance.

| Workload | VM | JIT | Java default | Range | Java -Xint |
|---|---:|---:|---:|---:|---:|
| arithmetic | 356.458 | 78.000 | 38.601 | 38.588–39.838 | 2255.581 |
| branches | 865.666 | 247.458 | 249.036 | 247.889–254.413 | 3215.880 |
| calls | 333.833 | 1120.875 | 21.596 | 21.589–21.626 | 1096.862 |
| fibonacci | 614.625 | 2358.583 | 18.491 | 18.480–18.779 | 1106.066 |
| forms_direct | 59.833 | 23.084 | 26.451 | 26.451–26.454 | 466.070 |
| forms_helper | 160.416 | 554.875 | 26.440 | 26.430–26.444 | 540.471 |
| forms_interface | 262.334 | 655.875 | 26.463 | 26.442–26.586 | 569.534 |
| forms_field | 67.208 | 282.542 | 26.470 | 26.467–26.504 | 478.973 |

JVM diagnostics saw hot inlining of `mix`, `step`, `Concrete.step`
and bounded recursive `fib`. Four Java recurrence forms agreed within
0.2%. Packed array cost 25.120 µs (25.097–25.153) against 2,742.792 µs
for JV00 JIT.

### JV00 Attribution and failure controls

In fresh AECD DCEA processes under the same JV00 matched protocol,
A cloned the lease, E borrowed the already pinned lease for effects,
C for calls and D for both. Same ABI, packets and checks.

| ns per operation | A | E | C | D |
|---|---:|---:|---:|---:|
| Helper | 110.300 | 110.408 | 109.779 | 110.508 |
| Field | 58.192 | 55.987 | 57.067 | 55.196 |
| Getter | 162.669 | 158.588 | 163.688 | 159.249 |
| Array update | 55.528 | 53.843 | 58.279 | 54.175 |
| Option | 353.783 | 348.655 | 358.465 | 351.408 |
| Stateless closure | 150.577 | 152.687 | 148.758 | 148.044 |

Effect borrowing saved 3.8% on field and 3.0% on packed updates.
Helper ranges A 109.750–110.850 vs C 109.517–110.042 overlapped.
Reject a separate lifetime mechanism. Reuse pinned metadata as part
of removing callbacks.

Checked Rust kernels used a black-box runtime size and result,
non-inlined wrappers, a 5 ms batch, three warmups and eleven samples in
three fresh Release processes. They omit the actor, quotas, reentry and
fault recovery. Scalar and local counter shared one eleven-instruction
body (4.396/4.384 ns per update). Getter and stateless callback loops
disappeared entirely. Option cost 0.621 ns per item and fixed 256-element
packed update 0.311 ns.

For recovery, link the same stripped artifact into ordinary and eager
engines. Call typed `(i32) -> i32` exports with 2, and 4 for the failing
four-element array or the indicated overflow input. Use three fresh
processes, reverse engine order in the second, three warmups and eleven
samples. Retain each result in preallocated storage for checking outside
the clock. Batch 4,096 successes or 256 faults. Verify function identity,
word PC, fault class and message across engines, then retry successfully
on the same actor. Times are ns per invocation. First is a single call
per fresh actor after linking, with coarse timer resolution. The failing
path can finish earlier than a successful invocation.

| Operation | First JIT | Warm VM / JIT | Fault VM / JIT | Observed fault site |
|---|---:|---:|---:|---|
| Read `Counter(x).get()`, add one | 833 | 109.90 / 290.76 | 134.77 / 316.89 | MAX, getter caller word 6 |
| Even input produces `Some(x+2)`, add one | 584 | 125.47 / 299.03 | 118.32 / 204.59 | MAX−1, producer word 5 |
| Invoke stateless increment | 708 | 133.81 / 308.01 | 165.20 / 288.57 | MAX, generated body word 0 |
| Call `step(x)` | 458 | 93.47 / 209.88 | 100.91 / 189.45 | MAX, step word 0 |
| Update local field with recurrence | 458 | 102.38 / 200.89 | 118.65 / 199.38 | MAX, field word 5 |
| Increment index x of [11,22,33,44] | 584 | 104.32 / 278.90 | 135.25 / 240.89 | 4, bounds fault word 10 |
| Destructure `(x,x+1)`, sum | 250 | 69.12 / 93.50 | 88.05 / 95.22 | MAX, tuple word 0 |
| Discard `x*3` before `(x+7)%251` | 417 | 93.13 / 209.81 | 100.75 / 188.64 | MAX, discarded product word 0 |

### JV00 Whole-program execution evidence

The following counts come from second unobserved invocations of the
full frozen artifacts, outside timing. Moves count outgoing reference
and scalar stages. Reads and writes here count struct fields only.

| Case | JIT / VM | Moves ref / scalar | Reads ref / scalar | Writes ref / scalar |
|---|---:|---:|---:|---:|
| NBody | 250017 / 0 | 7000030 / 2750085 | 11750036 / 42500120 | 0 / 18750003 |
| List | 8511002 / 0 | 29671500 / 99001 | 57339000 / 4230000 | 0 / 4215000 |
| Richards | 24074702 / 0 | 62869600 / 1008000 | 33104500 / 55662200 | 14182500 / 21483700 |
| DeltaBlue | 7694196 / 56 | 14091734 / 4190585 | 10333912 / 7225340 | 372436 / 2364178 |
| CD | 26428624 / 0 | 40914098 / 26038079 | 17112485 / 32182576 | 1361830 / 1485041 |
| Havlak | 28797038 / 0 | 70313258 / 34617749 | 27376965 / 33529333 | 440934 / 3160633 |

DeltaBlue's 56 interpreted entries comprised 40 `RangeBound` operations
in four methods plus 16 calls to `incremental_remove`, `change`,
`sort_by_strength`, `chain_test` and `projection_test` using `MakeRange`.

Use `uv run python scripts/bench.py run stdlib --group collections`
in three processes, the middle with `-- --reverse`. Median µs per
1,000-item invocation, VM and requested JIT respectively, were
352.125 / 2192.667 for reserved Vec, 2247.791 / 6984.000 for full
HashMap and 459.375 / 1490.583 for lookup. Both map cases were mixed.
Two additional controls insert 1,000 distinct keys `17*i+1` into a
HashSet then sum `i%97` for hits, or append `i%97` to a VecDeque then
sum popped front values. Both verify 46,995. HashSet took 1274.166 /
3919.958 µs (12,072 JIT and 2,000 VM entries). Deque took 364.875 /
2219.500 µs (8,028 JIT and no VM entries). Java HashSet and ArrayDeque
using boxed integers and the matched timing protocol took 10.580 and
4.332 µs in separate runs.

### JV00 Preparation and replacement

Use a release SDK driver, one actor and one synchronous publisher.
Build a 16-way caller fan-out with 64 unused bodies, edit a hot leaf,
a cold function and a generic five times each, keeping the original
closure and Future. Measure preparation, publication and adoption
separately. Check old callable selection and current inner calls.
On leaf edits the median VM link took 8.686 ms, eager link 28.564 ms
including 19.757 ms native preparation. Cold and generic edits still
spent 19.750 and 19.771 ms preparing code. Of 198 bodies, 196 had
native entries with 61,404 text bytes. Publication took about 224 µs,
the adopting ping 27 µs and the steady ping 167 ns. The 4,096-step
run took 6 µs against 56.125 µs interpreted. At that difference it
takes about 395 runs to amortize native preparation alone. A separate
36-edit allocator run in interpreter mode ended at 15,086,651 live
bytes against 15,085,947 initially. This excludes executable mappings.

Repeat generated scale cases twice in fresh release processes with a
counting allocator and per-phase clocks. The second diagnostic pass
on the original engine gave these times in ms, including instrumentation.
Linear repeats checked arithmetic, branch repeats conditional updates,
chain varies call depth, wide varies sibling calls. Keep the order fixed
as the first tiny input also initializes the frontend.

| Family | Front | Admission | MIR | Emit | Verify | Link | Native | Text B |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Linear 128 | 13.04 | .017 | 2.71 | .16 | .11 | .05 | 1.35 | 3764 |
| Linear 512 | 13.90 | .040 | 7.88 | .46 | .23 | .06 | 7.25 | 14508 |
| Branch 128 | 14.20 | .036 | 7.23 | .64 | .27 | .07 | 3.84 | 8896 |
| Branch 512 | 21.86 | .117 | 26.19 | 2.10 | .76 | .14 | 25.69 | 35008 |
| Chain 256 | 24.95 | .138 | 23.07 | 3.20 | 2.71 | .78 | 11.20 | 33264 |
| Wide 256 | 16.95 | .135 | 22.92 | 3.17 | 2.67 | .77 | 16.08 | 52492 |
| Generic 48 | 21.21 | .074 | 9.94 | 1.36 | 1.15 | .41 | 6.81 | 19904 |

Branch 512 (2,312 words) took 25,270 native preparation allocations,
25.74 MB cumulative with 24.91 MB process live peak in that phase.
Increasing branch count fourfold cost 6.7× as much native preparation.

## JV01 Ordered scalar substitution

The original [OC03–OC09 proofs](compiler-mir-modernization-plan.md#oc03oc04-current-image-substitution)
lost the intermediate in `step(x) = (x * 3 + 7) % 251`. Use the same
[numeric decoder](../crates/kagari-bytecode/src/word/numeric.rs)
for [ordered summaries](../crates/kagari-bytecode/src/verify/inline.rs)
and projection. Record each operation once in order. A product with
two users executes once. A discarded product must still trap before
the remainder. A precommit miss enters the original call with the
evaluated arguments. It recovers the actual callee PC and stack.

Initial limits were four sweeps, 16 instructions, 16 scalar lanes, eight
flattened steps, eight stages and 128 units per caller. The proof was
40 B on this ARM64 target, with immutable storage for multiple steps.
JV00 ABCCBA, two processes per configuration on the same micro products
and source forms, ns per iteration.

| Case | Original JIT | Candidate | Canonical | VM before / after |
|---|---:|---:|---:|---:|
| Direct | 4.600 | 4.600 | 4.600 | 11.95 / 11.93 |
| Helper | 109.088 | 4.713 | 108.775 | 32.86 / 27.48 |
| Concrete generic | 4.621 | 4.617 | 106.883 | 21.74 / 22.37 |
| Calls | 110.717 | 3.490 | 111.260 | 33.14 / 29.56 |
| One add | 1.412 | 1.323 | 107.262 | 13.26 / 13.76 |

Reject interpreting a sequence for one VM add (13.58 → 18.63 ns) and
embedding one step alone (16.05 ns). Link the common i32 action once.
Warm helper JIT 4.708–4.717 ns. The first invocation missed 5,000 times.
The next hit 5,000 with one native entry and zero snapshots. One cold
`blr` remained. Helper text 260 → 396 B, forms text 57,788 → 57,920 B
and one instrumented preparation 22.37 → 22.98 ms. Tree 16 grew
3,844 → 4,372 B. Exercise a discarded-only overflow, nested observed
calls and exact actor recovery.

## JV02 Rooted transfers and compact tails

Verified [declaration-order layouts](../crates/kagari-bytecode/src/verify/layout.rs)
serve relocation and both native producers. The projection borrows
the seal before linking consumes it. Fields used an 8 B bank/ordinal pair
instead of 16 B on ARM64. [Exec](../crates/kagari-exec/src/heap.rs)
describes header and element geometry. Runtime asserts the representation.

Compare HotSpot 17.0.7+7 C2 [array addressing](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/parse2.cpp)
and [field access](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/parse3.cpp).
C2 builds typed addresses after resolution and checks, then issues
decorated heap accesses through its barrier machinery. Kagari has no
moving or concurrent collector, compressed references, or JVM exception
reexecution. The reference bank already contains every root. Read the
current frame bases through the `repr(C)` prefix of the activation. Only
use the addresses between callbacks. After a successful callback, even
a cold static initializer or nested Host call, renew both bases inside
the panic boundary. Caller and child overlap only per existing verified
windows. Faults and panic never resume generated accesses. No extra
root stack or Rust unsafe block is needed.

Generated code checked tags, counts, mutability, bank and ordinal before field
access. Packed elements kept full-width unsigned bounds, including
Unit, signed extension and float bits. The sealed store source could
exclude Host proxies and transparent tuples. This permission applied
only to storage. Preserve ordinary traversal for unproven carriers
and separate parking and external escape checks. Revisit on barrier
or representation changes.

Adjacent JV00 ABBA pairs on frozen micro KBC, ns per iteration.

| Change | Probe | Before | After |
|---|---|---:|---:|
| Direct mixed staging and root moves | Five reference arguments | 195.46 | 126.03 |
| Same | i32 array still using helpers | 54.94 | 57.97 |
| Compact fields | Read | 27.27 | 1.46 |
| Same | Read, recurrence and store | 60.68 | 6.75 |
| Same | Getter | 151.23 | 97.11 |
| Packed elements | i32 read and write | 57.19 | 3.08 |
| Same | Index | 29.26 | 2.00 |
| Same | Ref read with Runtime store | 56.99 | 30.08 |
| Conditional store without Host | Ref read and write | 30.15 | 3.19 |
| Same | In Host context | 33.72 | 35.26 |
| Replace dynamic flag with exact carrier proof | Ordinary / Host | 3.35 / 36.42 | 2.95 / 2.95 |

The dynamic Host flag missed ordinary stores in Host execution.
The static proof also reduced text 124,252 → 123,352 B. Field preparation
rose 17.95 → 20.05 ms and text 42,096 → 48,208 B. Packed access added
2,892 B and 1.90 ms. The warmed field loop retained only an allocation effect, down from
10,002 effects. The array retained one repeat effect after removing
50,006 reads and 50,003 stores. A bridge test swaps both bank pointers
and checks continuation writes only through the renewed windows.

### JV02 Enums and remaining effects

[Enum lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/enumeration.rs)
uses the checked application to distinguish immediate, direct and boxed
carriers. Signed MIN and unsigned MAX both recover through a 33-bit
field at bit 31. Check payload presence, variant count and ordinal.
Protect a nonallocating result before clearing outgoing roots.
The original cleanup bound was eight references.

With fixed fields and arrays, paired checked results in ns per iteration
(ABBA release protocol) were 159.90 to 96.22 for matching an existing
box, 209.64 to 147.41 for construct and match, 326.90 to 204.25 for
Option and 344.77 to 201.56 for Result. Data-suite text grew from
123,352 to 132,736 B. Option and Result each retained 100,008 native
entries including the driver and zero interpreted entries. The 75,005
constructors and 100,006 tests per invocation had no general callbacks
left. Surviving calls now dominate these chains.

`MakeRange`, `RangeBound` and hashing entered the effect projection.
DeltaBlue at size 12,000 then reached 7,694,252 native and zero
interpreted entries in the warm probe, with 20 range constructions
and 40 bound operations. Unsupported builtin formatting kept the
mixed-execution witness.

### JV02 Scoped effects and text

`effect(runtime, pc)` replaced packets and sentinel indices. Synchronize
only named scalars and reload the output from the renewed bank on
success. The self-tail restart also needed refreshed windows. A backend
probe checked a changed output pointer and exact negative-zero bits.
Data-suite text fell 142,284 → 113,604 B and preparation 54.28 → 47.52 ms,
field 6.74 ns, Cell 180.18 → 173.75 ns. Vec push/pop ranges overlapped.

[Module-local tables](../crates/kagari-runtime/src/code/constants.rs)
retained individual literal leases. Copying the cumulative pool into
each retained version would grow quadratically under repeated new
literals and live closures. Keep the cumulative pool with the active
installation for edges that outlive their code. First literal screen
55.23 → 44.62 ns, string calls 150.13 → 136.72. The combined pair used
the final ownership model.

Scalar Cell access lowered directly. Reference writes still needed
a parking check. Strings first compare identity and length. Distinct
equal-length inputs used a noncollecting byte leaf for one batch up to
4,096 B and Runtime for larger comparisons requiring polls. Identity and
unequal-length controls 22.92/22.94 → 2.79/2.80 ns, same-length
equal/unequal bytes 30.71/32.19 → 5.76/5.60. Cell recurrence
198.51 → 132.31 ns. Final field and i32 array bodies used 564/1,116 B
with 64 B frames and 15 static SP references each. Distinguish stack
mentions from spills.

### JV03 · Managed arguments and proven receivers

[Counter methods](../benchmarks/suites/matched/micro_ops/abstraction.kgr)
could cost more to enter than to execute. Compare
[HotSpot 17.0.7+7 virtual calls](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/doCall.cpp).
Kagari used product-local receiver origins and an exact interface view
or constructor, without speculative invalidation. A parent view can
reuse a slot with another meaning. Capture contents remain live.

[Projection](../crates/kagari-bytecode/src/native/jit/substitute.rs)
retained the callee's access rights and the original evaluated inputs.
Defer up to eight user slots only for a complete same-block suffix
with distinct destinations. [Lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/substitute.rs)
could forward an adjacent scalar read through a proven store on the
same receiver local and layout. A component-wise maximum admission
check hoisted work out of the loop but could make a small site miss
due to another site's demand. Insufficient credit selects the original
call. A prior write stays visible even if the call traps.

JV00 ABBA, adjacent pairs in ns per iteration.

| Pair | Kernel | Before | After |
| --- | --- | ---: | ---: |
| Use verified bank inputs | Fixed interface | 123.625 | 6.683 |
| Same | Five ref arguments | 95.982 | 2.690 |
| Same | Stateless closure | 151.414 | 2.398 |
| Same | Read-only closure | 156.391 | 2.355 |
| Same | Store then getter | 92.857 | 2.966 |
| Delay staging | Fixed interface | 6.808 | 5.075 |
| Terminal store | Setter then getter | 94.698 | 3.575 |
| Forward prior write | Setter then getter | 3.590 | 2.913 |
| Same | Store then getter | 2.805 | 2.176 |
| Hoist admission | Setter then getter | 2.910 | 1.681 |
| Same | Stateless closure | 1.330 | .957 |
| Same | Fixed interface | 5.075 | 4.883 |

Warm fixed interface went from 5,001 native entries and 5,000 misses
in the first invocation to one entry and 5,000 hits. Text 296 → 436 B
at an 80 B frame. Both methods dropped from 100,008 entries to two with
100,006 substitutions. Polymorphic dispatch still entered Runtime
50,003 times. Last pair 51.12 → 50.91 ms preparation and
122,924 → 123,408 B across different runs. Independent checks used a
live scalar receiver, changing captures and a cross-module private
setter. Denied admission left 17 unchanged. A later division trap
preserved the committed −21.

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

**Isolate the transitions.** Disable all call substitutions on both sides.
Use the JV00 matched protocol, fresh workers, ABBA, ns/iteration.
Bypassing the interpreter drive on an already selected native target
reduced step from 112.06 to 105.95 and Option from 204.12 to 192.01.
Borrowing the active lease and reusing selection lowered step from
102.57 to 98.87 in the next pair. A Rust entry bridge, generated call
to the selected function pointer with shared context and Rust return
bridge reduced step from 94.50 to 63.44 and Option from 178.39 to
143.32. Native imports paid extra classification (48.26 to 57.05).
Discard these prototypes. Resolving, committing and unwinding even two
small Rust transitions for each operation still dominates trivial code.

Compile a private variant for each referenced one-block scalar leaf
using the same numeric lowering and checked status, with a single
verified terminal. Retain admission, parent continuation, actual entry
accounting and fault identity. The fallible call uses the original
path only on failed preflight. All six modes used one release worker,
in ABCDEFFEDCBA order. Reverse case order in the second half. The
last two columns also defer staging to the cold branch.

| ns | Runtime | Native packet | Fast packet | Reload registers | SSA registers | Fast SSA |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Step | 113.902 | 4.347 | 4.346 | 4.453 | 2.342 | 2.332 |
| Helper recurrence | 120.075 | 8.817 | 8.817 | 8.829 | 6.821 | 6.821 |
| One scalar | 112.280 | 2.172 | 2.187 | 2.118 | 2.088 | 2.071 |
| Five scalars | 114.740 | 2.408 | 2.454 | 2.548 | 2.158 | 2.137 |
| Calls | 119.590 | 4.285 | 4.273 | 4.354 | 4.283 | 4.331 |

`Fast` SSA and ordinary SSA gave the same sizes and overlapping step
ranges of 2.320–2.364 and 2.330–2.333 ns. Five-scalar callee text fell
28 → 24 B, caller grew 440 → 452 B at 144 B stack. Reject private leaf
copies for bodies already cheaper to expand. This ARM64 screen cannot
select a Windows ABI. Later private entries serve surviving calls.

Initial shadow calls took enum match 105.765 → 5.776 ns. Adding an
immediate constructor's verified temporary took Option 208.06 → 114.05
and Result 209.20 → 115.59. The warm Option path still had 50,003
ordinary calls alongside 50,003 direct calls. In full-size ABBA,
single-return targets improved Queens 1,341.80 → 271.82 ms, Permute
1,969.78 → 1,054.51 and Richards 3,326.38 → 2,959.27. List regressed
1,139.13 → 1,182.08, Towers flat. With up to four terminal origins and
publication before effects, Towers 2,221.36 → 1,250.65 and List
1,180.74 → 726.77. Storage stayed near 1,930 ms.

Chaining then used one 32 B link per suspended ARM64 parent plus bounded
child storage. Publication reversed the links and installed frames
without allocation. This historical representation was superseded by
[JV24](#jv24-place-direct-children-in-admitted-scratch) and
[JV42](#jv42-reuse-a-pending-scalar-stage). First bounds were 16 blocks,
64 operations, four exits, 16 words per bank and eight outgoing roots.
Keep the 128-unit caller budget and checked slow edges. Test both bank
ends before charging the displacement. With two 128 KiB stack margins,
the largest full native frame provided conservative machine credit.

Four independent counters took Option 114.15 → 14.02 ns and Vec
iteration 453.84 → 164.20, but enum match rose 5.84 → 7.23 and module
text 121,612 → 191,284 B. Packing four lanes took preparation 70.34 →
66.36 ms, text 191,284 → 178,540 B and enum match 7.14 → 6.08 ns.
Each 16-bit lane encodes 15 bits of available credit with a high bit.
Demands fit 15 bits. Subtract without cross-lane borrow, test all four
high bits and round availability down. Larger demands keep Runtime.

| Full-size screen, ms | Single child | Chained | Chained process range |
| --- | ---: | ---: | ---: |
| Towers | 1254.99 | 264.59 | 264.54–264.64 |
| List | 733.52 | 256.48 | 256.37–256.60 |
| Permute | 1054.20 | 187.13 | 186.36–187.90 |
| Queens | 271.46 | 128.56 | 128.44–128.69 |
| Storage | 1940.21 | 1911.81 | 1909.62–1914.00 |

Adding scalar-stack input to the same mechanism reduced the full
`fib(20)` invocation from 2,509.15 to 119.56 µs (multiply the harness's
per-size-unit statistic by 20). The last comparison moved complete
argument-copy runs to the cold edge, including permutations. Median
Fibonacci fell from 120.33 to 115.40 µs, Towers from 246.10 to 208.75 ms,
List from 250.33 to 230.05 ms and Queens from 111.59 to 106.19 ms.
Option and Result took 11.44 and 11.61 ns. Vec indexing stayed near
111 ns vs VM 75. Most residual work needs installed Native analysis.

Second-invocation diagnostics showed zero publications for 100,007
Option or Result direct calls, one ingress plus 21,891 direct entries
for Fibonacci, 1,201 publications for 19,668,001 direct Towers calls
and 48,001 for 8,511,001 List calls. Vec indexing still caused 50,018
Native calls and 50,004 publications. A child success followed by a
parent trap must leave output untouched. Test the original parent PC,
machine credit, 512 KiB thread exhaustion, a collecting effect with the
last live dynamic string, reentry through Host and actor reuse.

### JV05 Substituting read-only branches

[Cranelift 0.137.1 inlining](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/inline.rs#L37-L96)
lets the client select callees. Compare
[Context::inline](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/context.rs#L203)
after ABI lowering with [region substitution](../crates/kagari-codegen-cranelift/src/jit/compact/lower/region.rs)
before lowering. Preserve depth and cumulative bank ends. A miss can
discard only private work, leaving preceding writes visible.

| Trial | Frozen controls | Decision |
|---|---|---|
| Legalized earlier definitions up to 900 B, 400 CLIF instructions per caller, no recursion, ABCDDCBA | Option ns `none` 11.708 → 11.063, `speed` 11.171 → 10.388. At `none`, prepare 66.2 → 78.0 ms, text 177,228 → 197,688 B, chain text/frame 812/224 → 1,472/304 B. At speed 98.5 ms, 196,436 B, chain 1,460/352 B. | Reject. Shadow, capacity and counter work survived. Substituted sites were still counted as direct calls, invalidating that physical-entry diagnostic. |
| Forward-only private region, complete sources, three levels, 24 units per candidate, 128 per caller. No poll, collection or commit. ABBA | Option 11.530 → 2.499 ns (2.491–2.507), Result 11.662 → 3.058, enum match 5.973 → 2.940. Prepare 65.51 → 65.73 ms, text 177,228 → 175,556 B, chain 596/80 B. Warm Option and Result 50,003 outer successes, zero misses, two entries vs 100,008. | Adopt. Both arms used immediates. Little AWFY change, Queens 103.53 → 106.34 ms (103.76–108.92), List 233.85 → 232.19, Towers 207.60 → 207.94, Storage 1,945.06 → 1,950.23, Richards 1,563.29 → 1,554.64. |
| Check constants after narrowing to script width, ABCDDCBA | At `none` direct text 240 → 180 B, helper 400 → 356, forms 54,960 → 54,392. Direct/helper/generic/field ns 4.62/4.58/4.58/6.78 → 4.53/4.76/4.41/6.69. Prepare 23.21 → 23.34 ms. Speed already removed redundant guards and took 5.27 ns direct. | Keep for size. Preserve zero and MIN/−1 faults. |

**Reload.** Extend JV00 with an interface, generic choice, callback
offset and lagging subscriber. Old lambda 11 → 12, new 102. Suspended
and queued Futures yielded 42, new 100. A lazy static initialized after
adoption stayed at 2. Initial, preceding and current executable owners
coexisted. Weak probes confirmed release at each last use.

One release SDK process, four cycles after bootstrap. Each edit rebuilt
205 bodies with 203 native and 60,488 B. Leaf change in ms 48.84 check,
1.50 admission, 45.53 MIR, 4.65 emit, 16.41 verify, 9.15 other link and
21.57 native. Leaf/cold/generic staging 148.00/147.43/147.43 ms, publish
234/238/238 µs including disposal, adoption premium 24.5/25.6/24.4 µs.
4,096 steps first 4.60/4.50/4.44 vs warm 4.13/4.10/4.13 µs. Final
observed 8,193 native only. A separate six-cycle probe retired a median
355,632 Rust heap bytes per lagging subscriber after excluding actor,
15,360,269 B live after edit 19. Three simultaneous owners added
181,464 B of text before rounding.

### JV05 Remaining call edges and terminal commits

| Mechanism | JV00 paired screen | Remaining work |
|---|---|---|
| Increase blocks 16 → 32, operations 64 → 128, outgoing roots 8 → 16, bank words 16 → 32. Four return origins. | Storage 1,973.63 → 1,321.31 ms (1,308.53–1,334.09). | 9,559,001 direct calls, 5,463,001 publications and 5,461,000 allocating array operations. |
| Load live captures before user arguments. Commit a Cell write only at an outer return, forward a final read of that field. | Mutable Cell 156.70 → 3.01 ns. Source recurrence 140.44 → 6.89 ns, VM 72.58. Prepare 23.60 → 23.91 ms and text 54,860 → 55,160 B. | 5,000 region hits, one entry, one Cell and one closure allocation. Vec for-each still 331 ns. |
| Reuse the interpreter's exact current signature proof with weak-key pruning. | Vec for-each 329.57 → 305.91 ns, Richards 1,574.34 → 1,364.76 ms, DeltaBlue 670.44 → 660.11 ms. | Richards still used 6,579,000 closure calls. |

### JV05 Installed scalar reads and the compilation handoff

For `values.read(i)` the seal proves a call signature. Only installation
can authenticate the actual provider and element representation. Project
before consuming the seal, specialize exact linked PCs, then compile
owned bodies. Retain all provider, result, width and access checks at
their owners. A guard miss retains the original PC, arguments and roots.
The mechanism superseded the SDK interface requiring the whole verified
program. AOT kept its separate canonical projection.

Two ABBA screens, ns per unit. With a spare-frame guard, index
111.13 → 14.26, get 168.61 → 22.30, iteration 154.95 → 50.82, each
301.54 → 201.59. Prepare 73.02 → 74.61 ms, text 198,864 → 203,980 B.
Separating provider eligibility from spare capacity took string constants
42.01 → 2.28 and direct Buffer read 43.00 → 2.18. Index and iteration
14.34 and 51.23. Buffer 75.32 ms, 203,572 B. Warm Buffer read and
Vec index retained nine Native calls vs 50,009 and 50,018. Publications
for index 50,004 → 4 and iteration 62,504 → 12,504. A rejecting callback
with zero credit distinguished successful reads from a provider miss or
index of 2^32 + 1. Only success retires outgoing roots.

### JV06 Tiered preparation and publication

**Policy experiments.** OpenJDK 17.0.7+7
[CompilationPolicy](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/compiler/compilationPolicy.cpp#L740-L860)
combines method counters, back edges, rates and queue pressure to route
work between C1 and C2. CoreCLR 10.0.0 uses
[call counting](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/vm/callcounting.cpp#L902-L925)
and [queues method versions](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/vm/tieredcompilation.cpp#L270-L306)
for future entry through runtime-managed code selection. V8 13.8.258.6
[queues jobs and finalizes results separately](https://github.com/v8/v8/blob/13.8.258.6/src/compiler-dispatcher/optimizing-compile-dispatcher.cc#L190-L211)
and [checks whether results are still useful](https://github.com/v8/v8/blob/13.8.258.6/src/compiler-dispatcher/optimizing-compile-dispatcher.cc#L293-L330).
Kagari has checked call edges, immutable activations, no speculative
types and just one native tier. Preserve the interpreter as Tier 0,
compile work useful on future calls, avoid patching shared method code.

The ABCDEEDCBA counter experiment compared disabled, local back-edge,
shared fresh/direct, saturated shared and outer-drive sampling. Array
i32 update 10.50/10.92/10.54/10.54/10.69 ns, Cell capture
62.08/62.72/61.59/61.95/62.11, arithmetic 12.23/11.05/12.31/12.48/10.88.
One actor cannot establish contention. No consistent reason to modify
the ARM64 loop. Sample fresh drives, including reentry. A single long
invocation cannot benefit from a later promotion.

JV06 used one shared countdown byte per projected body. Sample eight
entries for loops and 64 otherwise. Back off eight on a full queue of
eight weak jobs per engine, with one worker. A worker moves each claimed
projection once, preserving slot indices and holes. Limit batches to 128
bodies and 8,192 work units including switch entries. Each lease admits
up to 16 successful batches, text at 8 MiB and entry tables at 8 MiB.
These bounds exclude page rounding, compiler work, cold projections
and other live leases. A dense slot table per batch costs space even
with few installed bodies.

Cold native dispatch suppressed batched interpreter calls. Vec index
took 4.42 vs 3.70 ms VM, Cell 4.88 vs 3.05. Keep cold activations in
Tier 0. Latching only a ready flag admitted a race with later batches
between stack checks and entry. Freeze the worker generation on each
drive and preserve the cutoff through callbacks and old leases.
A worker compiles privately then upgrades the exact weak target,
validates owner, text and slots and publishes selectors and generation.
Optional failure keeps Tier 0 and one bounded diagnostic. Last lease
cancels active work. Last sender disconnects the queue.

Frozen JV00 micro products, VM/eager/tiered rotated and reversed
in four fresh processes each. Startup includes backend and link after
50–53 ms common verification. Complete invocation ms, first separately
from eleven steady calls. First native and break-even count invocations
of about 50,000 iterations. Estimate from actual elapsed time through
first native use and warm VM saving. Exclude teardown and concurrent
CPU cost. Tiered coverage may be mixed.

| Workload | Startup VM/eager/tier | First VM/eager/tier | Warm VM/eager/tier | Compile eager/tier | Tier bodies/bytes | First native | Break-even eager/tier |
|---|---|---|---|---|---|---:|---|
| Option | 7.25/67.68/7.68 | 4.47/5.72/4.45 | 4.438/.124/.124 | 59.99/.759 | 3/1116 | 9 | 16/9 |
| Packed array | 7.25/67.48/7.72 | .508/.175/.508 | .498/.155/.154 | 59.90/.618 | 1/1116 | 10 | 176/11 |
| Vec index | 7.47/74.11/7.93 | 3.68/6.06/3.70 | 3.680/.695/.695 | 66.20/1.676 | 6/4124 | 9 | 25/9 |
| Cell closure | 7.23/65.05/7.64 | 3.07/5.67/3.07 | 3.063/.147/.147 | 57.52/.588 | 2/912 | 9 | 22/9 |
| Buffer | 7.58/74.83/7.95 | 1.08/.126/1.08 | 1.072/.108/.104 | 66.85/.422 | 1/568 | 9 | 70/9 |
| Vec each | 7.58/74.24/7.92 | 11.83/10.94/11.85 | 11.819/10.096/10.247 | 66.29/3.024 | 11/8216 | 9 | 40/9 |

JV05 multi-version probe with five cycles plus bootstrap, instrumented
weak code owners. Tiered compiled one 296 B body per version after
first install, eager 203 and 63,252 B. Tiered vs eager compilation
0.247/22.18 ms, link 9.09/31.37 ms, publish 295/292 µs including
disposal, critical section about 83 ns near timer resolution. Adoption
and ping 5.29/20.17 µs, first loop 59/4.50 µs, warm 4.084/4.083.
Observed tiered one native plus 8,192 VM vs 8,193 native eager. All
17 owners per run retired at their lease boundaries. Median actual
module free 10.79/23.50 µs. A separate allocator saw 447,306 B retired
after excluding the lagging actor. Cold projections cost Rust heap
despite the text saving. Keep cross-version sharing conditional on
evidence and unchanged transitive edges. The source-free consumer
exercised actual promotion under both cancellation policies.

### JV07 Fixed allocations

Like [OpenJDK 17.0.7+7 MemAllocator](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/shared/memAllocator.cpp#L246-L344),
separate local reservation from refill and initialization. Kagari uses
swept pages with holes and physical quotas. Link the
[actual layouts](../crates/kagari-runtime/src/heap/storage.rs) for up
to twelve tail words. After a successful reservation initialize the
header and edges and publish the root before any callback, safepoint or
fallible operation. [JV10](#jv10-struct-provenance-and-post-publication-reservation)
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

### JV07 Eliminate a fresh receiver

An ordinary getter may change. Compare HotSpot 17.0.7+7
[escape proof](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/escape.cpp)
and [scalar replacement](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/macro.cpp).
Kagari has no general virtual-object reconstruction. Require one use
from verified effects on an unsplit path through the exact stage,
constructor, outgoing copy and getter. Reject hidden receivers,
reference fields, intermediate effects or extra aliases. On a miss
construct then invoke the original getter without replaying prior effects.

ABBA against the reservation leaf, 6.573 → 1.040 ns (1.037–1.042),
preallocated control 1.586 → 1.594, preparation 72.235 → 72.065 ms.
ARM64 loop text 496 → 368 B and stack 224 → 208 B. Warm 50,003 getter
hits with no allocation or collection vs cold 50,003 allocations and
three collections. A static filling the quota distinguished observer
materialization and multiple uses. Boxed enum and Vec iteration within 1%.

### JV07 Installed Buffer and square root operations

Diagnostic counts by relocated slot, target and caller found 2,500,010
square roots in NBody, reference Buffers in Havlak and DeltaBlue,
2,848,100 slices in JSON and 6,579,000 closure calls in Richards.
Reject conditional lease borrowing and selection sharing alone. NBody
245.78 → 245.81 ms, Richards 1,373.62 → 1,371.54, Havlak 2,230.17 →
2,196.50, JSON 998.70 → 998.28 and Native recurrence 49.65 → 49.61 ns.

An exact installed Buffer may return a live edge or commit Unit-returning
writes after validating element, storage, full index and Host
restrictions. A vacant element retains the original call. Protect the
result before cleanup. Full ABBA DeltaBlue 637.01 → 476.21 ms, Havlak
2,206.50 → 1,192.70, JSON 992.75 → 938.54 and CD 730.69 → 672.99.
Vec push/pop 446.46 → 404.68 ns vs VM 312.99. Warm Native calls
14,741,123 → 2,276,326 for Havlak and 2,580,961 → 108,443 for
DeltaBlue. Corresponding publications 13,861,838 → 5,377,217
and 1,873,161 → 829,191.

Only the linked sqrt adapter with scalar destination authorizes native
`sqrt` at its actual width. Retain f32 input validation and output
adaptation. See Cranelift 0.137.1's
[AArch64](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/aarch64/lower.isle#L566-L569)
and [x64](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/x64/lower.isle#L2765-L2768)
rules. NBody 245.29 → 97.02 ms (96.90–97.15), CD 673.65 → 665.34.
Final NBody had two `fsqrt` sites, 250,016 direct entries plus one
outer entry and no Native calls or materializations.

### JV07 Promote private loop fields in MIR

After copy folding, every access to `counter.value` named the original
constructor. Following [Rust 1.90 MIR SROA](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/sroa.rs),
classify escapes first. Require complete direct use counts, one fresh
admitted scalar field, a store and same-module ordinary function.
Exclude aliases, suspension and observed statement stops. The
[temporary homes](../crates/kagari-mir/src/passes/memory/constructors/private.rs)
reuse dominance placement with a shared soft quarter of remaining
work and existing hard budget, including rollback. Promote the whole
suffix or restore it. Partial placement left undeclared local effects
on an unreachable block and failed verification.

Fresh source ABBA gave 6.796 → 4.663 ns initially and 6.658 → 4.596
(4.575–4.617) after restrictions vs direct 4.679. VM 13.35 → 10.76 vs
direct 10.68. Frozen KBC cannot measure a source pass.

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

### JV07 Dynamic callbacks and linked targets

A function value can cross an arbitrary caller into `for_each`.
[Projection](../crates/kagari-bytecode/src/native/jit.rs) considered
the exact constructor first, then indexed synchronous generated bodies
by signature for up to eight user parameters. Each alternative counts
against the caller's 128-unit limit and tier budget. A noncollecting
lookup on the rooted receiver must confirm the live body before reading
captures. [Publication](architecture/runtime/calls.md#same-image-machine-calls)
revalidates the target. No miss installs code.

| ABBA decision | Evidence |
|---|---|
| Four-target groups | Vec for-each 170.145 → 53.717 ns. Text 219,584 → 219,908 B and preparation 79.475 → 80.172 ms. Iterator 30.3 ns. Richards 1,279.79 → 484.31 ms (481.66–486.97). 6,579,000 lookups replaced closure bridges, leaving one ingress, 24,074,701 linked entries and 1,021 publications. Havlak 1,155.22 → 994.94 ms. |
| Raise signature group to the caller's total of eight | DeltaBlue 442.90 → 442.21 ms at four left 1,812,211 iterator bridges, 1,440,160 to a three-instruction lambda. Eight gave 439.36 → 213.85 ms (213.75–213.96), Havlak 1,002.75 → 1,004.88. |
| Reject wider projection alone | 128 → 192 operations and four → eight returns changed JSON/CD/DeltaBlue 0.4/1.2/2.1%. Already projected 2,582,100 JSON reads and 1,094,472 CD tests. Neither missed warm capacity. |
| Remove separate backend block caps and check actual literal-table owner | Block caps alone gave CD 608.47 → 405.46 ms and JSON 864.26 → 864.77. Restricting to same-module calls gave JSON 853.42 → 634.54 and CD 609.26 → 405.08. Combined with eight targets vs old four and exclusions, JSON 871.56 → 629.07 (627.98–630.16), CD 615.29 → 409.02 (403.20–414.84), DeltaBlue 445.53 → 211.94 (210.13–213.74). |

A literal-free intermediate may still be running with its caller's
table. Verify the actual module index. Incompatible or missing targets
use the original bridge. [JV41](#jv41-select-expansions-before-declaring-machine-targets)
owns private declarations. Exercise changing captures, collection, a
trap after a write and retry, owner mismatch and a successful child
followed by a parent trap.

### JV07 Final independent review and tier limits

At permanent batch, text or table exhaustion, release remaining
projections and disable their counters. Otherwise the worker could
accept more roots and retain unusable input after installing its
sixteenth batch. Cache immutable entry and text counts once, two words
per reserved batch in tiered mode. A single oversized batch must leave
room for smaller requests. Verify the last accepted entry, a waiting root
and a later cold root independently.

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

### Full workloads

Run `uv run python scripts/bench.py run awfy --full --engines vm,lua,jit,java-int,java-jit`.
Fresh process per engine, workload and round. Two rounds, two warmups,
three samples per process, one verified invocation per sample. The 420
measured samples passed. Times in ms are medians of process medians.
Compute within-session ratios per round before taking their median.
A/Z JIT here divides the two session time medians. Summary rows use
equal-weight geometric means of individual columns from unrounded data.
Java means Zulu 17.0.7+7 default with `-Xss16m`, Lua means vendored PUC
Lua 5.4.9, both in Z. Z had no interpreted frames on either observed
probe for any workload. A DeltaBlue had 56 in each. Every aggregate
involving that old JIT row describes the requested policy including
mixed execution. See the independent pair for a pure intersection.

| AWFY | VM A | VM Z | JIT A | JIT Z | Lua | Java -Xint | Java | VM/JIT Z | A/Z JIT | Z/Java |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| sieve | 318.094 | 315.516 | 1362.682 | 105.817 | 500.380 | 473.759 | 28.877 | 2.982 | 12.878 | 3.664 |
| mandelbrot | 186.416 | 186.300 | 39.547 | 39.021 | 186.100 | 297.392 | 38.099 | 4.774 | 1.013 | 1.024 |
| nbody | 369.078 | 363.703 | 2820.284 | 97.406 | 410.105 | 1219.159 | 15.078 | 3.735 | 28.954 | 6.460 |
| queens | 491.708 | 505.412 | 3078.727 | 105.161 | 501.681 | 397.174 | 11.289 | 4.806 | 29.276 | 9.315 |
| permute | 609.000 | 631.208 | 4392.862 | 146.022 | 662.500 | 512.985 | 17.337 | 4.323 | 30.084 | 8.423 |
| list | 560.107 | 569.565 | 6240.035 | 227.978 | 598.531 | 1093.191 | 17.487 | 2.499 | 27.371 | 13.037 |
| towers | 920.148 | 923.617 | 6069.669 | 209.303 | 693.279 | 928.852 | 17.508 | 4.413 | 28.999 | 11.955 |
| bounce | 522.867 | 530.244 | 3639.923 | 132.587 | 639.705 | 417.696 | 11.235 | 4.000 | 27.453 | 11.802 |
| storage | 961.731 | 974.170 | 3406.638 | 271.823 | 1348.990 | 1293.401 | 83.854 | 3.584 | 12.533 | 3.242 |
| json | 619.897 | 650.261 | 2670.938 | 617.893 | 577.947 | 2410.062 | 54.932 | 1.052 | 4.323 | 11.248 |
| richards | 1658.184 | 1708.172 | 9557.574 | 480.786 | 2587.576 | 2597.677 | 73.110 | 3.553 | 19.879 | 6.576 |
| deltablue | 435.545 | 451.181 | 2213.125 | 209.027 | 354.630 | 386.175 | 17.376 | 2.158 | 10.588 | 12.053 |
| cd | 1198.744 | 1218.365 | 6251.638 | 402.463 | 1223.414 | 970.867 | 59.724 | 3.027 | 15.533 | 6.739 |
| havlak | 1780.358 | 1801.901 | 8115.763 | 995.838 | 2359.653 | 1733.871 | 42.055 | 1.809 | 8.150 | 24.718 |
| Micro | 492.298 | 497.094 | 2146.010 | 130.022 | 549.195 | 644.543 | 21.388 | 3.823 | 16.505 | 6.079 |
| Macro | 990.932 | 1019.285 | 4914.373 | 477.745 | 1088.919 | 1324.082 | 44.539 | 2.134 | 10.287 | 10.823 |
| All | 632.025 | 642.415 | 2884.992 | 206.951 | 701.284 | 833.523 | 27.794 | 3.104 | 13.940 | 7.470 |

| AWFY | Lua/VM | Lua/JIT | -Xint/JIT | JIT/Java | A/Z VM |
|---|---:|---:|---:|---:|---:|
| sieve | 1.586 | 4.730 | 4.478 | 3.664 | 1.008 |
| mandelbrot | 0.999 | 4.769 | 7.621 | 1.024 | 1.001 |
| nbody | 1.128 | 4.210 | 12.519 | 6.460 | 1.015 |
| queens | 0.993 | 4.771 | 3.777 | 9.315 | 0.973 |
| permute | 1.050 | 4.537 | 3.513 | 8.423 | 0.965 |
| list | 1.051 | 2.626 | 4.795 | 13.037 | 0.983 |
| towers | 0.751 | 3.313 | 4.438 | 11.955 | 0.996 |
| bounce | 1.206 | 4.826 | 3.151 | 11.802 | 0.986 |
| storage | 1.385 | 4.963 | 4.758 | 3.242 | 0.987 |
| json | 0.889 | 0.935 | 3.900 | 11.248 | 0.953 |
| richards | 1.515 | 5.382 | 5.403 | 6.576 | 0.971 |
| deltablue | 0.786 | 1.697 | 1.847 | 12.053 | 0.965 |
| cd | 1.004 | 3.040 | 2.412 | 6.739 | 0.984 |
| havlak | 1.310 | 2.370 | 1.741 | 24.718 | 0.988 |
| Micro | 1.105 | 4.224 | 4.958 | 6.079 | 0.990 |
| Macro | 1.068 | 2.279 | 2.772 | 10.823 | 0.972 |
| All | 1.092 | 3.389 | 4.028 | 7.470 | 0.984 |

Process ranges in ms span the two medians. The sample is too small
for precise confidence intervals.

| AWFY | A JIT | Z VM | Z JIT | Lua | Java -Xint | Java |
|---|---:|---:|---:|---:|---:|---:|
| sieve | 1360.15–1365.22 | 314.70–316.34 | 104.23–107.41 | 500.32–500.44 | 473.31–474.20 | 28.50–29.26 |
| mandelbrot | 39.01–40.08 | 186.24–186.36 | 39.02–39.02 | 185.60–186.60 | 297.36–297.42 | 38.07–38.13 |
| nbody | 2813.43–2827.14 | 362.46–364.95 | 95.92–98.89 | 402.46–417.75 | 1217.08–1221.23 | 14.93–15.23 |
| queens | 3071.32–3086.13 | 505.11–505.72 | 105.10–105.22 | 484.46–518.90 | 392.58–401.76 | 11.24–11.33 |
| permute | 4389.56–4396.16 | 624.31–638.11 | 145.97–146.08 | 652.80–672.20 | 508.81–517.16 | 17.32–17.35 |
| list | 6216.79–6263.28 | 568.10–571.03 | 225.63–230.32 | 597.68–599.39 | 1082.09–1104.29 | 17.25–17.72 |
| towers | 5956.30–6183.04 | 916.44–930.80 | 207.36–211.24 | 692.57–693.98 | 920.91–936.80 | 17.42–17.60 |
| bounce | 3623.61–3656.24 | 530.13–530.35 | 130.76–134.41 | 632.35–647.06 | 417.45–417.94 | 11.21–11.26 |
| storage | 3402.18–3411.10 | 967.75–980.59 | 271.45–272.19 | 1347.19–1350.79 | 1290.94–1295.86 | 82.45–85.26 |
| json | 2669.14–2672.74 | 647.46–653.06 | 617.76–618.03 | 573.71–582.18 | 2406.47–2413.65 | 54.72–55.14 |
| richards | 9537.30–9577.85 | 1701.30–1715.04 | 480.51–481.06 | 2550.56–2624.60 | 2592.44–2602.91 | 73.03–73.19 |
| deltablue | 2208.53–2217.72 | 449.09–453.27 | 208.48–209.57 | 352.31–356.95 | 384.53–387.82 | 16.59–18.16 |
| cd | 6239.79–6263.49 | 1217.10–1219.63 | 402.29–402.63 | 1216.07–1230.76 | 966.13–975.61 | 59.41–60.04 |
| havlak | 8050.09–8181.43 | 1790.81–1812.99 | 988.77–1002.90 | 2349.52–2369.79 | 1724.23–1743.51 | 33.29–50.82 |

Z was faster than VM and Java interpreted in all fourteen, faster
than Lua in thirteen (JSON was slower) and faster than Java default in
none. It reached 3.104× VM against a 10× challenge, 7.470× Java
time against a goal of at most 2×. Reaching these objectives would
require another 3.22× and 3.74× on this comparison. A/Z median ratios
ranged from 1.013× Mandelbrot to 30.084× Permute. No cross-session
JIT regression in this suite. VM alone was 1.092× Lua by speed.
Largest relative Z JIT span was 3.10% on NBody. Java Havlak varied
substantially. The separate longer warmup is important here.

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
VM attribution below. These are real paired costs, even though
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
| `forms_byte_state` | 5000 | 116.850 | 121.517 | 83.767 | 5.483 | 15.28 | 22.16 | — | — | 5.433–5.575 | 1/0 |
| `forms_capture_cell` | 5000 | 69.750 | 76.708 | 223.325 | 7.125 | 31.34 | 10.77 | — | — | 7.050–7.142 | 5001/0 |
| `forms_concrete_generic` | 5000 | 21.842 | 24.550 | 4.633 | 4.667 | 0.99 | 5.26 | — | — | 4.408–4.667 | 5001/0 |
| `forms_direct` | 5000 | 11.967 | 11.342 | 4.617 | 4.767 | 0.97 | 2.38 | 5.290 | 0.901 | 4.675–4.983 | 1/0 |
| `forms_field` | 5000 | 13.442 | 11.358 | 56.508 | 4.892 | 11.55 | 2.32 | 5.294 | 0.924 | 4.858–4.900 | 1/0 |
| `forms_helper` | 5000 | 32.083 | 28.567 | 110.975 | 5.083 | 21.83 | 5.62 | 5.288 | 0.961 | 5.042–5.092 | 5001/0 |
| `forms_host_callback` | 5000 | 20.683 | 19.050 | 46.833 | 35.950 | 1.30 | 0.53 | — | — | 35.592–37.350 | 1/0 |
| `forms_interface` | 5000 | 52.467 | 48.492 | 131.175 | 5.250 | 24.99 | 9.24 | 5.293 | 0.992 | 5.242–5.275 | 5001/0 |
| `forms_native` | 5000 | 20.675 | 19.042 | 46.817 | 36.042 | 1.30 | 0.53 | — | — | 35.617–37.317 | 1/0 |
| `forms_string_calls` | 5000 | 51.275 | 56.617 | 173.925 | 2.767 | 62.87 | 20.46 | — | — | 2.592–2.775 | 5001/0 |
| `forms_string_constants` | 5000 | 31.500 | 34.192 | 69.325 | 2.358 | 29.40 | 14.50 | — | — | 2.350–2.358 | 1/0 |
| `arithmetic` | 50000 | 7.129 | 5.592 | 1.560 | 0.917 | 1.70 | 6.09 | 0.772 | 1.188 | 0.916–0.919 | 2/0 |
| `arrays` | 2000 | 361.625 | 354.584 | 2226.500 | 210.895 | 10.56 | 1.68 | 6.109 | 34.525 | 209.208–211.354 | 20028/0 |
| `branches` | 30000 | 28.856 | 24.532 | 8.249 | 7.918 | 1.04 | 3.10 | 8.301 | 0.954 | 7.862–7.933 | 2/0 |
| `calls` | 10000 | 33.383 | 28.558 | 112.088 | 1.762 | 63.60 | 16.20 | 2.160 | 0.816 | 1.762–1.817 | 10002/0 |
| `entry` | 1 | 69.958 | 67.750 | 97.667 | 102.833 | 0.95 | 0.66 | — | — | 100.959–105.958 | 1/0 |
| `fibonacci` | 20 | 30731.250 | 31275.000 | 117929.150 | 5739.550 | 20.55 | 5.45 | 924.550 | 6.208 | 5731.250–5745.850 | 21892/0 |
| `maps` | 1000 | 2258.417 | 2165.959 | 7096.875 | 1385.083 | 5.12 | 1.56 | 18.447 | 75.084 | 1383.166–1386.125 | 26073/0 |
| `alloc_short_lived_enum` | 50003 | 48.114 | 49.936 | 201.633 | 5.865 | 34.38 | 8.51 | — | — | 5.865–5.895 | 50005/0 |
| `alloc_short_lived_struct` | 50003 | 39.769 | 40.574 | 193.253 | 1.014 | 190.57 | 40.01 | 0.166 | 6.120 | 1.012–1.067 | 50005/0 |
| `alloc_struct_reuse_control` | 50003 | 18.165 | 17.722 | 167.925 | 1.555 | 108.00 | 11.40 | 0.168 | 9.238 | 1.553–1.555 | 50005/0 |
| `array_i32_rw` | 50003 | 10.116 | 10.028 | 54.853 | 3.101 | 17.69 | 3.23 | 0.502 | 6.172 | 3.069–3.168 | 2/0 |
| `array_index` | 50000 | 8.578 | 8.447 | 28.009 | 1.968 | 14.24 | 4.29 | 0.448 | 4.395 | 1.960–1.968 | 2/0 |
| `array_push_pop` | 50000 | 11.288 | 10.998 | 55.765 | 4.108 | 13.57 | 2.68 | — | — | 4.107–4.108 | 2/0 |
| `array_ref_rw` | 50003 | 10.190 | 9.499 | 65.723 | 2.950 | 22.28 | 3.22 | — | — | 2.834–2.956 | 2/0 |
| `array_ref_rw_host` | 50003 | 33.533 | 31.355 | 69.979 | 2.970 | 23.56 | 10.56 | — | — | 2.963–2.971 | 2/0 |
| `buffer_read` | 50000 | 21.203 | 21.126 | 68.237 | 2.123 | 32.14 | 9.95 | 0.444 | 4.782 | 2.101–2.124 | 2/0 |
| `call_multi_arg_ref` | 50003 | 19.586 | 19.769 | 195.622 | 1.555 | 125.81 | 12.71 | — | — | 1.555–1.557 | 50005/0 |
| `call_multi_arg_scalar` | 50003 | 15.924 | 16.004 | 1.304 | 1.393 | 0.94 | 11.49 | 0.332 | 4.202 | 1.393–1.395 | 50005/0 |
| `call_one_arg_ref` | 50003 | 15.399 | 15.736 | 133.908 | 1.555 | 86.12 | 10.12 | — | — | 1.555–1.582 | 50005/0 |
| `call_one_arg_scalar` | 50003 | 12.388 | 12.739 | 1.322 | 0.934 | 1.42 | 13.64 | — | — | 0.933–0.937 | 50005/0 |
| `closure_captured_cell` | 50003 | 58.426 | 60.663 | 181.382 | 2.941 | 61.68 | 20.63 | 0.168 | 17.490 | 2.936–2.987 | 50005/0 |
| `closure_captured_read` | 50003 | 25.453 | 26.924 | 152.486 | 1.559 | 97.81 | 17.27 | 0.168 | 9.255 | 1.557–1.559 | 50005/0 |
| `closure_stateless` | 50003 | 24.880 | 26.038 | 150.785 | 0.939 | 160.56 | 27.73 | 0.166 | 5.664 | 0.938–0.940 | 50005/0 |
| `enum_construct_match` | 50003 | 64.085 | 65.776 | 242.258 | 7.725 | 31.36 | 8.52 | — | — | 7.714–7.956 | 50005/0 |
| `enum_match` | 50003 | 43.487 | 43.858 | 197.057 | 2.927 | 67.32 | 14.98 | — | — | 2.922–2.937 | 50005/0 |
| `field_direct` | 50003 | 4.157 | 3.176 | 26.393 | 0.729 | 36.20 | 4.36 | — | — | 0.728–0.753 | 2/0 |
| `field_getter` | 50003 | 17.807 | 17.891 | 160.550 | 1.555 | 103.25 | 11.51 | 0.168 | 9.249 | 1.554–1.556 | 50005/0 |
| `field_methods` | 50003 | 32.021 | 32.064 | 288.537 | 1.672 | 172.62 | 19.18 | 0.168 | 9.952 | 1.670–1.672 | 100008/0 |
| `float_f64_loop` | 50003 | 6.821 | 6.878 | 2.174 | 2.230 | 0.97 | 3.08 | — | — | 2.172–2.312 | 2/0 |
| `interface_poly` | 50003 | 36.881 | 36.738 | 198.216 | 117.074 | 1.69 | 0.31 | 3.746 | 31.252 | 115.624–119.910 | 50005/0 |
| `nested_loop` | 3127 | 75.658 | 75.698 | 21.520 | 21.506 | 1.00 | 3.52 | — | — | 21.493–21.586 | 2/0 |
| `option_branch` | 50003 | 8.883 | 8.061 | 0.936 | 0.933 | 1.00 | 8.64 | — | — | 0.933–0.934 | 2/0 |
| `option_chain` | 50003 | 86.182 | 90.640 | 351.773 | 2.641 | 133.21 | 34.32 | 1.499 | 1.762 | 2.638–2.729 | 100008/0 |
| `result_branch` | 50003 | 10.403 | 9.917 | 1.092 | 1.089 | 1.00 | 9.11 | — | — | 1.088–1.089 | 2/0 |
| `result_chain` | 50003 | 92.053 | 94.544 | 375.079 | 2.948 | 127.22 | 32.07 | 1.696 | 1.738 | 2.948–2.948 | 100008/0 |
| `step_call` | 50003 | 13.232 | 13.961 | 1.401 | 0.935 | 1.50 | 14.93 | — | — | 0.934–0.963 | 50005/0 |
| `step_flat` | 50003 | 3.216 | 3.206 | 0.980 | 0.830 | 1.18 | 3.86 | — | — | 0.727–0.855 | 2/0 |
| `step_forward` | 50003 | 13.231 | 13.839 | 1.427 | 0.935 | 1.53 | 14.80 | 0.166 | 5.641 | 0.934–0.966 | 200014/0 |
| `step_generic` | 50003 | 14.751 | 15.072 | 1.374 | 1.244 | 1.10 | 12.11 | — | — | 1.243–1.244 | 50005/0 |
| `string_concat` | 50003 | 126.397 | 127.248 | 299.935 | 155.907 | 1.92 | 0.82 | — | — | 155.709–156.001 | 2/0 |
| `string_eq_different_length` | 50003 | 11.735 | 11.988 | 26.458 | 2.718 | 9.73 | 4.41 | — | — | 2.716–2.771 | 3/0 |
| `string_eq_equal_distinct` | 50003 | 16.761 | 17.132 | 32.512 | 5.582 | 5.82 | 3.07 | — | — | 5.554–5.585 | 3/0 |
| `string_eq_equal_length` | 50003 | 17.738 | 17.841 | 32.819 | 5.564 | 5.90 | 3.21 | — | — | 5.422–5.564 | 3/0 |
| `string_eq_same_ref` | 50003 | 11.836 | 12.198 | 26.378 | 2.761 | 9.55 | 4.42 | — | — | 2.749–2.766 | 3/0 |
| `struct_field_flat_rw` | 50003 | 9.120 | 9.054 | 112.312 | 3.491 | 32.17 | 2.59 | — | — | 3.416–3.500 | 2/0 |
| `struct_field_rw` | 50003 | 10.841 | 10.783 | 140.437 | 4.235 | 33.16 | 2.55 | — | — | 4.233–4.237 | 2/0 |
| `switch_dispatch` | 50003 | 24.577 | 24.409 | 2.698 | 2.657 | 1.02 | 9.19 | — | — | 2.657–2.739 | 2/0 |
| `tail_recursion` | 1000 | 12.625 | 13.292 | 47.334 | 30.833 | 1.54 | 0.43 | — | — | 30.625–31.041 | 3/0 |
| `vec_each` | 50000 | 228.382 | 234.603 | 1141.924 | 53.627 | 21.29 | 4.37 | 0.566 | 94.788 | 53.519–53.708 | 243755/0 |
| `vec_get` | 50000 | 120.971 | 122.970 | 636.807 | 22.032 | 28.90 | 5.58 | — | — | 22.027–22.034 | 150005/0 |
| `vec_index` | 50000 | 73.236 | 72.666 | 414.982 | 14.057 | 29.52 | 5.17 | 0.942 | 14.927 | 14.028–14.062 | 100005/0 |
| `vec_iter` | 50000 | 153.278 | 155.171 | 941.623 | 30.325 | 31.05 | 5.12 | 0.805 | 37.666 | 30.301–30.328 | 187505/0 |
| `vec_push_pop` | 50000 | 299.598 | 301.073 | 1747.310 | 388.058 | 4.50 | 0.78 | — | — | 386.865–388.148 | 350007/0 |

On the eight specified Java controls, Z/Java ratios for arithmetic,
branches, calls, Fibonacci, direct, helper, fixed interface and local
field were 1.188, .954, .816, 6.208, .901, .961, .992 and .924.
Geometric mean 1.209. Seven met 1.5 individually, six met parity.
Fibonacci still makes physical recursive calls. The equivalent
5,000-step forms used 23.834 µs direct, 25.417 helper, 23.333 concrete
generic, 24.459 field and 26.250 interface. The first three alternatives
met the 10% threshold. Interface at 1.10137 narrowly missed. Packed
i32 update cost 6.172 times Java. The 64 cases include 57 faster than
Z VM and 59 faster than A JIT. The largest improvement was the
single-use Struct with getter at 190.57×. The five-argument scalar
control regressed 1.304 to 1.393 ns per unit in these separate runs.
Treat these counts as a description of this set. Several kernels
share a body or exercise the same abstraction.

Both callback names in the forms module measure the same Native
adapter. Z JIT took about 36 ns per step versus VM 19 ns. Use the
separate [actual Host trial](#jv07-ordinary-provider-handoff) for
the Host criterion. A normal non-reentering Host loan was comparable
to VM. Reentrant, failing or externally blocking operations have
different costs.

**Additional paired screens.** AZZA fresh release processes, reverse
case order in the second half. With the official binaries the direct
form was 4.571 ns, helper 4.750, generic 4.400, field 4.621 and interface
4.942. Thus the interface ratio in this screen was 1.081. The official
1.10137 remains the score. In the twelve cases including calls, A/Z
geometric mean was 10.201 JIT and 1.101 VM. For all 46 frozen A
micro products use release workers that permit loading JIT KBC, same
default compiler settings, no counters. The Z side is the call and
literal implementation before the tier-only retirement change.
Geometric means were 12.843 JIT and .993 VM. The same multi-argument
scalar regressed 1.329 to 1.400 ns. The largest VM increase was
stateless closure (24.41 to 26.08). Frozen field_direct cost 1.436 ns
versus .729 with fresh source. The difference is consistent with the
new source optimization. The first launch used an undefined variant
label and stopped after one A run. Discard it and restart the complete
balanced block.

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

### Supplementary controls

Repeat the [JV00 failure controls](#jv00-attribution-and-failure-controls)
and the collection runs in three processes, reversing engine order in
the middle. Values are ns per SDK call for small success/trap probes
and µs per complete 1,000-item collection. Verify successful values,
failure identity, message, function and PC, then retry successfully.
As in JV00, HashSet and VecDeque oracles are 46,995.

| Probe | Path | VM A | VM Z | JIT A | JIT Z | A/Z JIT |
|---|---:|---:|---:|---:|---:|---:|
| getter | ok | 109.90 | 110.11 | 290.76 | 95.94 | 3.03 |
| getter | trap | 134.77 | 135.90 | 316.89 | 118.16 | 2.68 |
| option | ok | 125.47 | 125.43 | 299.03 | 97.36 | 3.07 |
| option | trap | 118.32 | 117.19 | 204.59 | 200.36 | 1.02 |
| callback | ok | 133.81 | 134.43 | 308.01 | 167.85 | 1.84 |
| callback | trap | 165.20 | 166.66 | 288.57 | 260.74 | 1.11 |
| helper | ok | 93.47 | 92.31 | 209.88 | 93.03 | 2.26 |
| helper | trap | 100.91 | 109.05 | 189.45 | 191.73 | 0.99 |
| field | ok | 102.38 | 76.03 | 200.89 | 104.96 | 1.91 |
| field | trap | 118.65 | 88.22 | 199.38 | 105.96 | 1.88 |
| packed | ok | 104.32 | 103.72 | 278.90 | 145.75 | 1.91 |
| packed | trap | 135.25 | 137.04 | 240.89 | 187.01 | 1.29 |
| tuple | ok | 69.12 | 69.40 | 93.50 | 100.68 | 0.93 |
| tuple | trap | 88.05 | 88.06 | 95.22 | 100.59 | 0.95 |
| unused | ok | 93.13 | 91.53 | 209.81 | 93.19 | 2.25 |
| unused | trap | 100.75 | 109.21 | 188.64 | 191.25 | 0.99 |
| hashset | ok | 1274.166 | 1218.500 | 3919.958 | 698.958 | 5.61 |
| deque | ok | 364.875 | 368.458 | 2219.500 | 342.334 | 6.48 |
| vec_std | reserved | 352.125 | 355.458 | 2192.667 | 207.500 | 10.57 |
| vec_std | grow | 354.875 | 357.750 | 2195.417 | 209.834 | 10.46 |
| vec_std | optional | 401.208 | 403.792 | 2412.875 | 215.500 | 11.20 |
| vec_expanded | reserved | 59.667 | 58.959 | 370.000 | 14.833 | 24.94 |
| vec_expanded | grow | 69.875 | 69.125 | 487.791 | 20.083 | 24.29 |
| map_std | full | 2247.791 | 2172.500 | 6984.000 | 1381.375 | 5.06 |
| map_std | clustered | 2208.750 | 2129.625 | 6894.500 | 1376.292 | 5.01 |
| map_std | hit | 459.375 | 442.041 | 1490.583 | 343.958 | 4.33 |
| map_std | cluster_hit | 447.084 | 433.125 | 1473.833 | 341.042 | 4.32 |
| map_std | miss | 390.542 | 377.250 | 1084.291 | 329.708 | 3.29 |
| map_std | replace | 437.916 | 426.250 | 1148.416 | 309.125 | 3.72 |
| map_expanded | full | 99.959 | 101.416 | 741.958 | 30.167 | 24.60 |
| map_expanded | clustered | 184.625 | 184.250 | 1442.333 | 55.458 | 26.01 |
| map_expanded | hit | 24.250 | 23.000 | 170.875 | 7.542 | 22.66 |
| map_expanded | cluster_hit | 46.083 | 45.292 | 346.416 | 13.875 | 24.97 |
| map_expanded | miss | 42.417 | 41.958 | 274.708 | 10.958 | 25.07 |
| map_expanded | replace | 24.083 | 24.333 | 196.958 | 8.625 | 22.84 |
| map_std | reuse | 1887.750 | 1832.417 | 5783.792 | 1343.500 | 4.31 |

In A the HashSet probe and all map_std rows were mixed. Z had only
native script frames, including 14,072 HashSet and 8,028 deque entries
under observation. Warm unobserved counts were 10,534 and 6,018.
The JV00 Java collection controls were 10.580 and 4.332 µs respectively,
with different representations. The expanded examples omit general
library work and cannot replace the standard API contract. The tuple
entry regressed 93.50 to 100.68 ns. Traps in a helper or unused
calculation still require precise recovery. The success improvements
do not predict fault throughput.

### Actual execution in Z

Separate release instrumentation as in [JV00](#jv00-what-actually-runs).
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
| forms_helper | 5001 | 0 | 1 | 0 | 0 | 5000 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| forms_concrete_generic | 5001 | 0 | 1 | 0 | 0 | 5000 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| forms_capture_cell | 5001 | 0 | 1 | 0 | 0 | 0 | 0 | 5000 | 0 | 0 | 0 | 0 | 0 | 0 |
| forms_interface | 5001 | 0 | 1 | 0 | 0 | 5000 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| forms_field | 1 | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| forms_native | 1 | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 5000 | 0 |
| forms_host_callback | 1 | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 5000 | 0 |
| forms_direct | 1 | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| alloc_short_lived_struct | 50005 | 0 | 1 | 1 | 0 | 50003 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| closure_stateless | 50005 | 0 | 1 | 1 | 1 | 50003 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| closure_captured_cell | 50005 | 0 | 1 | 1 | 1 | 0 | 0 | 50003 | 0 | 0 | 0 | 0 | 0 | 0 |
| field_methods | 100008 | 0 | 1 | 1 | 0 | 100006 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| option_chain | 100008 | 0 | 1 | 1 | 0 | 0 | 0 | 50003 | 0 | 0 | 0 | 0 | 0 | 0 |
| result_chain | 100008 | 0 | 1 | 1 | 0 | 0 | 0 | 50003 | 0 | 0 | 0 | 0 | 0 | 0 |
| interface_poly | 50005 | 0 | 50004 | 1 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 50003 | 0 | 0 |
| vec_each | 243755 | 0 | 1 | 193754 | 105 | 0 | 0 | 50000 | 0 | 0 | 0 | 0 | 1 | 50000 |
| vec_push_pop | 350007 | 0 | 1 | 350006 | 250004 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 50004 | 0 |
| array_i32_rw | 2 | 0 | 1 | 1 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| fibonacci | 21892 | 0 | 1 | 21891 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |

Helper and fixed interface each missed all 5,000 times on a fresh
actor, then hit 5,000/5,000 warm. The retained capacity snapshot
explains why a long first invocation can still be slow. In the
field case even the constructor is absent. The getter/setter pair
now executes 100,006 substitutions and only two physical entries.
Havlak had 7,970,882 region successes and 88 misses. JSON made
2,848,100 Slice calls inside 3,558,000 ordinary Native transitions.
Richards body 252 (module function 250) has 3,772 bytes of text and
a 400 B stack bound. Post-lowering CLIF passes root 5 to the resolver,
then branches to individual direct functions or the original banked
operation at PC 32. All 6,579,000 lookups avoided the closure bridge.
The three-receiver interface control still crosses that dispatch
boundary 50,003 times. Its applied view, Script or Native provider and
adjusted receiver are not established by a closure body identity.
Do not generalize the weak-key lookup to a speculative interface cache.

In separate release runs use `/usr/bin/time -l` on the same frozen
JIT case with no warmups and one then three samples. Divide the
whole-process difference by two. Sieve fell from about 18.50 to
2.16 billion retired instructions and 4.34 to .34 billion cycles
per extra invocation. JSON fell from 38.76 to 10.45 billion instructions
and 8.69 to 1.99 billion cycles. Startup and preflight variability
remain in these estimates. No instruction-specific hardware claim.
After preflight on separate six-call workers, `sample PID 2 1`
found 121 JSON and 132 Havlak top samples in pending-frame publication,
79 JSON samples in the ordinary JIT call path and 51 in the installed
Slice callback. These sample counts include unresolved JIT addresses and do not
establish percentages of execution. `vmmap -summary` gave physical footprints
48.2 and 50.1 MiB, peaks 48.2 and 61.2. The VM_ALLOCATE category
was 336 and 400 KiB virtual, 288 and 352 KiB resident, respectively.
It includes unrelated mappings. It cannot measure exact executable
allocator retention.

Refine this with `vmmap -w` on separate checked two-sample VM and
JIT workers after preflight. Count private VM_ALLOCATE regions with
current read/execute protection only. JSON had four totaling 288 KiB
resident vs 256,992 B of generated body text. Richards had three
totaling 256 KiB vs 224,936 B. Both VM controls had zero such regions.
The difference includes alignment, possible veneers and page rounding.
Do not equate total mapping size with body text.

Physical allocation events in the same warm probes. Count normal object
and string storage and successful leaf reservations separately. Charged
bytes sum those allocations. Peak is the highest live heap charge at
an instrumented allocation or collection. The counts exclude independent
backing-store growth and Rust/Cranelift memory. Do not interpret Peak
as process RSS or all retained program data.

| Case | Ordinary | Reserved | GC | Charged B | Peak B |
|---|---:|---:|---:|---:|---:|
| sieve | 3000 | 0 | 58 | 15024000 | 260416 |
| mandelbrot | 0 | 0 | 0 | 0 | 0 |
| nbody | 0 | 7 | 0 | 384 | 768 |
| queens | 40004 | 1 | 5 | 1280112 | 262176 |
| permute | 1001 | 1 | 0 | 32048 | 64096 |
| list | 387 | 46114 | 6 | 1488016 | 262160 |
| towers | 73 | 8929 | 1 | 288048 | 262144 |
| bounce | 3392 | 149608 | 33 | 8436000 | 262176 |
| storage | 88000 | 5374001 | 1500 | 346432016 | 524384 |
| json | 881080 | 1174220 | 99 | 48121600 | 1275000 |
| richards | 1436 | 2164 | 1 | 176000 | 262144 |
| deltablue | 578528 | 262220 | 13 | 27218896 | 10963408 |
| cd | 219330 | 3117740 | 672 | 117780104 | 575088 |
| havlak | 3668828 | 2847119 | 51 | 264920648 | 13263032 |
| forms_field | 0 | 0 | 0 | 0 | 0 |
| forms_capture_cell | 2 | 0 | 0 | 32 | 64 |
| forms_interface | 1 | 0 | 0 | 16 | 32 |
| alloc_short_lived_struct | 0 | 0 | 0 | 0 | 0 |
| alloc_short_lived_enum | 0 | 0 | 0 | 0 | 0 |
| enum_construct_match | 204 | 49800 | 3 | 800064 | 262144 |
| vec_iter | 53 | 6201 | 1 | 200160 | 262144 |
| vec_each | 55 | 6201 | 1 | 200192 | 262144 |
| option_chain | 0 | 0 | 0 | 0 | 0 |
| result_chain | 0 | 0 | 0 | 0 | 0 |
| interface_poly | 3 | 3 | 0 | 96 | 192 |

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

A typical micro image grew 44% and preparation 43%. Repeated
admission, deferred staging and cold branches add text even on
unexecuted paths. Tiny programs need not earn this back. Use the
[real tier and ownership experiment](#jv06-tiered-preparation-and-publication)
for time through first native use and retirement at publication.

Separate diagnostic drivers use the [JV00 scale families](#jv00-preparation-and-replacement)
twice, with two more generated sets in AZZA order. For ifaces define
N distinct structs implementing one read method and export one constructor,
interface conversion and call per type. For fan export a single caller
summing N distinct checked leaf calls. Use 16 and 128, verify all products,
link VM and JIT independently and drop the image. This measures compilation only. Times in ms are medians of two fresh process readings.
Words counts raw KBC. Except for paired native preparation and text, columns
describe Z. The Rust counting allocator counts requests including realloc,
their requested bytes and process-wide live peak within native preparation.
Decimal MB. Drop measures last image release in µs. It includes non-code
state. Page mappings do not go through that allocator.

For 512 branches on the second Z pass, parser .459 ms, HIR .245,
type checking 8.301, instance processing including lowering 5.881,
function verification 5.294, memory pass .361, slot work .719 and
one inline summary scan .001. For generic 48, instance processing
took .779 and summary .004. These clocks nest. Maximum RSS over
the two original-family runs was 62.65 MB A and 60.36 MB Z.

A 256-function chain has 3.49× the old text. Increasing depth from
32 to 256 grew Z text 8.26× and time 7.61×. Repeated, bounded local
expansion and backup call paths are expensive. Wide 256 has the
same number of KBC words but less text than A. Increasing branch count
fourfold still raised native time 7.15×. Compilation of huge functions
and deep chains remains a reason to favor selective compilation.

For the shared forms image of 119 bodies, a JV00 probe and the median
of three Z probes give projection .073/.235 ms, CLIF construction
1.483/1.477, backend definition 17.149/20.690 and finalization
.026/.031. The largest native stack bound increased from 256 to
432 B. Cranelift's nested clocks in Z at ms resolution gave 8 for IR
verification, 8 for register allocation, 2 for VCode lowering and
1 for emission. Smaller CFG cleanups round to zero. No e-graph at
none. Peak RSS in the three diagnostic workers was 75.86–76.20 MB.

| Case | Words | Front | Admit | MIR | Emit | Verify | Link | Native A | Native Z | Text A | Text Z | Alloc N | Total MB | Peak MB | Drop µs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| linear-128 | 136 | 12.292 | 0.014 | 2.491 | 0.153 | 0.093 | 0.033 | 1.311 | 1.272 | 3764 | 3764 | 2297 | 2.09 | 10.29 | 6.29 |
| linear-512 | 520 | 13.299 | 0.039 | 7.415 | 0.395 | 0.195 | 0.055 | 7.135 | 7.080 | 14508 | 14508 | 6250 | 7.98 | 13.99 | 11.42 |
| branch-128 | 584 | 13.764 | 0.035 | 6.799 | 0.571 | 0.239 | 0.062 | 3.725 | 3.618 | 8896 | 8896 | 7124 | 6.73 | 13.22 | 9.17 |
| branch-512 | 2312 | 20.977 | 0.111 | 25.685 | 2.034 | 0.782 | 0.136 | 25.725 | 25.859 | 35008 | 35008 | 25273 | 25.74 | 24.64 | 9.98 |
| chain-32 | 135 | 20.684 | 0.041 | 3.779 | 0.495 | 0.441 | 0.142 | 1.705 | 4.007 | 4592 | 14068 | 17626 | 6.23 | 10.72 | 15.33 |
| chain-256 | 1031 | 26.041 | 0.160 | 23.451 | 3.338 | 2.752 | 0.811 | 11.181 | 30.498 | 33264 | 116212 | 137157 | 50.01 | 13.97 | 78.25 |
| wide-32 | 135 | 12.882 | 0.027 | 3.683 | 0.483 | 0.405 | 0.132 | 2.227 | 2.381 | 6796 | 6404 | 14848 | 4.11 | 11.96 | 16.65 |
| wide-256 | 1031 | 17.373 | 0.152 | 23.497 | 3.307 | 2.735 | 0.807 | 16.089 | 16.844 | 52492 | 49412 | 112874 | 31.51 | 15.18 | 65.94 |
| tree-16 | 135 | 20.314 | 0.020 | 2.458 | 0.319 | 0.272 | 0.088 | 1.351 | 3.835 | 3844 | 12452 | 11988 | 5.59 | 13.15 | 12.67 |
| generic-12 | 125 | 20.110 | 0.025 | 3.115 | 0.393 | 0.341 | 0.131 | 1.890 | 2.280 | 5072 | 5564 | 11331 | 4.02 | 13.20 | 14.04 |
| generic-48 | 485 | 21.519 | 0.080 | 10.096 | 1.378 | 1.177 | 0.424 | 6.860 | 7.782 | 19904 | 20828 | 43329 | 15.47 | 14.06 | 34.73 |
| array-64 | 262 | 20.899 | 0.029 | 1.307 | 0.168 | 0.166 | 0.043 | 2.801 | 2.465 | 9020 | 6268 | 5348 | 4.19 | 15.74 | 8.52 |
| array-128 | 518 | 14.551 | 0.051 | 2.231 | 0.280 | 0.272 | 0.057 | 5.512 | 4.670 | 17708 | 12164 | 9840 | 8.16 | 18.17 | 9.83 |
| nested-3 | 21 | 19.645 | 0.011 | 3.971 | 0.070 | 0.081 | 0.038 | 0.379 | 0.448 | 796 | 816 | 1317 | 0.59 | 13.70 | 10.98 |
| nested-6 | 36 | 12.198 | 0.016 | 10.172 | 0.083 | 0.108 | 0.048 | 0.560 | 0.668 | 1372 | 1404 | 1954 | 0.97 | 13.93 | 10.65 |
| ifaces-16 | 181 | 20.449 | 0.056 | 5.211 | 0.627 | 0.904 | 0.310 | 2.880 | 3.928 | 7936 | 10776 | 19212 | 6.08 | 9.81 | 24.81 |
| fan-16 | 103 | 20.023 | 0.017 | 2.526 | 0.293 | 0.215 | 0.076 | 1.563 | 1.478 | 3340 | 3192 | 6668 | 2.39 | 10.10 | 11.48 |
| ifaces-128 | 1413 | 30.265 | 0.375 | 41.516 | 4.398 | 6.872 | 2.089 | 20.837 | 27.809 | 62592 | 82904 | 148197 | 47.24 | 14.72 | 119.04 |
| fan-128 | 775 | 23.679 | 0.092 | 14.602 | 1.822 | 1.248 | 0.382 | 9.843 | 9.154 | 24856 | 20780 | 44518 | 17.38 | 17.39 | 30.90 |

**Code quality.** Repeat JV00 CLIF, VCode and Mach-O inspection with
the finalized linked bytes, mapped back to each wire ID. Count static
instruction lines, branches excluding calls and returns, direct and
indirect call sites, SP address mentions including saves and staging,
and CLIF indirect calls before and after code generation. Frame offset
excludes the additional 128 B budget. SP references are not synonymous
with spills. The direct and promoted field cases have no stack traffic.

| Kernel | Build | B | FP–SP | Ins | Branches | bl | blr | SP refs | CLIF indirect | Post |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| direct | A | 240 | 0 | 60 | 8 | 0 | 0 | 0 | 0 | 0 |
| direct | Z | 180 | 0 | 45 | 6 | 0 | 0 | 0 | 0 | 0 |
| helper | A | 260 | 80 | 65 | 6 | 0 | 1 | 17 | 1 | 1 |
| helper | Z | 356 | 96 | 89 | 11 | 0 | 1 | 20 | 1 | 1 |
| interface | A | 396 | 112 | 99 | 9 | 0 | 3 | 28 | 3 | 3 |
| interface | Z | 396 | 96 | 99 | 12 | 0 | 2 | 19 | 2 | 2 |
| field | A | 596 | 112 | 149 | 12 | 0 | 4 | 40 | 4 | 4 |
| field | Z | 184 | 0 | 46 | 6 | 0 | 0 | 0 | 0 | 0 |
| array_i32_rw | A | 760 | 112 | 190 | 15 | 0 | 6 | 55 | 6 | 6 |
| array_i32_rw | Z | 1116 | 64 | 279 | 38 | 0 | 6 | 15 | 6 | 6 |
| run | A | 316 | 80 | 79 | 7 | 0 | 1 | 17 | 1 | 1 |
| run | Z | 352 | 96 | 88 | 10 | 0 | 1 | 20 | 1 | 1 |

Helper A called `blr x20` at +0x5c with an explicit stack snapshot
and output. Z retains one cold indirect site at +0x158. The warm loop
uses the CLIF checked multiply and signed remainder directly.

```asm
// Helper Z starting at +0x5c
cmp   x21, x22
b.ne  0x140
mov   w0, #3
smull x0, w15, w0
cmp   x0, w0, sxtw
b.ne  0x140
mov   w1, #7
adds  w0, w0, w1
cset  x1, vs
tst   w1, #0xff
b.ne  0x140
mov   w1, #251
sdiv  w2, w0, w1
msub  w15, w2, w1, w0

// Packed i32 Z starting at +0x140
lsr   x0, x0, #32
cmp   x15, x0
cset  x0, lo
and   w0, w1, w0
tst   w0, #0xff
b.eq  0x3c0
add   x0, x10, x15, lsl #2
sxtw  x1, w6
str   w1, [x0, #8]
```

The full index precedes the scaled store. The load uses `ldrsw`
at +0xdc. The six indirect sites survived but only array creation
needed Runtime in the warm case. The field loop already in SSA uses
`smull`, `sdiv` and `msub` at +0x28, +0x54 and +0x58. Guard lifetime,
admission, dynamic selection and opportunities to prove fresh identity
belong to Kagari. Instruction selection and register allocation belong
to the backend. The failure edges still require stack space.

### Final review and remaining scope

Against `c3f7c69a7`, parse both sides of zero-context Rust diffs
with the repository tree-sitter comment masking rules. Across 90
changed Rust paths, 7,614 effective lines added and 1,509 removed,
net 6,105. Of this 1,410 net is in dedicated test paths. Remaining
net by owner is 2,042 Cranelift, 1,239 Bytecode, 890 Runtime, 334 Exec,
191 MIR, zero backend trait and minus one SDK. These include inline
test modules and count moved lines on both sides. The largest touched
test file has 1,198 effective lines and Runtime code.rs 1,168.
The final lexical delta is 19 unsafe blocks, 11 unsafe function
modifiers including function pointer types and three unsafe impls.
Outside dedicated test paths the deltas are nine blocks, nine function
modifiers and one impl. One additional test macro token is excluded.
The critical responsibilities are immutable literal sharing, reading
bounded byte slices, closure lookup, allocation, publication of suspended
native windows and successful result access. Backend-generated memory
operations also require review even where Rust needs no unsafe syntax.

On this arm64 release target JitVmCtx is 120 B per outer native
invocation, JitBanks 24 B, JitLink 32 B per pending child, logical frame
24 B and prepared function 408 B. Projection records are 64 B for
JitBody, 64 B for a block, 40 B per instruction, 64 B per boxed inline
site, 120 B per boxed direct candidate, 40 B for allocation and 56 B
for bank mapping before owned arrays. One scalar step is 16 B, expression
24 B and target summary 40 B. JitEntry is 24 B and JitImage 40 B.
These are shallow sizes. Eager compilation drops projections. Retaining
cold bodies in optional tiers is a real cost. Each tiered lease reserves
16 additional pairs of machine-word tallies after final review.

[LLVM 20.1.8 and Rust comparisons](compiler-mir-modernization-plan.md#oc03oc04-current-image-substitution)
inform the worklist, alias and call-graph decisions. The bounded
substitutions above avoid dependencies spanning installations.
[ART's PrepareForOsr](https://android.googlesource.com/platform/art/+/master/runtime/jit/jit.cc#360)
consults the OSR header and stack map at the current dex PC and
constructs a replacement machine frame.
[LuaJIT 2.1 snapshot restoration](https://github.com/LuaJIT/LuaJIT/blob/v2.1/src/lj_snap.c#L912-L984)
maps register and spill values to interpreter state on trace exit.
These two source branches were inspected on 2026-12-14. Neither
mechanism is needed to switch tiers only at new admissions. Measure
one-shot long calls or persistent unstable dispatch before committing
to either form of state reconstruction.

**Decision.** Keep the interpreter default, eager native preparation
on explicit request and tiered preparation for repeated entrances.
Keep the shared Cranelift backend, compact heap and current language
contracts. No product exception is needed. The benchmarks isolate
large wins from exposing exact checked operations before code
generation. Widening inlining, changing the ABI, toggling global
optimization levels or lending page internals had diminishing or
negative returns. Remaining costs concentrate in recursive calls,
polymorphic interfaces, repeated collection operations, short Native
callbacks and publishing pending callers around real effects. These
are measured gaps. The data do not justify declaring HotSpot parity,
adding a second optimizing IR or switching to LLVM. Use a replayable
host application to measure the mix of small updates, callbacks and
reload first. For update latency, study incremental frontend checks
before code sharing across live versions.

**Validation boundary.** Phase entries above record the affected
tests and repairs. After the final tier change the three targeted
Runtime and two SDK tests passed, as did the repository structure
check (1,635 Rust files and 21 documented exceptions), workspace fmt,
workspace all-target Clippy with warnings denied and diff checks.
The final standalone `uv run --locked python scripts/check_features.py --jit-only`
checked source-free JIT graphs and artifact execution with and without
cancellation. The `aot-load` and `aot-build` SDK configurations each
passed `cargo check --locked -p kagari --no-default-features --features FEATURE`.
The normal and build graph of the former excludes frontend, MIR and
Cranelift. The simulated Runtime mount and native entry tests do not
establish DLL execution. No known unresolved local build or assertion
failure. Full workspace tests, exhaustive matrices, Linux and Windows
native tests and the real x64 Windows MSVC DLL build, mount, calls and
stack probes remain CI or target-host work. No AOT performance ratio
can be established on this Mac.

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
    L --> C[Cranelift CLIF and native image]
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
| [JitBanks and Scratch](architecture/runtime/calls.md#same-image-machine-calls) | Running activation and suspended native parents | Preserve roots, fault PCs and completed effects. Reborrow bank bases after helpers. JV24 removed JitLink. |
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
  text model has independent consumers. [JV28](#jv28-one-executable-proof-source)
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

### Decisions for the next experiment

Prioritize the first two controls before a general ABI or allocator rewrite.
Each trial should remove one repeated operation, name the proof owner and
expiry, preserve a cold route and show the same result, failure location
and effects on both routes. Compare warm execution, load, native bytes and
net production code. Retire a superseded mechanism with its replacement.

1. **Runtime admission.** Test an already verified scalar helper with an
   unused Host registry. Separate proof of no Host access from invocation
   checks for reentry, exclusions, pending faults, stack and cancellation.
   Compare direct and helper on identical bytes, both feature builds, before
   and after publication. Keep actual [scoped Host and trap tests](../crates/kagari/tests/compact_jit/reference_calls.rs)
   and the observer as counterexamples. No global guard removal.
2. **Allocation.** First isolate post-update reference arrays, then structs
   with origin registration. Check full and exhausted quotas, GC, aliasing,
   origin lookup and retained references after another publication. A
   changed allocator would require separate evidence of allocation cost.
3. **Hashing and array reads.** Compare the existing scalar hash effect
   with a proven non-collecting leaf computing the identical hash. Track
   actual helper, publication and region counts. For repeated `p.x + p.y`
   reuse a dominating shape check only while the receiver and bank are
   stable. A [full object header](../crates/kagari-runtime/src/heap/storage.rs)
   includes mutable GC flags. Cranelift 0.137.1
   [memory flags](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/ir/memflags.rs#L296-L360)
   require proof for movement across guards and immutability through return.
   Preserve the store permission check. Compare none and speed independently.
4. **Composition and remaining calls.** The [projector](../crates/kagari-bytecode/src/native/jit.rs)
   chooses Inline before Direct. [Region qualification](../crates/kagari-codegen-cranelift/src/jit/compact/lower/region.rs)
   accepts nested Direct and rejects Inline. In `run → branching wrapper →
   checked leaf` vary only inner substitution and measure outer eligibility,
   text and fault PCs. Also check whether one cold site's maximum bank
   demand forces hot calls to miss. Keep proof extraction shared.
   Self-tail already [jumps after Runtime returns](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs).
   Measure selection and staging before that jump. Tail recursion took
   36.04 µs JIT vs 13.71 VM, polymorphic interface 5,871 vs 1,853.
   [JV07](#actual-execution-in-z) counted **frames** published, not callbacks.
   Towers had 19,668,001 linked calls but only 138 published frames.
   Havlak and JSON published 5,698,310 and 4,386,701. Count chain lengths,
   copied bytes and triggering operations separately before replacing
   [JitLink](../crates/kagari-runtime/src/vm/jit/direct.rs) or changing the
   [JV04 calling convention](#jv04--actual-call-edges-and-calling-conventions).

**Local verification.** Both raw settings, default Java packed mode and
the reused-buffer controls, both embedding builds (20 rows each), the
collection and matched checks and the matched empty/single-input test
passed. The structure checker reported seven qualified paths in the new
examples. Imported the names and repeated the checks. Structure, Rust
and fixture formatting, workspace all-target Clippy with warnings denied
and diff checks passed. Cross-platform performance, full workspace tests
and exhaustive feature combinations remain outside this local audit.

## Optimizing compiler and managed JIT

**JV08 onward, active.** Continue from the [audit](#compiler-and-jit-audit).
The [execution diagram](#execution-ownership) describes the actual pipeline.
Keep one authoritative proof per fact and retain independent verification
at artifact ingress. Prefer deleting an existing mechanism to layering an
exception on it. Keep the portable and Apple ARM64 interpreters, source-free
JIT, tiered preparation, Windows x64 MSVC AOT and the BL06 delivery model.
Only ordinary calls follow the current implementation. A captured, parked
or admitted body retains its original code and must still select current
ordinary callees. No inlining across that boundary without an admission
proof and an exact recovery path.

### Acceptance and working order

All ratios below are elapsed time divided by the named reference.
Compare each equivalent kernel to the fastest reproducibly measured
high-quality handwritten CLIF on the same machine, input, layout and
numeric semantics. Retain both unmanaged and matching managed controls
where boundaries differ. No changed workload, special name or precomputed
answer can establish a result.

| Work | Required | Stretch |
| --- | ---: | ---: |
| Integer, float, branch, numeric loop, removable call, generic and known receiver, each | 1.10 | 1.00 |
| Proven array and field accesses, each | 1.15 | 1.05 |
| Recursion and irreducible ordinary calls, each | 1.30 | 1.10 |
| Equivalent kernels, geometric mean | 1.10 | — |
| Full AWFY micro / macro / all vs warmed HotSpot | 2.00 / 3.00 / 2.50 | 1.50 / 2.00 / 1.50 |

Aim for 1.10 on unaffected code with unused Host registration and after
reload. Measure actual Host use, staging, cancellation and retained
computations separately. Keep repeatable VM increases within 3% overall
and diagnose and address individual increases above 5%. Track compile,
verification, link, native preparation, publication, memory, GC and text
costs separately. Use [the source inventory](#code-footprint-and-removal-candidates)
for the size comparison. No production code budget is a substitute for a
clearer owner or an actual speedup.

1. Isolate script call admission, provenance on allocation and scalar hashing.
2. Attribute residual work to executed calls, checks, copies and publication.
   Unify composition before enlarging substitution budgets. Reuse verified
   SSA facts and distinguish permanent proofs from active-image decisions.
3. Reduce remaining bank and frame traffic. Inspect CLIF, optimized IR,
   VCode and final text. Keep complete recoverable state on slow transfers.
   Revisit collection and polymorphic dispatch with matched controls.
4. Remeasure against all gates after each integrated design. Independently
   review the invariants and delete superseded paths. Repeat on residual
   misses. Full workspace tests and exhaustive matrices remain CI work.

### JV08 starting controls

Clean `93d38390b` (production `bd3476406`). Same M1 Max, features, toolchain,
cache policy and sequential execution as [the audit](#matched-execution-and-preparation).
Run `uv run python scripts/bench.py run awfy --full --engines vm,jit`
(two fresh processes per case per engine with 2 warmups and 3 samples,
rotated order, 14 cold KBC misses, 4 compiler workers joined before timing).
Then `uv run python scripts/bench.py run awfy --full --engines java-jit --runs 3 --warmups 30 --samples 11`
with fresh JVMs, `-Xss16m`, otherwise default JVM settings. One-minute
load averages 3.53 → 4.70 → 4.79. All oracles passed. All native frame
probes ran only JIT script frames. The Java reference uses longer warmup,
not simultaneous pairs or a guarantee of C2 compilation. Medians of process
medians in ms, then geometric means across cases.

| Full input | VM | JIT | Java | JIT/Java | VM/JIT |
| --- | ---: | ---: | ---: | ---: | ---: |
| sieve | 320.147 | 105.785 | 31.742 | 3.333 | 3.026 |
| mandelbrot | 190.263 | 39.692 | 38.676 | 1.026 | 4.794 |
| nbody | 374.277 | 101.156 | 15.336 | 6.596 | 3.700 |
| queens | 532.257 | 107.128 | 11.552 | 9.273 | 4.968 |
| permute | 652.599 | 149.822 | 17.723 | 8.453 | 4.356 |
| list | 582.678 | 231.414 | 17.840 | 12.972 | 2.518 |
| towers | 952.608 | 210.553 | 17.914 | 11.754 | 4.524 |
| bounce | 549.823 | 135.076 | 11.216 | 12.043 | 4.070 |
| storage | 1011.009 | 280.107 | 34.917 | 8.022 | 3.609 |
| json | 652.093 | 638.554 | 55.501 | 11.505 | 1.021 |
| richards | 1745.713 | 494.917 | 74.558 | 6.638 | 3.527 |
| deltablue | 498.056 | 255.092 | 11.961 | 21.327 | 1.952 |
| cd | 1275.234 | 418.466 | 26.374 | 15.867 | 3.047 |
| havlak | 2016.496 | 1083.186 | 29.117 | 37.201 | 1.862 |
| Micro | 512.597 | 132.476 | 19.868 | 6.668 | 3.869 |
| Macro | 1078.325 | 515.891 | 32.808 | 15.725 | 2.090 |
| All | 668.535 | 215.279 | 23.766 | 9.058 | 3.105 |

### JV09 Host registration and call admission

```mermaid
flowchart LR
    A[Actor entry and exact lease] --> S[Current unobserved JIT invocation]
    S --> C[Logical and machine headroom]
    C --> P[Substitution or direct child]
    P -->|effects or faults| H[Publish pending frames in Scratch]
    H --> R[Runtime checks, Host loans, GC and reentry]
    S -->|no handles ever issued| B[Linked operations and reservations]
    B -->|miss before commit| H
```

[Wasmtime at the locked revision](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/cranelift/src/func_environ.rs#L1828-L1887)
passes the shared context directly between local bodies and resolves import
context separately. Kagari can separate these decisions only while the
adopted image is stable. [Native entry](../crates/kagari-runtime/src/vm/jit.rs)
still checks image, observer, exclusions, reentry failure, cancellation and
capacity. The [store](../crates/kagari-runtime/src/host/store.rs) has never
issued a handle exactly when it has no slots. Slots survive revocation.
Only outer actor ingress can issue the first one. A callback returning
a registered handle still checks the actor and live generation. Keep
HostAccess even for an empty store. Storage and parking require independent
proof because transparent tuples can carry proxies and an opaque closure
can hide a loan. Narrow the remaining conservative storage gate for read-only
operations and scalar constructors if real-Host controls show a gap.

Use the [embedding worker](../benchmarks/README.md#jit-isolation-controls)
built before and after the change, default features. Four paired runs in
AB, BA, AB, BA order, reversing installation order in pairs two and three.
Medians in µs per 5,000 iterations. Unused Host helper 552.40 → 7.05
(546.25–553.51 → 6.96–7.18), 5,001 → 1 unobserved entries. Plain
7.10 → 7.04. After publication registered 550.47 → 6.96. Registered
struct/array before publication 211.58/239.57 → 31.90/51.48, but
324.04/239.00 after. Actual scoped read 215.78 → 214.18 with overlapping
ranges. Load and prepare on the registered program 1.94/1.96 → 2.05/2.08 ms
with overlapping ranges. No change in generated plans. High load averages
after builds limit conclusions about small changes.

Strengthened the [scoped test](../crates/kagari/tests/compact_jit/reference_calls.rs)
to read real Host data, allocate a small array and call a scalar helper.
The original warmed call entered two bodies instead of one. Both modes
now pass that case and six related Host reentry, pending GC, retained
closure, Buffer, reload and call tests. The observed route still sees both
frames. A proxy in a struct or array still fails at the constructor.
The issuance test covers revocation of the last handle. Independent
review also checked registered outputs, ownership on reentry and
scheduled actors. Structure, formatting, Clippy and diff checks passed.
Cross-platform, exhaustive and full workspace checks remain in CI.

### JV10 Struct provenance and post-publication reservation

```mermaid
flowchart LR
    E[Allocating PreparedFunc and retained image] --> L[Heap layout and header]
    L -->|inline epoch or other tail| P[Page reservation or ordinary allocator]
    L -->|struct epoch at least 65535| O[Ordinary allocation and weak origin]
    P --> S[Typed struct field check]
    O --> S
    S --> R[Reflection resolves original image]
    G[GC sweep] -->|erase before reuse| O
```

Previously a later image disabled all reservations. Even unchanged structs
needed a weak map insertion for every nonzero generation. CoreCLR 9
[reads inline metadata or follows a header index](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/vm/object.cpp#L70-L105)
and [keeps external entries weak](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/vm/syncblk.h#L17-L48).
Here the origin is immutable, the heap is actor-exclusive and no lock or
header transition is required. The [heap](../crates/kagari-runtime/src/heap/structure_origins.rs)
puts epochs 0 through 65534 in the unused struct tag. A dedicated flag
distinguishes these tails from tuples and tagged payloads. Only overflow
requires the full u64 table. Even then arrays and variants remain eligible.
An old lazy initializer first called after publication still stamps its
own image. The lease, GC roots and fallback before allocation are unchanged.
The shared header constructors preserve stride, physical quota and mutable
color bits. Discard native products built with the old layout. KBC is unchanged.

On the JV08 machine and build, four pairs as in JV09, first against JV09
(plain post-publication struct 315.70 → 32.52 µs, array 209.52 → 51.27).
After unifying header construction, against JV08, plain before/after
publication 31.19/288.14 → 31.72/31.23 for structs and 49.67/203.49 →
49.19/49.20 for arrays. Registered helper 539.54 → 6.90. The initial
[paired AWFY screen](../benchmarks/suites/awfy/README.md#paired-runtime-changes)
against JV08 (full, both engines, two pairs, one warmup, two samples)
gave VM +0.19% and JIT +0.92% geometric means. Largest VM change +3.41%
on Permute. The final header build's five-case screen showed a wide
Storage JIT range (+0.39% to +13.35%).

Fresh repeats with two warmups, three samples and four pairs gave
VM/JIT median paired increases of 0.35/1.83% on Queens, 2.21/1.77%
on Permute and 0.45/0.22% on Storage (JIT −1.82 to +0.52%). All oracles
and frame probes passed. Keep the provenance change. Investigate the
remaining field masks and call overhead with disassembly. Do not infer
a final suite result from these subsets.

Local checks passed for ten heap, reflection, aggregate and ARM64 cases,
nine SDK JIT cases including two updates, retained initialization, quotas,
Host and collection, plus structure, formatting, Clippy and diff. Independent
review covered flag preservation, old recipes, full-width sentinel and
slot reuse. Full suites, other targets and AOT remain CI scope.

### JV11 Matched kernel controls

Run the [expanded controls](../benchmarks/README.md#jit-isolation-controls)
at `a1a9fe285` on the JV08 machine, locked Release builds as before. Rotate
three pairs of processes (none and original, speed and source forms,
speed_and_size and filtered micro on saved KBC) through all three starting
positions, raw first except in the second round which reverses both
process and case order. Use the [audit](#matched-execution-and-preparation)
warmups and samples. All checksums matched. Probes reported full native.
The extra micro controls were struct_field_rw, tail_recursion, step_call,
step_generic, field_direct, field_getter, closure_stateless and
closure_captured_read. Best median by raw kernel, µs per call, range of
three process medians in parentheses. Shared recurrence reference is
counted once per distinct abstraction tested.

| Case | Raw variant and level | Raw | JIT | Ratio |
| --- | --- | ---: | ---: | ---: |
| Arithmetic | signed, none | 31.43 (31.36–31.70) | 45.96 | 1.46 |
| Branches | bounded, speed | 205.62 (205.37–206.08) | 244.50 | 1.19 |
| Calls | bounded inline, none | 6.31 (6.29–6.33) | 17.79 | 2.82 |
| Fibonacci | one level inline, speed_and_size | 23.17 (23.12–23.23) | 116.88 | 5.04 |
| Direct / helper | bounded, speed_and_size | 18.92 (18.82–18.92) | 23.54 / 23.79 | 1.24 / 1.26 |
| Concrete generic / interface | same | 18.92 | 22.04 / 24.71 | 1.17 / 1.31 |
| Floating point | exact subtraction, none | 46.96 (46.95–47.24) | 108.75 | 2.32 |
| Packed i32 | speed | 31.51 (31.50–31.65) | 155.67 | 4.94 |
| Field read/write | two slots, speed_and_size | 31.60 (31.49–31.73) | 186.88 | 5.91 |
| Polymorphic | indirect, speed_and_size | 142.11 (141.84–144.46) | 5781.54 | 40.68 |

These are diagnostic comparisons. Packed storage is reused and cleared.
Field storage is a stack object. Promoting both fields takes 31.60 µs.
The polymorphic reference assumes resolved method addresses. Promoting
all three receivers and fields takes 31.49 µs. Unexpanded raw recursion
takes 29.47 µs. The recurrence with an indirect call takes 24.70 µs.
No irreducible ordinary script call claim follows from an indirect control.
Arithmetic takes 47.42 at speed. Machine inspection of the JIT shows
both loop additions materializing overflow status and the cold PC on
each iteration. The float loop has a dependent multiply and add even for
exact -1. Do not contract arbitrary floating expressions or relax NaN
and signed-zero semantics. All target gaps are still open.

### JV12 Scalar hashing

HotSpot 17.0.7+7 separates [non-safepoint leaves](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/callnode.hpp#L738-L754)
from [full runtime calls](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/graphKit.cpp#L2307-L2337).
A leaf alone does not imply unrestricted alias or motion facts. Here the
[protocol owner](../crates/kagari-exec/src/protocol_exec/hashing.rs)
constructs exactly the same atom for the interpreter, tuple fold and
native scalar hash. Only the verified total carrier subset may lower to a
two-word host leaf. It receives no VM, heap, roots or Host capability.
Keep the original effect for canonical/AOT, cancellation (two polls),
fallible character decoding, text and tuples. User methods remain calls.
Reuse floating remainder's leaf ABI lowering. There is no inline hash
algorithm or provider-specific table in the backend.

Four pairs of the full [collection worker](../benchmarks/examples/script_collections/main.rs)
before/after on identical sources, as in JV09, reversing both cases and
engines in pairs two and three. All oracles and native probes passed.
JIT run medians in µs. Load average was elevated after builds.

| N = 1,000 | Before | After |
| --- | ---: | ---: |
| Open with hashing | 472.58 (469.13–491.88) | 138.08 (135.33–139.38) |
| Same with growth | 617.56 | 190.83 |
| Open without hash protocol | 48.79 | 48.58 |
| Standard full | 1416.08 (1415.25–1476.08) | 1276.50 (1275.13–1279.83) |
| Standard hit / replace | 352.50 / 317.92 | 318.83 / 280.00 |
| Standard reuse | 1384.96 | 1233.58 |

Repeated separately with counters at native entry, direct publication
(per link), finish, call and effect callbacks. Compare the same build
with scalar leaf projection disabled. In each of fourteen unobserved
invocations open hashing publishes 4,001 → 1 links and 4,002 → 2 effects.
Standard still publishes 10,010 links with 8,009 call callbacks and
4,042 → 42 effects. Both eliminate 4,000 hash callbacks. In the CLIF,
VCode and relocated text for insert_hashed, an indirect call remains but
receives the carrier and bits instead of publishing roots. Body text
1396 → 1412 B, whole image 148524 → 148524 B. JIT setup including
verification and link 84.93 → 84.42 ms. Diagnose guard protocols, missing
read composition and frame costs next.

Checks passed for canonical and optimized projections in both policies,
ABI result, SDK integer/float, retained closure, frontend-free standard
contracts (`scripts/check_features.py --standard-only`), fixture formatting
and all local implementation gates. An initial SDK filter selected zero
frontend-free cases. Only the standalone consumer runs that target.
Independent review checked sign extension, tags and string hashing.
Compared the previous and current atom implementations with 65,536
deterministic inputs per carrier including character failures, plus four
tuple folds containing empty, ASCII and multibyte text. All matched.
Full tests, cross-target and AOT execution remain CI scope.

### JV13 Cooperative cancellation

```mermaid
flowchart LR
    A[Current call with logical headroom] --> S[Single direct scalar summary]
    S -->|miss or overflow| C[Original call owns its poll]
    S -->|private result| P[Poll original call PC once]
    L[Taken loop edge] --> P
    P -->|cancelled| F[Publish exact frame and origin]
    P -->|continue| R[Commit result or take edge]
```

The [token](../crates/kagari-base/src/cancellation.rs) only reads a
[Rust 1.100 OnceLock](https://github.com/rust-lang/rust/blob/1.100.0/library/std/src/sync/once_lock.rs#L172-L186)
and an atomic flag. A missing state can become initialized at any time.
Never sample once per invocation. A successful poll needs no PC lookup,
frame publication or bank change. A failing poll keeps the sticky failure
and original error path. A pure scalar leaf may perform private work before
its one poll, as a checked failure discards everything and delegates to
the original call. Keep nested calls, receiver prefixes, stores, hash
effects and Native boundaries. A fixed constructor has no implicit
cancellation edge. Independent guards still control reservation.

Four pairs of the [embedding worker](../benchmarks/README.md#jit-isolation-controls)
against JV08, cancellation enabled on both builds. Same order and units
as JV09. Direct 27.61 → 14.27, helper 554.56 → 23.22 (552.54–567.08 →
23.10–23.55), 5,001 → 1 physical entries. The extra 5,000 call polls
cost about 9 µs together with admission and code layout. Registered helper
23.04 before / 23.14 after update. Plain struct 228.36 → 41.02 before,
335.70 → 41.03 after. Reference array 228.61 → 54.30 before, 228.37 →
54.19 after. Scoped read 254.81 → 234.93 before. Plain prepare increased
1.82 → 2.18 ms with more code generated. Recheck in integrated runs.

Both modes passed the leaf PC, overflow snapshot, staged-call and
back-edge probes and eight SDK checks. Cancellation additionally passed
five dynamic/Host/retained-body and four Runtime checks including successful
poll with GC due. Independent review checked the single-poll argument
and stage recovery. Local implementation gates passed. Other platforms,
full workspace tests and exhaustive combinations remain CI work.

### JV14 Scalar tail restart

[LLVM 19.1.7](https://github.com/llvm/llvm-project/blob/llvmorg-19.1.7/llvm/lib/Transforms/Scalar/TailRecursionElimination.cpp#L472-L518)
uses a one-time entry and loop-carried SSA values. In Kagari the first
certified site still asks Runtime to select the active implementation,
publish pending frames and record tail elision. Only its actual restart
proves subsequent self calls in this frame may jump directly. The
[verifier](../crates/kagari-bytecode/src/verify/tail.rs) excludes nonordinary
entries and all roots. No managed Guard can attach to this caller, and
publication cannot change an adopted image in flight. Arguments use
the same parallel snapshot, with a poll at every retry when enabled.
The fact does not survive a return. There is no new persistent state.

Four pairs of the [micro worker](../benchmarks/README.md#jit-isolation-controls)
on identical KBC as in JV09. Use `--only=tail_recursion,call_one_arg_scalar,call_multi_arg_scalar`,
reversing cases in pairs two and three. Default against JV12, cancellation
against JV13. For 1,000 tail calls, JIT µs 36.04 → 2.85 (35.75–36.88 →
2.83–2.96), cancellation 35.81 → 3.52. The two ordinary scalar controls
changed by less than 0.2% on JIT. All oracles and frame probes passed.
The parallel snapshot still makes a round trip through the native stack.

The ABI test checks the first bridge, signed-zero permutation, decline,
first and later cancellation and unwritten output. The SDK checks elision
at the exact same overflow PC across two invocations. These, ordinary
stack exhaustion and workload counts passed in both modes. Independent
review confirmed the guard and activation constraints. Structure, fmt,
Clippy and diff passed. Cross-target and full suites remain CI work.

### JV15 Common interface actions

[LLVM 20.1.8 whole-program devirtualization](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/IPO/WholeProgramDevirt.cpp#L9-L21)
needs a complete set of targets to derive a uniform return. Kagari
uses the current installation to bound the set. The result can differ
on every call. Only the action is shared.

```mermaid
flowchart LR
    V[Verified physical tables] --> I[Temporary index by exact view]
    I -->|all suppliers agree| A[Single existing InlineCall]
    I -->|incomplete, mixed or Native| C[Ordinary selection]
    A -->|active image and admitted| L[Read live receiver]
    A -->|miss, observed or retained| C
    U[Update] -->|new image and rebuilt plans| I
```

[Projection](../crates/kagari-bytecode/src/native/jit/substitute.rs)
requires identical operations, field layouts, argument shifts, result,
entry depth and both bank extents across all suppliers. A ninth entry
rejects the group. No persistent cache or new operation. The
[linker](../crates/kagari-runtime/src/code/interfaces.rs) relocates aliases,
requires suppliers for all old applications and checks the prior slots.
A view adjustment needs ordinary selection. An old closure's saved box
therefore uses today's method even when a new method changes only a field
ordinal. Keep the separate unique-constructor proof for mixed groups.

JV14 vs JV15, four pairs as in JV14 on interface_poly, closure_stateless,
closure_captured_read and closure_captured_cell. For 50,003 rotations
of three getters, JIT 5887.90 → 125.44 µs (5848–5979 → 125–132).
VM 1868.75 → 1856.06. JIT preparation 1.89 → 1.82 ms and 3528 → 3692 B.
Closure controls varied by up to 2.61%. Oracles and route probes passed.
This beats the indirect control but still costs 3.98× the promoted one.
Dissimilar methods remain dynamic. Independent review and five SDK tests
in both policies covered updates, retained closures, shallow frames,
observation and dynamic forms. Fixture and local implementation checks
passed. Full and cross-platform tests remain CI scope.

### JV16 Compose bounded reads with one recovery edge

LLVM 20.1.8 [separates guards from outlined work](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/IPO/PartialInlining.cpp#L133-L152).
Kagari already owns the complete original call. For example a Vec
read calls a guard, reads the buffer and may trap. The earlier
[region](../crates/kagari-codegen-cranelift/src/jit/compact/lower/region.rs)
rejected both the guard's failure block and the installed read. Now
all nested pure operations share the outer recovery PC, including
previously substituted scalar actions and field reads. Read private
staged slots from the immediate caller's SSA values. A terminal trap
block transfers to the original call **before** executing any part of
that block. No predecessor can have committed. A terminal scalar store
remains exclusive to an outer return. Charge nested depth and bank
ends, keeping the three-level and 24/128 budgets. No new representation.

JV15 → JV16 on the same micro protocol as JV14. Vec index 719.79 →
264.21 µs, get 1124.13 → 306.19, iter 1557.60 → 1113.40, each 2737.19 →
1798.65, push/pop 19868.83 → 19217.15. Get preparation 38.42 → 38.13 ms,
93040 → 92388 B. Buffer read, Option/Result chains and field controls
changed by less than 3%. JV12 collection protocol, growing Vec 218.67 →
189.21 and full standard map 1285.17 → 1252.52. JV10 two-pair full JIT
screen −0.22% overall, Havlak −3.65%, DeltaBlue −1.50%. The local
improvements leave most end-to-end cost intact. Investigate publication,
reference traffic and arithmetic next.

All oracles and frame probes passed. Nine SDK and three backend tests,
the mixed nested guard in both cancellation modes, fixture formatting,
structure, fmt, Clippy and diff passed. The new case distinguishes
a caller mutation from one on the trap path and checks vacancy, full
width bounds, overflow and depth. Independent review confirmed no
commit before replay. Full and cross-platform suites remain CI work.

### JV17 Bounded range proofs after substitution

A checked `i + 1` on the true edge of `i < n` fits even for the
largest signed bound. The first step and any other incoming edge need
their own proof. See [HotSpot 17.0.7 counted loop checks](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/loopnode.cpp#L1243-L1291)
and [LLVM 20.1.8 bounded lattice widening](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/include/llvm/Analysis/ValueLattice.h#L331-L360).
[Range analysis](../crates/kagari-codegen-cranelift/src/jit/compact/lower/ranges.rs)
uses a single signed interval per finalized CLIF SSA value, including
actual recovery edges after inlining. Join edge arguments, widen growing
endpoints, intersect with that edge's guard and compute exact mathematical
bounds in i128. Rewrite only at a fixed point. Discard incomplete proofs
after eight scans, skip functions exceeding 8192 values, instructions
or total edges plus arguments. No additional persistent IR or metadata.

JV16 → JV17, JV14 four-pair protocol on default, source forms and selected
micro workloads. Checked arithmetic 46.96 → 33.63 µs (1.07× JV11 raw),
calls 18.13 → 8.23 (1.30×), branches 246.35 → 235.90 (1.15×), direct
form 23.90 → 20.73, helper 24.29 → 24.42 and direct field 37.27 → 22.69.
AArch64 arithmetic shrinks 124 → 104 B, with a plain increment and
a checked sum. The bounded inlined product becomes a multiply-add and
loses its redundant remainder. The fallback still calls out. Unconstrained
helper results and repeated receiver validation remain expensive. Packed
array 157.60, flat fields 189.96 and f64 110.79 still miss by large margins.

Six backend tests (including independent CLIF verification), seven SDK
cases, six cancellable cases, checksums and probes passed. First-step
overflow, exit, negative operands and non-unit strides retain faults.
Independent review prompted the edge budget. Structure, fmt, Clippy and
diff passed. Full and cross-platform suites remain CI work.

### JV18 Script integer overflow

The user advanced [the queued language change](llvm-aot-design.md#integer-overflow-policy)
independently of LLVM. Follow [Cargo profile defaults](https://doc.rust-lang.org/cargo/reference/profiles.html#overflow-checks)
and [Rust operator boundaries](https://doc.rust-lang.org/reference/expressions/operator-expr.html#overflow)
as reviewed on 2026-12-14. Kagari owns [script traps, shift validation and
required constants](spec/value-semantics.md#explicit-integer-arithmetic).
The existing SDK already selects optimized passes by default. Keeping the
script profile separate preserves its checked semantics at that same pass
level. Switching host profiles cannot change the script.

```mermaid
flowchart LR
    S[Script profile and override] --> P[MIR program policy]
    C[Required constants] -->|always checked| M[Typed MIR]
    M --> F[Scalar evaluation and folding]
    P --> F
    P --> K[Compact graph]
    F --> K
    K --> W[Tagged graph root and fingerprint]
    W --> V[Verified program]
    K --> V
    V --> L{First link or policy matches}
    L -->|yes| R[Image and prepared functions]
    L -->|no| X[Reject before publication]
    V --> J[JIT and offline body projection]
    R --> I[Interpreter and substitutions]
    J --> A[Width-exact native code]
```

The executable graph owns one resolved [policy](../crates/kagari-types/src/arithmetic.rs).
MIR folding and portable execution use the same admitted scalar evaluator.
Ordinary operators no longer have names suggesting an explicit checked
method. AArch64 returns to Rust before committing an overflowing update.
In the wrapping profile the original PC resumes with exactly one write.
Native lowering emits a plain operation directly. An unproven wrap resets
range knowledge. The graph flag is inside the [fingerprinted header](spec/bytecode.md#current-in-memory-shape).
An archive can share identical record bytes. The whole artifact selects
semantics. No per-actor configuration, extra instruction tags or alternate
wire reader. Reject mismatched images before publication, including when
the static initialization recipe is unchanged. Slot sizes, allocation,
resource accounting and index bounds stay checked. Independent review
found counters whose contract explicitly requires exhaustion. Preserve
these in [iterator methods](../library/core/core/iter.kgr) and
[structural edits](spec/collection-access.md). An initial non-generic helper
in Core iteration forced every scalar program to import a failure provider,
breaking two unbound interpreter fixtures. The compiler seeds such bodies
even when they have no callers. Instantiated methods can belong to other
modules, so the typed, diverging Core failure entry needs public visibility.
It raises a script overflow. A private entry failed independent visibility
verification. Nothing changes in verification or required provider selection.

Moving the increment to a shared Alloc function let JIT inline it, but
the VM paid a script call per change. Four JV14 pairs against JV17 raised
VM Vec push/pop time 14.5% and growing Vec 9.2% (JIT −0.2% and +1.9%).
Keep the guard at each revision commit. For example, a Vec computes
the candidate before changing the backing store. A checked overflow
already traps there. In wrapping mode a zero candidate uniquely identifies
exhaustion, so only that edge calls Core. No extra script frame or
per-container counter policy.

With these local guards, repeat the same four pairs against JV17.
VM increases for push/pop and growing Vec fall to 1.35% and 2.32%.
JIT changes are +0.87% and +0.77%. Full map +2.45% VM and −0.31% JIT.
The guard is deliberately local to each commit point until a general
abstraction can remove the call without changing failure order.

Repeat JV11 on the JV08 machine, locked Release, default features and
parallelism, sequential warm execution with policy-specific saved KBC.
Use the same [isolation controls](../benchmarks/README.md#jit-isolation-controls)
including `--overflow-checks=off` on **both** workers for wrapping.
The last column compares each JIT median to the fastest corresponding
CLIF median across all three settings and the JV11 variants. Times in
µs, checks on / off. The promoted field control is included. Its
two-slot equivalent takes 31.51 / 31.64. Neither models managed allocation.

| Kernel | JIT | Raw | Ratio |
| --- | ---: | ---: | ---: |
| Arithmetic | 32.63 / 31.92 | 31.33 / 31.60 | 1.04 / 1.01 |
| Branches | 231.71 / 218.13 | 203.77 / 202.45 | 1.14 / 1.08 |
| Removable calls | 8.13 / 12.75 | 6.29 / 6.37 | 1.29 / 2.00 |
| Fibonacci | 115.29 / 118.29 | 23.07 / 22.51 | 5.00 / 5.26 |
| Float | 109.08 / 108.83 | 46.93 / 47.36 | 2.32 / 2.30 |
| Packed i32 | 156.29 / 122.17 | 31.45 / 31.61 | 4.97 / 3.86 |
| Flat fields | 190.25 / 166.08 | 31.30 / 31.59 | 6.08 / 5.26 |
| Direct / generic / field recurrence | 20.38–20.42 / 20.33 | 18.76 / 18.86 | 1.09 / 1.08 |
| Helper recurrence | 23.79 / 20.33 | 18.76 / 18.86 | 1.27 / 1.08 |
| Interface recurrence | 25.13 / 22.13 | 18.76 / 18.86 | 1.34 / 1.17 |

All checksums and native probes passed. A deliberate policy mismatch
on the saved step_call artifact failed before sampling. AArch64 arithmetic
104 → 72 B drops flag materialization and the cold PC. Fibonacci
912 → 844 B retains the 320 B stack bound, both child protocols and 60
SP-relative references. Removing checks changes the shape of the calls
loop. Its forwarded index widens again at the join, reintroducing two
signed divides (8.125–8.250 → 12.708–12.875 µs). Fix this before using
the profile as a basis for further optimization. Compare semantics with
the [paired protocol](../benchmarks/suites/awfy/README.md#paired-runtime-changes).
Crossing a policy boundary cannot contribute to an optimization result.

JV08 → JV18, checked end-to-end builds (`--compare-producers`, JV10
two-pair full settings). Identical input digests, nine changed artifacts
per build comparison, all 14 oracles and route probes passed. VM
micro / macro / all 1.003 / 1.004 / 1.003, maximum Storage 1.029
(1.011–1.047). JIT 1.012 / 0.996 / 1.007. No full-suite speedup here.

Local evidence includes constant diagnostics, MIR folding and deletion,
malformed wire roots, round trips, AArch64 resumption, portable dispatch,
actual native arithmetic, cancellation, CLI profile precedence, app and
package loading, reload rejection and reuse. Exercised the stripped language
witnesses, standalone tiered JIT with both cancellation configurations and
the frontend-free Standard consumer. Image regeneration and comparison,
fixture formatting, Python benchmark and feature tests (two platform
skips), structure, fmt, workspace Clippy and diff passed. Windows x64
MSVC AOT execution, other machines and full suites remain CI work.
The eight-crate inventory is now 120,221 non-test src and 90,511 test
lines (+683 production since JV08, including the intervening JIT work).

### JV19 Preserve facts across scalar joins

The same loop index reaches the fast and fallback returns of an
inlined call. Passing that index through another block does not produce
a new endpoint. Widen at instruction results and merge forwarded block
arguments directly. Keep the JV17 scan limit and require convergence.
An additional forwarding edge in the existing induction test reproduced
the lost bound before the change.

Carry integer bit patterns across same-width floating bitcasts in this
same analysis. Follow LLVM 20.1.8's [negative unit product](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/InstCombine/InstCombineMulDivRem.cpp#L873-L876)
and [negated summand](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/InstCombine/InstCombineAddSub.cpp#L1816-L1819)
rules together. For `x * -1 + y`, the sign flip is exact, including
both zeros and infinities. Use `y - x` only for a single-use term
when every incoming factor has the exact bits. Keep one arithmetic
operation for NaNs under [Kagari's rules](spec/value-semantics.md#utilities-bounds-and-exact-bits).
No arbitrary reassociation, contraction or change to bit transport.

JV18 → JV19, four pairs per policy on the JV17 protocol. Checked
branches 233.50 → 220.98 µs (1.08× raw), calls 8.04 → 8.06 (1.28×).
Wrapping calls 12.75 → 6.52 (6.46–6.58, 1.02×). Final AArch64 text
uses one unsigned divide, down from two signed divides, 288 → 276 B.
The float loop takes 110.35 → 46.71 (46.67–46.79) with checks and
109.00 → 46.85 (46.83–47.08) without. Both match the JV18 controls
within 2%. The unused multiply in CLIF is absent from VCode and native
text, now 76 B versus 88 B. The loop executes one dependent subtract.

Three range tests with CLIF verification, six actual-native SDK cases
with and without cancellation, checksums, route probes, structure, fmt,
workspace Clippy and diff passed. Coverage includes conflicting phi
inputs, multiple uses, signed zero, subnormal, infinity and signaling
NaN. Full suites and other platforms remain CI work.

**Overflow control after the fix.** Same JV19 binary twice with
`--full --engines vm,jit --runs 4 --warmups 2 --samples 3 --compare-overflow`.
Both sets of 14 artifacts prepared before timing. All oracles and probes
passed. Geometric means of per-case paired time ratios (off/on), VM
micro / macro / all 1.0000 / 1.0008 / 1.0003, JIT 0.9553 / 1.0020 /
0.9717. Sieve JIT 106.19 → 78.03 ms (0.731–0.736). Havlak 0.961–1.034.
Checking explains little of the macro gap. Retain checks in the main
comparison. These results supersede the preliminary provider build.

### JV20 Reuse verified constructor facts

For `a[i] += 1` on a fresh fixed array the JV19 code checks the same
root and header before both read and write. Two pointer loads per access
recover an object the allocator just put in a live local. The index,
element contents and pending overflow can change independently.
Follow [HotSpot 17.0.7 allocation length forwarding](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/memnode.cpp#L2405-L2428)
and [LLVM 20.1 non-relocating GC](https://releases.llvm.org/20.1.0/docs/Statepoints.html#simplifications-for-non-relocating-gcs).
Kagari keeps its own visible roots and needs no relocation records.

```mermaid
flowchart LR
    F[Verified CFG and slot effects] --> U[Reference definitions and uses]
    U --> C[Closure and interface origins]
    U --> O[One outgoing read]
    O --> G[Existing guarded getter]
    U --> D[Sole writer with direct uses]
    D --> P[BindAllocation in JIT projection]
    A[Reservation or Runtime allocation] -->|success| R[Continuously live local root]
    R -->|publish before collection| GC[Actor GC]
    R --> P
    P --> S[SSA object base and fixed extent]
    S --> T[Direct field or indexed transfer]
    T -->|guard miss before write| H[Original effect and PC]
```

The [receiver analysis](../crates/kagari-bytecode/src/verify/receiver.rs)
reuses the two existing sweeps and replaces the separate read-count scan.
One sparse constructor table belongs to the sealed product and ends at
link. Single ownership of a **definition** never implies an unaliased
object. Definite initialization and the absence of any competing writer
prove dominance, even with back edges. The [lowerer](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs)
keeps only the exact caller's SSA values during compilation. Independent
review identified the [nonmoving base exception](spec/jit.md) needed by
the callback contract. Leave roots intact, reborrow the banks after
collection, and never promise immutable contents or a stable interior
address. Offline projection keeps the canonical accesses.

Four JV14 pairs on identical JV18 KBC against JV19. Checked JIT µs,
packed i32 154.88 → 62.71 (62.42–68.54), reference array 143.19 →
58.42, flat fields 186.15 → 46.73 (46.71–46.75), nested fields 224.98 →
192.00, getter 68.10 → 33.21. Wrapping packed 119.92 → 47.04, flat
163.00 → 31.25. JV12 reserved expanded Vec 15.25 → 8.48, growing
20.63 → 12.90. Standard Vec growth and full map within 1%. AArch64
packed / flat 1116 / 1056 → 736 / 388 B. No header loads in the hot
loops. Two bounds checks and a checked counter still remain on the
packed path. Only the outer object is proven in the nested case.

Option chain 116.48 → 124.27, repeated over six pairs (+6.6%). Identical
projection, CLIF, VCode and 572 B of finalized text. In a diagnostic
build vary Cranelift `log2_min_function_alignment` over 0, 4, 5, 6, 7.
Rotate the first setting for four rounds and reverse alternate rounds.
With identical Option bytes, respective medians 124.27, 116.42, 116.46,
124.21, 116.42. All packed and flat medians within 0.2%. Layout
sensitivity warrants reducing the executed work, not prescribing a
global padding policy from one case.

Four projection cases, 14 SDK native cases, four with cancellation,
fixture formatting, checksums, native probes, structure, fmt, workspace
Clippy and diff passed. Witnesses include temporary writes, incoming
roots, late competing writers, a repeated dynamic extent with a live
old alias, the first invalid element after advancing the count slot,
GC, pending calls and Host reentry. Full suites and other targets remain
CI work.

### JV21 Prove the taken edge and keep failures cold

In `a[i & 255] += 1` on a fresh 256-element array the two accesses
share the extent. Neither the element value nor the counter is
implicitly bounded by this mask. Extend [JV17](#jv17-bounded-range-proofs-after-substitution)
on finalized CLIF. Replace a single-use unsigned less-than branch
with its **true** edge, including its arguments, only when the entire
signed index interval is nonnegative and ends below every possible
length. Retain the full carrier through this proof. For a separate
`JumpBack` carry the signed comparison bound only to the same SSA value,
through one block entered exclusively by the true edge. Count every
incoming edge including duplicate destinations in the existing bounded
scan. A compiler poll with another conditional exit can still block
the proof. A missing proof leaves the original checks and PCs intact.

[Cranelift 0.137.1 cold blocks](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/frontend.rs#L355-L361)
guide machine layout. An edge argument defined before the branch
previously cost two AArch64 moves on **every** checked update. Materialize
the precise status in a cold successor, retain one shared error return,
and leave speculative misses and dynamic helper statuses unchanged.
The [AArch64 backend](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/aarch64/lower.isle#L3100-L3110)
still materializes an overflow flag. Verified `adds, cset, tst, b.ne`
in VCode and final text for the element update. No counter overflow
branch or bounds branches remain there.

Same JV14 protocol with JV18 KBC, four pairs per step. Bounds alone
reduced packed i32 / reference array time from 62.56 / 58.40 to
56.92 / 50.67 µs. The unique predecessor rule took 56.96 / 50.65 to
47.40 / 46.83. Cold status took checked calls from 8.06 to 6.46 and
flat field updates from 46.77 to 31.40. Packed / flat text changed
from 736 / 388 B at JV20 to 404 / 364 after the proofs and 420 / 372
after the split. Result chain regressed 147.50 → 155.40 µs on that
last step. Discarded a separate widen-then-narrow simplifier. It kept
both address calculations and packed time went from 47.08 to 47.94.

#### Selective Cranelift optimization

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

```mermaid
flowchart LR
    V[Verified image] --> L[Lower body and guarded substitutions]
    L --> R[Budgeted SSA proofs]
    R -->|Selected loop or expanded JIT body| E[Cranelift e-graph]
    R -->|Other functions and AOT| M[Module definition]
    E --> D[Reuse dominating outcomes]
    D --> M
    M --> S[Final frame and code bounds]
    S --> I[Image-owned executable entries]
```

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
chains, interface polymorphism, f64, step call and getter. Compare
integrated AWFY again after the shared MIR change.

Independent review checked duplicate targets, aliases, work limits,
callback barriers and ordering of Cranelift passes. A focused pre-fix
case retained the checked increment on a unique true predecessor.
Eight codegen cases, 13 SDK cases and four with cancellation passed,
including exact trap sites, signed elements, high indices, effect
order, pending roots, source-free execution and reentry. Structure,
format, workspace Clippy and diff passed. Full matrices remain in CI.

### JV22 Promote complete private scalar layouts

Extend [JV07's private field promotion](../crates/kagari-mir/src/passes/memory/constructors/private.rs)
from one slot to a complete admitted layout. As in
[Rust 1.90 SROA](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/sroa.rs),
account for all uses before splitting. Kagari additionally requires
a same-module, non-suspending ordinary body, no observed stop, exact
semantic scalar types, no escape even via edge arguments and a direct
write. This consumes an already verified source body, never imported
KBC. A wrapper storing a reference still needs independent admission.

```mermaid
flowchart LR
    V[Verified MIR after local copies] --> U[Complete use counts]
    U -->|Private scalar fields| S[One temporary home per slot]
    S --> P[Existing SSA placement]
    P -->|All promoted| M[Scalar joins and edge arguments]
    P -->|Soft skip| R[Restore original columns and replace sites]
    U -->|Other use| O[Original operations]
    R --> O
    O --> B[Ordinary verification and Compact emission]
    M --> B
    B --> I[Interpreter]
    B --> J[Verified native projection]
```

For `Pair { right: b(), left: a() }` keep evaluation in that order,
then initialize the homes in layout order. A swap on a back edge
passes the two old SSA values simultaneously. Temporary homes occupy
unused bits in existing verifier words. Expand each affected block once,
preserving scopes and spans. Preflight all expansion work before moving
any column. On a placement skip remove the inserted rows before undoing
the replacements. Both paths discard all temporary homes. No new opcode,
permanent metadata or Runtime cost. Saved storage follows the
[physical heap rule](spec/runtime.md).

Strengthened the existing field test with the reversed initializer and
swap. The old implementation passed zero instead of two arguments.
The skip case now checks two shifting sites in one block. Independent
review checked complete uses, owner, admission, placement and rollback.
Six MIR cases and eight SDK cases passed, including actual native
execution, alias invalidation, traps, source forms and pending GC.
Structure, format, workspace Clippy and diff passed.

Four JV14 pairs with separately emitted KBC against JV21. Nine of 46
products changed under each policy, all sharing the data module, up
16–22 B. Checked flat fields VM 422.23 → 290.02 µs (287.88–292.67),
JIT 31.27 → 31.23. Wrapping VM 423.23 → 291.60. The body fell from
372 to 172 B, stack bound 176 → 128 B. Checked CLIF, VCode and text
contain no heap access in the loop. The nested wrapper retained its
allocation and 176.50 µs execution. Packed, Option and Result bytes
were identical across producers, so no attribution for Result's
131.98 → 124.21 change. All 14 full AWFY KBCs matched JV20 exactly.

Combined JV21–22 vs JV20, same full AWFY screen with both engines and
independent producers. All native probes passed. Paired micro / macro /
all JIT ratios 0.985 / 0.993 / 0.988, VM 1.000 / 0.997 / 0.999.
NBody 97.97 → 87.11 ms, Queens 103.61 → 105.76, Havlak still 960.24.
The 204.33 ms JIT geometric mean is 8.60 times the JV08 HotSpot
reference (separate runs). The main constraint is still managed work.
Production inventory 120,638 effective lines (+1,100 since the audit),
including 12,709 in MIR and 4,309 in the backend. Continue with matched
collection controls and removal of the direct-call shadow.

### JV23 Packed collection controls

Extend [raw CLIF and MatchedRunner](../benchmarks/README.md) with the
reserved vector and two open-table streams from script_collections.
Same JV08 machine and release build. Separate preparation, use fresh
processes for each configuration, check the route outside execution.
Rotate none, speed, speed_and_size, JDK 17 reused, JDK 17 fresh and
script by two positions per round, reversing group order on odd rounds
and case order in the middle two. Four rounds. One JVM per case.
Use the existing 20 ms batch calibration, six warm batches and eleven
samples for CLIF and Java, three warmups and eleven calls per script
case. Compare process medians in µs per invocation. Separate HotSpot
compilation logs show level 4 normal entries for both methods on all
three reuse inputs. The map stride is a runtime argument. All three
sizes and sums matched (1,000 entries, 141,985 or 47,995). Verify
the exact key positions and empty buckets independently after timing.
Test the CLIF collision limit separately.

| Kernel | Raw best checked | HotSpot reuse / fresh | Expanded VM / JIT | Methods JIT | Standard JIT |
| --- | ---: | ---: | ---: | ---: | ---: |
| Reserved vector | 2.088 (2.085–2.092) | 1.390 / 1.504 | 58.10 / 7.63 | 22.92 | 183.13 |
| Stride 17 | 4.269 (4.267–4.271) | 3.077 / 3.172 | 101.33 / 28.79 | 45.69 | 1203.63 |
| Stride 8 | 7.909 (7.795–8.020) | 9.470 / 9.278 | 186.85 / 53.75 | 70.79 | 1194.67 |

The raw checked winner was none for all three. The two map controls
share the same machine entry, occupancy and linear probing. Hashing
the original keys instead changes collisions. The protocol-based open
table took 135.19 µs at stride 17. The standard map changes both the
algorithm and abstraction costs. Do not count its full difference as
an optimizer gap. Even with no method calls in the inner script loops,
the vector retains its mutable wrapper and explicit logical bounds.
The fixed array alone measured 2.77 µs. Investigate reference-bearing
constructors and cold growth edges after the call transition.

A second four-round rotation used the three CLIF levels with checks
on then off. All public test inputs satisfy the checks. Vector entries
are at most 289 and map entries at most 97, with at most 1,000
summands. The nontrapping CLIF is thus a stronger valid reference
on these inputs. Best vector / stride 17 / stride 8 medians 1.948 /
3.564 / 7.013 µs, all none (checked 2.084 / 4.272 / 7.791). Relative
to these bounds, expanded checked JIT is 3.92 / 8.08 / 7.66 times as
slow including managed setup. No change to general language arithmetic.
Both policies at all three levels, script checks, fresh and reuse JVM
oracles, javac lint, structure, format, workspace Clippy and diff passed.

### JV24 Place direct children in admitted Scratch

[Lua 5.4.9 precall](https://www.lua.org/source/5.4/ldo.c.html#luaD_precall)
places a callee over already staged arguments after checking stack
space. Kagari has separate rooted and scalar banks and must reconstruct
precise, versioned logical frames. Share [placement and limits](../crates/kagari-runtime/src/vm/call.rs)
with ordinary admission. Use one scalar result word for snapshots,
banked calls and direct calls. Preserve caller snapshots when later
arguments mutate earlier sources. An empty scalar snapshot still has
a non-null address. See the [actual call graph](architecture/runtime/calls.md#same-image-machine-calls).

Delete JitLink, native child shadows, list reversal and two copies per
published frame. Use the high end of the spare CallFrame allocation for
parent PCs. With S spare frames of F bytes and i already consumed,
i × F ≤ S × (F − 4) + i × 4, so writing at most i new frames at the low
end cannot overwrite any unread PC. Align for u32. Obtain addresses
from [Vec allocations](https://doc.rust-lang.org/std/vec/struct.Vec.html#method.as_mut_ptr).
Keep Rust slice access within initialized lengths and follow the
[set_len contract](https://doc.rust-lang.org/std/vec/struct.Vec.html#method.set_len)
after the last child. Complete ends fit before each call. Every start
lies inside or immediately after the parent's initialized extent.
Thus the windows cover each extension without holes. Keep execution
and nested leases pinned. A successful helper may grow storage and
renews all addresses. A pure lookup, allocation reservation or
cancellation poll cannot expose unpublished roots.

A wide → narrow → wider test forces collection with the only live
string in the last child. Check both parent PCs, the skipped root,
a scalar suffix outside the original length and both returning roots.
A real callback distinguishes two sibling calls to the same child.
Exercise the exact depth limit, failure PC and reuse after rejection.
A stale JV16 test expected two warm entries before reload. Reproduced
one with the complete JV24 code change removed. The current closure
composes the nested scalar action. Assert six observed cold entries,
one warm (three with cancellation) and three after publication, plus
the new result. Independent review checked capture placement, growth
under reentry and publication order.

Four JV14 pairs vs JV22. Removing the shadows reduced Fibonacci
116.25 → 106.69 µs, arrays 376.56 → 349.46, maps 1206.46 → 1108.56,
Vec push/pop 18846 → 17162. JV12 standard map full 1207.25 → 1113.56,
hit 302.65 → 277.13. Shared return storage removed 28 more lines with
original cases within 1% of the first implementation. The Fibonacci
body now uses a 224 B bound (320 before), text 924 B (912 before).
Original suite text 156148 → 155156 B. Preparation within 1% per step.

Same full screen as JV22, two pairs against JV22. VM micro / macro / overall
1.003 / 0.998 / 1.002. JIT 0.988 / 0.953 / 0.975, overall 204.00 →
198.93 ms, including Havlak 958.63 → 907.35 and Richards 491.46 →
464.45. Towers 208.27 → 213.68. Separate instrumentation on a warm
full input counts direct children / published children. Richards
24,074,701 / 1,021 and List 8,509,501 / 6,001 warrant a cheaper direct
protocol. Havlak 15,321,160 / 5,698,310 and JSON 6,419,401 / 4,386,701
also need fewer stateful callbacks. Instrumentation counted each
successful publication step independently of elapsed time.

Eight Runtime, five codegen, 15 SDK and six cancellation SDK cases,
fixture formatting, structure, format, workspace Clippy and diff passed.
Other platforms and complete suites remain CI work.

### JV25 Carry call credit and both results in machine values

After JV24 even a scalar child loaded the caller's arguments, published
a scalar word and terminal PC in memory, and wrote and restored a
shared credit word. A caller with two children then had to invalidate
the first PC before it could fault itself. Keep just one C protocol
for Runtime and AOT. Use a private signature between functions in one
pinned JIT image. See the [call graph and ownership](architecture/runtime/calls.md#same-image-machine-calls)
and [declarations](../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs).

[Wasmtime direct calls](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/cranelift/src/func_environ.rs#L1829-L1885)
add explicit context operands to user values. Kagari has one invocation
and a conservative four-lane resource bound. Supply the child's reduced
bound as an SSA value. The caller's bound remains valid after any
successful helper because backing storage cannot shrink below the
admitted capacity. This also applies to siblings after publication.
Keep the platform convention. Cranelift 0.137.1 can return two integer
words on [AArch64](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/aarch64/abi.rs#L161-L201)
and [x64 including Windows](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/x64/abi.rs#L987-L1023).
Rust never calls this pair signature. The adapter returns a C status
and writes only a successful outer result. Compare the whole control
word to the verified terminal set. A nonzero high half precludes a
match even when the low half happens to be a valid PC. The ordinary
finish callback still owns published children and pending faults.

Four JV14 pairs on the JV24 products. Passing up to two scalar words
unconditionally cut Fibonacci from 106.67 to 97.12 µs but raised the
removable call loop from 6.46 to 7.23. CLIF carried the limit unchanged.
AArch64 VCode and final text moved it from x25 to x2 and back, with
an extra jump per iteration. Using the bank for all inputs recovered
6.65 but lost 6.6% on recursion vs register inputs. Keep the bank for
loops and wider calls. Final loop 6.46 vs JV24 6.48, recursion 98.25
vs 106.65. Recursive core 892 B / 208 B stack bound plus 104 / 144
for its outer adapter. JV24 924 / 224. Stateless closure 46.96 → 31.46,
captured read 62.48 → 65.69, captured cell 140.04 → 134.06. Result
chain 124.23 → 131.96. Neither slower loop gained a machine child
inside its loop. Both still check the same capture or tagged storage
on every iteration. Their register and branch placements changed.
Revisit these costs with root and checked-layout facts.
Original / micro subset / forms preparation ratios 1.040 / 1.046 /
1.023, text 1.013 / 1.017 / 1.006. Adapters are still generated for
targets reached only by successful substitutions. Do not duplicate
the region selection pass to remove those. Revisit at call planning.

Full JV24 JIT screen, two alternating pairs per case. Micro / macro /
overall 0.980 / 0.960 / 0.973. 198.93 → 193.51 ms overall.
Richards 458.55 → 422.43, Towers 213.96 → 203.95, List 224.69 →
218.33. NBody 87.49 → 88.11. All 14 full native. Five codegen cases
including independent Unit success, adapter trap and parent PC checks,
17 SDK and six cancellation cases passed. Split specialization cases
from the over-limit codegen test module. Structure, format, workspace
Clippy and diff passed. Eight-crate inventory 120794 production,
90920 test. Independent ABI review checked capture arity, both machine
targets, failed returns and credit lifetimes. Windows execution remains
CI work. The gap to raw recursion is still over 4×. Remove writes of
dead scalar words and reduce pending metadata next to the larger
collection and String callback costs.

### JV26 Keep short Native reference results out of publication

JV25 improved the machine edges but Havlak still took 892 ms against
29 ms on warmed HotSpot. In an independent, untimed release worker
run one warmup and one full input from the paired KBC cache. Exclude
observation and count every `native_call` and `native_effect` by
caller and word PC. Read the number pending before the helper, then
identify the active frame and opcode after publication. Attribute that
many frames to the triggering site. Cross-check the sum against the
number of frames individually materialized by `direct::publish`.
Match Native slots to installed invokers and call sites after linking.
For example, Havlak's Buffer constructors triggered 5,104,974 of
5,698,310 published frames. Removing that trigger can move the cost
to the next stateful operation.

Follow [JV07 page ownership](#jv07-fixed-allocations).
[OpenJDK 17.0.7 array allocation](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/shared/memAllocator.cpp#L371-L390)
keeps layout initialization inside allocation before publication to a
concurrent scanner. Kagari's actor-exclusive heap can reuse its normal
array initializer between a successful existing-page reservation and
rooting. No GC can intervene. Check the entire u64 count, element kind,
layout, collection pressure, quota and page availability. Keep even
zero-length Buffer identities distinct. No collector state enters CLIF.

[V8 12.4 substrings](https://github.com/v8/v8/blob/12.4.254/src/heap/factory.cc#L977-L990)
reuse [single-character roots](https://github.com/v8/v8/blob/12.4.254/src/heap/factory-base.cc#L873-L882).
Kagari's [existing table](../crates/kagari-runtime/src/heap/storage.rs)
covers empty UTF-8 and ASCII, with no sharing on a finite quota.
Check the byte range before lookup, including zero-length intervals.
A subrange of a multibyte character must still fail. Use the exact
typed adapter on any miss. A callback with the same source signature
does not qualify. See [selection and transfer](architecture/runtime/calls.md#native-call-prepared-slots-and-mutable-services).
The installed slot and both bank coordinates are the only additional
arguments. One optional pointer in JitVmCtx serves both operations.

Isolate the two mechanisms on the JV25 inputs, two pairs per full case.
A Buffer-only trial with a dedicated callback reduced Havlak from
894.86 to 710.93 ms, DeltaBlue 197.05 → 184.22, CD 374.96 → 364.60
and JSON 594.54 → 583.91. It left only 12,377 of 2,009,480 Havlak
constructors on the ordinary path. Publication still reached 3,343,056
frames, including 1,952,228 from MakeClosure. JV12 standard map full
and Vec grow stayed within 1%. Replacing this dedicated callback
with the shared leaf and admitting short slices reduced JSON from
584.74 to 292.98 ms (ratios 0.499–0.503). Havlak 1.000, CD 1.009,
DeltaBlue 1.013. Discard the dedicated ABI.

Final vs JV25. Run `benchmarks/tools/awfy_pair.py` with saved workers
and `--full --engines vm,jit --warmups 1 --samples 2 --runs 2 --only havlak,cd,deltablue,json`.
These four inputs exercise both allocation-heavy and short-slice-heavy
sites. Use the last full input of the separate diagnostic worker for
counts. Each timed JIT case also passed the independent frame check.

| Case | VM time ratio | JIT ms before → after | JIT ratio range | Published frames before → after |
| --- | ---: | ---: | ---: | ---: |
| Havlak | 1.005 | 886.12 → 706.48 | 0.790–0.805 | 5698310 → 3343056 |
| CD | 0.987 | 374.30 → 359.51 | 0.958–0.963 | 797443 → 693390 |
| DeltaBlue | 1.000 | 194.21 → 186.13 | 0.952–0.965 | 601296 → 494175 |
| JSON | 0.970 | 593.59 → 292.21 | 0.489–0.496 | 4386701 → 913321 |

Ordinary slice callbacks 2848100 → 240800. JSON retains 449200
partial comparisons. CD still loads static references 1566708 times.
The nine micro probes (four Vec operations, two Strings, interface,
capture and Option) added 1.8% preparation and 1.0% text. Keep the
general Native call path for cancellation, conversions and misses.
The eight-crate inventory rose by 117 production and 11 test lines
to 120911 and 90931. Share repeated SDK linking setup across the
affected tests. Check oversized capacities, vacancies, invalid UTF-8
including an empty interior range, retained roots, original PCs and
finite quotas. Eight Runtime, twelve SDK and three cancellation cases
passed, as did fixture format, structure, Rust format, workspace Clippy
and diff. Broader suites and platform validation remain with CI.

### JV27 Keep the exact closure owner and reuse its layout

For `for_each(|item| total += item)` the callee can retain the
callback or invoke it zero times. The object and its allocation point
remain observable. JV26 published the pending callers to construct
even the smallest closure. Reuse the [existing allocator](architecture/runtime/calls.md#same-image-machine-calls)
and its page, pressure and quota checks. A private request carries the
class in its low byte and an optional one-based body index above it.
Only Runtime interprets this word. A body has meaning within the
pinned active lease. A retained caller, named function, issued handle
or cancellable capture walk uses the original PC.

[Rust 1.100 HashMap capacity](https://doc.rust-lang.org/1.100.0/std/collections/struct.HashMap.html#method.capacity)
guarantees room before insertion. The actor excludes concurrent mutation.
Check weak capacity first, then reserve. Initialize a valid empty header
before weak registration. Nothing can collect or run script before the
final header, captures and root are in place. On a miss the ordinary
constructor owns fallible metadata growth and fault order.
[FxHashMap 2.1.3](https://docs.rs/rustc-hash/2.1.3/src/rustc_hash/lib.rs.html#36-42)
keeps the same table and changes only the hash of allocator-minted,
nonmoving addresses. Keep external keys and script hashing separate.
The weak key expires before slot reuse.

Two JV26 pairs with reservation alone cut Havlak 721 → 538 ms and
DeltaBlue 184 → 145. Richards changed by under 1%. Changing just the
weak index then reduced Richards by 22%, DeltaBlue by 20%, Havlak by
13% and the JV14 `vec_each` loop from 1756 to 1262 µs. A shared
out-of-line reservation added a call and two lease loads even on ordinary
objects. Storage slowed by 5.7%. Splitting out registration reduced that
to 2.2%. Testing against the actual class count lets LLVM reuse the page
index check. The ordinary AArch64 path again has one range branch.

In the separated build mutable capture slowed from 133 to 141 µs.
The constructor runs before the loop. Its expansion changed allocation
of registers and alignment. The loop still tested a pointer and header
three times per iteration. [Exact carriers](../crates/kagari-bytecode/src/verify/structure/closures.rs)
and definite initialization distinguish cells from ordinary values
even when payload types agree. A cell can only come from construction
or an exact copy or capture. Ordinary parameters cannot supply one.
One scalar or reference word always fits the compact Fields layout.
Reference stores retain parking checks. A proven constructor or an
active-image dispatch hit identifies an exact capture prefix. Both
prefix counts fit a byte, well below the wide-tail threshold. Read
the current root on each call. Never cache a mutable cell value or
infer one instance from a body identity.

In CLIF and final text the checks disappear before the terminal store.
AArch64 core 616 → 424 B. The hot path still guards capacity, follows
the bank, receiver and cell loads, checks the addition and commits only
on success. A failure still enters the original call. Four JV14 pairs
vs JV26 on identical KBC. Mutable capture 135.67 → 49.90 µs (134.54–141.38
→ 49.83–52.25), immutable capture 67.27 → 31.88, no capture 32.10 →
32.00 and `vec_each` 1750.56 → 1206.85. Including enum, short-lived
struct, polymorphic interface and Vec iteration, measured preparation
123.64 → 124.28 ms total and text 275700 → 273480 B.

The JV26 diagnostic method on the separated build counted 1642393 →
4783 Havlak constructor effects and 408222 → 1668 in DeltaBlue. Total
published frames fell to 1654393 and 125612. Buffer copies still explain
1378799 of the former and static loads 71616 of the latter. With the
exact layout changes, a two-pair VM screen gave ratios 1.009 Bounce,
0.998 Storage, 0.949 Richards, 0.907 DeltaBlue and 0.970 Havlak.
JIT Storage was still 2.9% higher. Preserve the heap's non-null pointer
type through both allocation branches. The emitted Rust callback then
returns its existing pointer without re-encoding an optional raw pointer.

Four final JV26 pairs on the same five full inputs, JIT only. Each
fresh worker used one warmup and two samples plus a separate native
check. Ratios are after/before per pair. No observer during timing.

| Case | Before ms | After ms | Median ratio | Range |
| --- | ---: | ---: | ---: | ---: |
| bounce | 123.59 | 124.82 | 1.000 | 0.993–1.020 |
| storage | 251.61 | 252.61 | 1.004 | 0.997–1.012 |
| richards | 429.40 | 331.93 | 0.776 | 0.746–0.781 |
| deltablue | 185.74 | 115.48 | 0.622 | 0.598–0.630 |
| havlak | 708.87 | 472.45 | 0.664 | 0.641–0.679 |

Repeat the two apparent 4% JIT regressions with six separate JV14 pairs.
Interface, Vec iteration and the short-lived struct control measured
1.000, 1.006 and 0.999. Keep tracking them in integrated runs.
Independent review traced exact carriers through copies, suspension,
dynamic calls and retained bodies. Five Bytecode, two Compiler, twelve
Runtime, ten SDK and three cancellable SDK checks passed. They include
a plain reference substituted for a cell of the same type, releases at
sweep, exhausted weak capacity, old closures, active Host borrows and
effects before a trap. Rechecked four allocation and four native cases
after adjusting the internal pointer type. Structure, formatting, workspace
Clippy and diff passed. Production / tests 120980 / 90972 (+69 / +41).
Platform and broad feature validation remain with CI.

### JV28 One executable proof source

Consider a Host implementation of `Source` that binds `Output` to
`i32`. A provider can supply a method. Only the trait's own inventory
can authorize the associated output. The former Rust authoring model
had a separate method matcher, source-header lookup and Script expression
tree. None participates in compilation of an authored module. The only
constructor of the second proof source was a test. That test now exercises
a Host receiver on the same [interface table](../crates/kagari-exec/src/exec_types.rs)
as the compiler, including projection and ambiguity.

```mermaid
flowchart LR
    S[Authored source] --> M[Verified MIR]
    M --> C[Compact writer]
    C --> B[Independent artifact verification]
    M --> T[Scoped interface tables]
    B --> T
    R[Retained demand] --> T
    T --> P[ProgramProofs]
    N[Native declaration inventory] --> P
    P --> V[Checked dependency view]
    V --> A[Impl search and associated outputs]
    V --> E[Exact construction bridges]
```

[Proof modules](../crates/kagari-exec/src/exec_types/proofs/resources.rs)
borrow the original tables. Duplicate keys, invalid receivers, method
origins, work and cancellation limits remain checked. A bridge is still
excluded from ordinary lookup. Native bindings require their own admission.
Follow [application validation](../crates/kagari-exec/src/declarations/applications.rs)
against retained records. Keep Sema's policy-free headers and the SDK's
authored [ModuleDecl](../crates/kagari/src/declaration_export.rs). Neither
requires an executable authoring graph. No wire, linkage or version
change. No execution or preparation speedup is assumed.

Two failures in the first filtered integration run also reproduced at
`f3c586308`. The scheduler's retained bridge fixture passed an empty
provider list for Core iter, now declaring JV18's `fail_overflow`.
Use the matching Core records in the selected protocol fixtures and
keep the image route for the scheduler. The MIR construction witness
set two semantic registers in a one-temporary frame and failed with
`InvalidEvidence` before reaching witness validation. Give both objects
a physical temporary. All six negative substitutions now reach linked
admission. Keep the verifier unchanged. Removed remaining identity
conversions reported by Clippy in three test callers.

The eight-crate count went from 120980 to 118994 production and from
90972 to 90876 test lines across both changes. Exec accounts for 1980
of the 1986 production lines removed. The count excludes Types. Rehome
the independent checks for field scope, Host policy bytes, nominal kinds,
native requirements, default methods and associated output ownership.
Filtered local checks passed across Exec (28), MIR (3), Bytecode (3),
Compiler (11), Runtime (1) and SDK (2), including the source-free provider
projection, retained demand, portable exports and authored language
witnesses after export. The local structure, format, workspace Clippy and
diff checks passed. Broader suites and platform builds remain in CI.

### JV29 Promote private reference fields

In [the alias witness](../crates/kagari/tests/fixtures/embedding/jit/managed-inline.kgr)
a private cursor selects `a` or `b`. Writing 7 through the cursor must
change exactly one of the original nodes. Before promotion a 32 B heap
held the two nodes but failed on the cursor at PC 9. Only the home of
the reference can disappear. Copying the referenced object would
change the observable scores 72 and 17. [Quota](spec/runtime.md)
charges surviving allocations.

Reuse [JV22](#jv22-promote-complete-private-scalar-layouts) with the
same local module, ordinary function, suspension, debugger, SSA and
all-use checks. Extend complete field admission to exact ordinary
references under [Exec's storage rule](../crates/kagari-exec/src/abi/representation.rs),
also used by the Compact writer of managed field and array stores.
A direct enum payload can expose only a struct or array. Preserve
transparent tuple and Host checks even on unprojected inputs. This gives
no permission to park an object. Retain the existing scalar gate for
general straight-line projections outside the local proof.

```mermaid
flowchart LR
    W[Whole-function use counts] --> G[Check every field and every use]
    G -->|Escaping or unproved| K[Keep constructor and operations]
    G -->|Private| S[Place field values in ordinary SSA]
    S -->|Skip| K
    S -->|Committed struct reference| W
    S -->|Done| F[Verify and emit Compact]
    K --> F
```

Each repeat consumes at least one constructor. Recount the child in the
new body under the same work budget. A child that escapes or travels on
a join edge keeps its identity. An unaliased child with only field uses
can itself become scalars. Both engines consume the same verified KBC.

Six JV14 pairs per policy on freshly compiled artifacts at JV28 and
the first reference implementation. All 46 micro products were regenerated
each way. Nine changed in the shared data module. Full AWFY had 14
identical artifact hashes. In the field loop the two allocations and
five field sites disappear. Execution on 50003 iterations, µs.

| Case | VM before → after | JIT before → after | JIT after range |
| --- | ---: | ---: | ---: |
| Nested checked | 537.58 → 296.56 | 175.90 → 31.88 | 31.29–31.88 |
| Flat checked | 293.67 → 296.52 | 31.56 → 31.77 | 31.25–32.17 |
| Nested wrapping | 529.10 → 287.92 | 164.90 → 31.27 | 31.25–31.33 |
| Flat wrapping | 291.92 → 288.94 | 31.23 → 31.25 | 31.21–31.79 |

Checked nested and flat now match byte for byte in projected body, CLIF,
VCode and native core. Nested 1176 → 176 B and 192 → 128 B stack bound.
Across the nine checked loads, total preparation 57.05 → 53.47 ms and
text 81920 → 72808 B. Repeated JV11 controls at all three optimization
levels gave checked nested 31.25 vs 31.04 µs for scalarized CLIF.
Packed i32 39.46 vs 31.09 and Fibonacci 98.63 vs inlined 22.80 remain
outside the limits. Revisit address generation and recursive admission.

A write elsewhere in a function is immaterial. With that old filter
restored the same witness exhausted the heap in the read-only helper
at PC 1. Removing it leaves all 46 checked, 46 wrapping and 14 full
checked AWFY artifacts identical to the first implementation. Six
rotated runs per compiler, one fresh release AWFY compile worker with
shared SDK per run, alternating case order in pairs, empty output
directory, including launch and I/O. Median wall for all 14 at JV28
3.213 s (3.163–3.270), first implementation 3.223 s, final 3.227 s
(3.185–3.314). Paired final ratio 1.007, no compile gain inferred.

Local checks passed for seven MIR memory/admission cases, seven SDK
actual-native and alias cases, three Runtime Host rejection cases, and
the extended witness with and without cancellation. Fixture format and
the four repository checks passed. JV28 → JV29 production +16 and
tests +18 effective lines in the eight owners. Other platforms and
exhaustive suites remain CI scope.

### JV30 Give element addressing one owner

For `a[i & 255] += 1`, the [JV21 proof](#jv21-prove-the-taken-edge-and-keep-failures-cold)
already removed both bounds branches. A discarded experiment followed
[LLVM 20.1.8](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/InstCombine/InstCombineCasts.cpp#L1483-L1488)
and replaced sign extension of a proven nonnegative i32 with zero
extension. Six JV14 pairs against JV29 gave 39.58 → 39.65 µs checked,
35.08 → 34.90 wrapping. In the 312 B AArch64 core only `sxtw` became
`mov w2, w2`.

[Cranelift 0.137.1 addressing](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/aarch64/inst.isle#L4086-L4114)
prefers a nonzero scaled displacement over an indexed operand. Each
consumer used to add the header independently. After full-width admission
[element_address](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs)
now forms `(object + HEADER) + (index << scale)` once per access, for
array and Buffer, scalar and reference. Unit still performs the check
without touching memory. Same width, alignment, rooting, layout,
vacancy, mutability and miss paths. The address is never a root or
state carried by a helper. The allocation binding still holds the
original object. Final checked text 308 B. The add of 8 remains in
the loop, independent of the mask. Both load and store use
`[x3, w2, sxtw #2]`. Checked arithmetic and its exact fault PC remain.

Four JV14 pairs on identical JV29 KBC per group, execution in µs.
First group checked packed 40.33 → 26.25, wrapping 35.63 → 24.73.
The second checked group included eleven array, Buffer and Vec cases.

| JIT operation | JV29 | JV30 | JV30 range |
| --- | ---: | ---: | ---: |
| Packed i32 | 40.33 | 26.42 | 26.13–27.88 |
| Array index | 37.40 | 28.90 | 28.79–29.13 |
| Array push/pop | 42.56 | 28.04 | 27.96–28.13 |
| Reference | 43.25 | 40.94 | 40.13–41.75 |
| Reference with Host | 43.27 | 40.90 | 40.17–41.79 |
| Buffer read | 91.02 | 91.06 | 90.96–93.42 |
| Vec iteration | 1040.98 | 1044.85 | 1041.50–1060.58 |

Total text 765516 → 765432 B and preparation 342.33 → 344.49 ms
over eleven separate loads. Four JV12 collection pairs, full map
1132.48 → 1133.83 and growing Vec 175.90 → 176.33. Address formation
alone does little for the remaining abstraction costs.

Two full AWFY JIT pairs (one warmup and two samples) gave 1.000
overall, individual medians 0.986–1.008. All 14 fully native. For
diagnosis only, these short JIT medians against the earlier 30+11
HotSpot reference give 6.23 / 8.62 / 6.99 for micro / macro / all.
Havlak 16.04, CD 13.57, List 12.40. Next examine the many ordinary
calls without collection as well as pending publication triggers.

Local codegen (two), SDK JIT (seven) and cancellation (three)
cases passed, including negative and wide indices, Unit, narrow signed
reads, null Buffer elements, old aliases, pending calls and precise
PCs. The four local checks passed, production −6 effective lines.
Other ISAs, AOT and the full test suites remain CI work. Keep the
[ban on carrying interior pointers](spec/jit.md) across a transfer.

### JV31 Use verified transfers to qualify small call regions

In [Queens](../benchmarks/suites/awfy/micro/queens.kgr) a short-circuit
test branches from words 3 and 8 to word 15. Discovery reaches the
target before the second branch, so the second forward edge is from
block 2 to block 1. Ordering by ID rejected this method. The
[verifier](../crates/kagari-bytecode/src/verify/structure/ops.rs) checks
direction. [Projection](../crates/kagari-bytecode/src/native/jit.rs)
marks the actual JumpBack with its poll PC. Use those facts directly.
[Cranelift 0.137.1](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/frontend.rs#L398-L415)
seals all incoming values after emission. A repeated part of the
[region](spec/jit.md) can only read or compute in private SSA. A miss
can restart the outer call with the original arguments. No committed
store, allocation, collection or required poll is repeated or skipped.
Keep cancellable back edges and counted-loop terminators outside.

Three alternating full JIT pairs per step, one warmup, three samples,
same release protocol as JV30. First allow forward diamonds, then
poll-free repetition. Separate JV26 counters on the second full
invocation after preflight. Direct entries exclude the outer C entry.

| Step | Median ms | Paired range | Direct before → after | Published both | Image text B |
| --- | ---: | ---: | ---: | ---: | ---: |
| Queens, diamond | 101.07 → 67.36 | .664–.666 | 12081001 → 3321001 | 11001 | 7868 → 8176 |
| List, loop | 218.08 → 190.08 | .868–.873 | 8509501 → 4296001 | 6001 | 12800 → 13024 |
| Towers, loop control | 201.99 → 201.89 | .999–1.001 | 19668001 → 19668001 | 138 | 10308 → 10308 |

All native. List on step one 1.006 and Queens on step two 1.001.
Only `place_queen` and `tak` changed CLIF in these images. Each lost
one static direct call in CLIF, VCode and finalized text. More work
remains on the terminal writers, especially Towers.

The [existing guarded-call witness](../crates/kagari/tests/fixtures/embedding/jit/reference-mixed.kgr)
now takes two loop edges before a successful short circuit or a failing
index. JV30 gave two actual entries on the warm success, JV31 one.
Under cancellation the same chain still enters all three bodies. The
prior write survives exactly once on both failures, with original
callee PCs. Three Bytecode, nine SDK and four cancellation cases,
fixture format and four local checks passed. Effective Rust totals
unchanged. Other targets and full suites remain CI scope.

### JV32 Commit returning stores in order

In [the test](../crates/kagari/tests/fixtures/embedding/jit/managed-inline.kgr),
`exchange` increments a field by one then two, writes another object's field into
`slots[index]`, then sets the first field to 50. Starting at 50, aliased
inputs must store 53. A distinct input stores 9. Index 2³² must trap in
the callee with the first field at 53. Writing early and retrying would
produce 56. Ignoring the prefix or committing the suffix would give 50.

[LLVM 20.1 MemorySSA](https://releases.llvm.org/20.1.0/docs/MemorySSA.html#the-walker)
separates program-order dependencies from the question of which writes
may modify the location read. Kagari needs only one bounded return
block, with no join, call into managed code or safepoint after staging
starts. Keep an ordered compiler-local list of CLIF address, displacement
and value triples. No runtime allocation or change to the GC map.
Use a read's original access checks and fold over pending field writes
to the same word, selecting by actual object identity. Different local
numbers do not prove disjointness. The last match wins. All fields have
positive, aligned eight-byte displacements. JV30 elements have zero
displacement and cannot overlap a field object. Do not admit subsequent
array reads or calls. The candidate budget bounds the local scan.

```mermaid
flowchart LR
    Q[Qualify whole region] -->|Terminal path| V[Check and stage each store]
    V --> F[Forward matching fields in order]
    F --> R[Compute return value]
    R --> C[Emit all stores in order]
    C --> E[Join caller]
    V -->|Miss| M[Original call with untouched inputs]
    F -->|Miss| M
    M -->|Success| E
    M -->|Failure| T[Original prefix and callee PC]
```

The first candidate kept adjacent scalar forwarding and retried on
other possible field aliases. Same JV31 three-pair screen. Queens
66.29 → 58.98 and Towers 203.32 → 155.22 ms. Replacing both rules with
the single field read reduced code and preserved substitution through
aliases. Against that first candidate, paired ratios 0.998 and 1.009,
List 0.997. Four JV14 pairs gave 1.000 on field methods, 1.001 on
captured Cell and 1.016 on Option. No speed gain attributed to this
simplification.

Three final JV31 pairs per full case, one warmup and two samples
per process. Same counters and text capture as JV31, separate from timing.

| Case | JIT ms | Direct before → after | Published both | Image text B |
| --- | ---: | ---: | ---: | ---: |
| Queens | 66.33 → 59.18 | 3321001 → 1141001 | 11001 | 8176 → 8880 |
| Towers | 202.01 → 156.45 | 19668001 → 9830401 | 138 | 10308 → 11540 |

CLIF, VCode and finalized AArch64 direct sites 3 → 1 in
`place_queen`, 2 → 0 in `move_top_disk`, 1 → 0 in `build_tower_at`.
Other paired JIT ratios List 1.000, Storage 1.004, DeltaBlue 1.001,
Havlak 1.009. All native. No interpreter change.

The first test used a root-only lookup for a nested function. Select
its actual verified store PC instead. Before the change a warm success
still required two entries. The new rule needs one including on alias.
Independent review led to two successive increments to distinguish
the last matching write and a debug assertion on non-returning edges.
Group four managed-field cases under the same integration target,
keeping the common fixture. Fourteen SDK cases, four with cancellation,
two codegen cases, fixture format and four local checks passed.
Production −3 and tests +59 effective lines. Other platforms and
exhaustive suites remain CI scope.

### JV33 Bound composed work at the caller

[HotSpot 17.0.7 C2](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/bytecodeInfo.cpp#L131-L179)
uses frequency to inform a separate size decision. Our eager image
compiler has no profile at link time. Measure the existing charges
for one fully expanded candidate against the 128-unit caller allowance,
leaving depth, exact selection, capacity, effect and fallback rules
unchanged. Use the [JV31](#jv31-use-verified-transfers-to-qualify-small-call-regions)
control-flow correction first. A candidate pays for each block and
operation in every expanded occurrence. A precomposed scalar expression
includes its extra operations. Reject partial chains.

For [Vec iteration](../benchmarks/suites/matched/micro_ops/abstraction.kgr),
`next` and its revision and read checks together need 32 units. For
the standard table, a slot search needs 51. Four JV14 JIT pairs on
nine cases and four JV12 collection pairs per step. Separate counters
with one unobserved warm call per sample and the same verified products.

| Allowance | Case | µs before → after | Direct entries | Caller text B |
| --- | --- | ---: | ---: | ---: |
| 24 → 32 | Vec iterator | 1044.23 → 668.27 | 68754 → 12504 | 1300 → 1932 |
| 24 → 32 | Vec each | 1199.54 → 625.96 | 75004 → 18754 | 808 → 1240 |
| 32 → 64 | Standard map full | 1108.48 → 1055.50 | 15003 → 11003 | 5888 → 6912 |

CLIF, VCode and AArch64 lost one direct call in each of `vec_iter`,
`for_each`, `lookup` and `insert`. Map figures combine the last two
callers. Its 10010 publications are unchanged. At 32, total text across
nine loads 487040 → 492360 B, preparation 217.74 → 220.76 ms.
At 64, no further text growth there, 153732 → 154756 B on collections,
JIT setup and link 94.92 → 95.07 ms.

Two full JV30 pairs per step, all JIT. At 32 the geometric mean
ratio to 24 was 1.004. At 64 the ratio to 32 was 0.991, CD 0.922
and Havlak 0.948. Separate unobserved counters as in JV31.

| Allowance | Program | Direct entries | Published | Image text B |
| --- | --- | ---: | ---: | ---: |
| 32 → 64 | CD | 12955153 → 9538003 | 693390 both | 186720 → 189396 |
| 32 → 64 | Havlak | 13716560 → 12869321 | 1654393 → 1654370 | 142724 → 144728 |
| 64 → 128 | CD | 9538003 → 8312972 | 693390 both | 189396 → 190580 |

Allowing one candidate to use the remaining budget removed another
ceiling. Two pairs on CD, Havlak, List, Queens, JSON and DeltaBlue
gave CD 315.78 → 283.98 ms, range 0.890–0.908. Its `get` and
`recurse` changed code. All 226 Havlak bodies had identical input
CLIF, final CLIF, VCode and machine bytes. Attribute no gain to its
0.976 timing. Four collection pairs gave 1.001 on full map and the
same 154756 B. Doubling the total to 256 left collection and micro
sizes unchanged, CD at 1.001, Havlak 1.012, List 0.985 and the five
other full controls within 1.5%. Discarded.

Use one remaining 128-unit budget per caller, at most three levels.
Accumulate locally and debit only on selection. A rejection still
visits at most 128 units. Pay one extra unit per possible prior
write for each subsequent field read. This also bounds the work of
the ordered alias scan under larger selected chains.

Final paired check against JV32, same four-pair micro and collection
groups. Iterator 1032.23 → 662.15 µs, each 1179.04 → 614.46, map full
1116.44 → 1069.15, reuse 1082.38 → 1026.90, growing Vec 173.56 →
175.79. Nine-load preparation 215.36 → 219.42 ms, text 487040 →
492360 B. Collections JIT setup and link 93.70 → 95.27 ms, text
153732 → 154756 B. Follow the separate write and publication costs.

Two direct full-suite JV30 pairs against JV32, all native, gave
0.990 overall. CD 331.26 → 280.52 ms (0.845–0.849), Havlak 448.07 →
446.87 (0.987–1.008). Do not multiply the step ratios or claim a
repeated Havlak improvement. Richards and DeltaBlue at 1.012 each.
Ten SDK JIT and three cancellation cases, the four repository checks
and links passed. Production +2 effective lines. No interpreter or
artifact change. Full tests and other targets remain CI work.

### JV34 Share the terminal commit across returning calls

In [Vec](../library/std/std/collections/sequence/vec.kgr), `set` returns
immediately after `replace_at`. After its guard and bounds check the
latter writes the installed Buffer slot and returns. Reuse
[JV32](#jv32-commit-returning-stores-in-order) through a nested call
only if it is the last instruction of a returning block at **every**
substituted level. The caller has no pending stores. Private result
and argument retirement cannot miss. Buffer reference writes now share
the existing non-null edge store with arrays. Preserve the installed
provider, issued handle, element, extent and cancellation checks.

[The native test](../crates/kagari/tests/fixtures/embedding/jit/reference-mixed.kgr)
adds a read after `fill`, which ends with `store_item`. The read can
fail. Keep its caller boundary, expand the returning pair, and observe
exactly one increment whether the write or the later read fails. The
two failures have distinct verified PCs. JV33 entered four bodies on
the warm success, JV34 two, observed and cancellable execution four.

Four JV12 pairs against JV33. Standard Vec µs reserved 170.96 →
162.42, growing 172.90 → 163.69, optional 172.04 → 162.19. Text
154756 → 155204 B, JIT link 94.39 → 94.61 ms. One direct site
disappears in each of two callers in CLIF, VCode and AArch64.
Growing direct calls 4013 → 2013, publications still 2011. Four
JV14 pairs, eight cases within 1%, including `vec_push_pop` at
17.11 ms with 250005 direct and 250003 published. Separate the
repeated storage identity write and the shift callback next.

Two full JV30 pairs on JSON, DeltaBlue, CD and Havlak, ratios 0.977,
0.993, 1.000 and 1.030. All 178 JSON and 226 Havlak finalized bodies
match the preceding machine bytes exactly. Do not attribute those
timing differences to changed lowering. Ten SDK cases, four with
cancellation, two codegen cases, fixture format and the four local
checks passed. Production +3, tests +53 effective lines. Full test and
cross-platform coverage remains CI scope.

### JV35 Reuse dominating outcomes after expansion

An iterator step can introduce repeated bounds and representation tests
in a caller that also makes a real call. The original JV21 filter skipped
it. Admit bodies which spent part of their substitution budget alongside
the original call-free loops. Both still require bounded, converged
analysis, two unsigned comparisons and no surviving integer division
or remainder. Keep AOT and explicit optimizing ISA modes unchanged.

[LLVM 20.1.8 GVN](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Scalar/GVN.cpp#L2425-L2446)
propagates equalities from distinct outgoing edges. Here reuse only the
identical SSA condition after [Cranelift 0.137.1's e-graph](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/context.rs#L361-L396).
For example, the second test of a still live length comparison under
its success edge becomes a jump with the original arguments. Remember
one single-entry target per outcome per value in reverse postorder.
The [dominator tree](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/dominator_tree.rs#L358-L364)
must prove the target dominates the use. A common destination or a
second predecessor supplies no fact. Deleting edges preserves proofs
on remaining paths. Refresh the CFG after changes. No assumption about
memory, equal slot numbers, aliasing or a previous iteration survives
an SSA redefinition. Retire this linear pass when upstream handles it.

Four JV14 pairs per step. Enabling the e-graph on expanded bodies
alone reduced `vec_iter` from 669 to 525 µs. Searching 24 ancestors
per test reduced it from 520 to 407 and `vec_each` from 614 to 549.
The linear version matched both within 0.2%. Discard a tag rewrite
(List +3.4% in isolation) and applying the pass to all multiply
guarded functions (+4.8% preparation, Richards −2.3%, no consistent
gain on the other six full cases or 11 micro workloads).

Final vs JV34, same KBC. Four pairs, 11 micro workloads. `vec_iter`
656.48 → 405.96 µs, `vec_each` 615.69 → 544.08. Enum and polymorphic
dispatch ran 3.8% and 3.5% slower with overlapping ranges. All 28
enum and 13 dispatch bodies were byte-identical. Preparation 269.49 →
273.53 ms, text 597896 → 594212 B. JV12 map full 1054.77 → 1041.04 µs,
Vec grow unchanged. Collection link 94.74 → 96.72 ms, text 155204 →
153784 B. The iterator core lost 14 of 46 conditional branches in
CLIF, VCode and AArch64 (1932 → 1604 B), but CLIF loads 77 → 50
became 69 → 76 machine loads including spills. Queens 75 → 56 branches,
3028 → 2528 B. Further work needs to address register pressure.

Two full JV30 pairs, all 14 JIT-only. Time ratio 0.935. List
190.35 → 135.67 ms, Permute 106.49 → 78.37, Towers 158.38 → 136.48
and Queens 58.94 → 50.70. The other ten were within 1.6%. Micro /
macro / all now 97.36 / 261.49 / 138.55 ms. Against the longer JV08
HotSpot control these short screens still cost 4.90 / 7.97 / 5.83×.
Investigate the remaining 14.94× on Havlak, including copying and
storing a new Buffer on growth.

Independent review and two CFG witnesses cover edge arguments, joins
and a loop whose condition changes. Nine codegen, 13 SDK and four
cancellation cases passed along with structure, format, workspace
Clippy and diff. Eight crates +46 production, +71 test. Exhaustive
and cross-platform tests remain with CI.

### JV36 Keep physical Buffer edits and storage identities native

When a vector grows it creates a Buffer, copies a span, then stores
the new identity. After JV35 the first step could still be followed by
two full Runtime transitions. Each could publish the outstanding call
chain. The same identity write occurs on every standard Vec append
even without growth. Keep the API and execution order unchanged.

* Extend [the JV29 proof](../crates/kagari-exec/src/abi/representation.rs)
  to the outer carrier of a verified NativeObject. Traced payloads,
  array-backed Buffers, tasks and Futures never use a Host proxy or a
  transparent tuple as the carrier. Ordinary storage only checks these
  two cases. No graph can be parked, inspected or mutated on that proof.
  The MIR and Compact consumers keep all other checks.
* [OpenJDK 17.0.7](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/library_call.cpp#L4222-L4293)
  guards array types before specializing and
  [tests for overlap](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/arraycopynode.cpp#L329-L350)
  where necessary. Kagari has exact installed element equality, no
  covariant store and nullable physical holes. Reuse the existing
  overlap-safe move and checked range operations through the
  [JV26 leaf](architecture/runtime/calls.md#native-call-prepared-slots-and-mutable-services).
  The only new result form is Unit. One callback, no new context word
  or speculative call region. Image gates, host admission, root windows,
  failure PC and cancellation remain the responsibility of the same owners.

Two opposite-order JV30 pairs per independent change vs JV35 on the
same verified products. Two JV12 / JV14 pairs on each build. Ratios
for elapsed time. Optimizing only one of the two transitions leaves
another trigger immediately adjacent.

| Variant | Havlak | CD | Richards | Standard Vec grow | Vec push/pop |
| --- | ---: | ---: | ---: | ---: | ---: |
| Identity only | 0.979 | 0.980 | 1.005 | 0.223 | 0.612 |
| Copy only | 0.963 | 0.995 | 0.991 | 0.986 | 1.014 |
| Both | 0.803 | 0.902 | 0.992 | 0.214 | 0.629 |

Apply the same rule to left shift, release and swap. For the last
element a shift by zero still checks the index and clears its edge.
Four pairs against identity + copy reduce 50,000 Vec push/pop pairs
from 10.95 to 2.41 ms. Full map, growing Vec and iterator timings
within 1.1%. Final four pairs vs JV35, same seven checked micro
products. Push/pop VM 15.87 → 16.02 ms, JIT 17.18 → 2.38 (2.36–2.44).
Total native preparation 215.11 → 217.96 ms, text 476908 → 478948 B.
JV12 growing Vec VM 370.63 → 366.21 µs, JIT 162.98 → 35.21.
Map full 1042.96 → 1052.75 µs. Collection link 97.12 → 97.27 ms,
text 153784 → 154304 B.

Separate JV26 counter runs on the same KBC. Vec direct calls unchanged
at 250005. Published frames 250003 → 2, ordinary Native calls 50002 → 1,
effects 50001 → 0. Copy in `grown_buffer` and shift in `remove_item`
keep the fallback. Each gains one indirect site in CLIF,
VCode and AArch64 (584 → 644 and 1340 → 1432 B). Havlak still makes
12869321 direct calls but publishes 1654370 → 275595 children. CD
publishes 693390 → 289393. Ordinary Native entries fall by exactly
266846 and 106952. CD still has 1566708 static reference callbacks.
The map still publishes 10010 children. Check scopes and static roots
independently.

Final JV30 pairs vs JV35 with VM and JIT, identical artifact hashes.
Havlak 437.41 → 351.33 ms JIT (0.799–0.808), VM 1.015. CD 278.13 →
251.72 ms JIT (0.899–0.911), VM 1.000. Richards 0.998 / 1.001.
Havlak text +1352 B, CD +900 B. Full native checks passed. The
[SDK case](../crates/kagari/tests/fixtures/embedding/jit/reference-mixed.kgr)
moves the sole remaining edge twice. Replaying either successful edit
loses it. A high count must report the original copy PC. Nine Runtime,
three MIR, two codegen, twelve SDK and four cancellation cases passed.
Fixture format, structure, Rust format, workspace Clippy and diff passed
after shortening a pointer import. Eight crates +53 production and +7
test lines. Windows AOT execution and broad validation remain CI work.

### JV37 Recover synchronous scopes with pending frames

A HashMap hit enters a probe, hashes and compares the key, then
leaves. The equality callback can inspect aliases or fail. Do not
remove the scope even for scalar keys. [OpenJDK 17.0.7](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/graphKit.cpp#L3249-L3267)
keeps monitor state available for [reconstruction](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/runtime/deoptimization.cpp#L1350-L1369).
Kagari has no concurrent lock or deoptimization. The scope is real
throughout. Attribute it to [logical depth](architecture/runtime/calls.md#native-call-prepared-slots-and-mutable-services)
and reconstruct only the existing guarded-frame bit on publication.
Reuse the JV36 Unit call and ordinary owner, quota, reentry and unwind
checks. No extra ABI state, dispatch cache or scope representation.

```mermaid
flowchart LR
    P[Linked Guard operation] --> B{Proven discharge or leave}
    B -->|No| O[Original call at verified PC]
    B -->|Yes| L{Eligible invocation and reserved space}
    L -->|No| O
    L -->|Yes| S[Shared owner and depth check]
    S -->|Miss before commit| O
    S -->|Hit| G[Update real scope and root]
    G -->|Success with no open scope| R[Pending return]
    G -->|Observable transition| F[Publish frames and guarded flags]
    O --> F
    F --> C[Normal cleanup]
```

JV12 pairs with all map phases. Matching only inside a block
reduced full map 1067 → 720 µs, replace 239 → 80, hit 269 → 245.
A reverse block-number scan missed the lookup's join. The projected
edges are 0 → 1 or 2, 2 → 1 or 3, 3 → 1. A full postorder traversal
reduced hit 251 → 70, miss 245 → 74, full 719 → 356. The retained
single scan borrows only releases guaranteed on every normal exit
of a non-repeating entry. Ratios vs postorder 1.019 hit and 1.021
full, within the 2–4% shift of unaffected controls. No extra graph
or per-block vectors. Inline the two capacity checks (full 357 → 350).
Discard a specialized root push, within 1% of that result.

Final six pairs vs JV36 on 1000 keys. JIT full 1063 → 350 µs
(347.83–352.50), reuse 1032 → 316, hit 266 → 69, miss 267 → 73,
replace 238 → 79. VM full 2264 → 2279, replace +1.2%. Link 98.91 →
98.85 ms. Still far from the differently scoped open map at 30 µs
and the hashed method control at 107. Both stayed within 0.5%.
Full publishes 10010 → 58 children and executes 6–8 ordinary calls.
Hits publish 3000 → 0. Each lookup and insert gains two indirect sites
in CLIF, VCode and AArch64, total +252 B. All 211 finalized bodies
of the hit worker match postorder exactly.

Independent review checked out-of-order release, reacquisition,
publication and reentry. Separate the two-open early return from
[the pending divide and wrong-owner exits](../crates/kagari/tests/fixtures/embedding/jit/reference-mixed.kgr)
so the latter actually exercise an entry acquisition and a shared
release. Check fault PCs and reuse of both owners. Four Runtime,
seven SDK and two cancellation cases passed. Five library cases
cover failed equality callbacks, nested guards, source-free loading
and reload. Fixture format and all four local gates passed. Production
+88, test +51 effective lines. Platform and exhaustive checks remain CI.

### JV38 Preserve paired evidence across builds

Use the [paired JIT driver](../benchmarks/README.md#jit-isolation-controls)
for saved original, forms, micro, collection, embedding and raw workers.
It reuses the suite oracles, fixture checks, native route validation and
pair estimator. Keep calibration outside samples and compare normalized
integer results across adaptive batches. Do not mix JIT diagnostics
with the interpreter gates. Retain the separate full AWFY driver.

The matched and results tests passed (27), including changed outputs,
a mixed route and unequal batches. Two real JV36 / JV37 pairs passed
on original, forms, selected micro, collections and embedding. The
original map fell from 1044 to 338 µs. The remaining six original JIT
cases were within 2.5%. Raw collection pairs on JV37 at speed and four
pairs on the same JV37 worker with checks on / off passed their oracles.
The nine micro cases select both step helpers, flat fields, direct and
getter fields, f64, packed i32, interface polymorphism and tail recursion.
Disabling checks lowers packed i32 25.79 → 24.23 µs but increases the
two step times 20.94 → 31.52 and 22.23 → 31.25. Investigate the placement
of the cold callback continuation in both policies. These policy
comparisons never count as speedups between revisions.

Structure, formatting, workspace Clippy, diff and doc links checked
locally. No changes to worker algorithms or interpreter acceptance.
Windows and broad tests remain with CI.

### JV39 Keep private callback continuations cold

[Cranelift 0.137.1 emission](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/machinst/vcode.rs#L701-L717)
partitions blocks individually. After a slow call succeeded the private
result load could land between the admission branch and the inlined add.
Carry the caller block's hint across the single-predecessor status edge
in [stop_if](../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs).
Leave the shared join, result checks and exact exits unchanged.
The wrapping AArch64 step now branches directly to a miss and falls
through to the add (212 → 208 B). The loop still tests admission each
trip. Time stays at 31 µs against 16 for flat and 21 for checked.

JV38 four pairs vs JV37 per policy, 15 micro cases on matching KBC.
Wrapping getter 31.29 → 21.65 µs, interface ratio 0.959, packed i32
and tail +2.2%. Checked within 1.2%. Sum of image medians, checked
421.08 → 421.19 ms preparation, 938124 → 920620 B. Wrapping
411.08 → 412.70 ms, 919352 → 902400 B. Checked original within
1%, forms string constants −8.2% and helper +1.9%. Two JV30
opposite-order AWFY pairs, all 14 native, ratio 0.993. Bounce
120.02 → 112.60 ms, DeltaBlue 111.65 → 114.31 and Havlak 351.50 →
357.83. Monitor the two regressions. Against JV08 warm HotSpot the
short screen is 4.81 / 7.42 / 5.61×. Four backend, eleven SDK and
three cancellation tests passed, covering staging, resumed results,
fault PCs, cleanup and reentry. Local gates passed, production +7
effective lines. Platform layout checks remain CI work.

### JV40 Keep the C output pointer out of expanded loops

In [the scalar controls](../benchmarks/suites/matched/micro_ops/abstraction.kgr)
each of 50003 trips increments state via a direct, generic or forwarding
call. A cold check can execute 50005 entries. The warm unobserved loop
runs inside the entry with **one** actual entry, zero direct children
and zero helper calls. Keep the two profiles separate. Moving the
standalone callee's invariant admission out of its loop with two
[bounded versions](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Scalar/SimpleLoopUnswitch.cpp)
cut a comparison but left warm time at 31 µs. Discarded.

In both CLIF graphs of the actual wrapping entry only two adds and a
comparison remain in the loop. [regalloc2 0.15.2 edge moves](https://github.com/bytecodealliance/regalloc2/blob/2fe490bc9dda433f70c54f90f7633ed929f693d9/src/ion/moves.rs#L153-L187)
can still give the back edge an extra block. AArch64 VCode copies the
C result pointer x27 → x3. Final text branches from 0x60 to 0x90,
moves and jumps back to 0x54. A trial moving scalar results beside
the terminal PC instead moved the context x27 → x0, no time gain.
Discard that ABI change.

Reuse the [existing private result pair](../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs)
for likely loop callers. The hot edge now returns from 0x50 directly
to 0x44. Body 200 → 172 B plus 84 B for its C adapter. Stack bound
160 → 144 + 144 B. Count both frames and keep the exact same platform
ABI at the public boundary. Applying this to all direct callers cost
3.0% more text for nine wrapping cases. Use one cached hint in the
declaration scan. Consider only immediate callees with a back edge,
exclude fused loops and cancellation builds, and leave actual expansion
and all legality checks to the region. A failed selection costs a
possible extra adapter. No second call planner.

JV38 four pairs vs JV39 on matching inputs. For the three wrapping
calls 31.31 / 31.33 / 31.25 → 15.77 µs each, ratios 0.491–0.505.
Flat 15.77 unchanged. All 15 checked JIT cases within 1.6%, original
within 1% and forms within 2.6%. On the micro set checked preparation
420.45 → 421.79 ms and text 920620 → 923496 B. Wrapping 410.87 →
413.64 ms and 902400 → 905236 B. Wrapping polymorphic / array / tail
ratios 1.045 / 1.021 / 1.023. Six more pairs gave 0.951 / 1.004 /
1.015, step 0.504. The three workload bodies had unchanged projection,
CLIF, VCode, final bytes, entry alignment and counters. Array and
interface **callers** gained unused adapters. Replace the hint with
one shared expansion decision in JV41 if it can avoid these and the
unused JV25 adapters at comparable cost.

Two JV30 full AWFY pairs, all native, ratio 0.996, individual ratios
0.984–1.009. Independent review covered declaration order, self and
forward edges, stack accounting and cancellation. Five backend, seven
SDK and four cancellation tests passed with local gates. Production
+13 effective lines. Windows execution and the broad matrix remain CI.

### JV41 Select expansions before declaring machine targets

[C2 call selection](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/doCall.cpp#L214-L243)
can treat two targets of one call differently. Here all candidates
come from the verified batch. The live dispatch guard still checks
each execution. For example, a closure subtracting its argument can
expand where the same site's other closure allocates and can trap.
Plan the two separately. The [call graph and lifetime](architecture/runtime/calls.md#same-image-machine-calls)
are shared by eager and tiered JIT.

Move region selection to the existing declaration walk. Track a back
edge in the existing depth and bank summary, including nested callees.
One accepted outer decision covers the complete chain. Keep the
128-unit budget, ordering and no-charge rejection. Remove JV40's
one-hop guess, the lowering-time selection pass and declarations for
fully expanded callees without another machine user. Each batch still
provides every requested C entry. Import each surviving machine target
once per caller since [Cranelift 0.137.1](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/module/src/module.rs)
imports the signature on each request. AOT keeps standalone entries.

JV38 four pairs on the 15 JV39 cases vs JV40. Checked preparation
422.20 → 416.18 ms and 923496 → 913604 B, wrapping 413.74 →
409.64 ms and 905236 → 895740 B. All JIT execution ratios
within 2% of unity. Wrapping step, generic and forward
15.77 / 15.75 / 15.81 µs. Step caller loses an unused import in both
CLIF graphs, identical VCode and machine code. Its callee loses a
private entry. The total falls from 296 B with adapter to 244 B. The polymorphic
caller's text and stack bound fall 496 → 428 and 320 → 192 B with
unchanged dynamic counts. Original and forms, initial map plan vs JV40,
within 2% including captured cell at −1.7%.
Two JV30 pairs on the sorted plan before earlier plan drops, all 14
native, ratio 0.995. Machine text totals remained identical after
that lifetime change.

For each full AWFY artifact use a diagnostics worker with the benchmark
[thread allocator](../benchmarks/src/diagnostics/allocations.rs).
Measure just JIT engine link after verification, then check the oracle
and observed frames. Across 14 links, requests 1065562 → 1039686,
requested 443.37 → 436.62 MB, text 737804 → 730672 B. The sorted
site vector saves 77504 B requested vs a per-caller tree. Release it
after each body. CD peak net bytes 3161101 → 3156169 and Havlak
2197479 → 2194595. DeltaBlue 2628264 → 2776344 (+5.6%), including
other changes to code generation. Peak measures net requests within
the interval, including releases of prior data. It omits mapped text,
allocator overhead and other threads.

The small VM setup samples shifted upwards. Repeat the 15 checked
KBCs in ten alternating fresh-process pairs with `--check`,
`--interpreter-only` and reversed case order every two pairs. Pooled
medians for verification 23.766 → 23.796 ms, link 4.531 → 4.530 ms,
actor creation 333 → 375 ns. This last difference of one measured tick
precedes JIT setup. Track it independently of execution.

Independent review covered mixed closure routes at one PC, nested
expansion and partial tier batches. Five codegen, fourteen SDK and
four cancellation tests passed, including source-free wrapping, exact
faults, late images, reentry and recursion limits. Production +46
effective lines. Local gates passed. Other platforms and broad suites
remain with CI. Next reduce pending scalar traffic.

### JV42 Reuse a pending scalar stage

[Wasmtime at c307ec81](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/cranelift/src/compiler.rs#L1099-L1121)
shares an array across a host transition with a known signature.
Kagari's [different lifetime](architecture/runtime/calls.md#same-image-machine-calls)
comes from complete outgoing-window consumption and SSA scalar locals.
Each outer invocation owns 32 initialized words, enough for the youngest
pending direct frame. Never put a reference here. Aliasing the next
stage for ingress is valid only because all parameters are read first.
Keep depth, stack, Scratch admission and physical root placement exact.
Publish even a partially prepared scalar window before effects. Initialize
only the preceding gap, then extend to the checked end from the stage.
On successful callback the physical bank is current. Non-collecting
Native leaves can still see a pending stage.

[One SDK test](../crates/kagari/tests/compact_jit/pending.rs) places
the second scalar argument before an array allocation by moving the
one-word handoff, adjusting origins and rebuilding evidence. The new
product must verify. Repeated arrays cannot coexist at this quota.
A diagnostic mutation dropping the last scalar on publication returned
zero instead of −51 on the second call. Restored before timing. The
Runtime test independently forces collection with a wide parent and
checks both frame PCs, the staged suffix, skipped roots and guard.

Warm Fibonacci keeps 21891 direct entries and zero publications.
The private core shrank from 876 to 724 B. The first stage version
cut Towers 135.44 → 117.66 ms but raised a captured cell 47.85 →
53.73 µs. Two extra out-of-loop selects changed allocation of the
credit register. VCode and AArch64 moved x23 to x22 and back through
an extra jump. Reuse JV35's e-graph when both a loop and an expanded
call are present, even without two bounds comparisons. Keep all
other gates. Capacity arithmetic now precedes the loop in CLIF and
the branch goes straight back. Four pairs vs the streamlined stage
53.60 → 35.35, enum 130.92 → 118.06, captured forms +2.9%.
Before the e-graph change, JV38 full standard map 345 → 333 µs,
growing Vec 35.83 → 34.56 vs JV41, with VM also about 2% faster.

With the stage inlined, the release driver stack rose from 832 to
1088 B. Separate native entry. AArch64 now reserves 544 B in the
driver plus 768 B only on an attempted entry. This increases the
combined native path to 1312 B before the existing remaining-stack
check. No per-machine-child stage. Four pairs vs the inlined version,
outer entry 105.44 → 108.15 ns, remaining original JIT within 1%.

JV38 four pairs vs JV41 on twelve checked micro cases including
scalar calls, tail recursion, the three closures, Vec, enum,
interface, field getter and step. Captured cell 46.96 → 35.31 µs,
enum 131.15 → 118.33, Vec iteration 407.50 → 416.60 (+2.2%).
Preparation 183.14 → 185.61 ms, text 397484 → 393240 B. In the
embedding pairs the registered updated direct loop rose 3.83 → 4.31
µs (ratios 1.102–1.135), plain 3.80 → 3.80. Before publication
plain and registered 2.50 / 2.30 → 2.24 / 2.24. All other ratios
within 1.5%. Dump each image from the same load sequence separately.
Plain and registered at each revision have identical CLIF, VCode and
bytes at entry offset zero mod 256. No pending frame or host call
in the loop. Cause of the timing split unresolved. The update
changes the addend to two and requires a second overflow test.
Measure better lowering of this residual check next.

JV30 two paired full rounds. All 14 native. VM ratio 0.995,
JIT 0.974. Towers 137.13 → 118.08 ms, Permute 75.36 → 71.32,
CD 253.35 → 237.75, DeltaBlue 117.61 → 111.48, Havlak 350.29 →
341.77. Largest JIT increase Mandelbrot +1.5%. Ratios to the
JV08 warmed Java set 4.70 / 7.23 / 5.48, still above target.

Independent review of pending publication and loop selection.
Three verifier, six Runtime, six codegen, sixteen SDK and five
cancellation cases passed. Split the pending tests when the
reference call file exceeded the structure limit, then repeated
four SDK and three cancellation cases. Checked fixture format
and all local gates. Eight crates +35 effective production lines
to 119294. CI owns broad suites and other targets.

### JV43 Use the range of successful integer results

On `total += i + 2`, even `0 <= i < n` permits the inner add to
overflow at MAX − 1. Keep that test. Its successful result lies
between two and MAX. A nonnegative total stays nonnegative until its
own overflow. The [range pass](../crates/kagari-codegen-cranelift/src/jit/compact/lower/ranges.rs)
uses full i128 mathematical endpoints to prove each operation safe.
Only later uses can intersect a checked sum, difference or product
with the type domain. Decline an empty intersection. Possible wrapping
still yields the full domain. This depends on the private
[producer](../crates/kagari-codegen-cranelift/src/jit/compact/lower/numeric.rs)
and pass order. Every use of the numeric result follows the fresh
success block. A miss consumes the original snapshot. Join the actual
fallback return before using any bound. Arbitrary CLIF would require
a separate proof of this condition.

Specialize the sign identities in
[OpenJDK 17.0.7 Math](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/java.base/share/classes/java/lang/Math.java#L849-L914)
for signed i32 and i64. When a nonnegative base grows, even the
largest mathematical result fits in the unsigned width. Its sign
bit is set exactly on overflow. A strictly negative base decreasing
can reach minus two to the width, wrapping to zero. Test for a
**clear** sign bit then. Preserve both original edges, arguments
and PCs. No dependence on an unchecked negation of MIN.
[Cranelift 0.137.1](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/aarch64/lower.isle#L3319-L3332)
selects a bit branch. Include loops with a word condition in JV35's
existing e-graph selection. On the original `total += i + 1`
the increment and summand now share one add. AArch64 repeats two
adds, one TBNZ, compare and branch. The update has two TBNZs.
Whole direct functions 88 / 116 → 80 / 100 B.

JV38 four pairs vs JV42. Comparing to the old base for a one-sided
delta raised step call 20.92 → 31.25 µs. Testing the sign alone
regressed the initial direct sum 2.24 → 2.58. Restricting to known
constants fixed it but left the updated sum at 3.28.
With the new input, sending every otherwise eligible loop through
the e-graph raised JIT preparation on JV39's 15 checked cases
419.53 → 432.58 ms. Final selection 420.08 → 422.90, text
903784 → 902712 B. Checked flat, call, forward, generic and direct
field 20.90–22.23 → 15.79 µs, tail +2.3%. Arithmetic and calls
31.92 and 6.48 µs, flat vs JV42. Branches 214.33 → 218.48 (+2%).
Embedding direct before publication plain / registered 2.24 / 2.24 →
1.73 / 1.74 µs, updated 3.90 / 4.31 → 2.50 / 2.50. Updated calls
4.83 → 3.59 on both.

Two paired full JV30 rounds, all native, ratio 0.978. Sieve 102.76 →
75.00 ms (0.727–0.733). Its core loses six CSETs, gains four bit
branches and the whole image shrinks 2476 → 2388 B. Queens +1.7%
with identical machine code. Micro / macro / overall vs warmed JV08
Java 4.55 / 7.27 / 5.38. Same JV43 binary on both sides with
`--compare-overflow --only sieve`, checked 76.11, wrapping 71.19
ms (0.928–0.943). Same-worker JV38 four pairs for the 15 cases,
checked vs wrapping. Direct field and all four step forms within
1%, packed i32 25.83 vs 24.25 µs, getter 31.29 vs 21.60, methods
72.02 vs 64.21, Vec iteration 412.79 vs 392.38. Independent sign review and exhaustive signed
eight-bit arithmetic model, 32896 qualifying pairs per operation.

Twelve backend and eleven SDK cases, another two and five with
cancellation, passed. Strengthened [the original callback test](../crates/kagari-codegen-cranelift/src/jit/compact/tests/substitute.rs)
to return MIN from the miss of `x + 4`. A following subtraction
must still trap with untouched output. The
[SDK](../crates/kagari/tests/compact_jit/scalar_cfg.rs) compares
success at the bounds and two distinct failing PCs per direction,
then checks a negative signed remainder on the wrapping artifact.
Rechecked these changes under both builds. Fixture format and local
gates passed. Effective production +44. Other targets and broad
suites remain with CI. Next remove caller-side return selection.

### JV44 Give the callee its own return source

In List's recursive `tak`, four returns select roots 3, 2, 1 and 5.
The caller only needs the destination. [JitSlot](../crates/kagari-exec/src/jit.rs)
replaces the independent destination options, split return variants
and separate enum input. Its local index always belongs to the frame
of the enclosing instruction. The existing verified bytecode still
owns signature, bank, slot, initialization and instruction origins.
Use one return reader in both the private core and Region. Remove
the per-call terminal vector, repeated scans and the four-exit limit.
A function with no successful return can propagate failure normally.

[OpenJDK 17.0.7 JavaCalls](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/runtime/javaCalls.cpp#L394-L415)
protects object results across a potentially collecting transition.
Kagari can keep the original root until handoff. The value register
is usable for a reference only with a pending child on a closed
machine edge. It never becomes a C scalar. The [callback](../crates/kagari-runtime/src/vm/jit/direct.rs)
takes the control word and scalar bits or zero, removing the output
pointer. The [image ABI](architecture/runtime/calls.md#same-image-machine-calls)
proof requires an exact linked target and a nonzero high half on
every failed exit. Neither arbitrary native entries nor new status
producers inherit the proof.

JV30 paired screens. With dynamic PC matching retained, just moving
source selection cut List 135.81 → 130.48 ms. Removing the callback
pointer then left List, Towers, JSON and Richards within 1.1%.
Eliminating runtime matches while still admitting one to four returns
changed List by −0.4% and Permute by +2.0%. Across those steps
original-suite native text 155056 → 149600 → 149592 → 149000 B.

After unifying slots and allowing arbitrary exit counts within the
existing body size limit, two full JV30 rounds vs JV43, all native.
Ratio 0.987. List 134.57 → 130.71 ms, DeltaBlue 112.37 → 102.49,
Richards 307.92 → 296.15, CD 244.66 → 233.41 and Havlak 355.78 →
341.90. Permute +1.8%. Warmed JV08 ratios 4.59 / 7.04 / 5.35.
List, Towers and Havlak, 12312 → 11480, 11060 → 10940, 141092 →
136908 B. Same direct entries and publications, including 4296001
and 6001 in List. The four return paths are visible in CLIF at
the callee. AArch64 VCode for `tak` 3880 → 3204 B, CSEL 18 → 6, CSET 52 →
40 but LDR 151 → 155. Counts include cold code.

Folding a published child or nonzero status into one branch reuses
the C adapter's status extraction. The original suite fell from
151616 B after wider eligibility to 150336 B. Final JV30 full screen
vs JV43, all native, 0.982. DeltaBlue 116.60 → 100.56 ms (0.828–0.901),
List 133.88 → 130.48, Towers 119.03 → 120.62 (+1.3%) and Permute flat.
Warmed JV08 ratios 4.53 / 7.00 / 5.29. Final relocated `tak`
3148 B with 36 CSET and six CSEL. Four more LDR than JV43.

Same separate link allocation probe as JV41, across all 14 artifacts
and changes JV42–44. Requested bytes 436.62 → 434.63 MB, requests
1039686 → 1055338 (+1.5%), worst peak net 8.47 → 7.31 MB (Bounce),
reported native bytes 730672 → 688732. Allocation counts include
compiler work, exclude mapped code and actor execution.

Independent review checked return origins, high status, reference
handoff and invalid exits. The [SDK test](../crates/kagari/tests/compact_jit/reference_calls.rs)
reuses one warmed call, selecting the other array, doubling it
through an alias, then mutating it through reflection. Also passed
a temporary six-exit variation with a verified count above four.
Seven bytecode, five backend, eight Runtime, sixteen SDK and five
cancellation tests passed. Repeated three backend and twelve SDK
cases after the status change. Local gates and fixture format passed.
Windows AOT tests are target-gated, broad coverage remains with CI.
Production −70 effective lines to 119268. Next close the gaps in
equivalent CLIF controls before further call and heap changes.

### JV45 Calibrate the native reference

Use [jit_reference.py](../benchmarks/tools/jit_reference.py) with
[JV38 workers](../benchmarks/README.md#jit-isolation-controls) from
one locked Release build on the JV08 machine. Checked, default features,
warm build cache, default Cargo parallelism, four sequential rounds.
Rotate nine fresh processes by four each round and alternate case order.
Each raw process checks eight inputs, calibrates to 20 ms, warms six
batches and measures eleven. Each managed worker checks the route
independently and measures eleven after three warmups. Prepare micro KBC
once. Compare execute times alone. Keep build, link, codegen, first
entry and instrumentation separate. For each row take one fixed CLIF
alternative by lowest median, then pair within rounds. Keep losing
controls and verify their inputs and results too.

- `nested_loop` illustrates a weak control. The raw header test compiled
  to a move and a jump back to the test on Apple ARM64. With the same
  bounded arithmetic, testing at the latch changed a pilot 34.96 → 17.47
  µs but raised the physical flat field loop 42.68 → 66.28. Keep both
  layouts at none, speed and speed_and_size.
- The [raw kernels](../benchmarks/examples/raw_cranelift/kernels.rs)
  retain checked alternatives. Separate bounded entries validate the
  full input domain before timing. For example each nested row adds at
  most 16 × 46, so at most floor(i32::MAX / 736) rows fit. Each of 256
  zeroed slots gets at most 8388608 increments. A reference ring checks
  final aliases as well as the checksum. Both field layouts compare
  against scalar replacement too. These are unmanaged limits. Raw
  storage has no actor, GC, stack or heap accounting.
- Compare a masked eight-way dispatch inline and behind a real call.
  Keep both Cranelift Switch and a packed literal lookup as in
  [LLVM 20.1.8](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Utils/SimplifyCFG.cpp#L6107-L6176).
  Both carry the previous sum. The diagnostic mean counts each targeted
  workload once, including both arrays and both field layouts. If the
  call disappears, test it as removable and supply a new surviving edge.

[Diagnostic workers](../benchmarks/README.md#inspect-jit-code) borrow
one module through relocation, recording each definition's own extent,
including adapters separately. This uses the [Cranelift 0.137.1 entry
lifetime](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/jit/src/backend.rs#L285-L290)
and [readable default pages](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/jit/src/memory/system.rs#L183-L190).
Only diagnostic builds record CLIF, VCode, relocated text and planned
edges. A separate unobserved warm invocation of `switch_call` has one
outer entry and 50004 direct children including the loop. The inline
control has one child. Independent callback counters found zero frame
publications, finish, effect, ordinary call or poll callbacks in both.

JV44 production with JV45 controls. Microseconds, median of process
medians and same-round ratios. H tests at the header and L at the
latch. N, S and Z are none, speed and speed_and_size. The last five
rows are diagnostics outside the 13-row **1.513** mean.

| Workload | Fastest CLIF | JIT | CLIF | Ratio | Range |
| --- | --- | ---: | ---: | ---: | ---: |
| arithmetic | NH arithmetic_unsigned_bounded | 31.60 | 31.04 | 1.017 | 1.013–1.023 |
| float_f64_loop | ZL float_f64_loop | 46.69 | 46.48 | 1.004 | 1.003–1.005 |
| branches | ZL branches_specialized | 219.10 | 201.81 | 1.088 | 1.070–1.102 |
| nested_loop | NL nested_loop_bounded | 18.67 | 17.48 | 1.068 | 1.067–1.068 |
| calls | NH calls_specialized | 6.46 | 6.22 | 1.039 | 1.038–1.113 |
| forms_concrete_generic | ZH forms_specialized_bounded | 20.33 | 18.58 | 1.095 | 1.092–1.126 |
| forms_interface | ZH forms_specialized_bounded | 25.52 | 18.58 | 1.374 | 1.363–1.398 |
| array_i32_rw | NL array_i32_rw | 25.85 | 20.98 | 1.230 | 1.221–1.311 |
| array_ref_rw | SH array_ref_rw | 39.58 | 31.05 | 1.275 | 1.270–1.378 |
| struct_field_flat_rw | ZL struct_field_scalarized | 31.25 | 15.53 | 2.010 | 1.958–2.032 |
| struct_field_rw | ZL struct_field_scalarized | 31.25 | 15.53 | 2.010 | 1.971–2.015 |
| fibonacci | NL fib_inline_bounded | 95.69 | 22.09 | 4.331 | 4.302–4.452 |
| switch_call | SL switch_call_bounded | 199.17 | 46.55 | 4.276 | 4.147–4.353 |
| switch_dispatch | NH switch_dispatch_bounded | 117.46 | 31.05 | 3.782 | 3.780–3.793 |
| forms_direct | ZH forms_specialized_bounded | 20.29 | 18.58 | 1.093 | 1.091–1.126 |
| forms_helper | ZH forms_specialized_bounded | 24.29 | 18.58 | 1.308 | 1.302–1.344 |
| array_ref_rw_host | SH array_ref_rw | 39.67 | 31.05 | 1.276 | 1.275–12.510 |
| interface_poly | NL interface_poly_scalarized | 105.75 | 23.33 | 4.522 | 4.395–4.594 |

Keep the host outlier. Its second process median was 388.42 µs,
full native. Six additional JV38 identical-worker pairs on the two
reference loops gave 39.52 µs plain and 39.50 µs registered. Their
slowest pair of observations (48.58 and 48.67) came from the same
process. This does not isolate the cause of the earlier outlier.
Likewise, the two promoted fields still cost 2×, even with the heap
traffic removed. Compare the two resulting loops before changing
object access. Treat receiver selection, the remaining array guards,
switch lowering and recursive admission as separate costs.

All timed oracles and native routes passed. Also checked separate
diagnostic header and latch, array and switch fixtures, Queens,
embedding and collections images through final byte extraction.
The diagnostic worker rejected an ordinary timing run. Four harness
tests, fixture format, diagnostic Clippy and local gates passed. Core
source 119462 effective lines, +194 behind diagnostic features.
Windows text and broad matrices remain with CI.

### JV46 Establish concrete layout identity at ingress

Before using a projected field offset, consider a Rust marker that
selects Leaf once and another type thereafter. Previously a named DTO
could bind the first schema and label the resulting root with the
second type. A decoder repeating the same queries missed the problem.
A stable decoder reproduced `InvalidAggregateLayout` on JV45. The
[conversion and return rules](architecture/runtime/calls.md#native-call-prepared-slots-and-mutable-services)
now keep admission and identity together for named and Serde values,
tuples, traced children and provider results. A registration owns one
optional child type. No per-object type or change to GC layout.
A root also needs the correct actor and generation, including after
reload. The public Host handle and borrow paths remain separate.

Test the actual type at direct and Some materialization and at the
quota limit, a fixed traced field across changing marker answers,
cross-actor cleanup and a concrete result adapted to an interface.
The Native member test also failed on JV45. Its callback constructs
`Ordering::Equal` while the stripped fixture had zero Ordering layouts.
[Request the layout](../crates/kagari/tests/fixtures/embedding/native-results/members-client.kgr)
explicitly, retaining both script and frame-free calls and reload checks.
Five DTO, twelve Runtime and ten SDK Native cases passed across the
runs, including a focused rerun of the member fixture. Local gates
and Kagari formatting passed. Core production +46 effective lines.
Independent review found a separate scalar tuple return using a Host
carrier in an ordinary Native callback. Resolve at the callback boundary
before relying on typed returns. Cross-target and full coverage stay with CI.

JV38 four checked pairs against JV45 on identical products. One reference
argument, Host reference loop, nested fields, enum construction, Option
and Result chains, string concatenation and equal distinct strings, Vec
iteration and each. JIT ratios 0.984–1.008. Sum of per-image median
native preparation 168.88 → 169.44 ms and text unchanged at 338848 B.
These script controls do not measure provider DTO conversion cost.

### JV47 Keep Host tuples on the Host path

Independent review reproduced an ordinary `NativeFn` returning
`(i32, bool)`. Registration accepted the signature, but encoding a
Host tuple reached an unreachable arm at ordinary result materialization.
Restrict [ordinary outputs](../crates/kagari-runtime/src/native/binding.rs)
to their own sealed carriers. Scalar tuples reuse the DTO converter
after any receiver loan ends and follow JV46 typed materialization.
[Host callbacks](native-registration.md#closed-declarations-and-typed-calls)
retain their distinct lease and validation rules. An ordinary callback
attempting to return a nested Host capability now fails at the Rust
type boundary. No valid ordinary carrier was removed.

The existing stripped policy fixture now checks both flat and nested
results, mutation visible through an alias and the receiver loan.
Also kept the fixed traced owner live through collection and publication
with the new marker answer active. Five Runtime and two SDK tests passed,
including Host reentry and scoped loan rejection. Positive and negative
rustdoc examples passed. The latter also produced E0277 on the intended
result bound in a separate compile. Local gates and fixture format
passed, +23 effective production lines. No JIT lowering change.

### JV48 Move the bound root with its type

A host can bind an export returning Choice and subsequently have its
provider select Leaf. Reproduced a debug assertion during return on
JV47 despite the unchanged bound signature. Keep exact admission in
[typed binding](../crates/kagari-runtime/src/api/program.rs) and checked
field selection. [Carrier extraction](../crates/kagari-runtime/src/api/value.rs)
moves the returned root with the type minted from that signature. Assert
the reference bank and static carrier facts without calling a mutable
provider again. A reader of a shared task outcome or watched value still
needs an independent lease. Result conversion checks the two payloads
against a single concrete application, as for tuples. No new registry.

Three DTO tests including the independent decode, five Runtime tests,
one standalone facade test and five SDK tests passed across reflection,
Host reentry, native returns, aliases, task ownership and rejection by
another actor. Local gates passed. Core production −43 effective lines.
The separate compiler-free JIT consumer belongs to the following field
check. No timing claim for root transfer.

### JV49 Use the verified field displacement

A write to `p.x` followed by a read of `q.x` needs the latest aliased
value. A header check on each access cannot prove the two references
distinct. Both ordinary and expanded operations now use the same
ordered load/store helpers. Like [OpenJDK 17.0.7 C2](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/parse3.cpp#L70-L129)
and [Wasmtime at c307ec81](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/cranelift/src/translate/code_translator.rs#L2708-L2766),
separate field selection from dynamic receiver checks. Kagari's
[verifier](../crates/kagari-bytecode/src/verify/structure/aggregates.rs)
fixes the concrete application and member access. JV46–48, closed
reload layouts and non-null carriers establish the [physical
preconditions](spec/jit.md#runtime-abi-and-safepoints). Recheck variants,
interface extraction and edge storage. Reject invalid projected writes.
Keep wide layouts in Runtime and retain all interpreter checks.

JV38 four pairs vs JV48, 17 checked micro cases. One and several
reference arguments 63.81 → 31.44 and 66.92 → 39.46 µs, field methods
73.23 → 42.04, Vec get / iter / each 211.56 → 148.40 / 421.31 → 295.08 /
553.62 → 435.52. Reference array +1.6%. Sum of native median preparation
320.30 → 286.73 ms and text 644952 → 550660 B. Both promoted field
loops still take 31.4 µs. No heap accesses in the loop. The checked
recurrence retains a sign branch and the constant trip bound materializes
inside the loop. Study finite recurrence bounds separately.

Full JV30 two pairs, every route full native. Overall B/A **0.850**.
NBody 88.69 → 51.58 ms (0.569–0.595), Bounce 111.39 → 60.95
(0.539–0.555), Permute 71.51 → 56.69, Towers 118.64 → 98.29,
Richards 297.18 → 248.70, Havlak 341.64 → 321.71. Storage +1.8%
(1.014–1.022). Against warmed JV08 Java, micro / macro / all
**3.691 / 6.418 / 4.498**. Large misses remain on Havlak 11.05,
CD 8.27, DeltaBlue 7.77 and Storage 7.04.

Separate checked JV46 / JV49 diagnostic builds. NBody.advance 6104 →
1824 B and 138 → 33 conditional branches in relocated ARM64 text.
Ball.bounce 3560 → 1064 B and 84 → 24. Includes cold paths. Same
warm direct entries (250014 / 7651501), same published frames
(0 / 1893). DeltaBlue.recalculate 4204 → 2220 B but the invocation
still used 5641408 machine calls and published 90005 frames.

Independent review traced compact tail widths, aliasing, immutable
representations, registered storage and publication. Five Runtime, six
bytecode, two backend, twelve SDK and three cancellation tests passed,
including wide mixed tails, original fault order and old allocations.
The standalone compiler-free JIT consumer and its tier checks passed
with and without cancellation via `scripts/check_features.py --jit-only`.
Windows object execution is target-gated. Local gates passed, production
−17 effective lines. Next unify local roots with private expanded roots
and remeasure the existing field forwarding rule.

### JV50 Share root SSA between frames and expansions

```mermaid
flowchart LR
    P[Verified local prefix] --> V[Current SSA values]
    V -->|real definition| R[Physical roots]
    R -->|call miss| C[Stage original inputs]
    R -->|successful Runtime resume| V
    V -->|expand arguments| E[Private SSA slots]
    E -->|success| V
```

Use [Cranelift 0.137.1 sealed block joins](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/ssa.rs#L191-L218)
for local references as for scalars. [Runtime](architecture/runtime/calls.md)
still owns exact roots and publication. Mirror the first 32 locals,
covering every direct child. Wider bodies read the suffix in place.
This replaces JV20's struct base binding and its pointer lifetime
exception. Only [immutable extents](spec/jit.md) cross transitions.
A linked scan can prove every outgoing copy deferred. Successful
expansions then need no clearing. Any surviving outgoing copy defeats
that proof. Standalone lowering defaults to clearing. Machine children
can overwrite the outgoing window even without copies.

In a five-reference call, retaining all recovery operands in SSA
caused loop spills (JV38 four pairs, 40.21 → 71.62 µs). Suppressing
empty clears alone gave 71.46 → 71.58. Reconstructing the miss from
the written-through local bank restored 39.75. Then suppressing the
five redundant stores gave 39.04 → 31.27. Restricting SSA to
field, array and copy inputs cut preparation growth on a 17-case
screen to 5.5% from 7.3% but cost 12.5% on Richards and 14% on Bounce
versus the full prefix. List improved 2.6%. Keep one prefix policy.

JV38 vs JV49, four pairs of 12 checked kernels, µs. Reference array
41.21 → 31.94, five arguments 40.10 → 32.00, interface 106.46 → 91.06,
Vec get / iter / each 147.90 → 141.19 / 295.00 → 256.54 / 428.88 →
376.77. One argument and direct fields within 1%. Preparation sum
263.96 → 283.08 ms, text 520548 → 517048 B. With wrapping arithmetic
the corresponding five arguments took 39.02 → 15.85 and the reference
array 40.06 → 31.31, preparation 251.35 → 271.57 ms. Compare only
identical policies. The wrapping and AWFY runs preceded the conservative
standalone default. The linked scan and emitted linked paths agree.

Full JV30 screen, two pairs, every route full native. Overall B/A
**0.874**. NBody 51.39 → 31.68 ms, Bounce 60.92 → 46.82, Richards
248.60 → 164.56 (0.661–0.663), CD 219.69 → 186.12, Havlak 317.21 →
290.19, Mandelbrot +1.2%. Against JV08 warmed HotSpot, micro / macro /
all **3.295 / 5.385 / 3.927**. In separate diagnostic builds NBody.advance
and Ball.bounce both lost 120 B of ARM64 text. The latter lost 30
loads. Neither changed warm direct entries or publications.

Independent review covered physical slot initialization, misses,
publication, sparse images, standalone entries and the array proof.
Strengthened the renewed-bank and child-zero / parent-zero witnesses.
Seven backend, seven bytecode, seven Runtime, 18 SDK and nine
cancellation checks passed. Compiler-free JIT consumers passed in both cancellation
configurations. Windows execution remains with CI. Local gates passed.
Production +11 effective lines. Next remove repeated window descriptors
and compare
field forwarding against ordinary root SSA.

#### Remaining machine calls and publication

In a separate JV49 build, increment a per-site atomic counter on
each executed machine call keyed by caller wire ID, PC and actual
target. On entry to effect and ordinary call callbacks attribute
pending depth to the instruction about to publish. Count leaf returns
and misses separately. Check sums against direct entries and published
frames over the unobserved full-size warm invocation. Exclude diagnostic
timing. These counts locate work, not its cycle cost.

| Case | Direct children | Published frames | Concentration |
| --- | ---: | ---: | --- |
| Richards | 20820201 | 425 | 6579000 each in take_message and four-way dispatch |
| Havlak | 12869321 | 275595 | 12301 MakeStruct callbacks publish 220621 frames, 199375 from dfs |
| CD | 8312972 | 289393 | 1566708 LoadStaticRef callbacks publish 222588 frames |
| DeltaBlue | 5641408 | 90005 | 108023 LoadStaticRef callbacks publish 71624 frames |
| JSON | 6435201 | 662435 | 449200 Native string comparisons publish 391000 frames, 240800 slice misses publish 173900 |

### JV51 Put the root window on its body

`JitBody` owns local and outgoing root counts. The backend checks
the slot and byte range once per body, restoring the parent range
on expansion exit. This removes repeated start / count pairs from
direct calls, inline arguments, installed primitives, allocations
and enum construction. Keep the [window contract](architecture/runtime/calls.md).
For example, with 33 locals and three outgoing slots, staging
33 and 35 then reading through 33 retires both on success. Local 32
survives and a miss retains both arguments. The strengthened backend
witness checks all three outcomes, including a high-bit index.

JV38 three pairs of the JV50 checked set vs JV50. Identical 517048 B
of text, preparation 283.39 → 283.36 ms, direct fields +1.3% and the
other eleven within 0.5%. Production −16 effective lines. Seven
backend, seven bytecode, 20 SDK and five cancellation checks and
local gates passed. Windows execution remains with CI.

**Retain adjacent scalar field forwarding.** A separate deletion of
53 source lines (four JV38 pairs each policy, eight cases) increased
getter and setter/getter times from 31.94 / 39.85 to 88.19 / 89.31 µs
checked and 21.58 / 23.98 to 89.27 / 88.63 wrapping. Both remained
fully native. Root SSA identifies the receiver but does not break the
loop-carried data dependency. Each final ARM64 loop gained a load from
the just-stored address. Revisit when a more general proof can span
the same admitted call and its recovery join. Next use admitted storage
types at array accesses and separate remaining publication costs.

### JV52 Use the extent of the admitted receiver

Use [verified element types](../crates/kagari-bytecode/src/verify/structure/arrays.rs)
and sealed [Native adapters](../crates/kagari-runtime/src/native/binding.rs).
As in [Wasmtime at c307ec81](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/cranelift/src/func_environ/gc.rs#L1027-L1081)
and [OpenJDK 17.0.7 C2](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/parse2.cpp#L101-L170),
check the unsigned index against a typed extent before scaling.
Kagari has full-width indices and non-null typed operands. Its
[storage contract](spec/jit.md) distinguishes a fixed array from a
Buffer even though both have the same header. For `a.rows[i].x`,
replacing `rows` through another alias can change the base and length.
Use the current values. Do not recheck the array kind or fixed-array
vacancy. Retain the Buffer hole branch, installation gate, store
checks, miss PC and long String comparison polls. No new facts stored.

JV38 four pairs against JV51 on nine array and Vec kernels. Checked
Vec index / get / iter / each 107.81 → 63.85 / 140.85 → 97.42 /
255.71 → 209.52 / 375.52 → 345.94 µs. Wrapping 89.67 → 51.00 /
125.90 → 85.38 / 227.35 → 185.06 / 363.75 → 336.44. Both fixed array
loops already had a length binding. Checked i32 26.08 → 25.79 and
reference 31.79 → 31.35. Checked preparation 286.58 → 279.24 ms,
text 525084 → 513552 B. Ten-case JV30 screen, Sieve 71.44 → 33.69 ms
(0.471–0.472), Queens 42.02 → 23.74 (0.557–0.573), Havlak 297.89 →
282.61 (0.929–0.969). NBody and DeltaBlue within 1.1%.

Then use the same extent load for admitted Strings. Four checked pairs
on five cases. Equality on one reference 124.19 → 54.54 µs, different
lengths 119.85 → 54.50, equal distinct 254.75 → 202.52, same length
263.56 → 201.67. Concatenation within 0.5%. Preparation 129.36 →
127.14 ms, text 266240 → 260976 B. On the five JV30 macros JSON
236.52 → 227.99 ms (0.961–0.967), DeltaBlue 83.73 → 81.16
(0.966–0.973), other three within 2%. Both screens fully native.

Separate JV50 and final ARM64 diagnostics. Sieve.sieve 596 → 444 B,
Queens.place_queen 2272 → 1580 B, NBody.advance 1704 → 1344 B.
Conditional branches including recovery 15 → 13, 47 → 37, 33 → 21.
The Sieve store loop uses one unsigned branch in place of testing
non-null object representation, kind, element tag and range. Warm direct children
6001 / 1141001 / 250014 and publications 3001 / 11001 / 0 unchanged.

Independent review covered construction, mutation, ingress, parked
values, old allocations and retained bodies. Two backend, three bytecode,
six heap / Native, twelve SDK and four cancellation checks passed,
including high indices, alias replacement, a hole vs bounds, old
literals and multi-byte slices. Local gates passed, production −56
effective lines. Windows object execution remains with CI. Next
address multi-block commits and repeated publication.

### JV53 Commit before a proven return suffix

Extend the [JV32 dependency model](#jv32-commit-returning-stores-in-order)
without carrying writes across a join. The first write outside a
return block requires a proof over every successor. Charge repeated
joins to the existing expansion budget. Accept returns, unpolled
jumps and simple branches over copies, constants, staging, immediate
or direct enum construction and exact Struct / Cell scalar stores.
Guarded reads of immutable enum tags can still precede the commit.
Preserve the ancestor rule and [original call recovery](spec/jit.md).

Strengthened [exchange](../crates/kagari/tests/fixtures/embedding/jit/managed-inline.kgr).
An aliased read sees both increments, stores 53 in the array and
selects 41. A distinct object supplies 9 and selects 50. JV52 used
two entries instead of one. Both results and entry counts now agree.
In the second function one arm can fail after the increment. Keep the
call and report the exact callee store PC. The final value 55 proves
one increment per invocation. A replay would leave 56.

JV30 eight checked cases, two full-size pairs, all native. Richards
166.13 → 140.00 ms (0.841–0.844), DeltaBlue 81.63 → 73.80
(0.903–0.905). Havlak 290.14 → 281.06 (0.927–1.013) inconclusive.
Bounce +1.4% (1.008–1.019) with identical input CLIF, definition
sizes and warm counters. Other four within 1%. Separate Richards
counters 20820201 → 13241301 direct children, exactly the projected
6579000 take_message and 999900 release reduction combined, still
425 publications. Text 23700 → 23300 B. DeltaBlue 5641408 → 2665080
with 90006 publications unchanged.

Nine SDK and five cancellation probes, fixture formatting and local
gates passed. Production +35 effective lines. Cross-platform CI
pending. Next separate machine-entry selection from expansion cost
and share dispatch continuations.

### JV54 Separate a machine edge from expansion

The earlier 128-instruction callee cutoff predated the shared private
core and JV41 budget. Removing it permits the same body to serve many
edges through one definition. Keep the real limits on capacity, slot
widths, image, missing targets, expansion work and tier batches. A
missing physical entry still reconstructs the original call.

JV30 five full-size macro pairs of processes per round, two rounds,
all native. JSON 229.13 → 201.93 ms (0.874–0.889). In a separate
warm sample, 339200 calls to read_value moved to a direct machine
edge. Ordinary callbacks 1032314 → 693114, publications 662435 →
916823. A later effect can now publish more ancestors. Text 95204 →
95608 B. No change to the Havlak and Richards route counts or text.
DeltaBlue added one machine edge and 652 B.

Then share the [return and miss continuations](architecture/runtime/calls.md)
of one dispatch. As in JV50 use typed block arguments. A single
CallClosure and one signature fix the argument windows and destination.
Captures, body, literal table and capacity remain per target. Only a
pre-call miss stages the original inputs. An actual child returns its
value, control word and opaque saved root base. Check status and pending
depth before using that base. At Richards.schedule PC 32 this turned
five miss bridges into one and four completion paths into one. ARM64
definition 2400 → 1860 B, indirect calls in text 14 → 7. Across all
five macros identical warm counters and 449388 → 445840 B.

Retain the shared exits for size and common recovery. The two-pair
screen put DeltaBlue at +2.5%. Four more pairs with 2 warmups and
3 samples gave 71.32 → 72.74 ms (median paired ratio 1.010,
0.999–1.032) and Richards 138.86 → 138.35 (0.997, 0.963–1.001).
JV38 four checked pairs on ten call, closure and collection controls
were within 2.1%. Preparation 129.52 → 128.85 ms, text 235072 →
234868 B. No general throughput claim for merging exits.

Independent review checked suffix recovery, user versus capture
counts and the return join. Strengthened reload coverage to distinguish
a retained closure calling the current helper (5), a fresh closure with
reversed arguments (−5) and the stale helper (9). Three backend, three
bytecode, three tier, twelve SDK and three cancellation tests, fixture
format, dump Clippy and local gates passed. Production +18 effective
lines. Windows and broad matrices remain with CI. Next target
publication on already initialized statics.

### JV55 Read ready static references from their owner

Keep [initialization and sticky failure](architecture.md#persistent-module-state)
with Runtime as in the original Rust 1.90 LazyLock and Java SE 25
study. Actor exclusivity lets a single live root establish readiness.
Installation appends null cells and admits the whole prefix before
execution. Only successful initialization and checked stores can
write a non-null word. Both reject Host storage and null before
commit, with no intervening reentry. Ready never becomes cold.

The linked JIT receives the existing GC root base in JitBanks (+8 B
on 64-bit). Read the current word, with the original effect on null.
For instance, a callback can replace a static array, so [reload the
base and value](spec/jit.md) even when the next read names the same
slot. Reuse the access proof on retained bodies with the same prefix.
No candidate code executes during staging. A future staging execution
mode would need to exclude this read. AOT keeps the ordinary effect.

JV30 five macro cases, two pairs, all native. CD 178.49 → 120.99 ms
(0.671–0.685), DeltaBlue 74.03 → 66.58 (0.890–0.908), JSON +1.2%,
Richards −0.3%, Havlak +2.4% (0.966–1.082). Separate CD effect
callbacks 1573440 → 6732, published children 263299 → 63899.
DeltaBlue 171790 → 63768 and 90007 → 31867. Both kept their direct
entry counts. Text +1088 / +492 B. The earlier JV49 counts describe
where publication began. Some children now publish at later effects.

The bank-switching test now also changes a static immediate and its
base before argument staging, matching the verified clean window.
Independent review covered retained access, store rejection, cold
admission and failure. Three backend, nine Runtime and nine SDK tests
including cancellation, Host rejection, poison, reentry, skipped
versions and publication failure passed. Local gates passed, production
+43 effective lines. Windows remains with CI. Next isolate arithmetic
recursion from admission cost and measure deferred construction.

### JV56 Calibrate recursive expansion depth

The JV45 fastest recursion row used only two inlined levels. A deeper
candidate needs the same opportunity in the [raw controls](../benchmarks/README.md#jit-isolation-controls).
Keep the checked variants and add bounded CLIF through six levels.
Every version computes both children in order and retains a physical
recursive edge. No memoization. Rust's iterative oracle covers eight
inputs and every measured checksum. The full driver now compares all
seven variants. The JV45 mean is historical.

JV08 machine, locked release, default features and parallelism,
warm build cache. Run `raw_cranelift <opt> --recursion` in four fresh
processes per optimization setting, rotate settings by one each round
and alternate `--reverse`. JV45 sampling without loop layout variants
(the recursion contains no loops). Median µs by depth on speed_and_size
for the bounded cases 2–6 were 22.26, 15.42, **14.844** (14.835–14.859),
19.05 and 17.91. Speed at depth four 14.847. This tightens the practical
1.30 limit to about 19.30 µs on this screen.

A separate JV55 experiment prepaid sufficient depth and banks once
for a proved, pure decreasing i32 recursion. The private worker returned
both result and physical call count. Charging all copies at each depth
keeps a finite budget as with [C2's active chain limit](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/bytecodeInfo.cpp#L396-L426).
Kagari also charges siblings and has no frame reconstruction. JV38
four original pairs each. Ordinary 97.0–97.6 µs, then 29.75 / 22.94 /
21.21 with one / two / three levels. Three levels gave 7345 direct
entries instead of 21891 with no warm callbacks or publications, text
1076 → 1520 B, preparation 0.738 → 0.987 ms. This still misses the
stronger reference and duplicates lowering. Removed the trial. Next
start expansion at the worker root and reuse the existing proof owners.

Raw checked and wrapping oracle runs, reverse selection, two harness
tests, exact seven-case evidence on all 12 processes and local gates
passed. No production change.

### JV57 Admit a proved recursive computation at its root

```mermaid
flowchart LR
    P[Resolved private self calls] --> I[Prove a decreasing input interval]
    I --> G{Input and prepaid capacity fit}
    G -->|no| C[Ordinary checked body]
    G -->|yes| W[Pure worker]
    W -->|integer and entry count| W
    W --> R[Verified scalar return]
    C --> R
```

Reuse the [capacity contract and proof](architecture/runtime/calls.md#same-image-machine-calls)
and JV56's recursive depth model. The same local traversal interprets
the projected definitions with intervals and emits code. No extra IR,
result table or runtime lookup. Require a single i32 argument, a signed
threshold branch, a leaf returning a constant or the input and a straight
recursive arm with ordinary arithmetic, copies and exact self calls.
No managed roots, calls to other bodies or observable failures in the
proved interval. Check at most one word width of ranks. Stop on any
unproved call, signed overflow or unsupported operation even for a
wrapping image. The ordinary arm uses the original policy.

Charge the root and every expansion through three descents to the
128-operation allowance. Use the [AArch64](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/aarch64/abi.rs#L145-L343)
and [x64](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/x64/abi.rs#L987-L1023)
integer result pair for the scalar and the actual entry count.
Add a straight arm's physical calls after all have returned. No
intervening callback can observe the intermediate count. The ordinary
entry reports the verified PC and counts the initial call once.

JV38 four checked pairs per step. Starting the worker at the root
gave 20.38 µs at depth three, 20.50 with e-graph. Four levels gave
16.96 and 15.60. Grouping the counter updates regressed 16.21 →
22.90 without e-graph but improved 15.58 → 15.15 with it. Keep
the latter pairing. Against JV55 the full image grew 1076 → 1944 B
and native preparation from about 0.75 to 1.34 ms. The worker is
716 B with a 176 B stack bound. The maximum including the entry
adapter stays 336 B. Sixteen recursive call sites, eight increments.
Warm entries 21891 → 5057, no callbacks or publications. Cold
growth still invoked Runtime 85 times.

Use JV56 three raw settings and the original Kagari worker in four
rotated rounds with alternating workload order. All variants checked
against the same input and checksum. Median 15.167 µs vs speed depth
four 14.845, paired **1.020** (0.995–1.023). Confirm again in the
full reference suite.

The final simplification shares ordinary result publication and the
proved child count. Four paired checked comparisons against that
candidate gave B/A 1.000 and all four ARM64 definitions were byte
identical. Wrapping vs JV55 98.50 → 15.56 µs. A separate decoding
pass needed another representation, storage and more source, so keep
one bounded walk over the projection. Independent review also found
why one level would be unsound for a root worker. At height one it
would need both a delegated worker and a physical leaf under one credit.

Two safeguards in [the integration tests](../crates/kagari/tests/compact_jit/scalar_calls.rs).
The same depth-five doubling tree fails at the recursive call with
five frames and at the outer checked addition with six. The latter
executes 63 observed entries or 35 unobserved, then the actor is
reusable. The wrapping image agrees with the interpreter. The first
test draft required a nonexistent main and applied a single-entry
scalar assertion to recursion. Bind the exported function and keep
the single-entry assertions for their original nonrecursive cases.
Eight backend and twelve SDK cases plus five cancellation checks,
fixture format, compiler-free consumers in both modes, diagnostic
Clippy and local gates passed. Production +410 effective lines.
Windows and broader matrices remain CI work.

**Combined JV30 screen** from JV50 through this implementation, two
checked pairs, all 14 full native, B/A **0.823**. Geometric means
54.02 / 144.78 / 76.82 ms, micro / macro / overall **2.719 / 4.413 /
3.232** vs warmed JV08 HotSpot. Sieve 33.75, Queens 23.51, Towers
68.71, Richards 139.16, CD 118.49. Large misses remain in Havlak
9.66×, Storage 6.69×, List 6.43× and DeltaBlue 5.74×. Bounce +3.9%
(1.030–1.048) needs an isolated recheck. Address repeated closure
lookups, allocation and child staging next.

### JV58 Dispatch through a lease identity

A callback in a loop can retain its code across reloads while reading
different captures on each visit. JV54 called a C resolver, contained a
panic and searched the weak table on every visit. Use a short identity
in the existing header. Keep the weak lookup at publication and for
ordinary calls. See [the lifetime and fallback contract](architecture/runtime/calls.md#same-image-machine-calls)
and [the allocator](../crates/kagari-runtime/src/code/closure_tags.rs).

[V8 13.8.258.6](https://github.com/v8/v8/blob/13.8.258.6/src/objects/js-function.tq#L27-L35)
separates a dispatch handle from the capture context and
[recycles unused entries](https://github.com/v8/v8/blob/13.8.258.6/src/sandbox/js-dispatch-table.h#L39-L61).
Kagari compares against a closed group. An identity cannot index code.
Link marks the projected dynamic targets once in private prepared
bodies, then replaces all marks before specialization. No second
signature index. A tier can use only arms in its actual batch. One
retained closure may keep a whole batch live. No tag retrofits after
exhaustion. The pool locks once per grant and once at final release.
Capacity covers all minted identities, so drop cannot need growth.
Rebuild native products after removing the resolver from the C context.

Independent review found that even a substituted arm needs one logical
frame. Remove a second active-image flag. Four full pairs with and
without the flag gave 0.998 Richards and 1.005 DeltaBlue. Separate
diagnostics before the final switch from a temporary target set to
marks showed Richards schedule losing one indirect call, 1860 → 1864 B.
13,241,301 direct entries and 425 published frames either way. Unchanged
direct and publication counts on the other four macros. No Host storage
permission was widened.

JV57 → final, four checked full pairs with two warmups and three samples
per process, all native. Richards 141.57 → 124.59 ms, B/A 0.877
(0.853–0.882), DeltaBlue 65.17 → 61.21, 0.939 (0.936–0.956). Initial
JV30 pairs showed no clear change on Havlak or CD. Six JV38 pairs of
ten closure, interface, call and Vec controls. Vec each 343.08 → 244.29
µs, 0.720 (0.691–0.742). Others within 1% including interface poly
after an earlier 6.8% increase. Sum of image medians 127.23 → 128.23 ms
native preparation and 234868 → 234760 B of code.

JV57 Bounce recheck against JV50, six pairs with two warmups and three
samples. 45.74 → 46.96 ms, 1.019 (1.007–1.059). Only the outer loop
changed text. Both did 7,651,501 direct calls and 1893 publications.
Recheck after outgoing window changes.

The pool test exhausts the identity space and distinguishes a discarded
draft from two retained leases. A temporary partial grant in the
mixed-capture SDK case alternatively assigned only reference-bearing
or only scalar closures. The scalar branch took three or two entries
respectively. Both retained the same mutation, trap source and result.
Removed the probe. Thirty focused cases including sibling reload, GC,
tiering, AOT and cancellation passed. Standalone compiler-free execution
in both modes, diagnostic Clippy and local gates passed. Production +76
effective lines. Cross-platform execution remains CI work.

### JV59 Read the live enum representation

In [the mixed fixture](../crates/kagari/tests/fixtures/embedding/jit/reference-mixed.kgr)
`Choice::Items` carries the array directly. Its header describes the
array. Match the low bit for the only payload or compare the entire
immediate for either empty variant. An arbitrary payload projection
still checks the selected variant before access at the original PC.
[Layout selection](../crates/kagari-bytecode/src/verify/layout.rs)
requires an exact application with one object payload. The
[verifier](../crates/kagari-bytecode/src/verify/structure/aggregates.rs)
checks the concrete receiver, member and result. All construction and
typed ingress paths preserve live values. A Buffer hole, a parked
temporary and an uninitialized static cannot be read as an enum.
Reload preserves storage and variant contracts.

[Rust 1.90 layout](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_abi/src/layout.rs#L596-L636)
reserves unused values and [its discriminant read](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_codegen_ssa/src/mir/operand.rs#L519-L558)
selects between an untagged ordinal and the encoded alternatives.
Kagari uses its existing low-bit convention. No new physical layout.
Drop the projected variant count. Write predicate results as Bool.
[Read the current word](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/enumeration.rs)
on each use. No branch facts survive a possible change of receiver.

Independent review found a counterexample in the initial generalization.
[TryJoin](../crates/kagari-runtime/src/vm/driver/join/fallible.rs) forwards
`Err(-1)` from a scalar Result to a normally boxed pair Result. Shifting
the immediate without masking included payload bits. A real stripped
[async fixture](../crates/kagari/tests/fixtures/embedding/async/compact-pairs.kgr)
returned 0 instead of -1. A separate native ordinal probe, which source
match does not emit, returned 4611686017890516993 instead of 1. Both
now extract only the 16-bit ordinal. The synchronous helper receives
the original error on VM, JIT and JIT with cancellation. A boxed
payload access still checks the actual representation before touching
the header. Runtime can read a forwarded immediate.

Checked JV30 screens, native. Direct variant test alone, two pairs,
List 116.38 → 84.50 ms and Towers 70.07 → 57.29. Generalizing tag reads
changed DeltaBlue by −2.7%, other cases within 2%. Sharing the bit test
with direct payload projection, four pairs of two warmups and three
samples, List 84.29 → 64.64 ms and Towers 57.33 → 53.21. Use these
initial trials only for attribution. The draft above failed the forwarded
error probe before acceptance.

The first correct typed branch removed a widen/truncate pair, but the
wrapping Result chain slowed 87.13 → 103.50 µs over six pairs. The
repeated path still shifted and masked the word on every test, then
compared the payload prefix separately. For a verified scalar variant
compare the ordinal in place on both accesses. A wrong ordinal still
recovers. Finalized ARM64 replaces LSR, AND and CBZ with AND and CBZ.
The outer loop can still repeat the same predicate. Revisit generic
dominating facts if they justify the added optimization time.

Final JV38, four pairs per policy against JV58, same nine checked or
wrapping inputs. Checked Option chain 95.50 → 70.10 µs, Result chain
107.10 → 70.90, Vec get 96.44 → 71.65. Wrapping 94.12 → 70.02,
93.25 → 77.79 and 83.96 → 65.56. Wrapping enum construction +1.5%
(1.004–1.046) and Result branch +1.6%. Sum of image medians checked
213.25 → 200.95 ms preparation, 379240 → 359972 B. Wrapping 206.23 →
190.23 ms and 369336 → 350200 B.

Final JV30 checked, two full pairs, all native. List 114.15 → 63.77 ms
(0.552–0.566), Towers 68.86 → 52.20 (0.754–0.762), DeltaBlue
67.11 → 59.75, CD 120.16 → 113.24, JSON 201.83 → 199.52, Havlak
280.27 → 278.90. Against JV57 diagnostic images List's recursive
body shrank 2904 → 2308 B and Towers move-top 1048 → 584 B. Same
direct entries (4296001 / 9830401) and publications (6001 / 138).

Two backend and seven SDK checks on the final change, including the
stripped pair with and without cancellation, plus unchanged VM, verifier
and layout checks above. Fixture format, compiler-free consumers with
and without cancellation, diagnostic Clippy and local gates passed.
Production −6 effective lines. Cross-platform coverage remains with CI.

### JV60 Pass adjacent inputs from their defining locals

In `buffer.write(index, element)`, Compact can stage a root, a scalar
and another root. The linked operation used to read those words back
immediately and zero the whole outgoing root area even on success.
Allow the installed implementation and small constructors to use the
same [local source proof](../crates/kagari-exec/src/jit.rs) as calls.
No new stored instruction or source dependency.

```mermaid
flowchart LR
    V[Verified Compact] --> C[Call projection]
    C --> L[Linked operations and constructors]
    C --> S[Complete adjacent input proof]
    L --> F[Physical plan and emission]
    F --> S
    S -->|Unproved| P[Original physical staging]
    S -->|Proved| A[Read live locals]
    A -->|Hit| R[Commit after all inputs]
    A -->|Miss| B[Rebuild exact banks from locals]
    P --> T[Original operation]
    B --> T
    T --> G[Publish before Runtime and GC]
```

[Rust 1.90 copy propagation](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/copy_prop.rs#L7-L18)
unifies single-assignment copies. Here locals can be reassigned.
Require an uninterrupted suffix of copies to distinct outgoing
destinations, with the complete input of both banks. Preserve interleaved
banks, repeated sources and earlier extra arguments. A local array
input range is never a stage. Other instructions end the run. Keep
the original path across effects, blocks and variable-length fills.
The same bounded scan determines the clean-window proof and emission.
A fixed scratch area replaces a proposed per-PC queue and per-operation
allocation. Decline an oversized candidate. Private regions use
[Cranelift frontend SSA](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/frontend.rs#L416-L470):
typed scalar locals followed by their packed outgoing words. Remove the
redundant second vector covering both locals and outgoing slots.

Two JV30 checked pairs. Installed operations alone moved Havlak
276.99 → 267.00 ms. Adding constructors moved Storage 244.00 →
213.56, Richards 107.00 → 99.41, CD 112.79 → 105.63 and Havlak
271.82 → 261.17. A separate untimed Havlak run counted warm block
entries in optimized CLIF and weighted the uninstrumented AArch64
instructions by block after matching successors. Approximately 1.87 →
1.58 billion instructions and 845 → 668 million memory operations
including 332 → 247 million non-stack stores. Same 12,869,321 direct
entries and 275,595 publications. These are estimates within JIT text,
excluding Runtime and GC.

Merging the region slots left a spill in the Vec getter. Load the
indirect call target at the call, as for other helpers. Removing a stack
load/store per iteration moved the getter from 76.35 to 69.81 µs,
iteration 201.88 → 184.83. Checked Result chaining regressed. The
hot loop now copies the context between two registers on both
sides of its back edge, with a second branch. Keep it as a control.

Final JV30 against JV59, four checked pairs, all native.

| Case | Before ms | After ms | Paired range |
|---|---:|---:|---:|
| Storage | 240.47 | 210.03 | 0.855–0.895 |
| CD | 113.13 | 104.69 | 0.900–0.954 |
| Havlak | 277.41 | 256.26 | 0.917–0.950 |
| Bounce | 46.88 | 48.69 | 1.027–1.062 |

Final JV38 four pairs per policy, 16 cases. Checked µs for short
enum 168.21 → 78.27, Buffer read 67.79 → 35.35, Vec push/pop
1424 → 1276 and Result 70.17 → 78.02. Wrapping 186.10 → 96.33,
61.85 → 29.48, 1404.52 → 1264.29 and 78.52 → 86.33 respectively.
Wrapping Option +10%. Checked sum of per-image medians for native
preparation 292.12 → 290.00 ms, text 541252 → 530052 B.
Wrapping 277.64 → 274.85 ms and 527508 → 517048 B.

Four backend, two projector and fifteen SDK cases plus five with
cancellation passed. Strengthened cold reconstruction of a full-width
index with an unrelated live argument, aliased nine-element construction
and a partial root and scalar call interrupted by collection.
Compiler-free plain and cancellable JIT, diagnostic and workspace
Clippy, format, structure and diff checks passed. CI retains platform
coverage. Next examine redundant initialization on ordinary calls,
retaining the partial-input and late-miss witnesses.

### JV61 Initialize root windows at their first observable use

A recursive list walk passed four roots, filled nine more with nulls
and cleared another four on return. Four of the nine were the child's
own outgoing arguments. A pending child can replace them before any
observation. [HotSpot 17.0.7+7](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/buildOopMap.cpp#L232-L246)
assigns argument-root responsibility to the callee. Kagari keeps
initialized locals in Scratch and only collects at explicit transfers.
There is no register map or implicit safepoint.

[Plan](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
identifies literal ownership and surviving physical copies first. Only
then assign immutable machine entry requirements to forward, recursive
and dynamic edges. One short optional prefix replaces duplicated caller
and callee decisions. Clear **all** locals other than actual inputs.
Require a real root frame, no surviving prepared root, an outgoing
suffix within the existing clear bound and no cancellation poll.
Admit both full windows and keep the argument displacement unchanged.
See [handoff and publication](architecture/runtime/calls.md#same-image-machine-calls)
for the proof through a wider descendant. Successful private returns
can still dirty an earlier slot. Never use old padding as an implicit
null. The [trap witness](../crates/kagari-codegen-cranelift/src/jit/compact/tests/substitute.rs)
reuses a wider child's dirty slots for two locals and two outgoing
slots, then inspects them at the next child's exact failure PC.

The private scalar entry also admits three words plus context and
credit on [AArch64](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/aarch64/abi.rs#L180-L185)
and System V x64. Keep two on [Windows x64](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/x64/abi.rs#L947-L966)
and the original bank for loops and wider calls. Adapter and child use
the same input builder. No change to C ingress, statuses or wire layout.

JV30 short checked screens, two pairs per step, all native.
Reusing already-null parent slots alone gave 0.994 over seven cases,
Storage 0.948. Child-owned clearing instead gave 0.920 on List, Towers,
Storage, Bounce and Richards. A separate private depth argument with a
return sentinel gave 0.945 on those five plus Havlak, including a noisy
Richards pair. After child-owned clearing that design only gave 0.996
on seven cases, Storage 1.022 and List 1.002. Reject the sentinel and
additional depth protocol. A third scalar word alone moved Towers by
−2.3%, and with the experimental depth argument by −3.0%. Moving the
root decision to the plan initially gave 1.029 against child-owned
clearing with a Havlak range of 0.984–1.186. Keep absolute measurements
within pairs because host load and elapsed times varied across screens.

Final vs JV60, ten full inputs, two pairs, time ratio 0.951.
List 69.86 → 60.98 ms, Towers 52.04 → 49.16, Bounce 49.23 → 46.39,
Storage 214.94 → 199.11, Richards 99.98 → 93.34, CD 108.91 → 106.06,
Havlak 310.06 → 300.44. Queens 1.001, Permute 0.969, DeltaBlue 0.984.

Four further pairs against child-owned clearing, Towers 0.983
(0.975–0.995), Storage 1.008 (1.000–1.015), Havlak 1.004
(0.968–1.037). Keep one plan despite the small Storage cost. Avoid
duplicating the initialization test in the prologue and at every
caller. The one-minute host load exceeded 40 after a build. No concurrent
benchmarks or controlled thermal conditions. No non-Apple timings.

Independent review covered overlapping siblings, closure capture
prefixes, publication gaps, root arguments interrupted by allocation,
opaque C contexts, guards and callback failures. Seven backend and
sixteen SDK cases passed, plus three backend and six SDK cases with cancellation.
Frontend-free JIT with and without cancellation, diagnostic Clippy and
local acceptance checks passed. Public C and Win64 AOT execution on
other platforms remain CI scope. Next share the repeated callback
signatures and inspect surviving loop back edges.
