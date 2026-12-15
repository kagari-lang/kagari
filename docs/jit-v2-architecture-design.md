# Kagari JIT v2 architecture design

**Active work.** Read the [current performance gaps](#current-performance-gaps),
[acceptance and working order](#acceptance-and-working-order)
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

## Current performance gaps

Use [JV08](#jv08-starting-controls) for the before comparison and
[JV45](#jv45-calibrate-the-native-reference) for the raw protocol and
[JV63](#jv63-separate-call-boundaries) for the expanded controls.
[JV105](#jv105-plan-constant-selections-before-charging-an-expansion)
reduced the JV92 decoder from 155 to 26 µs. The initial 17-row
screen improved from 1.222 to 1.122 against 1.10. All four monitored
calls fold, so the ordinary-call comparison needs a new control.
Keep the three state updates against the strongest flat implementations. [JV98](#jv98-test-the-original-operand-for-a-fixed-step)
records a clean JV97 HotSpot rerun. Micro 2.109 exceeds 2.00, Macro
2.916 and overall 2.368 are inside 3.00 and 2.50 on that measurement.
Storage and Havlak remain 9.45 and 5.92 respectively. Continue with
object lifetimes, machine calls, suppression of redundant work across
calls and the cost of unobservable temporary state. The VM comparison and final acceptance
remain open. Keep checked scripts for primary comparisons and time
wrapping separately.

The independent Windows x64 review on `6bac58dae` reported 2 vs
50005 entries for inline and extracted eight-way selection (86.6 vs
154.6 µs, HotSpot about 33 for each). It reported arithmetic 61.65 →
37.85, branch 228.10 → 160.15 and calls 12.55 → 10.70 µs with speed,
but reference arrays 21.60 → 26.30 and Permute +10.7%. Its local
artifacts were absent here. Treat these as supplied observations.
The reported AWFY 3.11 and −1.5% from wrapping are historical too.

Priorities for the next controlled comparisons

1. **P0, information across representations.** Compare the same control
   flow before and after MIR passes, physical Compact, verified projection,
   CLIF and machine code. Identify where types, ranges, effects, identity,
   alias and lifetime facts survive or need independent verification.
   Test direct and extracted code. Prefer a common executable fact over
   reconstructing a source pattern in each consumer.
2. **P0, planning.** Record which calls survive, the rejection reason,
   loop position, dynamic weight and emitted bytes. Separate eligibility,
   growth limits, benefit and simplification after expansion. Include
   resolved dispatch, mixed closures and nested forwarding. Keep the cost
   bound while testing the model.
3. **P0, Runtime.** Recount publications by originating helper, especially
   Havlak allocation. Check actual CPU samples and paired timings separately.
   Examine the state a leaf must expose on success, failure and admission
   misses. Preserve ordinary fallback, publication order and exact faults.
4. **P1, objects and backend.** Test local and cross-call scalar replacement
   with shared, mutable and escaping controls. Reassess selective optimization
   per target with preparation, code size and regressions. Include event and
   object updates, Host calls, cancellation and retained code after reload.

For each gap separate semantic obligations, avoidable pipeline work,
Runtime protocol and target code generation. Compare warmed HotSpot,
ordinary and specialized CLIF, current Kagari and one isolated change.
Preserve the historical controls below for attribution.
The plan at `6bac58dae` contains the superseded experiment details
through JV60. Treat old estimates and case counts as revision-specific.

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
JV05 set the high bit of each 16-bit lane before subtraction.
[JV93](#jv93-test-the-first-deficient-resource) reverses that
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

### Audit outcome

The initial observations determined the order of experiments. JV09–13
addressed unused Host state, post-update provenance, hashing and polling.
JV24 and JV42 replaced the linked frame chain. Count published frames
separately from callbacks. Neither constitutes an elapsed time measurement.
For a mutable object, a stable address does not imply immutable header
bits. [Cranelift 0.137.1 memory flags](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/ir/memflags.rs#L296-L360)
require separate proofs for speculation and immutability across Runtime.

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

### JV10 Struct provenance and post-publication reservation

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

### JV13 Cooperative cancellation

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

### JV15 Common interface actions

[LLVM 20.1.8 whole-program devirtualization](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/IPO/WholeProgramDevirt.cpp#L9-L21)
needs a complete set of targets to derive a uniform return. Kagari
uses the current installation to bound the set. The result can differ
on every call. Only the action is shared.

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

Option chain 116.48 → 124.27, repeated over six pairs (+6.6%). Identical
projection, CLIF, VCode and 572 B of finalized text. In a diagnostic
build vary Cranelift `log2_min_function_alignment` over 0, 4, 5, 6, 7.
Rotate the first setting for four rounds and reverse alternate rounds.
With identical Option bytes, respective medians 124.27, 116.42, 116.46,
124.21, 116.42. All packed and flat medians within 0.2%. Layout
sensitivity warrants reducing the executed work, not prescribing a
global padding policy from one case.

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

### JV22 Promote complete private scalar layouts

Extend [JV07's private field promotion](../crates/kagari-mir/src/passes/memory/constructors/private.rs)
from one slot to a complete admitted layout. As in
[Rust 1.90 SROA](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/sroa.rs),
account for all uses before splitting. Kagari additionally requires
a same-module, non-suspending ordinary body, no observed stop, exact
semantic scalar types, no escape even via edge arguments and a direct
write. This consumes an already verified source body, never imported
KBC. A wrapper storing a reference still needs independent admission.

For `Pair { right: b(), left: a() }` keep evaluation in that order,
then initialize the homes in layout order. A swap on a back edge
passes the two old SSA values simultaneously. Temporary homes occupy
unused bits in existing verifier words. Expand each affected block once,
preserving scopes and spans. Preflight all expansion work before moving
any column. On a placement skip remove the inserted rows before undoing
the replacements. Both paths discard all temporary homes. No new opcode,
permanent metadata or Runtime cost. Saved storage follows the
[physical heap rule](spec/runtime.md).

Four JV14 pairs with separately emitted KBC against JV21. Nine of 46
products changed under each policy, all sharing the data module, up
16–22 B. Checked flat fields VM 422.23 → 290.02 µs (287.88–292.67),
JIT 31.27 → 31.23. Wrapping VM 423.23 → 291.60. The body fell from
372 to 172 B, stack bound 176 → 128 B. Checked CLIF, VCode and text
contain no heap access in the loop. The nested wrapper retained its
allocation and 176.50 µs execution. Packed, Option and Result bytes
were identical across producers, so no attribution for Result's
131.98 → 124.21 change. All 14 full AWFY KBCs matched JV20 exactly.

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

Same full screen as JV22, two pairs against JV22. VM micro / macro / overall
1.003 / 0.998 / 1.002. JIT 0.988 / 0.953 / 0.975, overall 204.00 →
198.93 ms, including Havlak 958.63 → 907.35 and Richards 491.46 →
464.45. Towers 208.27 → 213.68. Separate instrumentation on a warm
full input counts direct children / published children. Richards
24,074,701 / 1,021 and List 8,509,501 / 6,001 warrant a cheaper direct
protocol. Havlak 15,321,160 / 5,698,310 and JSON 6,419,401 / 4,386,701
also need fewer stateful callbacks. Instrumentation counted each
successful publication step independently of elapsed time.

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

### JV28 One executable proof source

Consider a Host implementation of `Source` that binds `Output` to
`i32`. A provider can supply a method. Only the trait's own inventory
can authorize the associated output. The former Rust authoring model
had a separate method matcher, source-header lookup and Script expression
tree. None participates in compilation of an authored module. The only
constructor of the second proof source was a test. That test now exercises
a Host receiver on the same [interface table](../crates/kagari-exec/src/exec_types.rs)
as the compiler, including projection and ambiguity.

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

Two full AWFY JIT pairs (one warmup and two samples) gave 1.000
overall, individual medians 0.986–1.008. All 14 fully native. For
diagnosis only, these short JIT medians against the earlier 30+11
HotSpot reference give 6.23 / 8.62 / 6.99 for micro / macro / all.
Havlak 16.04, CD 13.57, List 12.40. Next examine the many ordinary
calls without collection as well as pending publication triggers.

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

The first candidate kept adjacent scalar forwarding and retried on
other possible field aliases. Same JV31 three-pair screen. Queens
66.29 → 58.98 and Towers 203.32 → 155.22 ms. Replacing both rules with
the single field read reduced code and preserved substitution through
aliases. Against that first candidate, paired ratios 0.998 and 1.009,
List 0.997. Four JV14 pairs gave 1.000 on field methods, 1.001 on
captured Cell and 1.016 on Option. No speed gain attributed to this
simplification.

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

Final six pairs vs JV36 on 1000 keys. JIT full 1063 → 350 µs
(347.83–352.50), reuse 1032 → 316, hit 266 → 69, miss 267 → 73,
replace 238 → 79. VM full 2264 → 2279, replace +1.2%. Link 98.91 →
98.85 ms. Still far from the differently scoped open map at 30 µs
and the hashed method control at 107. Both stayed within 0.5%.
Full publishes 10010 → 58 children and executes 6–8 ordinary calls.
Hits publish 3000 → 0. Each lookup and insert gains two indirect sites
in CLIF, VCode and AArch64, total +252 B. All 211 finalized bodies
of the hit worker match postorder exactly.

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

Folding a published child or nonzero status into one branch reuses
the C adapter's status extraction. The original suite fell from
151616 B after wider eligibility to 150336 B. Final JV30 full screen
vs JV43, all native, 0.982. DeltaBlue 116.60 → 100.56 ms (0.828–0.901),
List 133.88 → 130.48, Towers 119.03 → 120.62 (+1.3%) and Permute flat.
Warmed JV08 ratios 4.53 / 7.00 / 5.29. Final relocated `tak`
3148 B with 36 CSET and six CSEL. Four more LDR than JV43.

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

Separate checked JV46 / JV49 diagnostic builds. NBody.advance 6104 →
1824 B and 138 → 33 conditional branches in relocated ARM64 text.
Ball.bounce 3560 → 1064 B and 84 → 24. Includes cold paths. Same
warm direct entries (250014 / 7651501), same published frames
(0 / 1893). DeltaBlue.recalculate 4204 → 2220 B but the invocation
still used 5641408 machine calls and published 90005 frames.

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

Full JV30 screen, two pairs, every route full native. Overall B/A
**0.874**. NBody 51.39 → 31.68 ms, Bounce 60.92 → 46.82, Richards
248.60 → 164.56 (0.661–0.663), CD 219.69 → 186.12, Havlak 317.21 →
290.19, Mandelbrot +1.2%. Against JV08 warmed HotSpot, micro / macro /
all **3.295 / 5.385 / 3.927**. In separate diagnostic builds NBody.advance
and Ball.bounce both lost 120 B of ARM64 text. The latter lost 30
loads. Neither changed warm direct entries or publications.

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
observation. [HotSpot 17.0.7+7](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/buildOopMap.cpp#L254-L269)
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
credit on [AArch64](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/aarch64/abi.rs#L195-L200)
and System V x64. Keep two on [Windows x64](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/x64/abi.rs#L1022-L1040)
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

### JV62 Share physical call preparation

The bytecode projector now calculates empty-window placement and the
relative end once for both kinds of call. A getter can reuse a setter
or single-use constructor through the same uninterrupted receiver proof.
Only the latter may skip construction, with the original direct-call
and storage restrictions. A partial or interleaved argument remains
physical. Do not remove the independent canonical path for source-free
products or the different scalar snapshot rule.

[Cranelift 0.137.1 signatures](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/module/src/module.rs#L879-L884)
use the platform convention for both kinds of body. Share signature
import, pointer-sized context loads and single-result indirect calls
across eight callbacks. The [result handle](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/frontend.rs#L783-L785)
does not itself issue a load. Keep each operand type explicit, read
the target at its original point, and leave commitment, unwind and
bank renewal with their current owners. Do not cache a bank address.

Compare JV61 with this change using the JV60 diagnostic worker. For
Storage, Towers, List, CD, Havlak and Richards plus twelve checked
kernel images the projected bodies, both CLIF graphs, VCode and
relocated text matched exactly (515 + 952 definitions, 600872 bytes).
JV38, four pairs over eight checked cases, execution 0.973–1.001
across case medians, 286464 B on both builds, sum of per-image native
preparation 175.37 → 173.17 ms. No speed attribution.

Production Rust 120177 → 120053 effective lines (−114 backend, −10
projector). Two projection, nine backend, eleven SDK and five
cancellation tests, both compiler-free builds and local checks passed.
Preparing the next controls exposed a pre-existing inventory assertion
in `test_benchmark_cli` that omits the leading switch call. Reproduce
with `uv run python -m unittest benchmarks.tests.test_benchmark_cli.BenchmarkCliTests.test_inventory_does_not_load_awfy_or_platform_drivers`.
Update that inventory with the ordinary-call controls in JV63.

### JV63 Separate call boundaries

Extend [JV45](#jv45-calibrate-the-native-reference) from 39 to 51
CLIF programs. Measure each ramp with checked and independently
bounded arithmetic at the actual, inline and scalarized boundaries.
Use the fastest available for each removable call, including the
switch. Verify the surviving ordinary edge before applying 1.30.
[The protocol](../benchmarks/README.md#jit-isolation-controls)
keeps its faster inline alternatives visible. Score each kernel once.

A sample goes from −128 to 127 and repeats. The helper writes the
baseline before a possibly failing subtraction. Over 50003 inputs,
the rising steps give twice (50002 − 195) = 99614
including the last signed sample. Rebasing every eighth input from
index 2 aliases the arguments 6251 times. Each removes one rising
distance, leaving 93363. Both modes passed the script, VM, Lua and
native checks. The physical raw harness checks the headers and final
fields too. Keep exception PCs, GC and call admission with Kagari.

Two checked rounds, JV45 setup, JV62 production, 15-row diagnostic
mean 1.566. Both calls to the ramp helpers survived. A separate dump
using the timed KBC found PC 15 and PC 28 targeting the one- and
two-root bodies. Both warmed runs counted 50004 direct entries and
50005 total, including the outer call. Times in µs.

| Kernel | JIT | Best raw | Paired ratio |
| --- | ---: | ---: | ---: |
| Branch | 223.69 | 198.64 | 1.126 |
| Calls | 7.27 | 6.29 | 1.155 |
| Known interface | 26.19 | 18.86 | 1.388 |
| Packed array | 26.10 | 22.14 | 1.179 |
| Shared field | 31.46 | 15.78 | 1.993 |
| Fibonacci | 15.29 | 15.08 | 1.014 |
| Switch call | 185.65 | 31.48 | 5.898 |
| Single sample | 139.40 | 29.34 | 4.750 |
| Two arguments, called | 157.31 | 51.18 | 3.074 |
| Same, inline diagnostic | 157.31 | 32.79 | 4.798 |

The physical pair still writes two outgoing roots, records the parent
PC and switches bank state for a leaf. The single receiver can in
principle stay in SSA. Even the flat field loop has two taken branches
and a sign test. Check their costs independently. Repaired the JV62
inventory assertion. All 40 selected benchmark tests, both sets of 49
KBC preparations, diagnostic Clippy, fixture formatting and local
checks passed. Full suites and other platforms remain CI scope.

### JV64 Carry loop values through the actual caller

The measured program calls `main`. The field loop runs inside its
substitution. Looking only at the original method missed the hot
path. A method with no back edge of its own can contain an expanded
loop. Record that distinction in the existing call plan at admission
and remove the second inference of expansion during call import.
Use it in the selective e-graph policy. No installation state changes.

Thread the true edge of a branch through an empty, warm, parameterless
block containing only a jump. Count actual edges, including duplicate
targets. Require the branch to be its sole predecessor and a destination
parameter among the jump arguments. Copy the
[entire argument list](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/ir/instructions.rs#L154-L166)
before removing the block. Cranelift 0.137.1 can then
[place the parallel copies](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/machinst/blockorder.rs#L197-L231)
beside the test. Do this before the numeric candidate check, including
wrapping bodies. Retain the guard proof across a separate jump when a
store or cancellation poll prevents threading.

Refine [signed intervals](../crates/kagari-codegen-cranelift/src/jit/compact/lower/ranges/finite.rs)
only after convergence. As in [LLVM 20.1.8](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Analysis/ScalarEvolution.cpp#L6295-L6315),
bound successful back edges. With two actual inputs an update that
advances a counter by at least p in one direction can traverse that
edge at most K = floor((hi − lo) / p) times before a fresh seed.
Require checked progress and exact SSA identity at forwarding joins.
For a closed cycle of at most eight copies or checked updates, each
header value is a seed plus at most K deltas. Include zero and use
i128 endpoints. Keep testing the last attempted operation separately.

For `(left, right) = (right, left + 1)` with seeds 1 and 2 and
50003 visits the upper bound is 50004 at entry and 50005 after
the add. Without a counter proof keep the sign guard. A third input,
a reset on one arm or a wrapping step cannot justify progress.
The original MAX + 1 test now gets a sign branch. Check its exact
mask, destination and a reachable first increment with a safe product.

JV38, four pairs, same 16 KBCs per policy, no timed instrumentation.
Checked flat and wrapped field loops 31.38 → 15.92 and 31.42 →
16.12 µs. Wrapping arithmetic 31.90 → 16.10 and 31.75 → 16.25.
The checked inner loop in `main` loses the sign branch, one move
and one taken branch. It still rematerializes the limit. Without
finite refinement the second checked loop took 18.12 vs 16.08.
Checked image sum 404840 → 403948 B, sum of per-image native
preparation medians 256.27 → 256.05 ms. Wrapping 391220 → 391216 B,
238.79 → 237.61 ms.

- Late threading alone left the actual entry unchanged. Threading
  every copy including forward joins cost 5–7% on wrapping Vec get
  and iteration. Excluding all callers missed the expanded loop with
  its cold callback. Retain the SSA parameter criterion. In a separate
  native check of the same recurrence, same register moves and
  reordered exits, two taken branches took 2.03× one. Rotating the
  registers and low address bits in isolation gave 0.999–1.001.
- Two JV30 pairs on all 14 full inputs, one warmup and two samples,
  JIT ratio 0.983. List 60.46 → 49.13 ms. Its recursive `tak`
  contains an expanded loop. After CLIF optimization, conditional
  branches 37 → 29, loads 185 → 152, ARM64 2468 → 2156 B. The
  reported stack bound grew 224 → 256 B. Warm direct entries stayed
  at 4296001. Storage 203.23 → 198.19, Havlak 307.24 → 301.90.
  Against JV08 Java, micro / macro / all 2.33 / 4.04 / 2.84.
  These short comparisons still miss the gates.

Independent review covered success-only arithmetic, repeated targets,
a late seed and a reset that would lose the fourth overflow. The
13 backend and 10 SDK cases passed, plus three from each under
cancellation. Both compiler-free builds and local checks passed after
fixing a qualified import. Net +214 production effective lines. No
bytecode, Runtime or interpreter change. Platform execution and full
tests remain with CI. Next isolate forwarding calls in vector updates.

### JV65 Keep conditional work on the existing machine edge

A small forwarder can finish with a call that normally updates two
fields but sometimes grows a buffer. Complete substitution was unsafe
because the growth path needs a real frame. [LLVM 20.1.8 partial inlining](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/IPO/PartialInlining.cpp#L1058-L1085)
extracts a region into another function. Here the original entry
already supplies that implementation, its stack admission and its
fault sites.

After complete expansions, spend only the remaining three-level,
128-step budget. A single-block terminal forwarder may lead to one
acyclic path that bypasses a conditional call. The caller's machine
record owns the optional path and logical demand. Both qualification
and emission walk its exact successors. A membership set could admit
a different route to the same join. Discard the plan after lowering.

Retain the original PC, inputs and machine demand. Before the fast
attempt, require logical depth and both bank extents for its selected
calls. Keep stores pending through the entire path. Charge for every
possible field alias. No opaque read, call or safepoint may follow a
staged write. Only return commits. On another branch, bounds failure
or overflow, the original call performs the operation once. Keep
ordinary cancellation and dispatch routes. Test with two references
to one counter, a conditional extra increment and a final array store.
Two frames reject before the first increment. Three suffice on the
ordinary path. Requiring a fourth after the increment preserves it.

Against JV64, checked full inputs, four JV30 pairs with two warmups
and three samples. Median times in ms, ratios paired, count and text
probes in a separate process.

| Case | Before → after | Ratio and range | Warm direct calls | Text B |
| --- | ---: | ---: | ---: | ---: |
| Havlak | 298.58 → 279.35 | 0.947 (0.913–0.954) | 12869321 → 9355865 | 95512 → 98332 |
| DeltaBlue | 64.26 → 60.66 | 0.944 (0.863–0.967) | 2665081 → 2041375 | 91712 → 93720 |
| CD | 105.37 → 104.50 | 0.990 (0.981–0.996) | 7612907 → 7289305 | 120436 → 121780 |
| JSON | 205.73 → 199.35 | 0.969 (0.943–0.984) | 6774401 → 6150601 | 92348 → 92612 |

Havlak's wire 87 at PC 3 can commit the element then length in
consecutive stores. Its 364 → 568 B body still contains the original
call on a miss. Expanding again inside the forwarder saved only 5236
additional calls and cost 1420 B in Havlak. It saved no calls in the
other three. Reject it. Forcing the e-graph for every such expansion
and normalizing inverse bounds conditions separately reduced some
duplicate tests but did not consistently help. Keep existing guard
selection. Buffer length, availability and non-null tests remain.

The four-pair worker used borrowed plans. The final version indexes
only single-block candidates and shares one bounded successor walk
between admission and emission. Both CLIF dumps, VCode and relocated
bytes matched the initial outer-only proposal for all 760 definitions
in these four images. Independent review checked alternate successors
that rejoin, alias forwarding, deferred stores and terminal ancestors.
Four backend, eighteen SDK and four cancellation tests passed. Fixed
the diagnostic route reader to borrow the extended machine entry.
Diagnostic Clippy, both compiler-free runs, fixture formatting and
local gates passed. Net +150 production effective lines. Full suites
and other platforms remain CI scope. Next measure tracing cost on
mixed immediate and object arrays.

### JV66 Trace objects from exact slots

An array holding three inline enum values and a reference has four
valid inputs to the scanner and only one candidate for marking.
[Go 1.24.4](https://github.com/golang/go/blob/go1.24.4/src/runtime/mgcmark.go#L1351-L1369)
filters null and self references before object discovery. Here a
paused actor supplies exact base pointers. Apply the existing
[slot projection](../crates/kagari-runtime/src/heap/storage.rs) to
each root and edge before calling the visitor. The remaining sequence
is identical, including cycles, leases and references reported by
Native payloads. No mutation or growth was possible on a skipped
slot. The first failed gray push still aborts before weak processing.

On ARM64 the old visit saved and restored six registers in an 80 B
frame even for null or odd words. In the new release binary both
edge loops branch back with CBZ and TBNZ before calling mark. In the
Storage traversal model, retaining the unfinished tree and earlier
children at each pressure collection gives 3518000 object edges in
18082500 slots per warm run. Removing 14564500 visit frames is a
path estimate, not a hardware counter.

JV30, release, checked full inputs vs JV65. Four alternating pairs,
one warmup and two samples. Storage JIT 190.72 → 180.77 ms (0.941,
0.936–0.957), VM 1009.15 → 993.52 (0.983, 0.981–1.004). Havlak
JIT 239.42 → 239.72 (0.997), VM 1821.91 → 1816.79 (1.000).
The earlier two-pair 3% Havlak improvement did not reproduce.
List, JSON, DeltaBlue and CD paired medians ranged 0.989–1.009
JIT and 0.999–1.011 VM. No generated code change.

Keep the existing allocator. Independent two-pair Storage / Havlak
screens against the filtered worker gave cached word 1.038 / 1.010,
a single free bitmap 1.028 / 1.007 and vacant runs 1.027 / 1.016.
Reusing one charge and indexing by a precomputed reciprocal each
left Storage within 1% and Havlak about 2% faster. Defer both.
[Go 1.24.4 size classes](https://github.com/golang/go/blob/go1.24.4/src/runtime/sizeclasses.go#L7-L31)
use larger spans for these strides. Trying 8 and 16 KiB here gave
0.928 / 0.944 and 0.891 / 0.936. Reject larger pages as a default.

- Temporary direct heap census. Use the same seven classes with
  1, 2, 4, 6, 8, 16 and 32 scalar fields. Assert exact charge,
  rejection one byte short, live slots per block and empty-page
  reuse. Page sizes 4 / 8 / 16 KiB, pool limits 7 / 3 / 1.
- With 64 coexisting actors and one object of each class, live
  charge was always 66 KiB. Raw active blocks held 1.75 / 3.5 /
  7 MiB. In eight heaps, allocate twice ceil(16384 / stride) per
  class, retain the first and the one ceil(16384 / stride) later.
  After collection 16.5 KiB live held 448 / 896 / 1792 KiB active.
  Alternately filling and dropping all seven objects in two heaps
  over 64 turns needed 7 / 259 / 385 fresh blocks. These are block
  counts, excluding metadata and process residency.

The 17 heap, seven SDK and two cancellation cases and local gates
passed. Production −1 effective line. Full tests and other platforms
remain CI scope. Next isolate loss of selection structure and the
cost of extracting a helper.

### JV67 Audit the execution pipeline and separate cold entries

**Pipeline.** Re-emitted the [direct and extracted switches](../benchmarks/suites/matched/micro_ops/control.kgr)
at 50003 with checked Release scripts. Use `KAGARI_DEV_MIR` with a
debug-assertions benchmark binary and `--emit-kbc` for each function.
Both products matched the release worker byte for byte. In the helper,
MIR CSE shares the zero with the default, 5 with the value on the 6
edge, and 7 with the mask and result. In the direct loop zero comes
from the preheader. The [selector](../crates/kagari-compiler/src/bytecode/compact_emit/fusion/branches.rs)
required a private adjacent load for each test. Both products have a
1–4 table. Projection preserves those exact keys, four comparisons and
the default. Cranelift also adds carrier-width checks. No budget change
can reconstruct a missing case.

```mermaid
flowchart LR
    H[Checked match] --> M[MIR SSA and edge arguments]
    M --> S[Selection and physical slots]
    S --> W[Compact words and tables]
    W --> V[Independent verifier]
    V --> T[Prepared interpreter]
    V --> P[Projected blocks and word PCs]
    P --> L[Current image and call plan]
    L --> F[CLIF SSA and recovery edges]
    F --> N[Native code owned by image]
```

[Rust 1.100](https://github.com/rust-lang/rust/blob/1.100.0/compiler/rustc_mir_build/src/builder/matches/test.rs#L104-L134)
can encode integer cases in MIR. Kagari's MIR block has two argument
lists and liveness zips them with successors. Supporting additional
successors needs changes to CFG, liveness, remapping, slot allocation
and evidence. The existing verified Compact table already serves
both consumers. First fix selection and expansion. Keep exact types
and effect PCs at the seal. Physical slot reuse can obscure object
identity and aliases. Require a reaching definition or a checked
constructor proof, never trust a serialized optimization hint.
CLIF can infer ranges using expanded callers unseen by MIR. Conversely,
fusing an induction step retains its predicate, step and both edges
but disqualifies a callee. Test eligibility with the same recovery
edge as separate arithmetic.

**Planning.** In separate release probes record the first failing
qualification at each (image, caller, PC, target), remaining work,
loop membership, and dynamic counters on actual full, partial,
machine and fallback edges. One warmup and one full AWFY iteration,
three warmups and eleven samples for 17 controls. Use the last
unobserved invocation. Machine counts reconcile with direct entry
counts for all 31. The switch helper was refused with 123 of 128
units left. Both sample helpers failed on arithmetic after a write.

- Across the 14 full inputs, 151006224 planned Direct or Dispatch
  edges, 73083095 full, 2542282 partial successes, 75377370 machine
  calls and 3477 fallbacks. Excludes 68240 Inline and the ordinary
  bridges. Of 986 static arms 234 fully expanded, 38 partially.
- Excluding self and statically known Direct cycles leaves 49131500
  machine calls including Dispatch. Write and post-commit restrictions
  explain 31479315 first refusals, including 7500000 at Bounce's
  conditional update. Only four Switch refusals on AWFY. Budget first
  failed on 1548308, all CD, 1044472 on a self edge. A first rejection
  is an upper bound on recoverable calls. Other checks can also fail.
  [C2](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/bytecodeInfo.cpp#L149-L160)
  can use call frequency in size decisions. Kagari prepares ahead of
  invocation. Keep bounded growth and measure effects before ranking
  competing candidates by loop depth.

**Matched boundaries.** The [Java controls](../benchmarks/README.md#java-controls-for-matched-workloads)
use checked operations. JV08 JDK, four fresh pairs vs JV66, alternate
process order and reverse cases in pairs 2 and 3. Separate javap and
compilation logs show tableswitch and hot inlining for all three helpers.
Times in µs. Raw columns reuse JV63's two rounds and fastest level
for each boundary. They exclude managed state and are not paired with
the new Java observations.

| Computation | JVM median (range) | JV66 | Ordinary checked CLIF | Bounded or scalarized |
| --- | ---: | ---: | ---: | ---: |
| Direct selection | 73.96 (73.80–79.61) | 117.44 | 92.52 table | 31.48 packed |
| Extracted selection | 72.95 (71.90–76.33) | 187.06 | 124.09 called table | 31.48 expanded |
| Signed sample | 27.66 (27.57–28.47) | 137.73 | 74.75 called | 29.34 expanded |
| Aliasing pair | 84.29 (84.23–84.31) | 155.04 | 96.00 called | 51.18 called, 32.79 expanded |

A cold invocation can require 50005 entries while all later invocations
need one. Snapshot the unobserved actor before and after warmup and
after timing. Require a regular switch count across measured calls.
Keep the independent route inspection. All 41 harness tests, the four
Java controls including interpreter checks, the checked worker, wrapping
checks, raw check and local gates passed. No execution model change.

**Runtime amplification.** Separate unstressed counts on the second
full Havlak invocation. Snapshot physical depth before a helper and
on entering its action. Reconcile by operation with pending PC walks
and completions. Of 7091326 callbacks, 4501813 were reservations,
2276326 native leaves, 15854 calls, 21738 effects and 275595 finishes.
The 30126 nonempty chains added 275595 frames. MakeStruct reproduced
12301 callbacks and 220621 frames. At dfs PC 6, 3416 page misses in the
48 B class added 199346 frames, six pressure misses another 29. The
longest chain was 82. Separately verified publication counts on CD,
JSON, Storage and DeltaBlue.

Use three fresh stock workers with four warmups and 54 full iterations.
Attach macOS sample to the child after sample index 1 for 10 seconds
at 1 ms. Isolate the execution thread, subtract children for leaf
occupancy, count each ancestor once per stack. 6973 / 7011 / 7015
samples. Publication accounted for 1.72% self and 2.90% inclusive.
Edge visitation and marking 18.77% self combined, callable insertion
and weak pruning 16.44%, closure reservation another 2.24% self.
Collection 24–25% inclusive overlaps pruning. 34.11% unsymbolized
leaves. These are stack frequencies. Confirm causal effects with
uninstrumented pairs. Prioritize closure ownership and common
post-write recovery alongside the selection control.

### JV68 Preserve the eligibility of fused control flow

A case table is a set of [verified forward edges](../crates/kagari-bytecode/src/verify/structure/control.rs).
Charge each choice in addition to its block. Reuse ordinary
terminator lowering. Charge a fused step for the extra arithmetic
and mark the region as looping. Share the numeric exit selected by
the active expansion. No relaxation of depth, growth, post-write,
poll or trap rules. The existing subtract-on-success budget covers
nested expansions. Retain full fallback after any pre-commit miss.

For example, select 22 then count by twos from 18. Three observed
entries become one warm unobserved entry. Starting at MAX − 2 takes
one step to MAX before overflowing. Replay from the original arguments
gives the loop child's exact step PC. Cancellation keeps three entries.
[The combined witness](../crates/kagari/tests/compact_jit/scalar_cfg.rs)
also exercises the default after the error.

JV38, four pairs, 12 cases per policy. Against JV67 checked direct
selection 117.46 → 96.38 µs, extracted 177.94 → 97.96 (0.535–0.568).
The latter's three warmups used 50007 entries, all eleven measured
iterations used one each. Switch eligibility alone on JV66 gave
185.40 → 99.08. Wrapping extracted 186.50 → 117.44. The switch
still has a table and four tests. Image preparation for both controls
grew about 15%. Across the checked group preparation 266.11 →
267.59 ms, text 489896 → 489544 B. The previously fused step and
direct field controls lost an entry each with checked medians flat.
Two JV30 pairs on Queens, CD, Mandelbrot and NBody gave 1.000,
1.004, 1.015 and 0.998. No VM change.

Six backend, one bytecode and eight SDK checks including cancellation
passed. Fixture formatting and local gates passed. Production +13
effective lines. Full tests and platform execution remain CI scope.
Next compare literal selection and rematerialization at the SSA join.

### JV69 Keep shared switch constants available

[Rust 1.100](https://github.com/rust-lang/rust/blob/1.100.0/compiler/rustc_mir_build/src/builder/matches/test.rs#L104-L134)
can emit a multiway MIR terminator. Kagari has two MIR argument lists.
Keep those contracts and reuse the selector's typed SSA literals, including
copies. Consume just the head comparison. Skip only private forward tests
in the same scope with no arguments or other live definitions.
Rematerialize a literal sent straight to a join instead of extending a
leader's lifetime across tests. For example, the result 5 on case 6 no
longer keeps the key of case 5 alive. No new representation or VM opcode.

JV67 now produces one 0–7 table at words 8 / 2 (42 / 32 words, from
45 / 36) in both policies. Head sharing alone made two tables, raising
VM direct time 48% and JIT 15%. A second per-edge materialization pass
gave 94 µs JIT with more code and a 15% VM loss. The adopted compiler
alone still cost 7% on direct VM. Unlike [C2's profiled switch](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/parse2.cpp#L397-L437),
VM links once before running. Replace the PC search with a site index
and try an exact offset in the same sorted keys. Index alone lost 4%.
With the exact probe, four same-product pairs gave 0.759 direct and
0.928 extracted. A second dense storage form gave 0.719 / 0.917 at a
higher link and maintenance cost. No change to the ARM handlers.

JV38 vs JV68, four checked pairs including production of each image.
Direct / extracted VM 1251 → 1006 / 2563 → 2236 µs and JIT 98.31 →
95.10 / 98.69 → 95.21. Preparation summed over twelve images 272.67 →
272.66 ms, text 489544 → 489088 B. Eight of 49 micro products changed
per policy (+555 B total), six of fourteen checked AWFY (−145 B).
Two checked JV30 pairs on those six gave VM 0.966–1.015, JIT
0.944–1.033. Test the apparent Havlak win and Storage loss with both
products on the JV69 worker, two warmups and five full samples per
process. Use four uncontended pairs after one overlapping diagnostic
startup. Havlak 1.000, Storage 1.007, NBody 1.015 (1.015–1.028).
NBody still needs review. Its two larger affected functions grew by
100 native bytes combined. Do not attribute the earlier extrema to CSE.

Four MIR, six compiler, three runtime, one verifier and four SDK checks
passed, including checked shared-key execution through wire roundtrip,
a missing in-range key, wide offsets at multiple sites, wrapping,
reload and cancellation. Fixture formatting and local gates passed.
Production +11 effective lines. Platform matrix remains CI scope.
Next test lowering of pure table joins using converged SSA facts.

### JV70 Lower pure constant joins after expansion

[Cranelift 0.137.1](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/switch.rs#L201-L259)
rebases dense ranges and guards wide selectors. Use the original I32
register and the same low bits of each verified sign-extended key.
Keep the carrier for wider domains. Like [LLVM 20.1.8](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Utils/SimplifyCFG.cpp#L6155-L6173),
pack a small constant column into an integer. Do this only at finalized
[SSA](../crates/kagari-codegen-cranelift/src/jit/compact/lower/ranges.rs),
within the existing edge budget. No source, arm ordering or profile
assumption. Require one common I32 join, only pure constant paths, and
two distinct results. In the rejected single-arm case the CLIF verifier
caught a use after the join that lost its dominating definition.

For five choices, eight bits each, 0x80 can represent −128. Restore
the sign only when the whole column fits. A 32-bit default need not fit
the column. Keep it under an unsigned bound unless convergence proves
the actual index in range. Masked shifts are total even for a rejected
index. The independent SDK matrix exercised 636 selections in 24 tables
of 2–65 lanes including negative keys. Verified VM and native results.
22 tables folded and the two over 64 remained. The permanent SDK test
also compares trap PCs for overflow after taking the default.

JV38 on JV69 products, four pairs. I32 width alone on the same control
kept both near 93 µs. With the join rewrite direct / extracted checked
93.23 → 29.31 / 93.21 → 32.83 µs. Both wrapping 93.2 → 29.31.
One machine entry per warm invocation. AArch64 uses a variable shift
and mask. Only the checked helper form still guards the addition.
Twelve checked images summed 267.06 → 265.87 ms preparation, 489088 →
487732 B. Wrapping 256.02 → 258.88 ms, 476928 → 475536 B. Same six
JV30 cases 0.988–1.032. Richards +3.2% became +0.9% with four pairs
of two warmups and five samples. All 45 diagnostic extents identical.
No claim for the cause of that residual.

Six backend checks and four SDK checks passed, including cancellation,
wide keys and post-join overflow. Standalone JIT artifacts with and
without cancellation, fixture formatting, dump Clippy and local gates
passed. Production +93 effective lines. Revisit the remaining checked
addition at the private return boundary. Cross-ISA results remain open.

### JV71 Return typed values within one native function

A checked addition followed by sign extension, a word join and
truncation hid a loop recurrence. Reuse [Cranelift 0.137.1 SSA](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/ssa.rs#L195-L225).
The parent scalar variable is distinct from all child locals. Define
it at each successful exit and let sealing merge predecessors.
[Root and fallback rules](architecture/runtime/calls.md#same-image-machine-calls)
still apply, including when two children return different objects and
a later divide fails. Physical calls retain the full carrier ABI.

JV38, four pairs against JV70 on 12 controls and 11 checked forms.
Extracted selection 32.60 → 29.31 µs checked, wrapping flat. The hot
loop loses the overflow branch through the existing finite proof.
Checked preparation 267.10 → 267.45 ms, text 487732 → 487696 B.
Six additional checked pairs gave 0.893 (0.890–0.903). The initial
1.128 field methods became 1.003 with byte-identical hot code.
Forms ratios 0.966–1.011. Eight JV30 cases 0.992–1.051. Four further
pairs (two warmups, four samples) put List at 1.000 and Bounce at
1.024 (1.007–1.041), despite four fewer sign extensions in each of
the two changed bodies. Keep this regression visible. Check whether
the post-write restriction still requires all 7.5M calls.

Four backend and ten SDK checks including cancellation, nested roots,
signed zero, exact replay PCs and reload passed. Fixture format and
local gates passed. Production +25 effective lines.

### JV72 Let a direct machine edge own a conditional return

Extend [JV65](#jv65-keep-conditional-work-on-the-existing-machine-edge)
to branching callees. Complete paths still win, then terminal chains.
Skip the last forwarder's attempt to avoid retesting an outer miss.
Suppressing all links also lost the original three-to-one reduction
on a chain ending in two forwarders. Prefer a continuation without a
call to an empty return, and either to a call or trap. Ties decline.
Only the existing ordered path proof can authorize emission. Retain
the same budget. A selected recursive exit is one acyclic visit,
never an unbounded sequence of substitutions.

For example, stage two coordinates. If either needs a clamp and a call,
retry before either store. Otherwise commit both in order. In a separate
recursive witness, three logical frames still admit exactly two visits.
The next visit fails before its increment, both earlier increments are
visible and neither successful-return update occurs. Cancellation retains
machine calls. Tested the exact depths, side effects and failure PCs.

JV30 checked, eight-case direct screen then four more pairs on Bounce,
DeltaBlue and CD with two warmups and four samples. Bounce 46.72 →
31.84 ms (0.659–0.684), offsetting JV71. Hot caller 24916 → 25080 B.
DeltaBlue 0.998 after a 1.054 screen, CD 1.002. Both speculative sort
sites on DeltaBlue stayed cold (+448 B). Allowing the recursive edge
separately, three pairs, Permute 44.88 → 30.09 ms (0.654–0.678).
Queens, List, Towers, Bounce and CD within 0.3%. JV38 four Fibonacci
pairs 1.000 with unchanged text.

Instrument JV67's emitted edge counters on the JV69 checked products.
All 14 full cases reconcile. 73,083,114 full, 13,090,984 partial,
64,828,666 machine. Bounce avoids 5,503,500 machine calls. Both
Permute self edges hit 2,520,000 times. Its outer attempt misses
1,000 times. Neither loop position nor static size predicts these
differences. Keep the cold cost visible before adding profile state.

JV38 three pairs over 16 controls. Summed checked preparation 341.04 →
348.34 ms and text 625216 → 627232 B. Apparent Vec each / iterator
losses of 2.8% / 3.8% fell to 0.3% / 0.1% in six further pairs.
The push/pop control went from 1282 → 892 µs (0.693–0.698). 50000
successful guarded push paths avoid two machine transitions each,
250005 → 150005 warm direct entries. The physical pop is still present.

Scoped SDK checks passed for forwarding, late errors, alias writes,
recursive depth, native stack exhaustion, observed trees, cancellation,
pending roots and mixed routes. Fixture formatting and local gates
passed. Production +19 effective lines. Keep CI matrix open. Next
address shared closure ownership with exact actor and code lifetimes.

### JV73 Share code ownership among live closures

Like [Lua 5.4.8](https://github.com/lua/lua/blob/v5.4.8/lgc.c#L572-L579)
trace the code identity separately from the captures. Unlike a Lua
prototype the target is leased outside the GC heap. [HotSpot 17u](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/shared/weakProcessor.cpp#L57-L68)
can keep or clear individual weak references after liveness is known.
Here a first mark of any tagged instance suffices to retain one
[actor-local binding](architecture/runtime/calls.md#same-image-machine-calls).
A closure that captures 41 and another that captures 29 still need
separate allocations, tails and charges. Tag exhaustion and cancellation
keep per-object registration. No changes to issuance, header size or
the native request. A high tag can use up to 65535 logical u16 indices
per actor plus capacity slack. Only occupied rows need tracing.

A first draft compacted the rows inside [Vec::retain](https://github.com/rust-lang/rust/blob/1.100.0/library/alloc/src/vec/mod.rs#L2461-L2527).
A backend owner's destructor panicked. Rust moved a survivor before its
index was updated. The two-actor witness reproduced index 1 in a table
of length 1. Backwards removal repairs both indices before drop.
No additional index on untagged receivers. A second witness exercises
real native calls, revision-specific literals and forced GC in both actors.

JV67 stock sampling protocol, one six-second run each. Before the change
insertion and pruning occupied 16.03% of 4244 Havlak and 17.16% of 4423
DeltaBlue leaves. Publication inclusive 2.83% / 1.42%. Afterwards neither
old symbol contributed identifiable leaves in 4194 / 4385 samples.
GC inclusive 23.65% / 13.11%. Do not compare percentages as absolute
costs. JSON publication 11.43% before, Richards 99.98% unidentified.
Map machine ranges before attributing the latter.

Three paired alternatives. Relative to the per-tag rows, a single
keyed hash table cost 4.2% more on Havlak and 3.6% on DeltaBlue.
Tracking a vector of weak addresses per tag kept the ordinary mark
path but cost 3.4% / 3.9% and one pointer per instance. Keep the
direct index and centralize capacity and registration in CallableTable.

Four full checked pairs against JV72, two warmups and four samples.
Havlak 235.61 → 182.26 ms (0.762–0.785), DeltaBlue 51.53 → 41.32
(0.753–0.810). Storage 1.013, JSON 1.007, CD 1.000, Richards 0.995.
Two VM pairs 1.002 Havlak, 1.001 Storage, 1.028 DeltaBlue.
A four-pair VM repeat on DeltaBlue gave 1.013 (1.003–1.021).
Three JV38 embedding pairs left direct/script calls within 0.2%.
Retain the costs to investigate. Plain / registered allocation +2–3%,
scoped reads +2.5% before and +4.9% after reload. The untagged route
and per-object trace branch warrant attention when revisiting GC.

19 Runtime and 11 SDK checks passed, including tag exhaustion, unused
high keys, address reuse, failed marking, reentry and cancellation.
Standalone source-free JIT checks with and without cancellation and
local gates passed. Production +116 effective lines. Platform matrix
remains CI scope. Next attribute native samples by code range.

### JV74 Attribute samples to finalized definitions

Use [the opt-in profile](../benchmarks/README.md#inspect-jit-code).
Follow [Linux 6.12](https://github.com/torvalds/linux/blob/v6.12/tools/perf/util/symbol.c#L1430-L1470)
and [OpenJDK 23](https://github.com/openjdk/jdk/blob/jdk-23%2B37/src/hotspot/share/code/codeCache.cpp#L1649-L1675)
for hexadecimal ranges. Write compiler IDs beside the existing dumps
under an image-local directory. One AWFY image stays pinned throughout
the window. Require the same PID, exact binary lengths and disjoint
ranges. Subtract immediate children, keep gaps outside and use only
the thread with JIT frames. The map is invalid after image retirement.

JV73 on Apple silicon, full checked inputs, workspace release diagnostic
worker. After the oracle and three warmups on a fresh actor, sample
five seconds at 1 ms. Hot locations are clues, not instruction costs.

| Case | Execution thread samples | Outside ranges | Leading function and share |
|---|---:|---:|---|
| Richards | 3655 | <0.1% | schedule 36.2%, wire 27 closure 18.0% |
| Storage | 3668 | 45.3% | build_tree_depth 54.7% |
| Havlak | 3540 | 60.7% | dfs 4.8% |
| CD | 3685 | 40.0% | recurse 16.4% |
| DeltaBlue | 3663 | 56.7% | for_each 17.7% |
| JSON | 3672 | 77.5% | read 4.5% |

Richards repeated at 1381 / 3686 in schedule. At byte 292 the actual
instruction tests the Option discriminant. At 548 it reads a closure
tag. At 1004 it reloads pending state. JV72 counted 6579000 selected
machine edges from this dispatch. Test call ownership before changing
the branch. Elsewhere CD and DeltaBlue retain 965965 identity-only
machine calls. Check legality and benefit at their existing plan owner.

19 portable Python checks passed including recursive attribution and
padding. Two Windows-only checks skipped. Raw and micro maps cover all
65 / 29 binary extents. Both driver routes for Richards and Storage,
feature Clippy and local gates passed. Diagnostic support adds seven
effective production lines across the measured crates.

### JV75 Preserve carrier identity across expansion

The verifier distinguishes identity from text equality. The existing
[lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs)
compares two rooted words for identity. It reads no payload, cannot
miss and needs no poll. Allow it in the ordinary plan and the proven
[return suffix](#jv53-commit-before-a-proven-return-suffix). String
contents can require cancellation and keep their original route.

Four checked full-size JIT pairs against JV74 on M1 Max (release,
2 warmups and 4 samples). Separate JV72 edge counts include enclosing
calls that now expand. The collector-only JV73 did not change the plan.

| Case | ms | Paired ratio and range | Warm machine edges |
|---|---:|---:|---:|
| DeltaBlue | 42.23 → 39.56 | 0.935 (0.927–0.975) | 2041375 → 1645307 |
| CD | 98.80 → 96.60 | 0.979 (0.907–0.983) | 7289305 → 6529957 |
| Richards | 90.92 → 91.00 | 1.001 (0.996–1.008) | uncounted control |

All fully native. The strengthened exchange witness used two physical
entries before the change and one after, retaining both alias outcomes
and the exact failing store. Five SDK cases, two cancellation cases,
fixture formatting and local gates passed. Net +2 production lines.
Next isolate the JSON byte comparison, publication and return samples.

### JV76 Remove the extra byte comparison call

Recount the [JV67](#jv67-audit-the-execution-pipeline-and-separate-cold-entries)
helpers at JV75. Of 9252400 JSON comparisons within a poll batch,
9252100 had length one, 100 length four and 200 length ten. In a
separate 1 ms sample of the uninstrumented worker, 14.72% of 3641
execution-thread stacks included the comparison. ARM64 saved a frame
to invoke memcmp through a wrapper then materialized a Boolean.

[LLVM 20.1.8](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Utils/SimplifyLibCalls.cpp#L1390-L1403)
lowers constant length one to two byte loads. Here equal lengths are
proved dynamically, including for slices crossing modules. For other
batches use the [C comparison](https://learn.microsoft.com/en-us/cpp/c-runtime-library/reference/memcmp-wmemcmp)
through the existing [context](spec/jit.md#runtime-abi-and-safepoints).
Test the full return word for zero. Cranelift 0.137.1's direct memcmp
libcall would introduce an external relocation forbidden by [AOT](spec/aot.md).
Existing source fingerprints invalidate old development bundles.

M1 Max release, checked, full JSON, four pairs 2+4 each. A Rust
one-byte branch alone cost 178.32 vs 196.65 ms. Inline alone cost
176.09 vs 196.80. Both regressed 63-byte comparisons 7–10%. Combining
the inline byte and the direct context call cost 174.06 vs 193.48
(0.898, 0.878–0.920). Six micro pairs showed equal distinct strings
203.44 → 171.00 µs and unequal contents 201.65 → 170.71. Same reference
and unequal lengths stayed at 46.8. Four-image preparation 93.38 →
93.20 ms, text 194328 → 194504 B.

Omitting the byte branch from that combination gets 155 µs on long
tails but costs 188.03 vs 171.63 ms on JSON. Branch inversion and a
single range check failed to recover the long result. Keep the
measured tradeoff pending a common immutable value fact.
Two control routes include NUL, UTF-8, exact batch and late mismatch.
Source inequality selected StringEq followed by Not. Assert the verified
comparison and the actual result. Four SDK, two cancellation and three
Runtime cases passed, plus fixture format, wasm32 Exec check and local
gates. Net +11 production lines. Windows object execution remains CI.

### JV77 Resolve successful returns once

A Wide return at word 2 and its payload at 3 used to select the same
record. [JV44](#jv44-give-the-callee-its-own-return-source) searched
origins to distinguish them, then mapped the PC twice. Now resolve
the actual word in the selected [instruction index](../crates/kagari-runtime/src/code/control.rs)
once. Require a marked start, in-range record and matching return
opcode. In an all-single-word body require a lossless word conversion
and record bound. Every return has a [mandatory origin](../crates/kagari-bytecode/src/verify/structure/ops.rs).
Publish its ordinal before validating the value. Keep a debug assertion,
the actual root, original failure ordering and all frame handoffs.

Full checked AWFY, M1 Max release, four interleaved pairs 1+3 against
JV76, all native. Sample fresh uninstrumented processes for five seconds
as in JV67. Counts from separate TLS probes on the second invocation
agreed with JV75 on all three chains and entry totals.

| Workload | ms | Paired ratio (range) | Published frames | Stacks with finish |
|---|---:|---:|---:|---:|
| JSON | 173.73 → 161.20 | 0.930 (0.911–0.956) | 916823 | 13.40 → 9.84% |
| Havlak | 181.49 → 182.12 | 1.000 (0.971–1.013) | 275592 | 4.47 → 3.11% |
| Storage | 182.93 → 182.07 | 0.995 (0.983–1.009) | 310001 | 5.21 → 3.28% |

Reject separate publication changes. Converting failure once removed
eight Fault drop sites in the publisher, but paired with this change
JSON improved only 0.9% while Storage and Havlak regressed 1.7% and
2.0% over three pairs. Carrying the previous body also failed to help.
Havlak MakeStruct added 220658 frames on 12301 callbacks. At dfs
3416 depleted pages accounted for 199383, six pressure misses for 29.
In JSON the remaining 300 byte leaves match the non-singleton batches.
Investigate the 449200 ordering calls that published 509802 children.

Two verifier, seven Runtime, seven SDK and three cancellation cases
passed including Wide payloads, a high word that would wrap, retained
code, reentry and GC. Local gates passed. Net +16 production lines.

### JV78 Keep sealed String ordering inside its admitted window

JSON read_digit compares to "0" and "9". At JV77 the two calls
entered the general Native protocol 449200 times, publishing 509802
children. Use the [JV26 result boundary](#jv26-keep-short-native-reference-results-out-of-publication)
with the exact installed invoker. Resolve declared tags and the optional
one-edge wrapper [at link](../crates/kagari-runtime/src/code/aggregate.rs).
Only a comparison determined within one byte batch is eligible. Preserve
the ordinary finite comparison and all existing cancellation points.
An immediate fieldless value cannot retain a Host handle. Its wrapper
still requires an independent 16 B allocation and full GC admission.
Consolidate ordinary fieldless construction with Result and Spawn errors.
Only the sealed String operation can enter this leaf.

Full JSON, M1 Max release, four pairs 1+3 against JV77. VM 643.31 →
637.19 ms (0.991), checked JIT 160.71 → 127.83 (0.795, 0.791–0.821).
The narrower implementation with per-call layout checks gave a similar
JIT ratio of 0.785 and Havlak 1.008 in three pairs. Keep shared
construction. In separate worker samples Native call stacks fell from
44.05% to 28.90% of JSON. The second invocation retained all 6150601
machine edges. Of 449200 ordering attempts 415 still entered Runtime
and published 1877 children. The number slice inherited 182246 other
publications. Total 916823 → 591150, not the sum of local savings.
Havlak retained 275592 published children.

The strengthened UTF-8 witness crosses a batch midway through a scalar.
A second rooted input fills a 32 B quota. Only the wrapper fails, at
its original PC. Releasing that root permits recovery. Five SDK, three
cancellation, seven Runtime, six standalone Std, fixture format and
local checks passed. Net +44 production lines. Next recalibrate raw
calls and isolate page recycling and remaining slice transfers.

### JV79 Delay dominating stores until success

Before changing stores, run [JV63](#jv63-separate-call-boundaries)
with JV78 release, checked, 2 fresh rounds against all six CLIF
configurations. M1 Max diagnostic geometric mean 1.261. The two
switches took 29.73 / 29.33 µs against 31.03 and one warm entry
each. Shared field 1.013, Fibonacci 1.059, branch 1.099 (1.074–1.124),
known interface 1.355, packed i32 1.173. The single and paired ramp
helpers at PC 15 / 28 still cost 137.81 / 155.10 µs against 28.95
scalarized and 50.45 called or 32.40 scalarized. Timed and diagnostic
workers agreed on 50005 entries, 50004 through the private route.
Checked the actual loop call, private signatures and no child bridge.

Consider assigning the sample then subtracting the smaller value.
Both arms can overflow. Early commitment would make a failed guard
replay the function against an already modified field. Retain
[JV53](#jv53-commit-before-a-proven-return-suffix) first. Only when
the continuation proof fails, let the outer complete acyclic
[plan](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
delay the dominating writes. Keep the [same ordered write list](architecture/runtime/calls.md#same-image-machine-calls)
with no register or Runtime state added to the ABI. Reuse JV32 alias
checks. Charge extra copies per return. Refuse intermediate writes,
nested uses of the new rule and back edges. Removing the old proof
lost 6579000 Richards and 2976328 DeltaBlue expansions from non-entry
blocks. Two pairs regressed 14.6% and 18.8%. Reject that simplification.

Four checked pairs. Single 140.31 → 56.44 µs and pair 157.92 → 64.52
(0.402 and 0.408). Seven images 102872 → 100968 B, prepare 66.62 →
67.72 ms. Each helper lost 50003 machine calls. Inspect the same KBC
with jit-dump. Two entries remain per invocation including the wrapper.
All other dynamic edges agreed across 14 full AWFY and 15 micro controls.
Richards 1.000, DeltaBlue 0.985 and CD 1.010 (1+3). Both ramps still
reload fields and guard the signed differences and sum. Do not apply
the 1.30 ordinary-call allowance to either one.

The previous path entered twice on the new guarded store. Both exits
now write through a possible alias. An invalid index leaves 63 at the
exact callee PC, versus 64 on replay. Selected SDK and cancellation
tests, fixture format, diagnostic Clippy and local gates passed.
Net +31 production lines. Next establish an independent ordinary call
and recheck full warm HotSpot gaps.

### JV80 Recalibrate ordinary calls and warmed execution

Run `uv run python scripts/bench.py run awfy --full --engines jit,java-jit --runs 2 --warmups 30 --samples 11 --overflow-checks on`
at clean `b6147419d`. JV08 machine, release, Rust 1.100, source, JIT
and stdlib. Three warm KBC hits, four compiler workers. Alternate
fresh processes. Zulu 17.0.7+7 with `-Xss16m`, otherwise defaults.
Every checksum and full-native route passed. Median of two process
medians in ms, then geometric means. Keep both Java processes.
This intermediate comparison does not establish C2 compilation.

| Full input | JIT | Java | JIT/Java | Ratios by round |
|---|---:|---:|---:|---|
| sieve | 33.873 | 31.685 | 1.069 | 1.095, 1.044 |
| mandelbrot | 38.805 | 37.890 | 1.024 | 1.013, 1.035 |
| nbody | 27.712 | 15.080 | 1.838 | 1.842, 1.834 |
| queens | 23.100 | 11.302 | 2.044 | 2.075, 2.013 |
| permute | 30.286 | 17.276 | 1.753 | 1.752, 1.754 |
| list | 47.545 | 17.376 | 2.736 | 2.724, 2.748 |
| towers | 48.171 | 17.520 | 2.750 | 2.750, 2.749 |
| bounce | 30.458 | 11.214 | 2.716 | 2.635, 2.803 |
| storage | 179.138 | 25.116 | 7.132 | 9.616, 5.664 |
| json | 128.143 | 53.978 | 2.374 | 2.376, 2.372 |
| richards | 92.206 | 72.816 | 1.266 | 1.283, 1.250 |
| deltablue | 39.371 | 11.402 | 3.453 | 3.392, 3.516 |
| cd | 96.973 | 25.258 | 3.839 | 3.807, 3.871 |
| havlak | 178.300 | 27.533 | 6.476 | 6.848, 6.142 |
| Micro | 40.874 | 18.868 | 2.166 | |
| Macro | 95.739 | 31.531 | 3.036 | |
| All | 55.394 | 22.666 | 2.444 | |

The group limits remain open. Storage's Java medians of 18.67 and
31.56 ms warrant separate compilation and collector evidence.
[JV74](#jv74-attribute-samples-to-finalized-definitions) showed
significant work both inside and outside machine bodies. Compare
collector ownership and the cost of allocating under a pending chain
separately on Storage and Havlak.

**Controls.** Keep both folded calls and all their strongest
substitutions. Use a [new indexed update](../benchmarks/README.md#jit-isolation-controls)
to measure a distinct physical boundary. For example, slot 2 reads
the word just written, whereas slot 3 reads slot 7. The checked
Kagari and Java procedures share this order. Rust independently
derives the lag from the position. Handwritten CLIF tests an actual
call, a flat version and four scalar lags. It checks the eight final
slots and header on the first two. A separate branch alternative
tests divisibility of a nonnegative word by 3 using its modular
inverse. For unsigned 32-bit arithmetic a quotient at most
`u32::MAX / 3` multiplies back without wrapping, proving both directions.

Checked release, two JV45 rounds. The existing 15 rows with the old
branch alternatives give 1.148 on the new binaries. Adding the better
branch test gives 1.153 and the indexed call brings 16 rows to 1.238.
The inline alternative to that call would give 1.283. The full raw
suite retains the original 51 variants and all six configurations.
One fixed winner per series. Report times in µs. The ordinary raw
column uses the unmodified named kernel at its best level and loop
placement. The Java controls used one process as a cross-check only.

| Kernel | Java | Ordinary raw | Best raw | JIT | Paired ratio range |
|---|---:|---:|---:|---:|---|
| Branch | | 227.94 | 182.20 | 213.19 | 1.168–1.172 |
| Single | 27.66 | 72.90 | 28.95 | 55.42 | 1.913–1.916 |
| Pair | 84.30 | 94.76 | 32.39 | 63.33 | 1.954–1.957 |
| Window | 73.04 | 89.06 | 62.02 | 221.69 | 3.570–3.580 |
| Window vs inline | | | 34.93 | 221.69 | 6.335–6.360 |

The branch previously scored 1.092 on these same runs. Also open
are known interface 1.350 and packed i32 1.174. Other weighted rows
0.965–1.092. Unweighted dynamic interface 3.692 versus scalarized.
Keep the stronger comparison. No production or algorithm change.

Use the same timed KBC digests with a separate jit-dump worker.
Both field helpers have no physical call at words 15 and 28 and two
entries per input. Window word 28 transfers one root and three scalars.
Follow the wrapper and loop calls in the plan, optimized CLIF, VCode and
relocated bytes. Resolve the signed BL offset from the instruction
address in perf.map. Both raw physical forms call their respective
helpers in all six configurations. The other forms do not. The
indexed helper writes before reading. Both bounds misses lead to
cold effects. A separate JV67 probe counted 50004 direct entries
and one outer entry per warm invocation. Only the pre-loop array
constructor published a frame. The first unobserved invocation of
each workload entered 50005 times with zero direct edges. Keep
warmup and measurement counters separate.

All 49 prior KBC products per overflow policy were byte identical.
The new 50th returned 320410 under both, Lua, Java (default and
`-Xint`) and every raw control. The 21 selected driver checks,
fixture format and local gates passed. An initial zsh driver attempt
expanded its reserved options variable into invalid raw arguments.
Reran both policies with explicit arguments. No failed check remains.
Next attribute and bound page reuse under active call chains.

### JV81 Reserve from swept storage within the actor

**Why at sweep.** [Go 1.27.3](https://github.com/golang/go/blob/go1.27.3/src/runtime/mcentral.go#L112-L152)
uses partially occupied spans first. Its [concurrent sweeper](https://github.com/golang/go/blob/go1.27.3/src/runtime/mgcsweep.go#L780-L796)
can preserve a claimed span. [OpenJDK 17.0.7](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/shared/memAllocator.cpp#L246-L344)
separates fast allocation from refill. Kagari pauses one actor. Only
the collector owns its pages and the existing non-collecting leaf
must never retry a physical allocation or grow a directory. Reuse
already attached blocks under a [bounded rule](architecture/runtime.md#values-and-roots)
without changing reservations, GC thresholds or the seven-block pool.
A full page of 48-byte objects supplies another 82 slots. Until those
run out, a constructor under a pending chain can use the same fast
path as one taking a hole. True exhaustion still reaches the exact PC.

Three independent release screens against JV80 on the JV08 machine.
JV30 checked full inputs, fresh sequential workers, three alternating
pairs, one warmup, three samples. Entries are paired JIT time ratios.
The occupancy column is an independent count of attached raw bytes
in eight idle heaps, excluding directories and the shared pool.

| Condition for a formerly full page | Storage | Havlak | CD | DeltaBlue | JSON | Idle KiB |
|---|---:|---:|---:|---:|---:|---:|
| Return every empty page | 1 | 1 | 1 | 1 | 1 | 544 |
| Back with observed live slots in any class | 0.962 | 0.925 | 0.970 | 0.995 | 0.990 | 1056 |
| Back only with live slots in that class | 0.967 | 0.970 | 0.993 | 0.991 | 0.995 | 544 |
| Require one page of local demand, spend global live bytes | 0.971 | 0.944 | 0.990 | 0.983 | 0.995 | 544 |

Keep the last rule. It excludes an idle class while retaining enough
48-byte capacity for bursts across recursive calls. Storage 0.970–0.984
and Havlak 0.940–0.957. Each heap held 4096 × 16 B and 512 × 128 B.
Drop the latter, collect, add a competing ninth heap, then fill the
first eight with 256 × 256 B each. Attached pages 272, 136, 170 and
314 for both old and chosen rules. The first alternative reached 442.
Repeat the JV66 block census including exact limits, one byte short
and equality between live roots and occupied bits. No change in tiny,
sparse or alternating cases.

Separate JV67 probe on the second invocation. Count occupied slots
and marks per class around sweep. All before/after charges and total
occupied bytes agreed at every collection across these five cases.
The largest pre-sweep raw page counts also agreed. Storage retained
at most 42 vacant pages and Havlak 848 (3.31 MiB). Havlak's largest
post-sweep count rose from 2314 to 2745. A class change after a burst
can still increase physical memory until the next sweep or actor
destruction. These are page counts, not RSS or a guarantee of lower
allocation latency.

| Full input | Sweeps | Page misses | Published children | Direct entries |
|---|---:|---:|---:|---:|
| Storage | 1500 | 85000 → 63000 | 310001 → 232001 | 5463001 |
| Havlak | 51 | 27421 → 11611 | 275592 → 133507 | 9350662 |
| CD | 672 | 9556 → 7871 | 63899 → 54636 | 6529957 |

Havlak dfs word 6 went from 3422 to 1781 MakeStruct effects and
199412 to 98348 published children. The deepest chain there grew
from 82 to 320. Publication sometimes moves downstream. Keep the
JV67 sampling distinction between eliminated work and CPU time.

Repeat with both backends, one warmup and two samples across two
pairs including Bounce. VM ratios 0.991–1.004 by case. JIT Storage
0.985 and Havlak 0.919. CD 0.999, so do not count a CD gain.
The new owner test covers live holes, reuse without aliasing a peer,
exact stride charges and return after underuse. The 12 heap checks,
six actual-native SDK cases and three with cancellation passed. The
initial multi-filter Cargo invocation required a separator before
the test names. All selected tests ran after correcting the command.
Local gates passed. Production +14 effective lines, no new stored
state. Next separate JVM reporting from measurement and examine
the per-object trace and remaining machine call costs.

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

Twelve driver checks, both Java modes for Storage and Havlak,
calibrated Sieve, two full 30+11 default JVM rounds on Storage
and Havlak and the local gates passed. Next compare the collector's
edge walk on the same generated programs.

### JV83 Keep first discovery inside the edge walk

In [JV74](#jv74-attribute-samples-to-finalized-definitions) profiles,
edge scanning plus first discovery took 707 of 3668 Storage and 841
of 3540 Havlak self samples. The JV81 release worker still saved five
register pairs in a 112 B frame per projected object and called a
separate marker per pointer. As in [Go 1.24.4](https://github.com/golang/go/blob/go1.24.4/src/runtime/mgcmark.go#L1290-L1308)
keep scanning adjacent to discovery. Kagari uses a synchronous gray
stack. It has no parallel ownership transfer. Inline projection from
a popped pointer and the existing discovery check into their
respective loops. Preserve the one-word work item, traversal order,
weak callbacks, failure cleanup and the Native trace boundary.

JV30 release on M1 Max, checked full inputs against JV81, three
fresh alternating JIT pairs with one warmup and three samples.
Separate uninstrumented binaries from both probes and samples.

| Variant | Storage | Havlak | CD | DeltaBlue | arm64 worker text Δ B |
|---|---:|---:|---:|---:|---:|
| Inline projection | 0.991 | 0.966 | 0.989 | 0.982 | +2944 |
| Inline discovery | 0.989 | 0.972 | 0.964 | 1.005 | −2304 |
| Both | 0.976 | 0.968 | 0.973 | 0.971 | +2048 |
| Queue an edge slice or Native pointer | 0.993 | 1.060 | 0.998 | 1.000 | +128 |

Inspect `size -m`, `nm -n` and `xcrun llvm-objdump` on the same
workers. The combined version removes calls to GcPtr::visit_edges
and GcPtr::mark. One call into the edge visitor remains. Forcing
that closure inline too moved Storage to 1.012, CD to 0.975 and
Havlak to 0.986 relative to the combined worker. The collector grew
from 2156 to 2832 B. Reject that additional policy. The slice queue
avoided another header decode. On 16384 rooted parents sharing one
leaf, the allocation grew from 128 to 256 KiB at identical live
charge. Reject it on both time and memory.

Repeat both backends with one warmup and two samples over two
pairs. VM ratios 0.971–0.999 by case. JIT Storage 0.973,
Havlak 0.981 and CD 0.963. Bounce 1.046 warranted a separate check.

Five additional JIT pairs with two warmups and five samples
gave Bounce 0.998 (0.923–1.022), Storage 0.975 (0.969–0.995)
and Havlak 0.972 (0.970–1.012). The Bounce slowdown did not recur.
Keep the combined version. No generated script change.

Independent JV81 review rechecked the 2335 paired sweep snapshots.
A one-class test could not distinguish the candidate retention rules.
Strengthen it in place. Cover pooled acquisition in arbitrary order,
cross-class limits, an entirely idle class and eviction of a partially
used spare when enough live slots still exist. The 14 heap tests,
five actual-native SDK tests and local gates passed. Production +3
effective lines. Next isolate the branch and conditional recurrence
gaps in the expanded CLIF.

### JV84 Lower divisibility after range propagation

A recurrence can consume the quotient, the remainder or just its
zero test. Cranelift 0.137.1 [uses a constant division expansion](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/opts/arithmetic.isle#L130-L170).
A whole-function change still trades one kernel for another. On
the JV80 raw workers, arithmetic_unsigned_bounded took 31.5 µs with
none and 46.6 with speed, whereas branches_divisible_bounded took
189.9 and 184.6 (same header layout).

Reuse [LLVM 20.1.8's test](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/CodeGen/SelectionDAG/TargetLowering.cpp#L6252-L6270)
for the positive odd case. In a word of width w, an odd constant d
has a modular inverse p. If x is d times q without overflow, xp
reduces to q. Conversely every xp at most floor(MAX/d) multiplies
back to x without overflow. Newton iteration doubles the number
of correct bits from at least three. Keep the source-level zero
and signed division overflow exits. Only a single use of the exact
unsigned SSA result can become a product. For example, the true
remainder in `if r != 0 { return r }` is still observable. A signed
remainder needs independent nonnegative facts first. No new pass
or Runtime field. Leave even divisors to the existing rules.

JV38 on M1 Max, release, against JV83. Four checked pairs of the
original suite. Branch JIT 213.65 → 188.69 µs (0.884, 0.871–0.889),
roughly 1.036 versus JV80's 182.20 µs raw winner across runs.
Arithmetic 0.997, calls 1.006, Fibonacci 1.000, arrays 0.979,
maps 0.991. Total preparation 58.67 → 58.68 ms, 114164 → 114148 B.
Three wrapping pairs, branch 213.00 → 189.58. The projected comparison
survives. CLIF, VCode and AArch64 replace the middle divide and
multiply-subtract with a multiply and unsigned comparison. Two
executed divides per trip remain. Caller text 272 → 264 B.

An independent two-arm recurrence refinement removed both checked
sum guards. It gave 1.002 alone and 1.011 on top of the predicate.
Reject the extra analysis. Keep the alias and shared-use regression
at the fact owner. The single-use alias of a shared remainder is a
distinct risk. Replacing the original remainder would corrupt the
other arm. Omitting the result-identity guard in a temporary mutation
produced Imul instead of Urem. The restored focused test and local
gates passed. Check both predicate polarities near the last
unsigned multiples with independent Rust, interpreter and JIT results.
Nine range tests, three SDK tests and two with cancellation, fixture
format and local gates passed. Net +48 production lines. Next isolate
unrestricted callback results flowing back into ordinary loops.

### JV85 Isolate scalar loop recovery

In [the source forms](../benchmarks/suites/matched/source_forms.kgr)
the same recurrence runs directly, through a helper, through a concrete
generic or through a known interface. Each already takes one warm
entry. The helper still passed every result through a join with
the ordinary callback. An old closure can receive an arbitrary value
from the new implementation. The old modulo 251 cannot bound that
value. This forced checked multiplication, bias and sum on the next
trip. The interface also packed a live i32 as a bank word and immediately
narrowed it again.

[LLVM 20.1.8 loop unswitching](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Scalar/SimpleLoopUnswitch.cpp#L3272-L3288)
prices duplication to separate paths on invariant decisions. Our
admission is invariant, but arithmetic can fail on any iteration.
Keep those guards. [The call plan](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
selects a single scalar substitution with only scalar operations around
it and a fused or separate polled back edge. Cap copied instructions
and terminators per function at REGION_BUDGET. The plan borrows the
verified operations only during lowering. The runtime protocol and
image metadata stay unchanged.

```text
prefix -> guarded calculation -> suffix -> latch -> prefix or shared exit
              | first miss
              v
          original call -> suffix -> latch -> cold prefix or shared exit
              ^                                    |
              +------------------------------------+
```

Enter the single recovery call at its original PC, after the prefix.
Rebuild arguments and refresh roots through the usual protocol.
Later cold iterations return to this call after executing their own
prefix. Both paths use the ordinary checked latch and cancellation
polls. External entries keep their blocks. FunctionBuilder merges the
live values at exits. On the warm SSA graph JV64 now proves [0,250]
and the sum fits through the last update. AArch64 uses MADD, UDIV
and MSUB. The cold sum retains its own overflow exit. Keep a deferred
local with a matching carrier in SSA. Only actual bank words, stores
or a carrier change need conversion. This removes one SXTW per
interface iteration.

JV38 forms on JV08 hardware and toolchain, release checked, source,
stdlib and JIT. Serial fresh processes, setup and warmup separate.
Paired ratios use each run, times are medians in µs.

| Change vs JV84 | Helper | Exact interface | Generic |
|---|---:|---:|---:|
| Split only, 4 pairs | 0.853 | 0.890 | 1.001 |
| Carrier only, 4 | 1.002 | 0.941 | 1.000 |
| Both, 5 | 24.375 → 20.333 | 25.209 → 20.417 | 20.416 → 20.333 |
| Both wrapping, 4 | 0.999 | 0.906 | 1.001 |

The combined checked ratios were 0.834 and 0.810. Direct and field
both took 20.333. Compare to JV80's 18.578 in a new paired calibration
before claiming the narrow interface margin. Aggregate preparation
23.82 → 23.78 ms, code 47808 → 47872 bytes. The original calls
control took 6.46 → 6.42 µs. Its separate emitted callee grew by
48 bytes, preparation 652 → 683 µs. Only the main expansion runs
warm. Three paired full AWFY rounds (2 warm, 4 measured, checked,
warm KBC) on the combined prototype gave 1.003 overall. Bounce
1.024 and JSON 1.007 repeated at 0.986 and 0.997 on the final
organization (5 pairs of 2+5). No consistent algorithm gain.

Reject a preheader hoist on top of the split (1.015 helper and
1.034 interface). Also reject copying field accesses and multi-block
prefixes around expanded Direct calls. Single update 0.960 but
paired update 1.061 and +560 code bytes across the five controls.
Keep field and array dependencies as a separate problem.

The retained loop fixture first needed its PartialOrd import.
On reload the old loop adds one billion and then two billion.
Reusing the first argument would leave the second sum in range.
Assert four native entries and the old caller's second-add overflow
PC. The new closure runs once. Inspecting
the dump confirmed the first increment precedes admission, one
callback, a checked cold sum and a separate back edge. The SDK
calls control expected two warm entries even on unmodified JV84.
Its main expands run and mix. Require exactly one, or two when
cancellation keeps the polled loop physical. Cold still takes 130.
Eleven focused SDK cases and five with cancellation, fixture
format and local gates passed after the import review. Net +155
production lines. Full tests and other targets remain CI scope.

### JV86 Check page indexing and gray work items

[OpenJDK 17.0.7 MarkBitMap](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/shared/markBitMap.hpp#L28-L62)
indexes by minimum alignment. A Kagari page has exactly 256 aligned
positions and four bitmap words. Use a constant class mask for complete
slot starts in the header's padding. This removed the dynamic stride
from marking and allocation. On arm64 Class::take_slot fell from
376 to 296 bytes. It also spread larger slots across more bitmap words.
A second variant shifted by the largest power of two dividing each
stride. Separately, try retaining a direct prefix of one to eight
references in the gray item's four alignment bits. Restore the
original base with map_addr before reading, leaving other shapes on
the ordinary visit path. This kept JV83's one-word stack.

Checked JV30 release pairs on the JV08 machine against JV85,
source, stdlib, JIT and cached full inputs. Fresh serial workers.
First row 4 pairs of 2+4, remaining rows 3 pairs of 1+3.

| Candidate / baseline | Storage | Havlak | CD | DeltaBlue |
|---|---:|---:|---:|---:|
| Fixed alignment | 1.028 | 0.994 | 1.018 | 0.992 |
| Class shift | 1.022 | 1.004 | 1.023 | 1.012 |
| Gray prefix | 0.995 | 1.040 | 1.017 | 1.002 |

A separate fixed-alignment JV81 census matched the full sequence
of charges, occupancy, marks, empty pages, active class sizes and
entry totals across these inputs and JSON. 7041 collections including
warmup. Reject all three. Neither fewer instructions nor saving a
header decode alone justified changing the heap contract. Keep dense
slot ordinals, raw pointers and no additional metadata.

### JV87 Preserve the receiver bank of Native results

While checking the provenance of interface boxes, a stripped SDK
product passed verification, installation and linking, then panicked
at a supposedly unreachable reference decode in vm/native.rs. A
provider returned true for a declared interface implemented by bool.
The exported value belongs in a root slot. The actual Rust return
belongs in the scalar bank. [Link the concrete carrier](architecture/runtime/calls.md#native-call-prepared-slots-and-mutable-services)
and application once. Check the scalar bits before ordinary boxing.
Keep the temporary root for a reference, the existing admission point
and cancellation priority. No new Native fast path.

The stripped fixture now returns 42 via two observed VM frames or
two JIT frames. The 16 B budget succeeds and 15 B fails at allocation.
Keep missing-implementation, wrong binding, missing table, reference,
reflection, reentry and reload checks. The affected SDK cases, five
Runtime tests, two cancellation cases, fixture formatting and local
gates passed. Net +33 production lines. No performance claim.

### JV88 Read a proved interface receiver

[JV15](#jv15-common-interface-actions) already selected the same
getter for all three suppliers in [the rotation](../benchmarks/suites/matched/micro_ops/dynamic.kgr).
JV85 still tested the box pointer, header and payload pointer on each
trip. [Verification](../crates/kagari-bytecode/src/verify/structure/interfaces.rs)
fixes the initialized view. [Catalog checks](../crates/kagari-bytecode/src/catalog/interfaces.rs)
bind the concrete receiver to parameter zero. At a unique constructor
or a complete set of agreeing plans, this fixes the bank. Only a getter
using parameter zero as a concrete Struct needs that field layout.
Read one word from the actual live box like a closure capture. Preserve
zero scalar bits, field alias forwarding and the JV15 admission boundary.
Stale callers, missing targets and disagreement use ordinary selection.
No pointer crosses a safepoint. See [runtime ownership](architecture/runtime.md).

JV38 on the JV08 machine, serial checked release workers with source,
stdlib and JIT, identical warm KBC, four alternating pairs vs JV87.
The full-native loop still had two entries, two dependent reads and
four root stores on its taken edge. Removed 20 arm64 instructions
per trip. Time 88.02 → 40.15 µs (paired 0.453–0.456). Closure
controls 0.994–1.001. Across four inputs 10384 → 10064 code bytes,
7.27 → 7.17 ms preparation. Wrapping three pairs 74.92 → 34.17.
The independent pre-JV87 checked screen gave 86.42 → 39.38 over
five pairs. A known receiver ignoring self stayed at 20.375.
JV80's scalarized rotation at 23.35 µs still motivates separating
root writes from payload loads and checked addition.

The same box now faces a reread through an alias. Mutation changes
the difference from 0 to 24 only for the selected object. Changing its
method on reload restores 0. Keep old-closure and exact shallow-PC
checks. Nine SDK cases include stripped Native and Host consumers.
Three with cancellation, fixture formatting and local gates passed
after correcting declaration formatting. Net −42 production lines.

### JV89 Materialize loop copies at observation

In the rotating getter, root pointers already traveled through SSA.
The latch also stored the three locals and one temporary every trip.
[HotSpot 17.0.7](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/buildOopMap.cpp#L233-L254)
assigns responsibility for oop locations at safepoints. Our collector
has no register maps. Keep the same physical bank at each possible
observation, including an ancestor of a failing machine call.
The [plan](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
marks cached locals copied in polled latch blocks. Do this only
without execution cancellation. Keep writes eager before the minimum
target of any edge to an equal or lower block ID. An edge from the
later part to this prefix would lower that minimum. Use zero for
switches. This also works with non-topological IDs. No per-activation
dirty state. See [handoff](architecture/runtime/calls.md#same-image-machine-calls).

JV38 checked release on the JV08 machine, source, stdlib and JIT,
warm KBC, four fresh alternating pairs per screen vs JV88. Delaying
every local copy gave 0.853 on the rotation and 0.877 on reference
arrays but 1.213 on the two-object update. A single copy at a forward
join also changed branch placement. No evidence that fewer stores
alone account for the regression. Restrict to loop carriers and the
update returns to 1.000. Keep the forward prefix eager to remove
repeated pre-loop publication. Added native text across seven inputs
falls from 1520 B to 1224 B to 232 B.

Add a Host-registered array control for the final pairs. Rotation
39.23 → 33.54 µs, array 31.29 → 27.90, Host array 31.29 → 27.98.
Paired ratios 0.855, 0.891, 0.894. Two-object update 1.015 and
closures 0.999–1.001. Code 39336 → 39588 bytes and preparation
33.87 → 34.75 ms. Three wrapping pairs gave 0.940 on rotation,
0.815 on array and 1.000 on the two-object update. Three JV30 full
JIT pairs (warm KBC, 1+3) gave 0.981–1.003 for six workloads and
1.025 for Havlak (0.919–1.150). Four repeats at 2+5 gave 0.991
on Havlak and DeltaBlue. No clear full algorithm change.

Omit each publication separately in a temporary build. A grandchild
trap exposes an empty ancestor slot, a callback sees an empty slot
in its old bank, or a return leaves the new bank empty. All three
mutants failed. The normal and cancellation builds each passed six
backend cases, with nine and three SDK cases respectively. Local
gates passed. Net +62 production lines. Next compare control flow
and ordered memory dependencies in the remaining field updates.

### JV90 Reuse the order established by a conditional

For `if x < y { x - y } else { (x - y) / 2 }`, both differences
can overflow. LLVM 20.1.8 uses [correlated value propagation](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Scalar/CorrelatedValuePropagation.cpp#L581-L602)
for a proven no-wrap result. Keep our earlier range proof first.
When it fails, a sole incoming signed comparison of the same SSA
values can still decide what sign the exact difference must have.
For w-bit arguments the difference lies strictly between −2^w and
2^w. With x ≥ y its low word is negative exactly on overflow. With
x < y its low word is nonnegative exactly on underflow. Non-strict
x ≤ y cannot use the second test because zero succeeds.

Reuse the [edge scan](../crates/kagari-codegen-cranelift/src/jit/compact/lower/ranges.rs).
Normalize comparison direction and operands. A join or a branch
with two edges to one block supplies no order. Keep both successors
and arguments including the original PC. No check crosses an effect.
On ARM64 the ordered differences now use SUB and a sign-bit branch
instead of SUBS, CSET, TST and a branch.

JV38, JV08 machine, Rust 1.100, release source + stdlib + JIT,
checked, primed identical KBC, serial, four alternating pairs against
JV89. Use `--only delta_call,delta_pair,delta_window,struct_field_rw`.
Single and paired updates took 55.42 → 47.63 and 63.33 → 53.67 µs.
Aggregate preparation 21.33 → 21.47 ms, text 23176 → 22976 bytes.
Reject two alternatives. [Factoring a common operation](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/InstCombine/InstCombineSelect.cpp#L251-L296)
after selecting its arguments left a longer dependence chain and
cost 1.194 / 1.188 times JV89. Sharing the final stores between
return paths gave 1.000 / 1.001 alone and 1.002 / 1.020 on top of
the order proof. No general gain from smaller text here.

Ten range cases passed. Check the reversed comparison, the known
negative arm and the arm including equality, with distinct outgoing
values. Both emitted arms of the SDK example now test the sign bit.
VM and native agree on zero, the endpoints and the two distinct trap
locations for MIN − 1 and MAX − (−1), also with cancellation. The
initial fixture parsed an adjacent parenthesized expression as a
call. An explicit else resolved it. Local gates passed on the
combined tree with ordered element forwarding. Neither change
affects the interpreter or the product.

### JV91 Read through uncommitted element writes

[JV79](#jv79-delay-dominating-stores-until-success) kept the
addresses and the stored bits but refused any array read after a
write. Extend that same dependence rule. As in [LLVM 20.1 MemorySSA](https://releases.llvm.org/20.1.0/docs/MemorySSA.html#the-walker),
separate potential clobbers from actual overlap. Here only the finite
ordered prefix is live. A read after k writes consumes k more units of
the existing expansion budget, even across divergent returns. No new
IR, ownership, executable evidence or runtime field. The [layout
and alias proof](architecture/runtime/calls.md#same-image-machine-calls)
uses a fixed stride for each live allocation. All guards survive.
For `a[i] = x` followed by `b[j]`, compare full addresses after
bounds checks. Forward x when they match, even through an alias.
Test vacancy or extend the raw bits afterwards. A late miss replays
the original call once, before any physical store.

JV90 setup with `array_i32_rw,array_ref_rw` added. Isolate forwarding
against JV89 in four pairs. Window 221.31 → 86.92 µs, others within
1% by paired median. Add JV90 in four more pairs, 86.81 → 75.31 µs.
Five independent pairs of both changes vs JV89 gave 220.75 → 75.38
(0.341, range 0.339–0.363), single 0.860, pair 0.846, other three
0.999–1.000. Aggregate preparation 34.60 → 34.82 ms and native
text 37884 → 37284 B. In four wrapping pairs window 0.376, others
0.987–1.001. Four JV30 JIT pairs with 1+3 full samples each, in
order Queens, Bounce, Storage, JSON, Richards, DeltaBlue, CD and
Havlak gave 0.998, 1.003, 1.006, 0.990, 1.000, 1.001, 1.003,
0.997. Storage ranged 1.004–1.018, Havlak 0.935–1.152. No claim
of broad acceleration. Keep watching allocation-heavy cases.

Separate jit-dump on the same checked KBC. Window at word 28 now
compares offsets from a common base, selects the matching element,
then commits on each successful exit. ARM64 CSEL, sign-bit tests and
a store on each path. Only an initial allocation and a cold miss call
out. Two warm entries, one direct, down from 50005 and 50004.
The [driver](../benchmarks/tools/jit_reference.py) already charges
this against all inline alternatives at 1.10. JV80's 34.93 µs
scalarized reference suggests about 2.16 times, pending a fresh
series. Both ordinary sites folded. Restore a separate measured
physical call before reporting the combined reference mean.

Initial integration missed a type import, the core-only fixture
needed PartialOrd, and the observed reference leaf entry count
changed from two to one. Corrected all three. The formatting and
cancellable routes still take two. Exercise equal addresses, distinct
arrays and indices, signed bytes, a newly filled reference slot and
late vacancy and full-width index errors with exact state and PC.
The selected 14 normal and eight cancellation SDK cases passed,
including source-free wrapping in the normal set. Fixture format
and local gates passed for JV90–91. Exhaustive testing stays in CI. Net +31 production lines across both changes.

### JV92 Restore an ordinary machine edge

Both remaining ramp helpers folded in JV91. They retain all controls
and are now charged as removable. A module boundary cannot guarantee
a private machine call under future substitution. Do not interfere
with inlining. Use an independent [tile decoder](../benchmarks/suites/matched/micro_ops/palette.kgr)
whose complete decision currently exceeds the caller budget. Every
one of 256 keys is live. In 50003 pixels each complete tile adds
32644 from the low bytes and the last 83 add 6298. Add the unchanged
high parts for 1250128678. Compare the grouped cases with the separate
row-major oracle and byte tables at every key. Keep call and flat,
switch and immutable array, checked and separately bounded raw
controls. The sum of i + 80 through 60000 inputs fits i32. JVM and
Lua use the table directly. No credit for switching to a slower raw
control or for labelling the whole gap as call overhead.

JV45 on the JV08 host. Rust 1.100, serial release source, stdlib and
JIT, checked. Precompile then run two fresh processes per worker in
opposite orders with all six CLIF configurations. Use the fastest
fixed reference per row, median of process ratios. Compare original
16 weighted rows separately. Both series retain
two entries per ramp input and 50005 per decoder input. With a
separate jit-dump worker and the same timed KBC, the first three
sites at words 15, 28 and 28 have no machine target. At decoder word
9 the actual caller's loop in block 8 invokes the one-argument core.
Relocated ARM64 BL offsets, VCode, CLIF and projection agree. The
wrapper and loop account for 50004 direct entries. The raw called
versions keep a physical edge to the corresponding lookup under
every configuration. Flat versions have none.

| Checked kernel | JIT µs | Best raw µs | Ratio | Range |
|---|---:|---:|---:|---:|
| Generic | 20.604 | 18.573 | 1.109 | 1.094–1.125 |
| Known receiver | 20.666 | 18.573 | 1.113 | 1.094–1.131 |
| Packed array | 25.791 | 21.914 | 1.177 | 1.173–1.181 |
| Single update | 47.645 | 28.937 | 1.647 | 1.644–1.649 |
| Paired update | 53.584 | 32.397 | 1.654 | 1.653–1.655 |
| Indexed update | 75.312 | 34.929 | 2.156 | 2.154–2.159 |
| Decoder | 154.979 | 46.528 | 3.331 | 3.331–3.331 |

Other weighted ratios 0.882–1.076. The unweighted rotating receiver
gave 33.438 / 23.341 = 1.433. Original set 1.148, all 17 together
1.222. Both open. Decoder flat raw 28.833. Fastest called switch
122.874. Within speed with latch, bounded called / flat 46.528 /
29.142 for indexed data vs 122.925 / 91.814 for control flow. The
lookup accounts for more than the call in those paired raw forms.
One Java 17.0.7 process per form for context. Table 25.124 µs
(6756.28 under -Xint). The source-shaped tableswitch took 184.397
µs. An independent PrintInlining run kept the 1122-byte method out
of the level-four caller. Keep the stronger table comparison.

Both overflow policies retain all 50 previous KBC digests. New
VM, JIT, Lua, Java and all raw checks agreed. The first emit
attempt needed the output directory created first. Fourteen selected
driver tests, fixture format and local gates passed. No compiler
change. Next isolate constant data representation and the obligations
of an ordinary non-suspending caller independently.

### JV93 Test the first deficient resource

JV92's call path materialized a guard word even after masking a
loop-invariant balance. Rust 1.100 [memchr](https://github.com/rust-lang/rust/blob/1.100.0/library/core/src/slice/memchr.rs#L11-L18)
uses a wrapped subtraction to detect any zero byte. Here both
operands are bounded and demand varies per lane. Use the
[lowest deficient lane](architecture/runtime/calls.md#same-image-machine-calls)
as a witness. For example [1,0,2,1] minus [1,1,1,1] leaves a zero
high lane but the machine-frame lane is 65535. A higher borrow
cannot erase its bit. Reject the whole difference. Inline and
expanded calls need positive depth. Machine calls require both
depth and stack. The tree's longest covered path already proved
each lane fits and its input guard rejects other ranks. Disabled
capacity still refuses each of these paths. [Native product
fingerprinting](spec/aot.md#bundle-and-trust-contract) invalidates
the old representation without an identifier change. KBC unchanged.

Screen with the same provisional lookup in both workers on the
JV92 host. Three JV30 pairs, full checked JIT 1+3. Queens 0.969,
Permute 0.935, List 0.973, Towers 0.963, Storage 0.999, JSON 0.972,
Richards 1.009, DeltaBlue 0.991, CD 0.999, Havlak 0.991. Separately
refund outgoing space from the checked balance instead of subtracting
the displacement. Three pairs 0.985–1.001 for Permute, List, Towers,
Richards, DeltaBlue and CD. Decoder ratio 0.963 for each change in
isolation but 0.986 together. Keep the simpler independent charge.

Remove the lookup on both sides. Four alternating JV30 pairs, 2+5,
full checked JIT, same machine, warm KBC, serial. Ratios in the same
order through DeltaBlue 0.976, 0.911, 0.971, 0.967, 0.994, 1.002,
1.006, 0.988. Richards was consistently slower by 0.5–0.8%.
Four JV38 pairs with `array_i32_rw,array_ref_rw,call_multi_arg_ref,
closure_captured_cell,delta_call,delta_pair,delta_window,interface_poly,
palette_call,switch_call`. Rotating receivers 33.42 → 31.50 µs,
window 75.44 → 73.46, paired field 53.65 → 55.67 (1.035–1.099),
others 0.999–1.002. The pair still takes two entries. Masking stays
outside the loop. CBNZ replaces CMP and a branch. One fewer saved
register, 692 → 672 B, loop at +0xbc instead of +0xc4. Neither
placement nor store/load dependence has been isolated as the cause.
Keep this regression visible. Ten-image preparation 37.13 → 37.15 ms,
text 45088 → 44496 B. Three wrapping pairs on five controls gave
0.996–1.000. The wider gains and smaller implementation justify the
change. Next isolate mutable field dependencies through aliases.

Check the packed result against independent subtraction for 65536
pairs using 0, 1, 32766 and 32767 in each lane. Extend the actual
machine test with one shortfall in each lane and enough spare space
to absorb its borrow where possible. Three backend cases each
including cancellation, eight normal and five cancellation SDK cases,
recursive admission, cleanup, retained calls and local gates passed.
Net −2 production lines. Windows execution remains CI scope.

### JV94 Preserve fixed extents across private calls

In JV93 the array still had its proven length in the caller. The
expanded body loaded the same length at +4 to check `slot = i & 7`
and `slot ^ 4`. Each private call already binds explicit actuals,
after captures, in its own numbering space. Use that boundary for
the [same extent fact](spec/jit.md) in both directions. The callee
may reassign a parameter even when the caller's local has a single
writer. Give each bound parameter a distinct SSA count and update it
at its root write. The verifier requires exact local and argument
types. Outgoing slots never overlap parameters. No inference through
copied aliases, additional runtime state or new bytecode evidence.

LLVM 20.1.8 [KnownBits](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Support/KnownBits.cpp#L1019-L1032)
preserves zeros common to both operands of OR and XOR. Our interval
analysis can preserve the common leading zeros without a
second domain. If both inputs are nonnegative and below 2^k, so is
their result. Use the smallest such power in unsigned arithmetic
even at the signed maximum. The bound for 127 OR 128 must admit 255.

JV38 M1 Max release, Rust 1.100, source + stdlib + JIT, primed KBC,
serial workers, four alternating checked pairs. With JV93 the isolated
length transfer gives 73.77 → 67.98 µs on `delta_window`. The bit
fact alone gives 73.48 → 73.50. Adding it after length transfer erases
the second check and 8 bytes with no resolved timing gain (0.999).
One shared binding mechanism gives 73.48 → 67.85 (0.908–0.925).
The length load and both unsigned compares disappear, caller 588 →
564 B, still two entries. For `array_i32_rw,array_ref_rw,array_ref_rw_host,
delta_pair,delta_window,interface_poly,switch_call` the six other
medians are 1.000–1.002. Total preparation 32.43 → 32.30 ms, text
36368 → 36344 B. A separate array, Buffer and Vec sequence run
repeats 0.923 with controls at 0.998–1.005. Four wrapping pairs
show no gain on the window. The checked gap to JV92's 34.93 µs hand
control remains large. JV30 checked full 1+3, three pairs, Sieve,
NBody, Bounce, Storage, JSON, DeltaBlue, CD and Havlak at 0.999,
0.989, 0.981, 0.988, 0.999, 1.011, 0.999 and 0.997 respectively.
DeltaBlue spans 0.900–1.051. No algorithm-wide gain claimed.

Rejected independently on JV93 a loop-carried scalar field refreshed
after transfers. Removing the payload load added an alias comparison
and selection while preserving the stores. Single 47.85 → 47.79 µs,
pair 55.67 → 58.77 (1.055–1.057), text 41792 → 41828 B. Revisit
field lifetime together with observable stores.

Ten backend range tests, bytecode single-writer test, nine SDK cases,
the cancellation rebind case, fixture format and local gates passed.
A verified Compact move replaces a store, rebinding only the child's
two-element parameter to an array of three. Rebuild update evidence
before admission. Omitting that step failed verification in the first
test draft. Suppressing the count refresh made the native route take
two entries instead of one, even though replay returned the right value.
A first sequence command used non-member case names and was rerun
with the sequence suite. Broader and cross-target coverage stays in CI.

### JV95 Use the same commit boundary for terminal constructors

A [Vec](../library/std/std/collections/sequence/vec.kgr) step already
expanded, but creating the iterator still entered two native bodies.
Share JV34's [return proof](spec/jit.md) with JV07's
[non-collecting reservation](#jv07-fixed-allocations). No earlier
commit can precede it. The suffix proof excludes allocation, the
pending-write check excludes stale reads, and a selected partial
path requires writes at return. All enclosing expanded calls return
immediately. A reserved slot is charged and completely initialized
before the result crosses those returns. The existing callback
still owns misses and panics. Active image, Host, observation,
cancellation, storage, capacity and fallback PCs are unchanged.
No new ABI, budget or allocator. Net one effective production line.

JV38 release on the JV08 M1 Max, Rust 1.100, source + stdlib + JIT,
default build parallelism, serial checked workers, identical primed
KBC against JV94. Four pairs and five more with `vec_iter,vec_each,
vec_index,vec_push_pop,buffer_read,array_push_pop,delta_window`.
Iterator 0.942 and 0.941 (repeat 168.54 → 158.58 µs), for_each
0.922 and 0.930 (211.75 → 196.63). Window 1.022 then 1.000, identical
machine code. Other repeats 0.998–1.002. Summed text 394216 → 389896 B,
preparation 215.97 → 217.36 ms in the repeat. Across eleven timed
invocations the iterator entered 137555 → 1168 bodies, for_each
206305 → 69920. Diagnostic repeated execution of the same iterator
changes direct entries 12504 → 3, Runtime entries 1 → 103 and
published frames 104 → 2. For 49 page and two pressure misses the
two wrappers and final constructor retry the same reservation three
times before ordinary allocation. These counts are distinct from
the uninstrumented timings.

JV30 full checked JIT, three pairs 1+3. CD 0.987, DeltaBlue 0.989,
Bounce 1.021, NBody, List, Towers, Storage, JSON, Havlak 0.993–1.000.
Five more 2+5 pairs on CD 0.985 (0.981–0.987), DeltaBlue 0.986
(0.976–1.044), Bounce 1.009 (0.959–1.033). Bounce shrinks its outer
body by 88 B and removes just 1500 of 2148001 direct entries at
unchanged 1893 publications. Treat the possible small regression as
unresolved. CD trades 420383 direct entries for 854 more Runtime
entries. Havlak, List and Towers have byte-identical code. In the
JV74 diagnostic protocol Havlak still publishes 98348 of its 133507
frames at 1781 dfs MakeStruct callbacks (PC 6). Locate actual CPU
cost before choosing the next allocation change. Separate jit-dump
workers require exactly zero warmups and one sample. Initial warm
arguments were rejected and corrected. Do not use their cold counts
as warmed evidence.

Eleven SDK cases and six cancellable cases passed, including Host,
pending roots, retained code, guarded writes and closure dispatch.
With 47 bytes, one held 16-byte array prevents a 32-byte constructor
twice at its original PC. The prior increment commits once each time.
Removing the terminal condition causes the positive test to take one
entry instead of two by admitting a continuation with fallible division.
Restored and reran, fixture format and local gates passed. Independent
review found no blocking issue here or in JV94. A JV94 limitation is
that verification currently marks only arrays indexed in the constructor's
own body. Check calls that use the receiver solely through a parameter.

### JV96 Commit page occupancy a word at a time

JV95 execution-thread profiles on the JV08 host. Repeat the
[JV74](#jv74-attribute-samples-to-finalized-definitions) full checked
release diagnostic with three warmups, macOS sample 5 s at 1 ms,
subtract immediate children and count inclusive sites once per stack.
These are wall-clock samples. Neither counts nor leaves establish a
speedup. Optimized inlining limits attribution.

| Input | Thread | Generated self | Publish self / inclusive | Mark closure self | Slot self |
|---|---:|---:|---:|---:|---:|
| Havlak | 3485 | 1527 | 45 / 76 | 670 | 203 |
| Storage | 3671 | 2160 | 74 / 105 | 613 | 116 |
| CD | 3667 | 2323 | 37 / 54 | 450 | 211 |
| DeltaBlue | 3653 | 1597 | 37 / 61 | 384 | 118 |
| Bounce | 3657 | 3523 | 3 / 3 | 0 | 29 |

List has 3665 / 3693 generated samples. Two tests of the low bit at
offsets 140 and 152 in wire 12 account for 1789. The spill precedes
the loop. Towers has 3730 / 3736 generated, 2267 in wire 12, 1462
in wire 10. Four stores of the child root base before BL account for
541 in wire 12. Revisit loop layout and ingress separately. In Havlak
the JV95 dfs frame count does not make publication the primary cost.

Go 1.27.3 [nextFreeFast](https://github.com/golang/go/blob/go1.27.3/src/runtime/malloc.go)
and [refillAllocCache](https://github.com/golang/go/blob/go1.27.3/src/runtime/mbitmap.go)
consume a local free bitmap. Our [single paused actor](architecture/runtime.md#values-and-roots)
already owns an exact free word. Let V be the mask of real slots.
Start with F = V & ~occupied. Each successful allocation clears
one free bit. Write V & ~F once per exhausted word and before every
reader or cursor change, including rollback. Publication is idempotent
on failed marking. No new field, JIT cursor, page layout or pressure
change. Padding stays clear.

JV30 paired checked full release against JV95, Rust 1.100 on the same
M1 Max, source + stdlib + JIT, default build parallelism and sequential
workers using cached KBC. Four 1+3 pairs combining delayed writes with
class-sourced strides give Storage / CD / Havlak 0.992 / 0.984 / 0.988
but Bounce 1.020. Three pairs with strides alone 1.011 / 0.999 / 0.997,
Bounce 0.997. Keep the header stride. Merging each word into old
occupancy gives 0.978 / 0.985 / 0.990, Bounce 1.009. A short 2 × 1+2
VM and JIT repeat had mixed results with VM 0.992–1.006.

Direct complementary assignment, four 2+5 pairs. Storage 174.11 →
168.02 ms (0.958–0.984), CD 89.82 → 89.28 (0.972–0.998), Havlak
160.82 → 157.98 (0.963–0.989), DeltaBlue 1.001, Bounce 0.982.
Storage / CD / Havlak / Bounce short 2 × 1+2 pair controls. VM
1.009 / 1.001 / 0.994 / 1.005, JIT 0.976 / 0.981 / 0.944 / 1.023.
A separate three-pair 1+3 VM repeat gave Storage 0.984 and Bounce 1.000.
AArch64 take_slot retains the stride load but no longer loads, ORs
and writes back occupancy for each claim. Keep Bounce variability visible.

Repeat JV81's diagnostic over Storage, Havlak, CD, DeltaBlue, Bounce
and JSON including the oracle and both active invocations. Normalize
only the class directory address. Both merge and replacement match
JV95 on all 7138 before/after sweep pairs, per-stride pages, live
and marked entries, charges, reserve misses, helpers, entries and
publications. Latest probe needed the new valid-bit accessor after
a diagnostic build error. Thirteen targeted heap cases passed,
including mark failure, weak callback panic, finalization, page-pool
reuse and protected strings. Skipping the rollback handoff failed
the added same-class peer case with either a fresh page or a switch
to another one. Restored and reran. Local gates passed. Other
platforms and the broader semantic regression set remain with CI.

### JV97 Line up forward continuations inside loops

In the JV95 [List](../benchmarks/suites/awfy/micro/list.kgr) sample,
3641 of 3693 execution-thread samples landed in the recursive method.
1789 landed on the two tag branches. Both encounters usually find
another node. The first branch jumped past one exit, the second to
the far end of the function for two loads and a jump back. These
samples locate work. They cannot identify a misprediction or a stall.

Cranelift 0.137.1 [orders the DFS](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/dominator_tree.rs#L64-L72)
with the first successor visited first. [Machine lowering](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/machinst/blockorder.rs#L197-L211)
walks reverse postorder, often placing the second arm next. Use its
[natural loops](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/loop_analysis.rs#L119-L153)
to prefer a forward continuation to an ordinary exit. Leave cold
targets and edges to a dominator alone. In the existing selective
graph pipeline, [order](../crates/kagari-codegen-cranelift/src/jit/compact/lower/ranges.rs)
before [e-graph optimization](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/context.rs#L361-L395).
Complement an integer comparison at the branch and exchange both
complete calls to the successor blocks. Keep the original SSA value
for other consumers. Rebuild control flow on change. Cranelift
retains control over scheduling, edge copies and actual fallthrough.

A later guard can still test the same tag for field access. The
e-graph can express one predicate as the word itself and the other
as equality to zero. Remember both by the word, exchanging a local
copy of the outcomes for equality. A single-entry arm must dominate
the repeated use, as before. A join, including one reached again on
a later iteration, acquires no new fact. Neither change lifts the
node read, poll or failure path above its guard.

Three rejected placements on the JV08 machine. Changing the order
only after simplification helped List by 31.6% but regressed NBody
4.95% across four pairs. The latter gained stack traffic in the
outer loop. Removing unused comparisons at that point still cost
4.6% in three pairs. Ordering before simplification alone recovered
NBody, but emitted four tag branches per List iteration and cost
11.6% relative to late ordering. Keeping the word fact reduces that
loop to two tag branches, two loads and the back edge on M1 Max.

JV96 to this change. Rust 1.100, default Cargo release parallelism,
source, stdlib, JIT, serial, cached checked KBC. Four alternated
pairs of full AWFY with one warmup and four samples in each process.
All eight full native. No change in the 8511002 observed List entries
or the KBC. The recursive method shrank from 2096 to 2024 B.

| Work | Before ms | After ms | Median paired ratio |
|---|---:|---:|---:|
| List | 46.263 | 31.523 | 0.680 |
| NBody | 27.480 | 27.093 | 0.986 |
| Richards | 91.399 | 90.717 | 0.993 |
| Sieve | 33.896 | 33.806 | 0.996 |
| CD | 89.340 | 89.253 | 1.000 |
| Havlak | 158.672 | 158.331 | 0.999 |
| DeltaBlue | 36.795 | 37.161 | 1.010 |
| Bounce | 32.353 | 33.640 | 1.040 |

List ratios 0.671–0.682. Bounce had identical final output bytes
for all 20 functions and identical CLIF. In a second six-pair run
with binary roles reversed, two warmups and five samples, Bounce
was within 0.1% and DeltaBlue within 0.4%. No consistent regression
for those two. Four pairs on both array reads and writes, paired
and indexed updates, rotating interface, switch call and two
iterator forms. Checked paired medians 0.980–1.006, total of
median image preparations 97.90 → 98.54 ms and 158468 → 158444
machine bytes. Wrapping indexed update 83.21 → 67.77 µs, while
checked was unchanged. Keep primary comparisons checked.
The wrapping switch call rose 1.7% on that screen. With roles
reversed over six pairs the direct and extracted switch medians
were both within 0.3%, with the indexed improvement reproduced.

Ten backend, eight SDK and four cancellation cases passed. These
cover changing branch arguments, typed and source-free switches,
integer policies, fault order, root restoration and checked effects.
Omitting the polarity swap in a temporary negative control sent the
nonzero path to the exit instead of the join and failed the strengthened
test. Restored and reran. Local checks passed. No new imports, public
API, artifact format or interpreter change. Broader platform and
integration tests remain with CI.

### JV98 Test the original operand for a fixed step

**Recalibration at `ff7023c1b`.** JV08 machine, clean, Rust 1.100
workspace release, default parallelism, source, stdlib, JIT, checked.
Zulu HotSpot 17.0.7+7 with `-Xss16m` and otherwise default compilation.
JV82 driver. Two fresh alternating process rounds, 30 warmups and 11
samples each, full inputs. Use the median of process medians in ms,
then geometric means of rows. All 28 Kagari probes full native and
all checksums passed. Java defaults do not establish individual C2
decisions. Setup 8.66 s including 6.66 s Cargo, 1.55 s KBC with
four producers and 8/14 cache hits. Serial workers 157.87 s.

```sh
uv run python scripts/bench.py run awfy --full --engines jit,java-jit --runs 2 --warmups 30 --samples 11 --overflow-checks on
```

| Case | JIT | HotSpot | Ratio | By round |
|---|---:|---:|---:|---|
| Sieve | 35.713 | 32.103 | 1.112 | 1.111, 1.114 |
| Mandelbrot | 39.990 | 40.055 | 0.998 | 0.980, 1.017 |
| NBody | 27.333 | 15.158 | 1.803 | 1.803, 1.803 |
| Queens | 22.596 | 11.148 | 2.027 | 2.031, 2.023 |
| Permute | 28.066 | 17.817 | 1.575 | 1.558, 1.593 |
| List | 31.449 | 17.661 | 1.781 | 1.793, 1.768 |
| Towers | 46.088 | 17.371 | 2.653 | 2.653, 2.653 |
| Bounce | 31.634 | 10.929 | 2.894 | 2.900, 2.889 |
| Storage | 170.431 | 18.030 | 9.453 | 9.748, 9.169 |
| JSON | 126.151 | 53.459 | 2.360 | 2.301, 2.420 |
| Richards | 90.912 | 72.767 | 1.249 | 1.252, 1.247 |
| DeltaBlue | 36.928 | 10.858 | 3.401 | 3.141, 3.707 |
| CD | 89.501 | 25.174 | 3.555 | 3.556, 3.554 |
| Havlak | 166.672 | 28.164 | 5.918 | 6.289, 5.552 |
| Micro | 38.672 | 18.334 | 2.109 | |
| Macro | 91.224 | 31.280 | 2.916 | |
| Overall | 52.542 | 22.188 | 2.368 | |

Micro remains above 2.00. Macro and overall are inside 3.00 and 2.50
on this run. Keep measuring both. Storage improved in absolute time
from JV80, while the Java denominator is now much smaller. DeltaBlue
and Havlak still have large differences between processes. Separate
allocation, tracing and call costs from arithmetic.

**Selector control.** Preserve checked semantics. [C2 in JDK
17.0.7](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/library_call.cpp#L1662-L1696)
uses an overflow condition and can deoptimize the intrinsic. Its
[ARM64 backend](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/aarch64/aarch64.ad#L14228-L14252)
matches the flag producer separately. An ordinary Java addition wraps.
Kagari must preserve the original failure or miss destination and PC.
[Wasmtime #14717](https://github.com/bytecodealliance/wasmtime/pull/14717)
addresses x64. The [ARM64 unsigned producer](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/aarch64/inst.isle#L5002-L5012)
offers a separate control using 0.137.1.

Copy that crate locally and use a command-scoped Cargo
[path override](https://doc.rust-lang.org/cargo/reference/overriding-dependencies.html#paths-overrides)
with the lock intact. In ARM64 lower.isle, ahead of the generic branch,
match only a direct brif on the second result of 32/64-bit signed
add/sub overflow. Decline if the flag already needs materialization.
Use its add/sub paired producer, opportunistic definition of the first
result and a branch on VS with the same two targets. Leave all other
uses and fallback intact. This isolates instruction selection. The
reverse scan does not prove whole-function single use. No dependency
override or downstream fork ships.

On the clean JV97 source, JV38 protocol, four micro and three full
1+3 AWFY pairs against the original release binary, same machine as
above. Separate dumps for these 19 inputs had identical pre- and
post-optimization CLIF. Across the images, including repeated shared
code, 344 static CSET VS sites became flag branches, dropping the
test of the materialized Boolean. Packed array 25.67 → 21.90 µs,
single field update 47.67 → 40.04, pair 55.94 → 51.69, rotating
interface 31.54 → 27.71. Indexed history 67.92 → 67.81.
Bounce ratio 0.868, Queens 0.959, Towers 0.980, Storage 0.990,
Havlak 1.004, all five other algorithms within 0.5%. Code size
across nine micro images fell 161544 → 160572 B. A real backend
cost on this CPU explains part of the gap. It does not explain most
of Storage or Havlak.

Independently compare the two compilers on the hand-built checked
speed suite. In three alternating process pairs, 65 of 70 execution
ratios were within 0.5% of one, the full range 0.980–1.007. Of 85
functions 82 were byte-identical. Only MOVZ and MOVK materializing
different palette addresses differed in the remaining three. The raw
overflow path uses trapnz. It offers no matching direct brif for the
selector rule. Use stock Cranelift throughout the scoring comparison.

**Retained change.** Use the existing [SSA interval and use
scan](../crates/kagari-codegen-cranelift/src/jit/compact/lower/ranges.rs)
on stock Cranelift. First try a complete proof and then the earlier
sign checks. For an exact step d on a single-use input x, positive d
can fail only when x > MAX − d. Negative d can fail only when
x < MIN − d. This covers either order of addition and a fixed
subtrahend. Widen to i128 before negating the latter, even for MIN.
The translated bound fits the original width. Compare x independently
of the arithmetic and keep the original two successors and arguments.
For example `a[i] += 1` still loads a[i] after its index checks.
Only the success edge can store the new word. Testing the old value
against MAX − 1 no longer waits for the add to finish.

Changing the direction test to compare result with input did not help.
Unrestricted fixed steps helped the packed array but added stack
traffic and cost 2.3% in Queens. Unit steps alone cost 2.6% there.
Requiring a definition in the same block lost the array gain because
an unconditional jump separates the load and the add. Limit the
extra operand use with the count already available. This is a cost
decision. Only the arithmetic identity justifies changing the test.

Same protocol. Four pairs gave 25.81 → 23.75 µs on the array and
0.998–1.001 on the other eight. Three 1+3 pairs gave Queens 0.998,
List 0.997, Towers 0.997, Bounce 0.989, Storage 0.994 and DeltaBlue
0.973. The last ratio varied 0.932–0.998. A separate four-pair check
after extracting the helper gave 25.67 → 23.71 µs (0.921–0.924),
the other six 1.000–1.002. Combined median preparation 61.52 →
61.66 ms and text 93620 → 93532 B. No VM or executable change.

The first range run found an opcode assertion requiring a checked add.
Assert the comparison, operand, exact last safe input and failure
edge instead. A first negative control negating MIN at source width
survived a fixture that reused its argument. That test never selected
the optimization. Replaced it with two independent offsets. The same
fault then failed at the first subtraction. VM and native agree on
both limits and distinct failure PCs after restoration. Ten range,
eight SDK and three cancellation cases covered the changed contracts.
Reran affected cases after the repairs. Formatting including the
fixture, structure, workspace Clippy and diff checks passed. Other
architectures and broader integration remain for CI.

### JV99 Test private return and publication together

When a child returns, its original terminal still carries an exact PC
and status. The [caller](../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs)
can only reuse a saved bank after success without publication.
Use JV25's private 64-bit convention and JV93's logical bound.
Every pending child consumed one credit, at most 32767 since entry.
A stateful transfer consumes the whole chain. A subsequent sibling
restores zero in that case. Thus decrementing the unsigned pending
word either leaves the high half clear or sets every high bit on zero.
Extract the high half of terminal OR this difference. A failure or a
published success takes the original callback with the unmodified
terminal. Only private success uses the decrement to restore the bank.
For example a pending failure at PC zero still takes the callback.
No new sentinel, count field, admission rule or observable timing
of publication. This internal subtraction is independent of script
integer policy.

JV98 machine and release build, stock backend, checked, same warm
KBC. In Towers the first child return lost CMP and CSET. SUB, ORR,
LSR and CBNZ replace the two tests and separate decrement. Its
outer recursive body shrank 1804 → 1768 B. Three JV30 pairs of
full 1+3 Queens, Permute, List, Towers, Bounce, Storage, Richards,
DeltaBlue, CD and Havlak gave geometric mean 0.999, with unchanged
counts and all entries native. Five further 3+5 pairs of the first
five gave 0.998, 0.993, 1.002, 0.988 and 0.988. Towers 0.984 on
the first pass. Bounce 1.022 then 0.969–1.073. Four JV38 pairs on
the decoder, two iterator forms, rotating receiver, paired and
indexed updates and a scalar call gave 0.982–1.004. Their combined
median preparation 85.12 → 85.79 ms and code 145984 → 144720 B.
Keep the smaller shared path. No general throughput claim.

Backend return, pending trap, capacity and poll checks passed in
both configurations. SDK selection exercised delayed publication,
collection, late failure, guard cleanup, depth and recovery, eight
plain and five cancellable. Structure, formatting, workspace Clippy
and diff passed. CI retains other targets and broader integration.

### JV100 Separate graph optimization from numerical proof

In Bounce a call updates two fields and reads them on three branches.
The staged receiver and the reader become the same SSA value after
sealing. The old [pipeline](../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs)
required a successful *arithmetic* scan before selecting managed
graph optimization. This body exceeded the 8192 entity bound. The
three alias tests survived as CMP of a register with itself, CSEL
and redundant loads. Removing integer traps could also *disable*
graph optimization when no other arithmetic candidate remained.

Keep the analysis limits and discard incomplete facts. Let the JV35
and JV64 structural tests decide independently on finalized code.
[Cranelift 0.137.1](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/context.rs#L180-L197)
resolves aliases before its e-graph. It owns [equal operand
simplification](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/opts/icmp.isle#L5-L14)
and [per-rewrite bounds](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/egraph/mod.rs#L126-L139).
[HotSpot C2](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/compile.cpp#L1954-L1965)
also runs value numbering on the constructed graph. Kagari retains
its own admission, explicit miss edges, division and loop filters.
Keep cancellation checks around the pass. Large eligible bodies
can now cost more to prepare. No global speed switch.

JV98 host and checked release settings, warm identical KBC, alternating
serial JV30 pairs. Bounce 0.922 in two 1+3 pairs, 0.903 in three
2+4 pairs and 0.833 in four 2+5 pairs. CD 0.986, 0.982 and 0.987.
Every full input sampled at least twice, all native. In separate
jit-dump runs these two alone changed final bytes. Bounce's caller
23508 → 22204 B, conditional branches in CLIF 428 → 326, all three
selects gone. Sealing only unique path and guard successors gave
1.006 on Bounce. Also forwarding identical values at emission gave
0.946 (0.904–1.040). Reject duplicate forwarding. Four JV38 pairs
on twelve micro cases including calls, mutation, arrays and dispatch
gave 0.969–1.014 and unchanged total machine bytes.

Same workloads with wrapping measured separately. Four micro pairs
gave single and paired updates 0.890 and 0.768, indexed 1.000.
Two 1+3 pairs on eight full inputs gave List 57.95 → 31.72 ms
(0.533–0.562), Bounce 0.889, CD 0.987, others 0.977–1.014.
List's recursive body shrank 2356 → 1964 B at the same frame count.

For preparation, time verify_artifact then Engine::link separately
inside the AWFY worker, log Program::native_code_bytes and drop each
image without execution. Nine fresh process pairs using all fourteen
cached full artifacts in alternating order. Median summed verify
103.53 → 103.54 ms, link including JIT 272.45 → 290.02 ms, code
486360 → 481496 B. Bounce link 14.86 → 21.62, CD 59.65 → 70.01.
The first preparation union omitted Mandelbrot. Count the distinct
cases and use the complete repeat above. Next address eager root
reloads that inflate this graph.

Twelve backend, seven SDK and three cancellable cases passed,
including wrapping KBC, nested stores, late faults, aliasing and
host reentry. Local gates passed. Other targets remain for CI.

### JV101 Mirror loop-carried roots by slot

The JV50 root prefix conflated two bounds. A machine child has at
most 32 words in a bank. A loop may have just two carried roots,
at physical indices 42 and 43. The prefix kept unrelated values live
while publishing the actual rotation every trip. Each stateful
continuation generated 32 loads even in an ordinary caller preparing
a long list of arguments. Some never reached native code, but all
entered the compiler. In Bounce's outer body, pre-optimization CLIF
had 7556 load.i64 instructions, now 1239.

Reuse the JV61 entry decision, JV89 copy proof and [Cranelift's
sealed SSA](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/ssa.rs#L191-L218).
The [plan](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
bounds the number of distinct candidates, independent of slot index.
Replace the bit mask with a list of indices. Lowering associates
those physical slots with SSA variables. Keep complete short banks at
machine entries or when no re-entry is possible. Otherwise prioritize
loop copies, then explicit call operands in the JV89 interval. Keep
the physical base live separately. See [publication and renewal](architecture/runtime/calls.md#same-image-machine-calls).
No change in initialization, capacity, cancellation, root visibility
or wire ABI. No runtime data structure added.

**Matched width probe.** JV100 machine and checked release protocol.
Build a standalone main with kg build. Allocate 26 or 42 distinct
Position objects with one mutable i32 field x initialized to 1
through n. Keep all alive by summing every get(p) = p.x after the
loop. Use 500000 checked iterations starting at zero. In read, add
get(p0) to the running sum. In swap, initialize a and b with p0
and p1, add get(a), then rotate through a temporary. In write, add
p1.x to p0.x then negate p1.x. Check the triangular sum plus
500000, 750000 or zero, returning 1 on success. Reuse the AWFY JIT
worker with each standalone KBC solely as a timing harness. Exclude
these inputs from AWFY scores. Five alternating fresh 2+7 pairs,
µs, native observations separate from execution.

| Form | Locals | JV100 | Here | Paired range |
|---|---:|---:|---:|---:|
| Read | 26 | 700.63 | 312.17 | 0.442–0.459 |
| Read | 42 | 700.88 | 313.67 | 0.444–0.449 |
| Swap | 29 | 757.46 | 312.54 | 0.413–0.425 |
| Swap | 45 | 1020.33 | 331.67 | 0.317–0.325 |
| Write | 26 | 1223.46 | 1220.67 | 0.995–0.999 |
| Write | 42 | 1223.38 | 1222.42 | 0.965–1.003 |

Observations unchanged. In the last swap ARM64 VCode now keeps the
sum, limit and rotation in registers. The field load and overflow
branch remain. Dropping all mirrors on wide frames instead cost 16%
on this input, 4.6% keeping just the base. Applying the sparse rule
even at small private entries cut total link time by 7.9% in six
pairs but hurt Richards by 27.3%, Towers by 5.9% and CD by 6.5% in
two 1+3 pairs against keeping all short banks. Reject that variant.

**Call operands.** Omitting these cost 7.6% on Bounce in three
1+3 pairs against JV100, then 4.2% in five 3+5 pairs. After the
array read joins its recovery, a partially expanded call reloaded
the just-stored receiver from slot 1. Mirroring only full expansions
left the caller byte-identical, paired ratio 1.000 (0.953–1.030).
Include planned machine calls as well and the load disappears.
Eight 3+6 pairs against copies alone gave 27.42 → 26.62 ms, ratio
0.951 (0.902–1.013). Preserve the write. Do not infer the entire
time difference from this one load.

Keep a short bank in a body with no possible re-entry too. Omitting
it added a second root read to the random generator. Storage cost
1.012 in three 1+3 pairs, 1.013 in four 2+5 pairs. Final Storage
VCode again matches JV100. Three final JV30 1+3 pairs against
JV100 with equal KBC and native frame counts. Bounce 0.966,
Storage 0.994, Towers 1.000, JSON 1.003, Richards 1.001, DeltaBlue
1.001, CD 0.998 and Havlak 1.006.

JV100 preparation protocol, fourteen artifacts. Six pairs against
JV100, medians of totals, verify 104.53 → 104.99 ms, link with JIT
291.70 → 285.59 (paired 0.979, 0.929–1.017), code 481496 → 481168 B.
Bounce link 21.74 → 16.48. Seven pairs against JV99, verify
104.12 → 104.50, link 272.98 → 285.44 (1.042, 1.030–1.049),
code 486360 → 481168 B. CD still spends 59.81 → 70.14 in link.

Four JV38 pairs over 17 checked kernels gave 1.001 geometric mean.
Initial 1.036 and 1.029 on integer arrays and the indexed window
became 1.000 and 1.002 in seven focused pairs. Window VCode matched.
Strengthen the pending sibling case to publish above slot 31 on
a nested trap and read a renewed mirrored value before overwriting it
in the banked callback case. Omitting the high publication or the
successful refresh failed the respective assertions in isolation.
Restored, six backend and eleven SDK cases passed, plus three and five
under cancellation. Independent ownership review confirmed only the
copy prefix may defer. Local gates passed. +23 production and +3 test
lines. Cross-platform coverage remains with CI.

Next isolate full-heap work at unchanged admission rules and measure
the cost of scanning separately from the number of cycles. Then
move the dense-choice proof ahead of call planning if it can replace
the late recognizer. Revisit mutable fields and indexed windows with
the original checked paths as recovery.

### JV102 Refresh the compiler and embedding baseline

Merge `b1232e37e` after JV101. Reconcile two import groups in
[Native execution](../crates/kagari-runtime/src/vm/native.rs).
Preserve the checked interface carrier and scalar predicate alongside
the new heap and DTO type context. The [binding owner](../crates/kagari-runtime/src/native/binding.rs)
still owns the installed Ordering result and its optional wrapper.
The new [concrete body reuse](../crates/kagari-compiler/src/source/lower/function/reuse.rs)
is a source compilation decision. No new source dependency at load.
Rebuild the workers and compare their own checked products. The
Buffer and HashMap declarations changed. Treat the initial collector
controls on `d6cfffdc4` as historical.

Five Native interface cases and rooted Host reentry, five compact
JIT cases, five SDK snapshot, UI and async cases, three incremental
compiler cases and three cancellation cases passed. The source removal
test is a module of the CLI toolchain target. After correcting the
target name that test passed as well. Local gates passed. Full and
other platform combinations remain with CI. The eight-crate count
went from 121252 to 129123 production lines and 93179 to 96978
test lines across this upstream integration. Keep this increase
separate from optimization changes.

### JV103 Measure collection scheduling and scan cost separately

At JV102 use the freshly compiled workers on each side of the
upstream merge. Two JV30 1+3 pairs over the full suite, checked.
Nine of fourteen artifacts changed. Every frame count matched,
all native, geometric mean ratio 1.008. Two JV38 pairs over all
51 micro cases, 37 changed artifacts, 0.996. Use the producer
comparison alone, which selects checked arithmetic. The first
micro command also requested the mutually exclusive policy flag.
Use the new products for subsequent pairs.

**Evidence.** JV08 host, Rust 1.100, default workspace release and
parallelism, source, stdlib, JIT, serial workers and cached full
inputs. In a separate diagnostic build accumulate Instant intervals
around root release drain and page commit, mark, weak processing
with finalization, then sweep. Include gray storage in mark. Measure
run_current independently, sample charge and attached page count
before each sweep and at exit. Exclude the observed actor. Use the
median of four runs after two warmups on the same second actor.
Maxima cover only those samples. Raw page counts exclude the shared
pool and directories. They do not establish RSS. The remainder
includes allocation, callbacks, execution and probe overhead.

**Scan control before integration.** At JV101, compare the original
stack with a FIFO of page representatives and individual objects,
detaching each page's pending bitmap before scanning it. Like
[Go 1.27.3 Green Tea](https://github.com/golang/go/blob/go1.27.3/src/runtime/mgcmark_greenteagc.go#L3-L38),
this lets nearby discoveries accumulate. Kagari has a stopped
actor, sparse edges and no parallel scan workers. In two 1+3 pairs
Storage, DeltaBlue, Havlak, JSON and CD gave 1.013, 1.013, 1.019,
1.071 and 1.076. At the same cycle counts CD mark 12.42 → 20.21 ms,
JSON 7.44 → 12.48, Havlak 39.50 → 45.10. Reject the second bitmap
and changed traversal order.

**Scheduling control.** [OpenJDK 17.0.7 CardGeneration](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/shared/cardGeneration.cpp#L231-L249)
damps shrinkage of committed capacity between bursts. The
[Go GC guide](https://go.dev/doc/gc-guide#GOGC) relates allocation
allowance to live bytes and roots. Kagari changes only the next
[pressure threshold](architecture/runtime.md#execution-policy-and-allocation-boundaries) of a
synchronous actor. With floor M, current live charge L and previous
threshold T, use max(M, 2L). Keep T only on unlimited heaps when the
ordinary target ≤ T ≤ 2L + min(L, M). At equal L the target can
increase by at most 50% or M, whichever is smaller. No new state,
root rule, change to finite quotas, admission or failure recovery.
Timing of reclamation and Native finalization can change. An
unlimited actor with T = 524320 and L = 177952 keeps T instead of
dropping to 355904 and scanning another partial tree.

Three JV30 pairs with one warmup and three samples, checked, full
input, relative to `40fe9f8ed`. All observations full native with
identical frame counts. Independent diagnostic intervals in ms.

| Case | Execution ratio | GC | Mark | Max attached pages |
|---|---:|---:|---:|---:|
| Storage | 0.878 | 37.17 → 28.57 | 35.09 → 27.03 | 135 → 135 |
| Havlak | 0.973 | 41.54 → 40.65 | 39.78 → 38.99 | 2955 → 2955 |
| CD | 1.000 | 13.10 → 12.94 | 12.40 → 12.25 | 142 → 136 |
| JSON | 0.976 | 10.77 → 8.99 | 7.40 → 5.76 | 288 → 286 |
| DeltaBlue | 0.997 | 4.61 → 4.73 | 4.46 → 4.58 | 2484 → 2484 |

In Storage, uninstrumented medians 174.76 → 153.39 ms. Separately
with one warmup count 1500 → 1000 sweeps, 3530000 → 2803000 small
marks, 66000 → 44999 reservation misses and 232001 → 162496 published
frames. Remainder in the timed probe 131.76 → 124.45 ms. These counts
cannot assign all of that time. Reject clamping T between twice live
and that plus all live small bytes. Similar Storage time at 154.84 ms,
but Havlak peaks at 3285 pages with 12.70 vs 8.29 MB charged at exit
(sample maxima).

**Idle cost.** Eight test heaps sharing a pool each hold 16384 leaves
of 16 bytes. Allocate 16384 more unretained leaves, truncate the roots,
allocate 13312 unretained, then stop. Query collection_due_for(0)
before every transient allocation and collect with the retained prefix
when due. Keeping 12288 of the initial leaves raises aggregate idle
charge 1.625 → 3.125 MiB and attached pages 432 → 832. Keeping 0,
2048, 8192, 10240, 14336 or 16384 gives the same page counts on both
sides. After 32768 further allocations and an explicit collection all
retained values and exact charges matched. Scheduling bounds do not
bound RSS or the difference between two idle actors.

Four more JIT pairs (2+4), in the same table order, gave 0.880
(0.855–0.900), 0.997, 0.994, 0.976 and 1.004. VM 1+3, three pairs,
Storage, CD, Havlak and Bounce 0.998–1.000. VM Storage GC 36.99 →
28.59 ms in a separate 2+3 probe, less than 1% of the original 937 ms.
Do not project a JIT callback saving onto interpreter execution.

**Sensitivity and next targets.** Compile the concatenated SOM Random
and Storage sources with kg build. Use a standalone main returning
run(200). Change only the random modulus to m and list literal array
arms 1 through m, last arm the default. JV101 standalone procedure
(`awfy jit full 2 5 0 false storage 0 <file.kbc>`, reserved passes
argument zero). The worker size label still refers to full AWFY.
Exclude these inputs from all scores. For m = 6, 8, 10, 11, 12, 16
and 20, four alternating fresh process pairs gave 0.996, 0.904,
0.902, 0.867, 0.835, 1.000 and 0.995. Separate peak page counts
matched. Exit pages at 20 rose 207 → 231.

Increasing m from 16 to 20 raises time from 66.02 to 377.91 ms on
the candidate, 66.02 to 379.63 at JV102. Both observe 1912002 native
frames. A separate 1+1 census on the candidate shows Runtime entries
1 → 1911201 and direct entries 1092401 → 401. Check the shared
outgoing clear limit across projection, installed operations and
lowering. Keep the per-constructor size decision separate. Also
compare planning before and after representing dense selections
directly, including the original eight-way control.

Eight heap, five SDK and two cancellable cases passed. Exercise both
threshold bounds, finite quota scheduling, weak processing, reservation
rollback, publication, reentry and cleanup. Only the heap owner and
its local tests changed. Net +2 production and +16 test lines. Local
gates passed. Other platforms and full combinations remain CI scope.

### JV104 Keep intrinsic operator types without library declarations

The selection experiment exposed a compiler error before JIT preparation.
At JV103, compile `x ^ y` for two i32 parameters in a core session
without imports. Type checking admits the intrinsic but binary lowering
assumed a selected method and panicked. Compound writes already carried
both operand types. Integer `!x` failed even earlier in the bool fallback,
despite the [width rule](spec/value-semantics.md#fixed-width-bitwise-operations)
and const support. Selecting a declared operator masked both issues.

Keep method selection first. Share primitive binary emission between
ordinary expressions and the commit step, using semantic register types
after operand evaluation. No second lookup of checked places or changes
to evaluation, trap order or commit. Intrinsic integer complement uses
the existing typed numeric operation. A no-import fixture verifies
`value ^ !mask` followed by `>>= count` in reloaded Compact, preserving
u16 values and the separate i8 shift count.

All 18 temporary core compilation probes passed, including selected
methods and bare value, call and write variants. Eleven semantic, nine
compiler and three SDK cases covered recovery, user-defined outputs,
typed operands, compound order, checked and wrapping execution. Fixture
format and local gates passed. Eight-crate change +14 production, +36
test lines, plus one semantic guard outside that count. No ABI or
visibility expansion. Broader platform and feature coverage stays in CI.

### JV105 Plan constant selections before charging an expansion

JV70 recovered a constant column from final CLIF. At that point the
planner had already priced every edge. A helper mapping 256 codes to
bytes therefore crossed a machine boundary on each of 50003 iterations.
Move the proof into [verified projection](../crates/kagari-bytecode/src/native/jit.rs)
and delete the late table matcher. No change to MIR, KBC, VM, fixed
expansion budgets or admission. Rebuild native products.

* For n distinct signed I32-carrier keys starting at the smallest L,
  L+n−1 fits. Unsigned modular `key - L < n` covers exactly that window.
  Require two or more explicit hits, the same scalar assignments and the
  same continuation. Only an equivalent constant default may fill a
  gap. Keep other keys in a regular Switch reading the original selector.
  Leave entry points from other edges and every poll intact.
* [Selection](../crates/kagari-exec/src/jit.rs) carries values, slots
  and targets. An expansion spends 12 units for the bounded guard,
  extraction, writes and jump. Charge residual control flow normally.
  Tier work still charges each lane. At most 8192 units × 4 bytes
  per batch and 16 batches bound tier row data to 512 KiB before
  metadata, alignment and page rounding. This is separate from text.
* The [backend](../crates/kagari-codegen-cranelift/src/jit/compact/column.rs)
  assigns one encoding per image-local function and word PC. As in
  [LLVM 20.1.8](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Utils/SimplifyCFG.cpp#L5982-L6018),
  pack an exact signed or unsigned word if possible. Otherwise use
  immutable bytes or aligned native i32 words. Cranelift 0.137.1
  [copies the initializer](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/jit/src/backend.rs#L577-L656).
  Keep the data with the code lease, allow distant symbols and keep
  the read behind its bounds check. Standalone lowering uses local
  [switches](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/switch.rs#L153-L259)
  for unpackable data. No external AOT relocation.

Two rejected versions explain the boundaries. With only full density,
keys −100, −99, 7 and 1000 lost an existing small lookup. Replacing
all packed words by data also slowed eight-way selection about 6%.
With packing restored but deferred SSA sealing, intermediate CLIF
forwarded the loop bound through an extra join parameter. JV64 could
no longer thread the empty latch. ARM64 moved the counter twice and
inverted the branch. The extracted wrapping case took 39.52 vs 29.60 µs.
[Seal the sole incoming edge](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/ssa.rs#L436-L478)
of the fresh hit immediately. Keep shared targets open. Both extra
parameter and copy disappear.

**Against JV104.** JV08 M1 Max, Rust 1.100.0 workspace release, default
parallelism, source + stdlib + JIT. Separate diagnostics and serial
alternating fresh workers on identical cached KBC. JV38 micro, checked
3+11, six pairs. Times in µs, ratios are paired medians and extrema.

| Case | Before | After | After / before |
|---|---:|---:|---:|
| palette_call | 155.02 | 26.44 | 0.170 (0.165–0.172) |
| switch_call | 29.35 | 29.33 | 0.999 (0.963–1.038) |
| switch_dispatch | 29.31 | 29.29 | 0.999 (0.970–1.038) |

The other five controls (three delta updates, enum_match, interface_poly)
had paired medians 0.996–1.000. Sum of image medians 28.84 → 28.40 ms
preparation and 33872 → 32432 text bytes, plus 256 decoder data bytes.
Five wrapping pairs with delta_pair gave 0.166 for palette_call,
1.000 and 1.001 for extracted and direct switches. JV30 full checked
AWFY 1+3, three pairs, 84 full-native observations. Geometric mean
0.998, individual medians 0.982–1.018. No broad speedup claim.

For the sparse control call the SDK sparse_dispatch with keys
`(i & 1) - 100`, `(i & 3) - 100` or `(113 * i & mask) - 100` with masks
3 and 2047 for 500003 iterations. JV101 separate checked KBC procedure,
2+7, seven pairs. Ratios 0.950, 0.841, 0.871, 0.896, versus 1.978,
1.675, 1.537, 0.976 in the full-density data-only trial (five pairs).
Exclude these probes from scores.

The timed decoder now enters native code once per invocation instead
of 50005 times. ARM64 hoists the symbol, masks, loads one byte and
retains the checked sum. The JV92 hand screen on the initial dense
trial gave 26.50 / 28.84 µs for that row and 1.122 across 17 medians
(three rounds). The three updates still missed. All monitored calls
folded. Keep the decoder, use the tighter folded allowance and restore
a surviving ordinary-call control before interpreting the aggregate.

Independent review and 24 local cases covered projection, standalone
code, tier accounting, SDK and cancellation. Split switch tests by
owner after the projection test module reached 1202 effective lines.
Added a real wide-key collision, shared arms, signed minimum, live
writes, source-free mixed columns and trap sites. Temporary probes
checked 2476 results, forced depth denial and recovery, committed
effects, residual faults and retained data across reload. Compile
large generated cases separately with shared arms to stay inside the
unchanged MIR work limit. Local gates passed. Net +258 production,
+243 test lines. Windows object execution and full matrices await CI.
