# Kagari JIT v2 architecture design

**Active plan, JV00–JV07.** Authorized on 2026-12-14, starting from
`c3f7c69a7`. See [current evidence](#jv00-controls-and-attribution) and the
[roadmap](implementation-roadmap.md#cranelift-synchronous-execution).
[J01–J07](cranelift-expansion-plan.md) still own the existing
native work. The [JIT](spec/jit.md), [AOT](spec/aot.md), [backend](spec/codegen-backend.md),
[execution](spec/execution.md) and [activation](spec/module-activation.md)
contracts govern the implementation until an explicit contract change.

**Decision.** Keep Cranelift and build on the [OC03–OC09 shared proofs](compiler-mir-modernization-plan.md#oc03oc04-current-image-substitution)
already used by the interpreter and JIT. First eliminate eligible calls
before CLIF generation. Expose proven field and array operations, then
optimize the remaining calls that need real frames. Runtime retains
admission, roots, Host access and version selection. Measure these paths
before adding demand-driven compilation.

Tier 0 is the Compact interpreter. Tier 1 is optimized native code generated
by Cranelift. Eager and tiered JIT differ in when they prepare Tier 1.
The [performance objective](#performance-objectives) is to approach warmed
HotSpot on comparable work. Measure the gap and the speedup over Tier 0
independently.

## 1. Evidence and diagnosis

### Windows x64 review baseline

On 2026-12-14, A (`66e8a0ac5`) preceded IE14–IE23 and OC01–OC10.
B (`73c117858`) includes both studies. JIT beat the interpreter in
3 of 18 cases in A and 4 of 18 in B. These are independent sessions.
Use paired experiments to attribute changes to a specific mechanism.

The [same 5,000-step recurrence](../benchmarks/suites/matched/source_forms.kgr)
isolates the main differences. In B, `add(state * 3, 7) % 251` took
38.9 µs in JIT code, within 2.1% of the direct loop at 38.1 µs. The
specialized generic callee contains only the checked addition. Calling
`step(state)` took 806.4 µs because the multiply, addition and remainder
inside that callee exceed today's expression proof. The field form took
430.1 µs even with a single script frame. It isolates a second problem
that faster script calls alone cannot solve.

Times are medians of process medians in µs per invocation, excluding setup.
Speed is B's VM time divided by B's JIT time using unrounded samples.
The last column counts JIT / interpreted script entries in a separate
**observed** probe, identical for A and B. Observation disables substitution.
The [SDK regression](../crates/kagari/tests/compact_jit/workloads.rs)
checks 5,001 observed entries for the generic form and one warmed,
unobserved entry with automatic cancellation disabled. Never infer physical
work in the timed loop from the observed count alone. A fully native probe
can still include Rust helpers, GC and Host work.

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

**When compilation pays off.** In B, even free compilation leaves
`forms_field` 333.5 µs slower per invocation than interpretation.
Delaying promotion can avoid that loss while the function stays interpreted.
`forms_direct` saves 25.7 µs per invocation. Estimate its break-even point
using the incremental cost of compiling that body over interpreter linking.
Charging the full shared image to one function would distort the estimate.

**Reproduction.** Windows 10 x64 build 19045, i7-10700F, 16 logical CPUs,
64 GiB, Rust/Cargo 1.100.1, Cranelift 0.137.1, workspace Release opt-level 3,
default build parallelism. The worker enabled `source,jit,stdlib,aot-build`
and vendored PUC Lua 5.4.9, with normal GC and automatic execution cancellation
off. Only documentation differed from each revision. A reused a Release
worker after a cold build (3m 34s). B rebuilt with the existing Cargo cache
for forms (62.937 s) and reused that worker for original (0.380 s build check).
Each suite used three sequential fresh processes, single-threaded execution,
three warmups per route and eleven samples per process. All checksums passed.
Use UTF-8 console output on Windows.

```powershell
$env:PYTHONIOENCODING = "utf-8"
uv run python scripts/bench.py run matched --group forms --runs 3
uv run python scripts/bench.py run matched --runs 3
```

These local timings cover neither AOT nor full-size AWFY. The
[older J06 comparison](performance-baseline.md#j06-compact-interpreter-jit-and-windows-aot)
used a different build and machine.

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

[OC09](compiler-mir-modernization-plan.md#oc09-native-projection-and-eligibility)
confirmed that a successful scalar expansion keeps the value in a register
and moves the argument snapshot and Runtime call to a cold branch. The
first invocation can still miss on capacity. Compare first and warm calls.

[IE18's isolated controls](compiler-mir-modernization-plan.md#ie18-native-lowering-controls)
measured 4.44 ns for a fixed direct call with a stack packet, 1.56 ns for
a `Fast` scalar call with status and 0.77 ns for expansion before CLIF.
The prototypes omit dynamic admission, updates and full fault recovery.
They motivate testing elimination first and a lighter ABI for surviving
calls. They do not predict production latency.

The [OC10 full AWFY score](performance-baseline.md#oc10-integrated-comparison)
of 1.1098× Lua and the [paired 1.0447× improvement](performance-baseline.md#oc10-independent-pairing)
both measure the interpreter. Neither measures JIT v2.

### How much headroom is there?

An earlier eight-kernel comparison on 2026-12-09 used Zulu OpenJDK
21.0.11+10 on Windows and PUC Lua 5.4.8 under WSL2. Each route calibrated
its own iteration count towards 400 ms and reported the median of five
samples. Small fixed inputs agreed on checksums. Using the original timings,
Java default beat Java `-Xint` by 28.13× on arithmetic, 14.79× on recursive
`fib(24)`, 21.40× on random array reads and 11.28× on three-way dispatch.
The eight-case geometric mean was 23.42×. This measures the benefit of the
whole JVM execution policy. It cannot predict a Cranelift speedup.

Three distinctions matter when translating that evidence into Kagari goals.

- The arithmetic loop uses masked 64-bit arithmetic. Kagari's matched
  loop accumulates `i % 97` with checked additions. Java indexes a prebuilt
  million-element `int[]` using a wrapping random generator. The Kagari
  `arrays` fixture builds, mutates and sums a `Vec`.
- Java uses a boxed `HashMap<Long, Long>` while Lua uses consecutive positive
  integer keys. The 1.93× Java lead over Lua and the 18.46× lead over
  `-Xint` describe different comparisons.
- The short-lived object case reads two fields without publishing the object.
  [HotSpot escape analysis](https://docs.oracle.com/en/java/javase/21/vm/java-hotspot-virtual-machine-performance-enhancements.html)
  can eliminate eligible allocations. The observed 0.235 ns per iteration
  gives no evidence of a physical allocation at that rate. Count allocations
  and include an escaping control before attributing a gain to the allocator.

### Same-machine Java controls

On 2026-12-14, a local diagnostic port used the Windows x64 machine above
and Zulu OpenJDK 21.0.11+10 with JVM defaults. The table compares independent
sessions. Both Kagari columns use Windows session A (`66e8a0ac5`).
Java times are medians of process medians with their range in parentheses.
All times are µs per invocation. Ratios divide the indicated Kagari time
by Java time. A larger ratio means more time to recover.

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

**Reproduction method.** Port the [matched kernels](../benchmarks/suites/matched/)
in table order to static Java methods taking an `int` size. Preserve signed
remainder and use `Math.addExact`, `subtractExact` and `multiplyExact` for
script arithmetic, including increments. Use sizes 50,000, 30,000, 10,000,
20 and 5,000 for all forms. Expected results are 2,398,830, 775,385,
8,283,268, 6,765 and 569,840 for each form. Keep the helper call, local
counter object and interface with one final implementation in their
respective forms. The Java port has no Kagari actor, reload, logical frame
limits or Host boundary. The interface receiver is a Java object.

Compile once with `javac`. Reuse classes in three sequential fresh JVMs with
one benchmark thread and default JVM compiler threads. Within each process,
call each method through an `IntUnaryOperator` with a volatile size read on
each invocation. Double the batch from one until it takes at least 20 ms.
Warm six more batches and time eleven with `System.nanoTime()`. Accumulate
into a `long`, publish to a volatile sink and check every batch against the
expected total outside timing. Exclude process startup and class compilation.
This pilot estimates scale. Use paired runs for acceptance.

A separate `-XX:+UnlockDiagnosticVMOptions -XX:+PrintCompilation -XX:+PrintInlining`
run showed hot inlining of `mix`, `step` and the sole interface implementation,
and bounded recursive inlining of `fib`. The four Java forms converge near
20 µs. Compare the same forms within Kagari to distinguish a slow arithmetic
loop from overhead introduced by the source form. The Java trace does not
establish which checks or allocations disappeared.

The [earlier official-size AWFY round](performance-baseline.md#awfy-windows-2026-12-13)
provides a separate whole-program reference. Kagari JIT ran Mandelbrot in
32.09 ms against Java default at 35.80 ms, but NBody took 2,812.05 ms
against 9.53 ms. That run used JDK 17, a different build and one complete
round with mixed Kagari execution in DeltaBlue. Do not combine its Java
score with a later interpreter score.

### Where the time can go

| Operation | Current path | First change to measure |
| --- | --- | --- |
| `counter.value = (counter.value * 3 + 7) % 251` | The [projection](../crates/kagari-bytecode/src/native/jit.rs) packages the field operations as `Effect`. [native_effect](../crates/kagari-runtime/src/vm/jit/effect.rs) recovers the frame and lease, stages scalar values and invokes Runtime dispatch. | Use a proven field offset, checked arithmetic and a store only after success. Count effect crossings separately from time. |
| `step(state)` | [Call lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs) stages a snapshot or rooted windows. [Runtime](../crates/kagari-runtime/src/vm/jit/call.rs) selects a target, admits a child and drives it to a boundary. A native child enters through [another context](../crates/kagari-runtime/src/vm/jit.rs). | Extend the bounded expression proof. Measure direct native calls separately on edges that survive substitution. |
| `values[i]` on `Vec<i32>` | The [arrays fixture](../benchmarks/suites/matched/arrays.kgr) includes collection calls, allocation and indexing. | Measure a packed array separately before attributing collection time to memory access. |
| Linking a small entry | The [SDK](../crates/kagari/src/engine/jit.rs) projects every function. The [backend](../crates/kagari-codegen-cranelift/src/jit/compact.rs) eagerly compiles each eligible body. | Separate projection, backend initialization, CLIF generation, finalization, linking and first entry. |

The current [ISA builder](../crates/kagari-codegen-cranelift/src/lib.rs)
leaves the Cranelift optimization level at its default. Evaluate `speed`
separately from representation changes. An optimizer cannot see a field
load hidden inside a general callback. The observations above do not assign
a cost to `Arc::clone`, panic containment or any particular machine instruction.

## 2. Verified input and ownership

```text
Typed MIR -> Compact artifact -> verification (also accepts source-free KBC)
    VerifiedCompactProgram + product-local expression and receiver proofs
        |-- Runtime link -> PreparedFunc -> interpreter
        |-- native projection -> JitBody -> CLIF -> JIT image / AOT object
Runtime installation + exact code lease -> eligible entry, bindings and live state
```

### Existing foundation

[Verification](../crates/kagari-bytecode/src/verify/inline.rs) derives a
bounded summary for a concrete body after checking its instructions, access
and dependencies. Each product owns its proofs. They cannot be supplied by
an artifact or carried over by slot number. The current limits are four
sweeps, 16 instructions per candidate and 16 scalar lanes. The shared
[expression](../crates/kagari-exec/src/inline.rs) covers parameters, constants,
checked i32 addition and subtraction, and a field ordinal owned by the callee.
[Receiver analysis](../crates/kagari-bytecode/src/verify/receiver.rs) can identify
a unique origin. It does not freeze a captured value or a method implementation.

The VM already consumes managed cases such as a verified getter.
[Native projection](../crates/kagari-bytecode/src/native/jit.rs) admits a
narrower direct scalar subset with adjacent argument stages. The
[SDK](../crates/kagari/src/engine/jit.rs) requests `CallPolicy::Inline`.
[Offline AOT](../crates/kagari-bytecode/src/native/bundle.rs) requests
`CallPolicy::Canonical`. Sharing the input preserves these policy choices.

At entry, [Runtime](../crates/kagari-runtime/src/vm/jit.rs) grants inline
capacity only for a scalar-only caller in the adopted JIT image, with
sufficient committed storage, no actor exclusions, no Host context, no
observation and automatic cancellation disabled. A successful expansion
checks depth, scalar room and arithmetic before committing the result.
On a miss the original call uses the already evaluated arguments and
original word PC. The ordinary call can grow storage or report the precise
fault. This is legal only while the expansion has committed no effects.

### Proposed ownership

| Owner | Responsibility |
| --- | --- |
| `kagari-bytecode` | Derive shared summaries once after verification. Project executable facts from the seal, preserving program-wide function slots, unsupported entries and Compact word PCs. |
| `kagari-exec` | Define the shared expression vocabulary, source-independent `JitBody`, layout descriptors, helper contracts, entry ABI and image ownership. Keep addresses out of portable artifacts. |
| `kagari-codegen` | Own the compiler interface and native transformations over verified facts. Reuse the verifier's eligibility and receiver proofs. |
| `kagari-codegen-cranelift` | Lower to CLIF, emit machine code, report actual stack and text bounds, finalize code and retain executable memory. |
| `kagari-runtime` | Own physical storage, admission, binding and version selection, per-actor state, roots, diagnostics and slow operations. Check matching target layout facts before native use. |
| `kagari` | Configure policy and compose verification, preparation, linking and updates. Preserve direct Runtime API ownership. |

[PreparedFunc](../crates/kagari-runtime/src/code.rs) is an interpreter and
Runtime product containing installed state. AOT must be able to compile the
same verified input without creating an actor or installing callbacks.
Share pure layout derivation where both consumers need it. Keep installation
indices symbolic until linking. An unresolved fact selects a checked helper
or makes the body ineligible before entry. Never recover types from source
or use numeric offsets from an unverified file.

### From simple expressions to managed operations

**JV01.** Extend the shared summary only for bounded, straight-line scalar
work. Use `(state * 3 + 7) % 251` as the first witness. Keep operand order
and every possible fault, including a checked intermediate whose result is
discarded. Never issue a potentially trapping machine operation before its
guards. On an uncommitted miss take the original call. Reject joins, cycles,
unproven effects and excessive growth. Measure verifier time and summary
storage as well as the generated text and execution time. Either engine
can decline a proven operation it cannot safely lower.

**JV02–JV03.** Use the existing VM banks for rooted operands. Start with
direct field and packed array access. For `counter.get()` retain the getter's
own checked field ordinal and access scope, even if the caller could not
read the private field directly. Resolve layout against that exact body.
Check receiver application, ownership and current selection before use.
Keep the receiver rooted through any miss. A known closure origin still
needs the actual capture prefix. Keep calls with allocation, reentry or
observable intermediate state on the checked path until JV04 supplies
the corresponding handoff. Preserve the original path for polymorphic
receivers and failed checks.

### What JitBody must retain

`JitBody` is the native projection for code generation. The verified
Compact product remains the authority for both engines. Keep shared proofs
bounded and leave native control flow and register lifetimes in the projection.

- Typed scalar and reference operands, block arguments, results, outgoing
  windows, captures and concrete type environments. Keep the distinction
  between a stable named function slot and a body local to one image.
- Explicit field, array, enum, literal, call and allocation operations. Record
  bank, exact type, access rights, layout, signedness, width and origin where
  relevant. Preserve possible traps, storage checks, aliases, allocation,
  reentry, cancellation and other observable effects.
- Preserve instruction and sub-operation origins through rewriting. Recompute
  liveness and root locations on the **final** control flow after inlining
  and elimination, including exceptional exits and helper arguments.
- Kagari owns transformations requiring language semantics. Start with closed
  direct calls and proven layouts. Require an exact receiver and target before
  devirtualizing an interface. Let Cranelift handle general expression
  simplification, instruction selection and register allocation. Avoid a
  second type checker or a duplicate generic optimization pipeline.

JV01 can use the existing `ScalarBody`. At JV02 evolve it into `JitBody`
for both native producers as managed operations need explicit representation.
Keep one projection with distinct JIT and AOT policies. Preserve checked
helpers until each replacement passes differential tests. The AOT loader
and interpreter remain independent of compiler and backend crates.

### Reference mechanisms

- Cranelift 0.137.1 defines [internal calling conventions](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/call_conv.rs)
  and [machine frame construction](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/machinst/abi.rs).
  `Fast` is unstable. Keep its use inside compatible generated code. Check
  the actual target lowering before relying on register returns or stack checks.
- Wasmtime 53.0.0-dev documents [guest stack limits and host headroom](https://docs.wasmtime.dev/api/wasmtime/struct.Config.html#method.max_wasm_stack)
  and [scoped root lifetimes](https://docs.wasmtime.dev/api/wasmtime/struct.RootScope.html).
  Kagari additionally accounts for split VM banks and retained versions.
  The proposed shadow stack reuses the actor's root scanner. Host scopes
  alone cannot describe live references in generated frames.
- The [Rust FFI unwinding contract](https://doc.rust-lang.org/nomicon/ffi.html#ffi-and-unwinding)
  constrains every generated-to-Rust boundary. Preserve the checked status
  protocol even when removing general-purpose callbacks.

## 3. Direct memory access and allocation

### Layout and access proofs

`HeapLayoutContract` in Exec describes only the target-specific facts needed
by generated code. Runtime owns the physical layout and asserts sizes,
alignment, offsets, tags and masks against [storage](../crates/kagari-runtime/src/heap/storage.rs)
and [array representations](../crates/kagari-runtime/src/heap/arrays.rs).
Reuse the checks behind the [bounded ARM64 projection](../crates/kagari-runtime/src/vm/dispatch/arm64.rs).
Its entry requires Host storage checks and stepping to be inactive. General
JIT code must establish those conditions or preserve the affected checks.

On the current 64-bit targets the compact header occupies eight bytes.
Reference fields precede aligned scalar fields. The header's auxiliary word
depends on object kind. A physical tag never proves nominal type, lifetime,
mutability or permission to retain a value. Use compile-time assertions for
both targets and validate the selected layout when mounting code. No raw
layout constant becomes a script-visible property or a KBC guarantee.

| Operation | Conditions for direct lowering | Other route |
| --- | --- | --- |
| Struct and tuple reads | Known exact compact layout, live receiver and proven bank and offset | Checked helper for wide tails, uncertain layouts or special representations |
| Struct scalar write | Exact writable member, mutable object and valid scalar. Perform all failing checks before the single store. | Keep dynamic immutability checks wherever proof is incomplete. |
| Packed array length and access | Preserve full index bits before comparing against length. Apply exact stride, extension, alignment and element contract. Unit still checks bounds. | Report the original fault and word PC. Do not truncate a large index into range. |
| Reference load or move | Preserve root lifetime and aliasing. The destination becomes visible to the next collecting path. | Use Runtime banks until the shadow protocol is verified. |
| Reference store | Require proof that ordinary storage permits the actual value, plus normal access and layout checks. | Delegate to the same checked store used by Runtime. |
| Enum construction and projection | Distinguish inline scalars, reused struct or array references and boxed carriers. Honor exact application, variant, payload presence and signed 33-bit extraction where applicable. | Use Runtime's verified representation for ambiguous or unsupported payloads. |
| Literals and Host members | Load literals from the executing lease. | Keep Host fields, permissions, borrowed receivers and write commits in installed adapters. |

For example, an attempted store into a writable field can carry a borrowed
Host capability inside a tuple. Checking the destination alone would allow that
capability to escape. Keep [ordinary storage checks](../crates/kagari-runtime/src/vm/host.rs)
including transparent tuple traversal and the fault ordering of
[field](../crates/kagari-runtime/src/vm/aggregate.rs) and
[array](../crates/kagari-runtime/src/vm/arrays.rs) stores. Parking and external
result checks have different reachability rules. Do not substitute one for
another or insert cancellation into a commit. A readonly view also permits
mutation through other authorized aliases. Invalidate cached field values
across possible writes and reentry.

### Allocation stays under GC ownership

Initially use typed allocation helpers. Preserve the
[allocation boundary](spec/execution.md#allocation-driven-collection) before
allocation or backing growth, even when the unlimited-quota estimate is
zero. Pure calls, copies, loop edges and returns never poll heap pressure
solely because they are convenient spill points.

Only pursue inline allocation after profiling a remaining allocation cost.
The [page allocator](../crates/kagari-runtime/src/heap/page.rs) owns valid
slot masks, cached free bits, the current word, page lists and accounting.
A 4,096-byte page with a 128-byte prefix holds 248 sixteen-byte objects.
The final eight bitmap positions are invalid. Simply complementing
`occupied[word]` can select one of them and leave the allocator's cached
free slots stale.

The allocator must define a single reservation and initialization protocol
for both paths. Check quota and pacing, select a valid free bit, advance all
allocator state, initialize the header and edges before exposure and charge
exactly once. No collection or callback can observe partial initialization.
Branch to Runtime before committing if the fast path cannot finish. Refresh
page state after growth, GC or reentry. Exercise the last valid slot, boundary
failure, sweep and reuse with alternating native and Runtime allocations.

[Heap limits charge physical storage](spec/runtime.md#collection-pressure-and-failure).
An eligible `Some(node)` or `Some(array)` can reuse the original rooted
reference. There is no wrapper to allocate or charge. A boxed outer sum
may still be required to distinguish `Some(None)` from `None`. Preserve
the [existing layout rules](compiler-mir-modernization-plan.md#oc10-integrated-decision)
in code generation and root scanning.

Evaluate scalar replacement separately. Prove identity, alias, fault,
lifetime and escape behavior first. Eliminating physical storage can change
quota use and collection points. Admit every remaining allocation and
backing growth, keep logical limits and cleanup intact, and never move
managed storage outside resource accounting. Retain the allocation when
these conditions cannot be established.

## 4. Calls, roots and observable execution

### Two independent stack checks

Preserve [call admission](../crates/kagari-runtime/src/vm/call.rs) at the
actual call site. Read and stage arguments once, retain their effects,
perform the required checks in order and commit entry only on success.

1. **Logical execution.** Account for frames and bytes using the same
   [Scratch rules](../crates/kagari-runtime/src/vm/scratch.rs) as the
   interpreter. The current fields are `Limits.frames` and `Limits.bytes`.
   The [SDK proposal](sdk-api-redesign.md) renames the type to `RuntimeLimits`.
   Count scalar and reference windows, frame records, retained images and
   guards even when values occupy machine registers. Share Runtime's checked
   reservation calculation. A depth counter and shadow slots alone do not
   establish byte admission.
2. **Machine stack.** Establish headroom on every outer native entry and
   reentry, including transitions through Rust and the interpreter. Preserve
   checked arithmetic, `NativeStackOverflow` on unknown or insufficient headroom,
   Windows guard-page probes and a margin for helpers. Compute bounds from
   final machine frames, outgoing stack arguments, spills, saved registers
   and adapters. [The existing stack bound](../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs)
   assumes no machine tail calls or stack arguments. Revalidate it for each
   supported ABI. Check before consuming unsafe stack space. A check in the
   first CLIF block may run after a machine prologue has already used it.

A fast call may use a compact logical frame record instead of eagerly
materializing all VM state. Keep enough information to reconstruct the
ordered logical frames, exact lease, type environment, caller site, roots,
guard ownership and return destination at any observable boundary. Cover
Host reentry, stack capture, static initialization, trap and unwind. Keep
the existing admission route until each elision has an equivalent check.

**Counterexample to a maximum-depth prologue check.** Assume `run` occupies
the last permitted frame and `extra` requires a normal child frame.

```text
fn run(enabled: bool) -> i32 {
    if enabled { extra() + 1 } else { 42 }
}
```

`run(false)` must return 42. `run(true)` must fail at the call to `extra`.
An unconditional rejection at entry changes both the path and the fault
location. An inline site consumes its logical budget on the taken path,
including cancellation and release on every exit. A conservative precheck
may select a checked path before entry. It cannot introduce an earlier
observable failure. Only certified self-tail sites with matching body,
lease and Runtime eligibility reuse a frame.

### Root handoff before native calls

JV02 and JV03 keep the existing rooted VM banks authoritative. In JV04
validate the following protocol before enabling direct reference transfers
between native frames. Use actor-local shadow slots in `Scratch.refs`
with frame-relative indices.
Runtime owns initialized lengths and growth. Never expose uninitialized
capacity to the scanner or keep a Rust slice loan across growth or reentry.

| Boundary | Responsibility |
| --- | --- |
| Before a possible collection or reentry | Spill every reachable live reference, including temporaries, outgoing arguments and values needed only by a slow or exceptional path. Clear dead slots or narrow the initialized scan window. |
| Callee entry and reservation | The caller protects arguments through every fallible entry step, even for last uses. Install the child's roots before relinquishing parent slots. Failed reservation leaves the parent valid. |
| Nested interpreter or Host execution | Keep all suspended callers visible. End conflicting loans before a collecting operation. Reestablish valid bank bases after growth, relocation or reentry. |
| Successful return | Protect a reference in the caller's destination before releasing the child's last root. A register transfer is legal only through a proven noncollecting interval. Apply Host escape checks at the proper external boundary. |
| Trap, cancellation, depth failure or panic | Preserve the first failure, exact origin and diagnostic frames. Restore roots, guards, execution limits and lease ownership exactly once. Leave the actor reusable. |

For `consume(make_object())` the temporary can be dead in the caller after
the call but still required by the callee's first allocation. Liveness
across the call alone misses that interval. Force GC there and in a nested
JIT → interpreter → Host → JIT transition. Exercise reference return and
scratch growth in the same ownership model.

Non-moving GC preserves addresses of **live** objects. It does not protect
unrooted objects, caller-clobbered registers or addresses into a growable
vector. Reload values when required by the ABI or allocator. Defer native
stack maps and custom frame unwinding until measured spill costs justify them.

### Internal calls and external ABI

Keep the [checked entry ABI](spec/jit.md#runtime-abi-and-safepoints) for
Runtime ingress and exported AOT entries. Within compatible generated code,
evaluate a private `Fast` convention with explicit context, typed arguments
and a value plus status (status alone for unit). Compare against the existing
route with inlining disabled. Include high arity, mixed floats and integers,
references and return-area lowering on Windows x64 and macOS ARM64. No
assumption about fixed registers, pinned context or zero spills is required.

- Resolve a call to a descriptor containing its exact target identity,
  signature, tier, stack bound, origin metadata and owning image. Capture
  one consistent descriptor through admission and invocation. An interpreter
  bridge needs the selected target as well as the signature. Two same-shaped
  callees can share marshalling code but must reach different bodies.
- Keep the outer context scoped to the active execution. It identifies the
  adopted image and exact executing lease, stack and root state, inherited
  execution policy, helpers and sticky fault state. A nested drive restores
  the enclosing context. Do not serialize process addresses.
- Preserve the actual terminal Compact Return word PC for Runtime and
  scheduler arbitration. Check instruction start, result opcode, bank,
  scalar validity and rooted result before publication. A Wide extension
  word is invalid. Optimize internal return checks only with an equivalent
  verified proof. Failure never consumes a stale result or Return PC.
- Retain [panic containment](../crates/kagari-runtime/src/vm/jit.rs) inside
  every Rust boundary that can unwind, including allocation, interpreter
  bridges and callbacks. Catch before leaving Rust, propagate a failure
  status through generated frames and resume unwinding only in Rust. An
  outer catch cannot recover a panic crossing a non-unwinding ABI. Sticky
  reentry failures outrank a provider's later success.
- Preserve checked arithmetic, conversions, once-only evaluation and completed
  writes. Report the innermost failing word PC, sub-operation and inline
  caller chain. A cold static retries the pending access after initialization,
  preserving its input, original recipe and poison state. Never replay the
  entered body or switch backend mid-frame.

### Cancellation and scheduling

Follow the [effective execution policy](spec/execution.md#opt-in-execution-cancellation)
from Exec. When enabled, check calls, including inlined calls, and taken
backward transfers. In a fused loop commit the checked step before testing
the branch. Preserve distinct origins for overflow and cancellation at the
same word PC. A raw flag load is insufficient without proof that it observes
the effective token, watchdog and sticky failure semantics. When disabled,
omit automatic checks while retaining explicit provider checks, ingress,
terminal arbitration and task cancellation. Keep GC pressure checks separate.

Only fresh eligible synchronous bodies can enter native execution. Preserve
J07's unobserved `drive_ready` behavior and inherited eligibility on reentry.
Keep async resumes and suspended work interpreted. An observed drive excludes
native execution throughout, including nested branches. AOT scheduling and
required-entry policy remain as specified. No native suspension or OSR.

## 5. Inlining, reload and tiering

### Select code before optimizing a call

[Publication and adoption](architecture/runtime/reload.md) are separate.
Publication commits a compatible candidate for one installation. An actor
adopts at its outer entry. Other actors can still own earlier images.
Compilation and publication cannot assume global quiescence.

| Call or resource | Required selection |
| --- | --- |
| Ordinary direct, named, recursive, interface and callback calls | Use the checked slot or application in the actor's currently adopted image. |
| Exact internal `CallHelper`, literals and selected provider environment | Use the executing body's exact lease and environment. |
| Created closure, cold Future, admitted frame or queued invocation | Keep the originally selected body, providers and type environment. Resolve ordinary inner calls against the adopted image. |

**Example.** A v1 closure uses a v1 literal and exact internal helper, then
calls ordinary `damage()`. After its actor adopts v2, the closure still
uses the v1 literal and helper but must invoke v2 `damage()`. Entering
machine code containing an unconditional v1 copy of `damage` would be wrong.

For the example above, keep the retained closure in eligible native code.
At the ordinary call, disable the stale substitution and take the original
call to the current slot. The new callee can use its own proofs. The
[OC09 lifecycle test](compiler-mir-modernization-plan.md#oc09-native-projection-and-eligibility)
already exercises this route for a retained scalar closure. The
[retirement probe](performance-baseline.md#oc10-reload-and-retirement)
observed all eight actual code owners released after their last users left.

- Prefer a guarded original call over rejecting the entire caller. A
  synchronous activation has a stable adopted image. Check this once at
  admission where possible. Validate dynamic receivers at their use.
  Preserve the exact lease throughout execution. Avoid global invalidation,
  a cache of old/new image pairs, OSR and speculative deoptimization.
- Preserve actor-local exclusions at the entry and every transitive site.
  If the original call cannot be retained and an assumption fails, select
  a compatible body or Tier 0 before entry, subject to required-entry policy.
  Never switch an admitted frame or replay a committed prefix.
- JV05 can expand beyond pure expressions only with a bounded growth
  budget, exact target and type environment, and valid execution policy.
  Track each logical site's body, lease, parent and word PC. Recompute
  roots and preserve admission, cancellation and diagnostics. After any
  committed write, continue from its successor or report the actual fault.
  Require normal and failing tests before admitting a new effect. Keep
  recursion and speculative receiver expansion out of the initial scope.
- Keep the [activation checks](spec/module-activation.md#live-installations-and-call-selection)
  for retained demands, compatibility, expected base and lazy statics.
  Staging occurs off the publication lock. Failed or cancelled preparation
  and stale candidates cannot change the live image.

### Compilation policies

| Policy | Behavior |
| --- | --- |
| Interpreter | Default. Preserve the portable loop and the measured macOS ARM64 segment. No JIT dependency, compilation counters or job queue. |
| Eager JIT | Existing opt-in behavior and reproducible coverage control. Prepare eligible bodies before link or update succeeds. |
| Tiered JIT | Opt-in mode. Start eligible cold bodies in Tier 0. Publish compiled entries for subsequent calls. An already running loop finishes in its selected tier. |
| AOT | Build offline using the same verified projection and lowering. Keep the loader compiler-free with no background JIT or JIT successor. |

A required native entry must be ready and validated at link or update even
in tiered mode. Preserve [AOT admission](spec/aot.md), cancellation-policy
matching, exact image ownership, complete manifest verification and trusted
loading. Keep ABI and format identifiers under the unpublished development
policy. Invalidate affected disposable products on contract changes and
prove mismatched products reject before use.

**Tiered compilation ownership.** Runtime owns eligibility and the dispatch
state for one exact image. The configured backend owns compilation and final
code memory. Workers consume immutable projected input without borrowing
actors. Index by exact image, body, specialization and effective policy.
Sample fresh drive entries using a shared per-body countdown. The
JV06 measurements below compare counting strategies. Include short-lived and one-shot loops where compilation may
never pay back.

1. Coalesce competing requests into one in-flight job for a target. Bound
   queued work, concurrent compilation and resident text. Keep interpreting
   while the job runs. Do not compile on a publication lock.
2. Finalize and validate the code owner, stack bound and metadata as one
   immutable entry before publishing it with release/acquire synchronization.
   Readers pin the matching owner through return. Never swap a raw code
   address independently of its metadata.
3. Reject stale installation into a different generation. A superseded job
   cannot retarget a reused body index. Drop unneeded products when jobs and
   users release their owners. Avoid lease-to-job ownership cycles. Exercise
   shutdown during compilation and reclamation after the last retained use.
4. Optional compilation failure leaves an interpretable entry and a bounded
   diagnostic. Avoid retrying on every call. Keep required-entry failures,
   explicit cancellation and execution faults visible. No failure after
   native entry can trigger interpreter replay.

## 6. Implementation order and acceptance

JV00 through JV06 have local evidence below. JV07 is active. The Windows measurements are historical controls.
Treat OC01–OC10 as the starting implementation. Preserve the [existing
native tests](../crates/kagari/tests/compact_jit.rs) and use the
[paired benchmark protocol](../benchmarks/README.md#beforeafter-workflow).
Keep interpreter, JIT and AOT usable at each checkpoint.

**First experiment.** Follow the [OC10 diagnosis](runtime-architecture-review.md#16-shared-optimization-and-physical-work)
on a getter, an Option producer and a callback. Separate snapshot creation,
argument windows, root publication, helper dispatch and failure recovery.
Use equivalent checked paths, counts outside timing and generated code
inspection. Compare a successful transfer with a deliberately failing one.
Test `opt_level=speed` separately against the existing backend configuration.

| Phase | Change | Acceptance before advancing |
| --- | --- | --- |
| JV00 | Attribute managed transition costs and establish first-entry, warm, preparation and text baselines. | Distinguish observed frames from unobserved entries, hits and misses. Separate packed arrays from collections. Verify checksums and report the isolated optimization-level result. |
| JV01 | Extend the shared scalar summary before CLIF generation. | Compare `forms_helper` with `forms_direct` and measure `calls` with substitution enabled and disabled. Preserve the generic win. Check intermediate overflow, discarded results, depth, cancellation, observation, retained callers and the original fault PC. Bound verification and code growth. |
| JV02 | Evolve the native projection into `JitBody`. Lower verified fields, packed arrays, enum forms, literals and moves under the layout contract. | Preserve source-free eligibility, canonical AOT mount and malformed-input rejection. Show which general effects disappeared and measure the paired gain. Check wide layouts, index widths, payloads, aliases, forbidden Host stores and trap order. |
| JV03 | Expand proven getters, rooted reference arguments and exact receivers within the existing bank protocol. | Compare getter, single-reference, monomorphic and polymorphic controls. Test private access, capture identity, retained selection, alias mutation and recovery without replay. Keep collecting or reentrant transfers on Runtime paths. |
| JV04 | Establish logical admission, machine stack bounds, root handoff and no-unwind bridges before enabling direct native calls and cross-tier adapters. | Hold scalar substitution fixed. Measure surviving edges including recursion. Check distinct same-signature callees, [self-tail calls](../crates/kagari/tests/compact_jit/scalar_calls.rs), exact limits, GC during [reference handoff](../crates/kagari/tests/compact_jit/reference_calls.rs), [reentry](../crates/kagari/tests/compact_jit/effect_calls.rs), panic, sticky faults and reuse. |
| JV05 | Extend bounded inlining and devirtualization across control flow only where justified by measured misses. | Compare against JV04. Check untaken calls at the depth limit, exact inline traces, post-write failure, retained closures, two actors on different images, exclusions and both update routes. Recompute roots and measure retained bytes. |
| JV06 | Add opt-in tiering, publication, failure handling and reclamation. | Compare cold startup, time to break even, warm calls, reload and text retention with eager JIT and interpreter. Test concurrent requests, late jobs, required entry, rejected updates and last-owner release. |
| JV07 | Evaluate allocator-owned fast allocation and scalar replacement independently. Complete AOT and cross-platform validation. | Retain only proven wins. Verify quota and GC behavior, page boundaries, sweep and reuse. Demonstrate actual cross-body DLL execution, compiler-free loading and metadata rejection. Record end-to-end results and remaining limits. |

### Performance objectives

Aim for **HotSpot parity** on comparable hot code. These are proposed
engineering targets. Local candidates are measured below. Cranelift compiles
the IR supplied by Kagari. The runtime and lowering layers must expose
the same optimization opportunities before attributing a gap to the backend.

| Scope | Proposed v2 target | What to check on a miss |
| --- | --- | --- |
| Eight Java controls above | At most 1.5× Java elapsed time per case, stretch goal 1.0×. | Compare optimized IR and machine code for checked arithmetic, remainder, loop branches, surviving calls, stores and spills. Separate recursion from inlineable leaves. |
| Equivalent 5,000-step forms | Helper, concrete generic, local field and exact-receiver interface each within 10% of optimized `forms_direct`. Meet the external Java target for the direct loop too. | Count surviving dispatch, logical admission, root traffic and field operations. Recheck aliasing, trapping, depth and reload semantics before removing work. |
| Packed arrays, collections and allocation | Target parity with equivalent Java operations. Establish separate matched controls before setting interpreter multiples. | Separate prebuilt random reads, construction, updates, lookup, escaping allocation and scalar replacement. Match representations and check overflow behavior. |
| Polymorphic and external calls | Compare three-receiver dispatch separately from an exact receiver. Reach at least interpreter throughput on Native and Host callbacks. | Split unavoidable adapter work from repeated preparation and measure the script loop separately. |
| Full official-size AWFY | Aim for at least 10× Tier 0 throughput and at most 2× Java default elapsed time, each as a 14-case geometric mean. Stretch to Java parity. | Show every case, native coverage, port differences and regressions. Analyze the largest gaps even when the mean passes. |

For example, in the session A comparison the 1.5× Java time budget for
`calls` is about 40.3 µs, or 9.5× that session's Tier 0 speed. Parity implies
14.2×. For `forms_direct`, parity implies only 2.7×. The B generic form meets
the 10% relative target in this sample. The other forms and a paired Java
comparison remain open. Recompute budgets from paired controls on each
machine. Keep absolute times visible so a slower interpreter cannot make
the native implementation appear more competitive.

### Measurement and release criteria

- Compare identical workloads, inputs, checked results, cancellation policy,
  GC, build settings and machine. Use paired runs for each implementation
  decision. Report spread, machine and compiler details, build and input
  cache state, warm and cold execution, code size and setup separately.
  Estimate break-even only for a positive per-invocation saving, dividing
  extra preparation time by that saving on the same workload.
- Report interpreted, native and mixed frames separately from logical
  sites, Runtime calls and slow paths. Record actor entry counts without
  observation on separate first and warmed invocations. Use the observer
  to check the original path. Keep diagnostic counters outside timed runs.
  An unsupported or mixed case cannot establish a pure native speedup.
- Before scoring against Java, retain reproducible control sources at the
  benchmark owner and pair engines by round. Keep semantic checks mandatory.
  For AWFY run `uv run python scripts/bench.py run awfy --full --engines vm,lua,jit,java-int,java-jit`.
  Keep the official Lua score. Separately compute the median paired
  `VM / JIT` and `JIT / Java default` time ratios per case, then their
  equally weighted geometric means. Require all 14 valid, unmixed cases.
  Report each platform independently.
- Locally run focused regressions with real native probes and representative
  source-free inputs, plus the repository's implementation quality checks.
  CI owns full workspace tests and exhaustive feature, backend and platform
  coverage. Final performance review calls for official-size
  [AWFY](../benchmarks/suites/awfy/README.md#official-size-comparison) with
  interpreter, JIT, Lua and both Java modes on Windows x64 and macOS ARM64,
  alongside Windows AOT matched workloads. Record missing coverage separately.
- Preserve J07, the interpreter's independent performance work and the SDK's
  typed and dynamic call contracts. Exclude alternate backends, new assembly
  interpreters, moving GC, speculative inline caches, native async suspension
  and browser JIT. A phase cannot justify retiring the ARM64 interpreter
  segment solely because JIT becomes faster.

## JV00 Controls and attribution

Freeze a clean Release worker and its verified inputs before changing the
compiler. Use the [official protocol](../benchmarks/suites/awfy/README.md#official-size-comparison)
twice, at the baseline and after integration. Run all five engines on
the same host with two rounds, two warmups and three samples. Also compare
the two frozen JIT workers directly, and repeat for the interpreter, in
alternating AB and BA pairs with each worker's own hashed inputs. Report
mixed routes separately. Keep a longer JVM warmup control where the official
sample still includes compilation. The matched suites use three fresh
processes, three warmups and eleven checked samples. For focused screening
use ABBA or a balanced rotation across three settings. Use seven pairs
for interpreter regression gates under the [repository protocol](../benchmarks/README.md#beforeafter-workflow).
Never overlap a measured process with another measurement or build.

Start with `forms_helper`, `forms_field`, `array_i32_rw`, `field_getter`,
`option_chain` and `closure_stateless`. Compare with direct, generic, branch
and captured controls. Keep two independent questions visible for each row.
Which frames actually entered machine code with observation off? Which
operations inside those frames crossed back into Rust? Use separate diagnostic
workers to trace cold and warm entries, lowering and failures. A probe with
observation enabled forces canonical calls. It cannot establish either
an inline hit or the absence of helper traffic on the timed route.

### JV00 Execution path and experiments

Consider one successful iteration of `counter.value = (counter.value * 3 + 7) % 251`.
The multiplication, addition and remainder are visible to the optimizer.
At the JV00 revision the [effect emitter, since replaced](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs)
also wrote two source indices, two values, one output index and a zero
result into an invocation-local packet for **each** field operation, including
absent operands. The packet occupies 40 bytes on this target. Every callback
has a checked status. Measure the final stores separately from the six CLIF
stores per packet.

```text
field read    -> packet -> native_effect -> recover frame and lease -> dispatch
scalar result <- packet <- scalar bank  <- checked field load
checked multiply, add, remainder
field write   -> packet -> native_effect -> scalar bank -> checked store
```

The [callback](../crates/kagari-runtime/src/vm/jit/effect.rs) advances the
logical PC, clones the exact lease, resolves the instruction and transfers
the packet's scalar inputs. The object is already in the rooted bank.
The common dispatcher still has to distinguish the operation. In contrast,
the interpreter can use a [prepared bank-local field index](architecture/runtime/scalar-execution.md)
and already borrowed bank windows. Both engines retain the old field if
the multiplication overflows. A store followed by an independent trap must
remain visible. The two cases constrain where a guard can transfer control.

A getter adds a staged receiver and a [banked call](../crates/kagari-runtime/src/vm/jit/call.rs).
A scalar-only helper snapshots its outgoing arguments on the native stack.
Both paths enter Rust, choose the target and admit a frame with the original
bank extents. A compiled child re-enters through `try_run_native`, pins code,
checks headroom and constructs another context. Its successful terminal PC
is validated before return handoff. Dynamic calls use receiver-specific
selection. The checked path also owns panic containment, sticky faults and
the recovery location. Only the physical transfers and repeated resolution
are candidates for elimination. In particular, a lease pinned for the whole
invocation might supply the callback's immutable metadata without another
reference count update. Isolate effect and call callbacks before combining.

### JV00 Reference mechanisms

The locked Cranelift 0.137.1 source identifies commit
`c307ec81de02852d815e9849f7c89d955c03c30d`. In
[Context::optimize](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/context.rs#L156-L197)
all three settings build the CFG and dominators, remove unreachable code
and constant phis, and resolve aliases. Both speed settings enter the
same e-graph pass. Compare actual code hashes. The
[arithmetic rules](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/opts/arithmetic.isle#L129-L171)
can replace signed constant remainder with reciprocal multiplication.
They can also fold `srem x, -1` to zero. Kagari must guard `MIN % -1`
before letting the backend apply that rule. Verify the guard's failure
path even if the resulting remainder has no uses.

For the upstream build corresponding to the local Zulu 17.0.7+7 VM,
[HotSpot C2](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/library_call.cpp)
builds separate value and overflow nodes in `inline_math_overflow`.
`inline_math_mathExact` retains JVM state for uncommon-trap reexecution.
Kagari can branch to the original call with evaluated arguments only
while every provisional result remains private. No general deoptimization
metadata is available. C2's [inline policy](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/bytecodeInfo.cpp)
considers call frequency, accumulated size, depth and recursion. A static
Kagari summary should bound flattened work across nested calls and charge
each expansion at its use, including repeated uses of the same small leaf.
These source mechanisms motivate the controls. JVM compilation logs and
Kagari code dumps must establish what the actual compilers did.

### JV00 M1 Max control

Clean `main` at `c3f7c69a75cac9b71761f84f3fefbcbf6e2e9a0f`, macOS 26.6.2
ARM64, Apple M1 Max, 10 logical CPUs, 32 GiB. Rust and Cargo 1.100.0,
LLVM 23.1.5, Cranelift 0.137.1 default `none`, workspace Release,
default parallelism, locked dependencies, SDK source, jit and stdlib,
vendored PUC Lua 5.4.9, default GC and automatic cancellation off.
Single-threaded workers run sequentially. No forced affinity or control
over desktop activity, clock frequency or thermals. The initial Release
build took 26.19 s with an existing Cargo cache. SHA-256 of the worker
`8d6a3d8fd871d87d20eecf3d807c7be5a5ccccbe74fc28686dada49d606e3f3c`
matches OC10. These are fresh measurements. One-minute host load
was 4.20 before the build and 39.16 just after it. Treat small differences
across sessions cautiously.

```sh
cargo build --release --locked -p kagari-bench --bin kagari-bench
uv run python scripts/bench.py run matched --group forms --runs 3
uv run python scripts/bench.py run matched --runs 3
uv run python scripts/bench.py run micro --runs 3
uv run python scripts/bench.py run awfy --full --engines vm,lua,jit,java-int,java-jit
```

The first three suites checked all 64 workloads. Selected ns per loop
iteration, median of three process medians, with min–max JIT process
medians. Final column gives observed script entries per invocation.
The two components are JIT and interpreter. Observation disables
substitution even for the generic control.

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

The direct recurrence and generic form differ by 0.35% in this sample, yet the helper takes about 24 times as long. The field form
uses one frame and takes about 12 times as long as the direct recurrence.
Its cost cannot come from child frame admission. The original `maps`
probe is mixed with 22,073 JIT and 4,000 interpreted entries.

Both full AWFY rounds completed in 1,131.77 s including 1.16 s setup.
All 14 KBC inputs were cache hits and checked against their individual
SHA-256 hashes. Workload digest `bda1be1a72b3ba726fadd950063bd516e31feda136dcc74489bde3b9dd47c8e9`.
The digest of sorted UTF-8 lines `name SPACE artifact_sha256 LF` is
`1f08147a8b093dac90d1ef4045bab5f9f331a68c462114f4dd4248c467da2836`. One-minute load 7.81 → 2.19.
No thermal or power warning reported. Zulu OpenJDK 17.0.7+7 with
`-Xss16m`, JVM defaults or `-Xint`. Normal GC on all routes. One fresh
process per engine, case and round. Each process ran two warmups and
three verified single invocations. Use the median of round medians
in ms, the range of the two JIT medians and the median of paired
round ratios. JVM defaults here do not establish C2 convergence.
The observed probe in the last column ran on a separate actor.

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

The interpreter scored **1.0886× Lua** overall (micro 1.0790×, macro
1.1060×). JVM default scored 24.5907× Lua and `-Xint` 0.8260×.
Mandelbrot alone beat the VM on the JIT route. Its scalar loop takes
1.04× Java default time. List takes 362.49×. Both DeltaBlue probes
include 56 interpreted entries, so there is **no pure JIT aggregate**.
Keep the mixed workload in the diagnosis. Individual rows describe the
requested execution policy, including its Rust transitions.

### JV00 What actually runs

An independent untimed Release build counted unobserved entries, grow
paths, reference suffix resets and callbacks by opcode at the Runtime
boundary. The generated hit and miss blocks incremented separate fields
appended to the invocation context. Each case ran twice on a fresh actor
after the canonical probe on a different actor. Reset counters between
invocations. Compare entry deltas to `Runtime::jit_entries()` and check
each return against the original Rust oracle. A grow is a slow reservation,
not a count of allocations. A reset can have length zero.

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

These probes ran entirely in JIT script frames. Each micro entry includes
a `main` wrapper. Capacity can grow on the first call but the invoking
frame keeps its conservative admission snapshot until it returns. This
explains why the generic form missed throughout one invocation and hit
throughout the next. The warmed getter still crosses for every read.
The two forms named `native` and `host_callback` use the **same** installed
`native_step` on the Kagari side. Each has 5,000 Native snapshot calls.
Their Lua controls differ. Neither row measures a separately borrowed
Rust object or a Rust-to-script reentry.

### JV00 Cranelift settings

Change only `opt_level` in [host_isa](../crates/kagari-codegen-cranelift/src/lib.rs)
before finishing the ISA. A single Release worker selected A (`none`),
B (`speed`) or C (`speed_and_size`) before compilation. Run ABCCBA in
fresh processes per suite, reverse workload order for the last three.
Load identical frozen micro artifacts for the selected subset. Keep the
original verifier, oracle, Lua and VM controls, three warmups and eleven
samples. No counters or code dumps in this worker. Times in ns per
iteration, preparation in ms including link, text in bytes per image.
Two processes per setting make this screening evidence.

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

Save `Context.func.display()` before and after `define_function`, enabling
`set_disasm(true)` only in a diagnostic build. Save VCode, frame metadata
and `code_buffer()`. Match wire body to module function ID and reject
relocations for disassembly. Wrap the exact bytes in a Mach-O text
section with clang and read with `xcrun llvm-objdump -d`. B and C had
identical SHA-256 over concatenated text in function filename order for
all five images (forms, calls, array, closure and getter). The Option
spread in B was 351.825–375.992. Differences between B and C with
identical code cannot demonstrate a lowering improvement.

The direct loop in A has 45 instructions from 0x1c through the backedge at
0xcc. B has 40 from 0x10 through 0xac. Neither needs a stack frame or
spills. These are excerpts from the two recurrence paths.

```asm
// A after generated zero and MIN/-1 checks
sdiv w4, w3, w0
msub w6, w4, w0, w3

// B after the constant divisor removed both checks
sxtw x3, w1
sxtw x0, w0
mul  x0, x3, x0
asr  x0, x0, #32
add  w0, w0, w1
asr  w0, w0, #7
lsr  w3, w0, #31
add  w0, w0, w3
mov  w3, #251
msub w7, w0, w3, w1
```

B shrinks direct text from 240 to 208 bytes but lengthens the dependent
multiply and shift sequence feeding the next iteration. A measured
4.600–4.750 ns, B 5.242–5.333. This supports a latency hypothesis without
establishing hardware cycle counts. For `calls.run` the reported SP-to-FP
offset grows from 80 to 96 bytes. B saves x26 and x27 in addition to the
previous register set. Both use one explicit 16-byte argument/result area
and no further spill accesses. The field loop keeps six packet stores per
callback, four static indirect calls including setup and a 112-byte offset.
Text shrinks from 596 to 540 bytes. The packed array keeps six indirect
sites with the same 112-byte offset. Its text falls from 760 to 740 bytes.
Keep `none` for subsequent isolated experiments. Revisit after removing
managed callbacks. This ARM64 observation cannot select an x64 policy.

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

The diagnostic JVM showed hot inlining of `mix`, `step`, `Concrete.step`
and recursive `fib` sites. All four Java recurrence forms agree to within
0.2%. The local direct JIT loop already runs in that time budget. A
lower-cost implementation of the same multiply and remainder alone cannot
explain or recover a gap of over 500 µs in the helper form. The separate
packed array control took 25.120 µs (25.097–25.153) versus 2,742.792 µs
in the baseline JIT. Prioritize managed access independently of inlining.

### JV00 Attribution and failure controls

A second Release experiment changed only the lease source in callbacks.
The native invocation already pins an `Arc<CodeLease>` for its entire
lifetime. Borrow that owner for effects (E), calls (C), or both (D).
A retains the original clone. Sequence AECD DCEA in fresh processes,
same three warmups, eleven samples and verified micro inputs. The
generated calling convention, checks and packets are unchanged.

| ns per operation | A | E | C | D |
|---|---:|---:|---:|---:|
| Helper | 110.300 | 110.408 | 109.779 | 110.508 |
| Field | 58.192 | 55.987 | 57.067 | 55.196 |
| Getter | 162.669 | 158.588 | 163.688 | 159.249 |
| Array update | 55.528 | 53.843 | 58.279 | 54.175 |
| Option | 353.783 | 348.655 | 358.465 | 351.408 |
| Stateless closure | 150.577 | 152.687 | 148.758 | 148.044 |

E improves the field path by 3.8% and packed update by 3.0%. Helper
ranges A 109.750–110.850 and C 109.517–110.042 overlap. D does not
add the individual effects. Reject a separate lifetime mechanism for
this gain. Reuse the already pinned metadata when removing whole
callbacks. No experimental hooks ship in the worker or Runtime.

For an independent limit on possible loop simplification, port the
recurrences and micro kernels to Rust with checked operations, in-process
private values, black-box runtime length and result, and the same Rust
oracle. Use a non-inlined wrapper per kernel, double the batch to 5 ms,
then use three warmups and eleven samples in each of three fresh Release
processes. Exclude the actor, quotas, reentry and precise fault recovery.
The scalar and local counter forms shared one machine body (4.396 and
4.384 ns per update). Its eleven-instruction loop used a shifted add,
`smull`, shifts and `msub`, and retained the checked sum. The getter and
stateless callback both collapsed to `bic`, `mov`, `ret`. There is no
per-iteration timing for these eliminated loops. Option took 0.621 ns
per item and the fixed 256-element packed update 0.311 ns. These are
isolated controls, never a forecast of managed execution.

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

Match interpreted body indices to the verified KBC disassembly.
DeltaBlue entered four i32 range bound methods 18, 18, 2 and 2 times.
The other 16 entries were `incremental_remove` (5), `change` (4),
`sort_by_strength` (5), `chain_test` and `projection_test` (one each).
All five use `MakeRange`. The four methods use `RangeBound`. These
are real projection gaps. Cover both under JV02, keeping independent
tests for mixed execution. Shared field access and outgoing staging
affect many more operations than these 56 entries.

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
Measure last-owner code retirement separately in JV06.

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
Treat large CFG and cold functions as distinct compilation policy risks.
The initial scale instrumentation incorrectly accessed a slot set as
a field. The corrected driver uses its public accessor.

## JV01 Ordered scalar substitution

For `step(x) = (x * 3 + 7) % 251` the original proof lost the
intermediate product. Typed Compact already proved the domains and
operation order. Use the same [numeric decoder](../crates/kagari-bytecode/src/word/numeric.rs)
for projection and [summary derivation](../crates/kagari-bytecode/src/verify/inline.rs).
Keep a tiny ordered DAG in instruction order. Each step's index names
one output, so two uses of a product share it and zero uses still execute
it. A result tree would have to add both sharing and explicit sequencing.
The verifier remaps nested parameters once and retains the final input
separately. The VM can evaluate canonical bits. Native lowering binds
parameters to CLIF values and uses the ordinary numeric lowering for
widths, comparison, conversion, bit operations, shifts, floats and division.
For example, a discarded multiply followed by remainder still checks
the product first. Following the C2 comparison above, every guard before
commit can enter the cold original call. It has the original evaluated
arguments and reconstructs the exact callee PC and logical stack itself.

Bound proof discovery to four sweeps, 16 original instructions and
16 scalar lanes per eligible function. Stop at eight flattened steps.
Charge each use at least one step, 128 per native caller, and permit
up to eight consecutive stages. Keep branchy bodies and fields separate.
These caps bound speculative work even when cancellation and observation
force the ordinary route. They are conservative engineering limits.
On arm64 a step occupies 16 B, the expression 24 B and the whole proof
40 B. Multiple steps share an immutable slice. A projected inline site
and instruction each occupy 56 B. There is no per-invocation heap allocation.

Use the JV00 release protocol with identical frozen micro artifacts and
source forms. Interleave original, candidate and candidate with canonical
projection in ABCCBA order. These are selection runs, two fresh processes
per configuration. Time unobserved execution separately from diagnostic
builds. Values in ns per iteration follow.

| Case | Original JIT | Candidate | Canonical | VM before / after |
|---|---:|---:|---:|---:|
| Direct | 4.600 | 4.600 | 4.600 | 11.95 / 11.93 |
| Helper | 109.088 | 4.713 | 108.775 | 32.86 / 27.48 |
| Concrete generic | 4.621 | 4.617 | 106.883 | 21.74 / 22.37 |
| Calls | 110.717 | 3.490 | 111.260 | 33.14 / 29.56 |
| One add | 1.412 | 1.323 | 107.262 | 13.26 / 13.76 |

Reject always interpreting a sequence for the VM one-add case
(13.58 to 18.63 ns). Embedding one step alone still took 16.05 ns.
Select the frequent i32 add/subtract action at link time, and keep
the general evaluator for longer expressions. Recheck small VM drift
in the final pairing. Keep the JIT change. The helper range was
4.708–4.717 ns, within 2.5% of direct. A diagnostic first invocation
missed 5,000 times on the initial capacity snapshot. The second hit
5,000 times with one native entry and zero snapshots. Calls went to
two entries including the driver and 10,000 hits. On ARM64 the hot
loop now has depth and slot guards followed by `smull; cmp; b.ne`,
`adds` with overflow check and `sdiv; msub`. At level none, guards
for zero and −1 remain even with constant 251. The sole `blr` is cold.
The frame stayed 80 B with 17 SP references including the fallback.
Helper text rose from 260 to 396 B, forms text 57,788 to 57,920 B.
One instrumented helper preparation changed from 9.25 + 90.17 µs
to 15.25 + 147.33 µs (CLIF and codegen), whole forms preparation
22.37 to 22.98 ms. Second scale pass peak RSS was 62.18 against
62.65 MB. Worst summary construction in that pass took 22.71 µs
against 20.63. Wide 256 produced 51,464 B and tree 16 grew from
3,844 to 4,372 B. Larger bodies do not all benefit from more inlining.

Independent review identified a test gap where a later guard could
mask a dropped product. Added a discarded-only overflow case and
checked VM and actual native fault kind, leaf and PC, actor recovery,
and five observed versus one warm entry across nested calls. Updated
physical counts where elimination is intended. Retained distinct
observation and cancellation checks. Focused SDK scalar calls, CFG,
workloads, aliases, retained closure, VM mutation, projection and
compiler forwarding checks passed, including the enabled-cancellation
call/workload subset. Fixture formatting, structure, workspace formatting,
workspace Clippy and diff checks passed after formatting the new test.
No additional unsafe or wire fields. Full matrices remain in CI.

## JV02 Rooted transfers and compact tails

The verified projection now evolves in place as `JitBody`. Both native
producers use it. Compact remains the only portable program. Relocation
and native projection consume one [declaration-order layout](../crates/kagari-bytecode/src/verify/layout.rs)
per verified nominal application in each module. Move its construction
from link to the end of verification, borrow it during projection and move
it to link. Fields now take an 8-byte bank/ordinal pair instead of 16 on
arm64. Tuple sites derive the same mapping once per used receiver per
consumer. Do not retain it in the image. Exec describes the in-process
[header and packed elements](../crates/kagari-exec/src/heap.rs).
Runtime asserts them against storage and retains exclusive ownership.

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

For `values[i] += 1`, read a rooted live pointer after excluding null
and immediate words. Check array kind, element tag and unsigned full
64-bit index against the zero-extended count before addressing. Unit
has no bytes but still checks the index. Preserve raw float bits and
signed extension. For a field, mask only irrelevant GC flags. Match
both counts, kind, tag and tuple status and reject immutable writes.
The checked field ordinal selects a bank. Any miss goes to the original
effect with its original PC and inputs before committing. A successful
load and a subsequent store repeat guards at this checkpoint. No
interior pointers survive either branch of a helper transition.

The [storage rule](../crates/kagari-runtime/src/vm/host.rs) checks the
object itself for a Host proxy and follows immutable tuple edges only.
A struct, fixed array or string is neither. An enum is immediate, a
box, or an exact struct or array. A box's contents were checked at
construction. Use the sealed store source to prove these cases, even
inside Host execution. Keep Host values, tuples and unknown carriers
entirely on the Runtime path, including the ordering of index conversion,
retention and range checks. This proof does not permit escaping to Rust,
parking or borrowing. Revisit it if the collector gains write barriers
or an enum can directly wrap another kind of object.

Each row compares adjacent release candidates in its own ABBA session
with opposite orders and frozen micro KBC. Units are ns per iteration.
These controls separate mechanisms. Do not multiply the ratios.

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

Reject the Host flag. Its refresh adds state and misses the common
case of storing an ordinary object inside Host execution. The static
version also reduced data-suite text from 124,252 to 123,352 B.
The earlier field step raised forms preparation from 17.95 to 20.05 ms
and text from 42,096 to 48,208 B. Packed elements added 2,892 B and
1.90 ms in the i32 data-suite pair. Unobserved warm diagnostics showed
only one allocation effect in the 5,000-step field recurrence, down
from 10,002 effects. The 50,003-step i32 array retained one repeat
effect with two inputs, eliminating 50,006 get and 50,003 set effects.
Both runs had zero interpreted entries. On ARM64 the field body grew
596 to 696 B with 34 rather than 40 SP references and a 112 B frame.
The hot loop now reaches `ldr x5, [x0, #8]`, checked multiply/add,
`sdiv`, `msub` and a checked store. For arrays the hot load is
`ldrsw x14, [x0, #8]` after full-width comparisons. Cold packet blocks
grew the body from 760 to 1,348 B at the same frame size. Reducing
those repeated guards and cold blocks is a concrete follow-up.

Independent review prompted shared tail assertions, removal of obsolete
move callbacks and an actual native test that swaps both bank pointers
inside a call. Only the new windows receive the continuation's writes.
The SDK checks alias preservation, original fault PCs, failed negative
and high-bit indices, Unit bounds, i8 and u16 extension, Host escape,
reentry and retained closures. 1 backend, 11 projection, 10 SDK and 17
Runtime tests passed locally. The original structure check found two
long paths and an oversized test. Split the managed projection scenario
at its owner and corrected the imports. Structure, fixture formatting,
workspace fmt, Clippy and diff checks passed. Windows DLL and Linux
execution remain pending. Enum operations, literals, coverage gaps and
remaining callback costs continue in JV02.

### JV02 Enums and remaining effects

Consider two calls that construct `Signed(i32::MIN)` and
`Unsigned(u32::MAX)`. Both use the same 33-bit field at bit 31,
so arithmetic shift right by 31 recovers the correct high bits for
each. The low bit selects an immediate. The next bit indicates a
payload. A guarded projection also checks the 16-bit ordinal at bit
two. Tag range uses the variant count directly, including zero. A
direct application with two empty alternatives and one array reuses
the live array for its sole nonempty variant. A box instead supplies
its own header tag and checked compact field shape. Exact application
identity, not an address pattern, selects the representation. See
[enum lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/enumeration.rs).
Nonallocating constructors publish the destination then retire all
outgoing roots. More than eight outgoing references keeps the helper
to bound unrolling. Actual boxed allocation still belongs to Runtime.

With fixed fields and arrays, paired checked results in ns per iteration
(ABBA release protocol) were 159.90 to 96.22 for matching an existing
box, 209.64 to 147.41 for construct and match, 326.90 to 204.25 for
Option and 344.77 to 201.56 for Result. Data-suite text grew from
123,352 to 132,736 B. Option and Result each retained 100,008 native
entries including the driver and zero interpreted entries. The 75,005
constructors and 100,006 tests per invocation had no general callbacks
left. Surviving calls now dominate these chains.

Move range construction, bound selection and exact scalar, string and
structural hashing into the existing effect projection. Runtime owns
the allocation poll, cancellation, hash plan and semantic result.
A full 12,000-size DeltaBlue diagnostic on the original KBC reached
7,694,252 native entries and zero interpreted on the second invocation,
with 20 range constructions and 40 bound operations. The mixed tests now
exercise unsupported builtin formatting. The first replacement fixtures
omitted the Display import required for i32 interpolation. Corrected
the imports and checked the actual opcode. The retained closed hash
helper now enters natively and still selects the current inner method.

### JV02 Scoped effects and text

A slow field path used to reserve 40 B and emit six stores even for
a reference move. Use the same admitted frame as the interpreter.
Only named scalar inputs are synchronized. Call `effect(runtime, pc)`
and reload the output after a successful status through the renewed
bank. Eliminate the packet, its copy and both sentinel indices.
Independent review caught a reborrow hazard even on scalar self-tail
restart. Refresh on both successful statuses. A backend test changes
the output window at the first effect and observes the raw negative-zero
bits at the next one. A failed callback cannot publish a result.

Against the identical projection with packets, i32 data-suite text
fell from 142,284 to 113,604 B and preparation from 54.28 to 47.52 ms.
The check at the field loop stayed at 6.74 ns. Captured-cell accesses
took 173.75 vs 180.18 ns. Vec push/pop samples overlapped (904.28 vs
895.52 ns). Prefer the smaller ABI and its simpler data flow.

The immutable [constant table](../crates/kagari-runtime/src/code/constants.rs)
now contains the actual slot in a string payload, with a separate lease
per literal. Generated code indexes the executing body's table at
16 × index + 8. The private Sync wrapper is safe only for immutable,
unmarked, interned leaves kept alive by that table. A retained closure
must keep its own table alive. Rejected putting the cumulative pool in
each retained code lease after review identified quadratic table retention
when every edit adds a literal and keeps a closure. Keep the cumulative
pool with the active installation for edges that outlive their code.
The first literal experiment reduced the constant loop from 55.23 to
44.62 ns and string calls from 150.13 to 136.72 ns. Recheck the final
ownership arrangement in the combined pair.

Use compact fields for cell reads and scalar writes. A reference cell
write keeps the Runtime parkability check. Object identity compares
slot words. For strings check the live immutable headers, then use
identity or unequal lengths, followed by a bounded byte comparison
for at most one 4,096-byte batch. The non-unwinding leaf borrows
only the initialized byte ranges from rooted inputs during this call.
No allocation, reentry, callback or escape is possible there. Longer
equal-length inputs still call Runtime, which can poll between batches.
Cell recurrence dropped from 198.51 to 132.31 ns. Same-string and
different-length comparisons fell from 22.92 and 22.94 to 2.79 and
2.80 ns. Distinct equal strings and equal-length mismatches went from
30.71 and 32.19 to 5.76 and 5.60 ns. Each control exercises its own
mechanism. Array and string length calls still use installed Native
contracts. A method name alone cannot authorize an intrinsic.

Local checks passed for 2 Cranelift bridge tests, 11 projection tests,
14 SDK cases, 10 Runtime cases and 3 enabled-cancellation SDK cases.
After extracting the constant module and renewing self-tail banks, four
affected SDK and three Runtime tests passed again. The standalone
`scripts/check_features.py --jit-only` consumer passed both cancellation
policies without frontend dependencies. Structure initially found a
long path and an oversized linker. Both are fixed. Fixture formatting,
structure, workspace fmt, workspace Clippy and diff checks passed. AOT
admission and fallback used test entries. Windows object tests are
target gated and did not execute. Rebuild disposable native artifacts
after the ABI change. No claim of DLL execution or full CI.

The final JV02 diagnostic build with module-local constants and renewed tail
banks emitted 564 B / 64 B / 15 SP references for the source-form field
loop and 1,116 B / 64 B / 15 for i32 array reads and writes (text, frame,
static SP mentions including saves). The Option producer occupied 88 B
without a frame.

### JV03 · Managed arguments and proven receivers

Consider the [unchanged counter](../benchmarks/suites/matched/micro_ops/abstraction.kgr).

```text
counter.set(state + 1);
state = counter.get();
```

Both bodies were native. Each call still copied the arguments into
Scratch, selected a target, created a logical frame, checked the machine
stack, entered another native function, returned through Rust and cleared
the outgoing roots. Each operation took less work than its transition.
A field optimization in caller MIR cannot assume the private getter
or setter definition will remain current after reload.

[HotSpot C2 at jdk-17.0.7+7](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/doCall.cpp)
can specialize a virtual call using class hierarchy dependencies, runtime
receiver tests and uncommon traps. Here an independently verified,
product-local [origin](../crates/kagari-bytecode/src/verify/receiver.rs)
is sufficient for an exact interface view or a generated closure. Look
up the constructor by a binary search of ordered call sites. The exact
vtable selects the Script function. No inference from the runtime table
number, which belongs to the adopted lineage. A parent interface can
give the same slot a different meaning. Keep view changes dynamic.
Read used captures from the current object, even for a single constructor
in a loop. Reference captures, including shared cells, still take the
ordinary route. Retained images, exclusions, observation, Host and
cancellation disable this substitution. The existing image lease is the
validity boundary. No speculative state or additional invalidation graph.

The [projection](../crates/kagari-bytecode/src/native/jit/substitute.rs)
uses the same ordered scalar proof and exact two-instruction setter
predicate as the interpreter. Recover a field offset in the declaring
function's verified layout. Associate at most eight deferred user slots
with already evaluated locals. Require a complete suffix with distinct
destinations in the same basic block. Keep prior staging when this fails.
The [lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/substitute.rs)
uses the current rooted bank and scalar SSA values. A miss reconstructs
the original windows and calls at the original word PC before any store.
On success clear all outgoing roots, bounded at eight here. For an adjacent
read of the same layout and receiver local, reuse the scalar after the
write, including after an ordinary successful setter in the same image.
A branch target, unrelated operation or different local ends that proof.

Take the component-wise maximum depth and bank ends of substitutions
once per caller. Compare once on entry. A false result only disables
substitution, so even an unreachable high-demand site cannot force a
stack error. This cheap rule can miss until a subsequent invocation
and can penalize a smaller site sharing a caller with a large one.
Keep per-site capacity tests as the comparison if that cost dominates.

Local JV00 environment and ABBA protocol, adjacent pairs, ns per iteration.
Each row changes one mechanism. Do not add the percentages.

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

Final fixed interface ranged 4.875–4.892 vs direct 4.600, ordinary
helper 4.558 and generic 4.558. Five ref arguments took 1.562, read-only
closure 1.558 and stateless .938. Field access with a getter was 1.557,
both methods 1.674 and direct 1.441. The separate arithmetic field
recurrence is still 6.746. Polymorphic dispatch (114.10), mutable capture
(149.69) and Vec indexing still need many transitions. No speed claim
for these residual paths.

Unobserved fixed interface went from 5,001 native entries and 5,000
misses on the initial capacity snapshot to one entry, one construction
and 5,000 hits. Both methods went from 100,008 entries to two including
the driver, one construction and 100,006 hits for 50,003 iterations.
All 50,003 polymorphic calls still entered Runtime. ARM64 fixed-interface
text grew from 296 to 436 B with the same 80 B frame and 16 static SP
mentions. CLIF computes the capacity predicate before the loop. The loop
tests it with `tst w21, #0xff` and branches to cold staging on failure.
The success path uses checked `smull`, `adds`, `sdiv` and `msub` without a
call. The two static indirect calls cover construction and the cold path.
The setter/getter body occupies 500 B with an 80 B frame. Whole-suite
preparation for this micro went from 51.12 ms / 122,924 B at JV02 to
50.91 ms / 123,408 B in the last pair (different runs). No demonstrated
compile-time improvement. Boxing the 64 B site limits transient
instructions to 40 B. A mixed site adds 56 B plus four bytes per
deferred source and one byte per mapped scalar type. The 88 B context
is per native activation. These call maps die after compilation.

Independent review covered view adjustment, repeated capture construction,
argument aliasing, cold staging and the setter commit point. The existing
fixed-interface kernel ignores self. Added a used scalar receiver and
inherited method, a changing capture with a rotating receiver and a
cross-module private setter. The latter checks denied admission leaves
17 unchanged and a later division trap leaves the committed -21 visible.
Observed calls retain independent physical entry counts. An initial
projection compile error used an extra reference conversion on the exact
trait view. Removed it. Local default tests passed for 17 SDK, three
Runtime, three projection and one compiler case. After sharing the test
oracle and distinguishing both setter receivers, six affected cases
passed under each cancellation policy. Structure, fixture format,
workspace fmt, workspace Clippy, relative links and diff checks passed.
Full CI and Windows/Linux execution remain pending.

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
Kagari's collector runs at explicit transitions. A generated frame can
hold a short-lived typed shadow if it publishes all roots into Scratch
before any observable operation and never scans the machine stack.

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

Five-scalar ARM64 VCode lost `ldr x7, [x1, #32]` and sign-extended
`w6` directly. Callee text fell 28 to 24 B. Caller text grew 440 to
452 B with a 144 B frame in both. Fast SSA and ordinary SSA produced
the same sizes. Step SSA ranges were 2.320–2.364 and 2.330–2.333.
These private copies would add compilation and storage for precisely
the kernels that already inline faster. Retain the shared C entry and
cold staging. Fast is a private, unstable convention. This experiment
does not validate a Windows register mapping or a new external ABI.

**First independent managed calls.** A caller-owned shadow holds
initialized copies of the admitted callee slots. While native code
cannot collect, the machine stack owns these intermediates. A helper
must hand them to Scratch first. Retain the terminal PC to recover
the reference result from its actual bank. Never reuse that PC as the
parent's terminal. In the first comparison the enum match fell from
105.765 to 5.776 ns. Allowing the verified temporary outgoing slot of
an immediate constructor then reduced Option from 208.06 to 114.05
and Result from 209.20 to 115.59. The non-observed counter for Option
still showed 50,003 Runtime calls to the wrapper alongside 50,003 direct
producer calls. Enum match hit 50,003 direct calls and only two Runtime
entries including the driver. Its caller occupied 700 B with a 144 B frame.

Screen with full frozen KBC, one fresh process per side in each half
of ABBA, one warmup and two samples after the coverage probe. This
is a mechanism screen. The final benchmark uses its own full protocol.
Single-return targets reduced Queens from 1,341.80 to 271.82 ms and
Permute from 1,969.78 to 1,054.51. Richards fell from 3,326.38 to
2,959.27. Towers was flat and List regressed 1,139.13 to 1,182.08.
Both hot helpers have distinct returns. Mapping up to four exact
terminals and allowing effects to publish a pending frame reduced
Towers from 2,221.36 to 1,250.65 and List from 1,180.74 to 726.77.
Storage stayed flat at 1,932.81 vs 1,929.95 ms. Recursion and allocation
still paid repeated Runtime costs. Evaluate chained calls next.

**Adopt chained direct calls.** See the [worked example and ownership
rules](architecture/runtime/calls.md#same-image-machine-calls).
A direct child can itself be a caller, including recursion. Each suspended
native frame owns one 32 B link on Arm64 plus bounded child storage,
never an Actor-wide parallel stack. Only touched direct sites add shadow
slots to the emitted frame. The slots contribute to its measured bound
even on an untaken path. No allocation occurs to publish a chain. It
requires one linear walk to reverse links and one to install the frames.
A child that returns before any helper incurs neither walk.

Restrict each target to sixteen blocks, 64 decoded operations, at most
four return origins, sixteen words per bank including outgoing and the
previous eight-root caller retirement bound. Each expanded site consumes
one or more units of the shared 128-unit caller budget. Exclude certified
scalar self-tail sites. Predeclare compatible compiled targets in wire
order. Resolve recursive references through the same Cranelift module,
with one import per distinct callee per caller. The original call still
handles omitted targets, mixed tiers, retained callers and literal table
changes. There is no independently patched entry or persistent site cache.

At outer ingress bound physical depth by remaining stack less the
outer frame and two 128 KiB margins, divided by the largest complete
machine-frame bound in that image. This can reject a fast path because
of an unrelated cold function. A rejection only selects the checked
Runtime path. At every direct edge check that both banks fit, logical
and machine frames remain, and the initial committed-byte test succeeded.
A trial with four separate counters reduced Option from 114.15 to
14.02 ns and Vec iteration from 453.84 to 164.20. It increased enum
match from 5.84 to 7.23 and total text for that module from 121,612
to 191,284 B. With a single packed capacity word the same module took
66.36 ms / 178,540 B to prepare vs 70.34 ms / 191,284 B. Enum match
fell from 7.14 to 6.08 ns. Each 16-bit lane holds a conservative
15-bit capacity plus a high bit. No checked demand can exceed 32,767,
so each independent subtraction is nonnegative before considering the
high bit. Require all high bits to remain set. Charge only the displacement
to child outgoing slots after checking the full window. Never round up
availability. A demand above the representation goes through Runtime.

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

**Review and recovery.** The initial bridge experiment borrowed the
caller through Execution while attempting a nested mutable borrow.
Borrow the immutable active image separately or pin retained code.
A diagnostic leaf needed correct module visibility and extraction of
stopped state before reborrowing Execution. The production compiler
needs mutable module access for imports. Independent review found that a
completed child PC could survive a later parent trap. Restore the sentinel
immediately after reading the child's terminal. A real two-body native
test checks insufficient machine credit, a successful direct call followed
by a parent trap, untouched result, entry count and the empty link chain.
Reject unrepresentable windows at projection before allocating a shadow.
Review also led to a separate chain test where the first effect allocates,
a suspended caller retains a different temporary, the inner function
commits a write, traps and retries. The forced-collection Runtime case
removes the last non-shadow copy of the dynamic string before publishing.
A separate three-frame SDK path enters interpreted code, invokes Host
and reenters native code allocating more than a heap quota of garbage.
The existing unique Host loan, swallowed cancellation, panic containment,
scheduled drive and retry checks remain in place.

After separating setup, call and continuation lowering, the ARM64
diagnostic worker reads finalized text. Option step is 712 B with a
160 B frame. It loads capacity at +56, subtracts the packed demand,
masks with `0x8000800080008000` and branches. The `bl` at +212 calls
the 88 B producer. Four static indirect calls include the slow edges.
The wrapper still materializes a native result word and the shadow.
On the second invocation, Option and Result each executed one Runtime
entry and 100,007 direct calls with zero VM entries and zero publications.
Fibonacci recorded one plus 21,891 direct entries. Towers recorded one
plus 19,668,001 and 1,201 published frames. List recorded one plus
8,511,001 and 48,001 published frames. Vec indexing still required
50,018 Native calls and 50,004 published frames. Richards still entered
6,579,000 closures. Storage had 9,557,000 ordinary Script calls. Its tree
constructor has a wide outgoing array window and an 18-block body.
These are separate diagnostic counts with instrumentation outside timing.

Local checks passed for four generated-code cases, five Runtime cases,
21 SDK cases, four cancellation-enabled SDK cases, eleven projection
tests and the standalone frontend-free consumer in both policies.
The 512 KiB thread test verifies synchronous and scheduled stack
exhaustion and recovery. Fixed two structure findings by importing
the signature and memory module at their owners. Structure, fixture
format, workspace fmt, workspace Clippy and diff checks passed.
Windows DLL, Linux and exhaustive CI remain pending. No claim of
external ABI support for private experiments.

### JV05 Substituting read-only branches

The producer in `option_chain` reads a value, selects one of two
immediate representations and returns it. The caller tests the variant
and projects the payload. The direct ABI still allocates a shadow, tests
admission and checks a terminal PC for each of two physical calls.

**Where to substitute.** Cranelift 0.137.1's
[inline interface](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/inline.rs#L37-L96)
delegates callee lookup and policy to its client. A temporary pass called
[Context::inline](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/context.rs#L203)
with exact module IDs and signatures, legalized earlier definitions up
to 900 B, 400 CLIF instructions per caller and no recursive revisit.
It eliminated the direct CLIF call but retained capacity, shadow and
counter traffic. In ABCDDCBA order (JV00 protocol) Option went from
11.708 to 11.063 ns at none and 11.171 to 10.388 at speed. At none
preparation rose from 66.2 to 78.0 ms and text from 177,228 to
197,688 B. The chain grew from 812 B with a 224 B frame to 1,472/304.
Speed plus inlining cost 98.5 ms and 196,436 B with a 1,460/352 chain.
The experiment still counted substituted sites in the direct counter.
Discard that diagnostic as a physical-entry oracle and remove the pass.

**Selection before the ABI.** Use the same verified projection and
[lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/region.rs)
for caller and callees. Require a complete set of deferred sources,
a forward-only region with at most three substituted levels, 24 blocks
plus operations per candidate and 128 per caller. Inspect at most 24
units at each rejected site. The allowlist includes pure scalar operations,
root copies, immediate construction, tag and payload operations, field
and array reads. Require no collecting operation, committed store,
dynamic dispatch or poll. The same image and observation conditions
as JV04 apply. Even when a callee has no machine frame, subtract its
logical cost. Compute the maximum cumulative bank ends along the
nested edges. A conservative failure goes through the original call
and only a taken edge can exhaust a limit.

```text
attempt commits items[0] += 1
  enabled -> capacity for wrapper and select_value
               -> SSA parameters, roots and staged payloads
               -> branch, checked read, checked addition
               -> merge result and retire outgoing roots
  any failed guard -> call wrapper at its original PC with original inputs
                       -> exact current body and complete logical trace
```

All intermediate results including roots stay in the caller's CLIF
graph. The backend constructs SSA merges and recomputes liveness and
register allocation once. A miss abandons only read-only work. The
outer write in this example precedes both routes. After independent
review, enumerate the pure enum cases explicitly and direct their
guards straight to the shared miss. The floating remainder leaf cannot
call Runtime. No arbitrary resume maps or inverse dependency graph.

With the same frozen controls in ABBA order, Option fell from 11.530
to 2.499 ns (2.491–2.507), Result from 11.662 to 3.058 and enum match
from 5.973 to 2.940. Option preparation was 65.51 vs 65.73 ms, text
177,228 vs 175,556 B. Finalized Option chain is 596 B with an 80 B
frame and three cold indirect calls. At +0x58 load the capacity, at
+0x78 branch on insufficiency, then select an immediate and extract
its tag. The speed setting gives 532/80. A separate diagnostic after
simplifying the miss edges counted 50,003 successful substituted outer
sites in each of Option and Result, no misses and two physical entries
(one through Runtime) per warm run. The previous total was 100,008.
No additional enum allocation disappeared here. Both versions used
immediates. Vec indexing stayed near 110 ns and iteration near 157.

Full-size screening against the last JV04 timing candidate (ms,
one warmup and two samples in each of four ABBA workers) gave Queens
103.53 to 106.34, List 233.85 to 232.19, Towers 207.60 to 207.94,
Storage 1,945.06 to 1,950.23 and Richards 1,563.29 to 1,554.64.
Queens candidate process medians spanned 103.76–108.92. None shows
a convincing broad gain. List substitutes only 1,500 sites. The two
largest residual call counts in Storage and Richards are unchanged.

**Constant guards after substitution.** With `% 251`, none emitted a
zero branch and a signed MIN/-1 check, then loaded 251 again. Inspect
only verified immediates after truncation to the integer width. Keep the
zero and overflow exits whenever possible, including signed remainder.
At +0x4c the direct loop now has `mov w0, #251`, `sdiv w4, w3, w0` and
`msub w6, w4, w0, w3`. Its text shrank from 240 to 180 B, helper from
400 to 356, whole forms from 54,960 to 54,392 with no extra spills.
ABCDDCBA gave 4.62 to 4.53 ns direct, 4.58 to 4.76 helper, 4.58 to
4.41 concrete generic and 6.78 to 6.69 field. Preparation 23.21 to
23.34 ms. Speed already removed both redundant checks (54,656 B before
and after), but direct remained 5.27 ns. Retain the smaller code at
none. The divide dependency and loop-carried checks remain. This
change has no general throughput claim.

**Reload and live owners.** Extended the JV00 reload probe with an
interface method, a generic choice and a closure combining both with
a version-specific offset. The function behind 16 callers and a loop
changes, then one of 64 cold functions, then a concrete generic choice.
A separate bootstrap changes the interface implementation and callback.
An old saved lambda using `10 + leaf(0)` returns 11 then 12, a new one
102. The old callback retains 10 while observing both new interface
dispatch and subsequent generic edits. A fixed actor keeps the first
behavior. A suspended and a queued Future each yielded 42 and a fresh
one 100. An untouched static initialized on first use after adoption
stayed at 2. Instrument only a weak reference to the actual executable
owner per image. With a lagging subscriber, the initial, preceding and
current owners remained. Removing it released the preceding owner.
Dropping the actor and then the program removed each remaining owner,
which invokes Cranelift's module free. No reuse by index or signature.

On the JV00 host, release SDK with source and jit, one process, four
cycles after bootstrap, all edits rebuilt 205 bodies, 203 with code,
60,488 B. A leaf change took 48.84 ms checking, 1.50 ms admission,
45.53 ms MIR, 4.65 ms emission, 16.41 ms verification, 9.15 ms other
link and 21.57 ms native preparation. Entire staging medians in ms
were 148.00/147.43/147.43 for leaf/cold/generic. Public publish took
234/238/238 µs including old state disposal outside the lock. Adoption
over plain ping cost 24.5/25.6/24.4 µs. The 4,096-step loop took
4.60/4.50/4.44 µs on first call vs 4.13/4.10/4.13 warm. A final
observed invocation had 8,193 native entries and zero interpreted.
Reducing JIT work alone cannot fix full frontend preparation on updates.

A separate six-cycle counting allocator run released a median 355,632
Rust heap bytes per lagging subscriber retirement after subtracting
the actor, range 355,616–355,648. Live allocations including compiler
and instrumentation reached 15,360,269 B after the nineteenth update.
Executable mappings are separate. The three simultaneous owners
account for 181,464 B of function text, excluding page rounding.

Initial entry assertions failed on functions now substituted. Preserve
canonical counts under observation, independently assert reduced warm
counts and use an alternate explicit trap in the backend child to keep
the real-machine terminal check. The new failure case checks frames
one and two, wrapper and leaf PCs, high unsigned bounds, an untaken read,
overflow and exactly one prior write. Local generated/Runtime/SDK and
cancellation subsets passed (4/5/25/3), as did fixture formatting,
structure, workspace fmt, Clippy, links and diff checks. No new unsafe,
serialized representation or public policy. Cross-target CI is pending.

### JV05 Remaining call edges and terminal commits

**Wider direct calls.** Storage's 18-block tree constructor exceeded
the old caller limit and the target budget. Expand from 16 to 32 blocks,
64 to 128 decoded operations, 8 to 16 outgoing roots and 16 to 32
slots per shadow bank. Keep four terminal PCs, the measured machine
bound, the smaller substitution cap and the per-caller budget. The
largest reusable window is 520 B plus one link. With unchanged input,
full-size Storage fell from 1,973.63 (1,971.83–1,975.44) to 1,321.31
(1,308.53–1,334.09) ms. One Runtime entry, 9,559,001 direct machine
entries and 5,463,001 publications on a warm run. The 5,461,000
allocating array operations remain. Keep the wider bound and check
generated size at scale. No unbounded recursive expansion.

**Mutable captures.** The shared exact-constructor proof identifies
the generated body. Read its checked live capture tails afresh, references
then scalars, before the corresponding user parameters in each bank.
Keep the receiver and any Cell allocated. For example, a lambda adds a
captured array element, a scalar bias and an argument to a captured
variable, stores and returns it. A read of the current Cell must see
changes made between calls. Its write can be substituted only at an
outermost return with no remaining fallible edge. Allow a final reload
of the very same receiver and field by forwarding the committed bits.
A nested write cannot be rolled back to an enclosing call. Every other
unhandled closure keeps the original bridge with complete arguments.

On frozen ABBA controls mutable Cell took 156.70 to 3.01 ns, scalar
capture stayed at 1.60 and stateless at 0.96. The matched recurrence
fell from 140.44 to 6.89 ns vs VM 72.58. Preparation 23.60 to 23.91 ms
and text 54,860 to 55,160 B. The caller grew from 308 to 608 B at the
same 80 B frame. Its AArch64 loop now checks both headers, loads live
payloads, computes with checked exit edges, then executes
`str x7, [x1, #8]` and extends the result directly. The diagnostic
measured 5,000 successful regions, one JIT entry and one allocation
each for the Cell and closure. No per-iteration callback. The separate
micro recorded 50,003 substituted calls. Vec for-each stayed at 331 ns.

**Dynamic callbacks.** Reuse the interpreter's exact active signature
proof for the native bridge. The heap prunes its weak callable keys
before reuse. Require the same image, caller and slot. Named targets
resolve afresh. Retained targets use the full selection path. Preserve
capture reads, reservation and machine-stack checks before commit.
No extra cache or change to generated ABI. On this isolated change
Vec for-each took 329.57 to 305.91 ns, full Richards 1,574.34 to
1,364.76 ms (1,362.63–1,366.89) and DeltaBlue 670.44 to 660.11 ms.
Richards still makes 6,579,000 closure calls. The extra signature
check was only one part of the transition.

Independent review checked window placement, captured prefix order,
terminal-store eligibility and cache invalidation. Strengthened the
actual generated tests with separate observed and warm counts. Added
a mixed capture and argument case. It first publishes 16, then reads
21 through the updated Cell and 16 through the array to yield 53.
An overflow in the second invocation keeps 16 and reports the inner
addition. Local checks passed for four backend, five Runtime, 26 SDK
and five cancellation cases plus fixture format, structure, fmt,
workspace Clippy and diff checks. Cross-system matrices remain in CI.

Eleven projection and two callable GC lifetime tests also passed.

### JV05 Installed scalar reads and the compilation handoff

For `values.read(i)`, the verifier proves the caller slots and the
exact imported signature. Only installation can authenticate a Buffer
provider and its backing element representation. The SDK previously
consumed the whole seal and compiled before that information existed.

```text
verified product -> project reachable JitBody slots once
                 -> consume product into Runtime layouts and prepared PCs
installed Native -> authenticate operation, adapter and result, relocate
                 -> specialize exact projected PC -> compile owned input
```

Runtime requests the existing Bytecode projection only for opted-in
JIT. It hands the SDK a borrowed slice of those owned bodies. This
replaces the whole-product preparation API, keeps Runtime independent
of compilers, and makes the same immutable input usable by a worker.
The exact native test shim now checks the original decoded program
before linking and the projection on entry. A test-only AOT shim still
called the old interface and initially failed to build. Supply its
canonical AOT projection explicitly. The production AOT path is unchanged.

Replace three opaque internal scalar thunks by an explicit operation
chosen by the same installed adapter. Also admit sealed Buffer capacity
and non-Unit scalar reads. Retain all other providers including arbitrary
Host and Native callbacks. Never infer an operation by user-visible
name or signature. The lowering reuses checked element addressing,
full-width unsigned bounds and canonical extension. The staged receiver
stays rooted until successful publication. A failed guard leaves the
original call and its outgoing banks intact. A retained caller cannot
assume its provider is still active. The separate invocation flag also
requires no Host scope, pending reentry failure, observation, exclusion
or execution cancellation. The JIT context appends one byte plus padding.
It contains no persisted fact. No portable artifact embeds an address.

Two isolated ABBA runs on the JV00 host (ns per unit) used the same
post-link preparation control. Initially require one spare logical
frame as a conservative current-image witness. Vec indexing fell from
111.13 to 14.26, get from 168.61 to 22.30, iteration from 154.95 to
50.82, each from 301.54 to 201.59. Index preparation rose from 73.02
to 74.61 ms, text 198,864 to 203,980 B. String through a function
fell from 43.78 to 2.76 but string constants and direct Buffer reads
remained near 42. Neither needs a child frame and neither grows the
frame vector. Separating eligibility from spare capacity reduced those
two from 42.01 to 2.28 and 43.00 to 2.18. Index stayed at 14.34,
iteration 51.23. The Buffer product now uses 203,572 B and 75.32 ms.

Buffer read is 568 B with an 80 B frame. The fast path reads
`ldrb w0, [x24, #96]` and extracts the upper 32 bits of the header
before scaling the checked index. Warm Buffer and Vec indexing each
retained nine Native setup operations, down from 50,009 and 50,018.
Index published four frames instead of 50,004. Iteration published
12,504 instead of 62,504. Both string forms eliminated all 5,000 Native
transitions. A signed Buffer read at one logical frame and a rejected
index of 2^32 + 1 exercise the same adapter's fault PC and recovery.

Independent review prompted a machine-code test with a rejecting callback
and zero frame credit. It checks the live root and retired outgoing root
on success and no retirement on an inactive or out-of-range read. The
SDK witness checks the exact decoded PC, source and subsequent reuse.
Also check the retained shim's original word starts, reject populated
holes and exclude non-scalar primitive carriers at both boundaries.
Local tests passed for 18 Runtime, 18 SDK, two cancellation and two
generated-code cases, including the AOT fallback shims. Focused reruns
passed after the PC and recovery additions. Standalone JIT consumers
passed with cancellation off and on before the last table validation
tightening. Structure, workspace Clippy, fmt, links and diff passed.
Windows DLL and platform matrices remain pending.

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

Measured separate disabled, local back-edge, shared fresh/direct
entry, saturated shared and outer-drive counters in ABCDEEDCBA order.
The temporary ARM64 experiment incremented a saturating drive-local
word on backward jumps and taken counted latches. The table experiments
used relaxed per-body atomic increments in a fixed test table. They
sample admitted entries and skip substituted calls. This measures
overhead in a single actor, not contention. VM array i32 read/write
took 10.50/10.92/10.54/10.54/10.69 ns, Cell capture
62.08/62.72/61.59/61.95/62.11 and direct arithmetic
12.23/11.05/12.31/12.48/10.88. Code placement and process variation
can dominate. No consistent case for touching the assembly hot loop.
Prefer one sample per fresh drive including synchronous reentry and
native-to-interpreter boundaries. This deliberately misses internal
interpreter-only loops in a single invocation. No OSR. A sole long
running function cannot repay compilation during that invocation.

**Production model.** One saturating countdown byte per projected wire
body across actors. Ignore unsupported bodies, observation, exclusions
and retained frames. Sample eight entries for a projected loop and 64
otherwise. The lower threshold targets repeated iteration without
charging a counter every trip. These are initial heuristics. One
successful decrement to zero submits a weak request to a queue of eight,
one compiler per opted-in engine. A full queue backs off eight samples.
The worker moves a root and reachable unclaimed direct targets out
of this lease's remaining projection exactly once. Preserve indices,
including holes for previously consumed targets. Each batch admits
128 bodies and 8,192 units including slots, blocks, instructions and
switch entries. Omitted calls retain their Runtime fallback. Cap at
16 successful batches, 8 MiB function text and 8 MiB entry tables per
lease. The table and text limits apply at installation. Page rounding,
temporary compiler work, projections and multiple independently live
leases are outside them. Building one dense slot table per batch is
linear in the number of functions, with up to 16 retained. Selection
avoids cloning a second verified program. Cold bodies retain projected
input. Do not promote a large cold corpus proactively.

```text
engine queue -> one worker
actor -> sample exact current body -> bounded request (Weak)
worker -> claim projection -> release strong target -> compile privately
       -> upgrade exact target or discard -> validate slots, text, owner
       -> install image and release-store selectors -> publish generation
execution ingress -> acquire worker generation -> admit and invoke
                  -> use the same cutoff across callbacks and old leases
last lease -> cancel active job, release all owned batches
last sender -> disconnect queue -> worker exits
```

The first implementation let a cold activation use full native dispatch.
Before compilation Vec index took 4.42 ms vs VM 3.70 and Cell 4.88 vs
3.05. The resulting suppression of batched interpreter calls is material.
Keep cold activations entirely in Tier 0. With no current batch this
also interprets retained old bodies while still using their exact leases.
The second candidate latched only that Boolean. Independent review
identified a race between reserved-call stack checks and entry when
later batches arrive. Freeze the worker publication counter at each
synchronous, scoped Host and scheduled ingress. All batches in the same
lineage share this order. An old body never sees a newer batch than
the one admitted for this execution. No live raw address is patched.
Individual job cancellation cannot suppress future batches. Queue and
compiler errors leave Tier 0 usable, with one bounded diagnostic.
Required entry always uses eager admission. Dropping the last sender
disconnects the worker without blocking a publisher on compiler work.

**Break-even.** Four independent processes per frozen JV00 micro KBC,
VM/eager/tiered rotated and reversed, fresh engines, same release host
and check values. Time the complete named invocation, including its
root entry. Each worker checks every answer. First is separate from
the median of eleven steady calls. Backend time is measured around
Cranelift compilation. The following medians are ms. Startup includes
backend initialization and link after artifact decoding and verification
(about 50–53 ms common). Break-even estimates wall time, starting at
link, using actual elapsed time through first native use then the warm
difference from VM. It excludes teardown and concurrent CPU cost.
Counts are whole invocations of about 50,000 iterations each.

| Workload | Startup VM/eager/tier | First VM/eager/tier | Warm VM/eager/tier | Compile eager/tier | Tier bodies/bytes | First native | Break-even eager/tier |
|---|---|---|---|---|---|---:|---|
| Option | 7.25/67.68/7.68 | 4.47/5.72/4.45 | 4.438/.124/.124 | 59.99/.759 | 3/1116 | 9 | 16/9 |
| Packed array | 7.25/67.48/7.72 | .508/.175/.508 | .498/.155/.154 | 59.90/.618 | 1/1116 | 10 | 176/11 |
| Vec index | 7.47/74.11/7.93 | 3.68/6.06/3.70 | 3.680/.695/.695 | 66.20/1.676 | 6/4124 | 9 | 25/9 |
| Cell closure | 7.23/65.05/7.64 | 3.07/5.67/3.07 | 3.063/.147/.147 | 57.52/.588 | 2/912 | 9 | 22/9 |
| Buffer | 7.58/74.83/7.95 | 1.08/.126/1.08 | 1.072/.108/.104 | 66.85/.422 | 1/568 | 9 | 70/9 |
| Vec each | 7.58/74.24/7.92 | 11.83/10.94/11.85 | 11.819/10.096/10.247 | 66.29/3.024 | 11/8216 | 9 | 40/9 |

Warm tier process medians ranged .1241–.1243, .1534–.1546,
.6948–.6955, .1468–.1475, .1035–.1069 and 10.2408–10.2548 ms.
The backend recorded 11, 11, 1,100,044, 11, 11 and 2,681,294 physical
entries across eleven warm calls. Partial tiers can still interpret
callees. Do not use this as pure-native coverage evidence. One-shot
calls remain cheaper to prepare with the default interpreter. Very
short scalar leaves may never recover entry overhead even when hot.

**Multi-version experiment.** Repeated the JV05 205-body probe with
five cycles plus bootstrap, real weak executable owners and separate
clock probes inside publication and around module free. After first
installation the tiered loop compiled just one 296 B body per version.
Median compiler time was 247 µs in the background vs 22.18 ms eager
for 203 bodies and 63,252 B. Link was 9.09 vs 31.37 ms. Median public
publish including disposal and instrumentation was 295 vs 292 µs.
Measured critical sections were around 83 ns in both, close to timer
resolution (one zero sample). Adoption plus ping was 5.29 vs 20.17 µs.
Loop first use was 59 vs 4.50 µs and warm use 4.084 vs 4.083 µs.
Observation forces canonical calls. The final observed tiered run
entered one native and 8,192 interpreted bodies vs 8,193 native eager.
All old and new callback, Future and actor assertions survived. The
seventeen owners in each run became unreachable at the expected lease
boundaries. Actual module free medians were 10.79 vs 23.50 µs.
A separate counting allocator measured 447,306 B retired after removing
the lagging actor cost, more Rust heap than eager JV05 due to cold
projections despite the text reduction. Avoid cross-version sharing
until its savings justify proving unchanged transitive edges and linked
metadata. Incremental frontend replacement remains a larger opportunity.

The standalone artifact consumer executed an actual cold-to-native
transition with both cancellation policies. Six SDK and seventeen
Runtime tests passed including two concurrent actors, late output,
optional compiler failure, a real native call after adoption, queue
pressure, cancellation, bounded work, exact entry exclusions, Host,
recursion and shutdown. Three cancellation-enabled SDK cases and
two strengthened ownership tests passed. Fixed an initial structure
finding by importing the thread builder. Workspace Clippy, structure,
fmt, links and diff passed. No new production unsafe code. Full CI
and other native hosts are pending.

### JV07 Fixed allocations

**Isolation.** The same M1 Max release controls, ABBA fresh processes,
one warmup and two measured full workload calls per process, separately
instrumented for work. Raising the immediate enum constructor's
outgoing cleanup bound from eight to the direct-call bound of sixteen
removed 15,017,000 effect callbacks in Storage (1,286.57 to 858.53 ms).
This changes eligibility only. The next control still executed 5,461,000
reference array effects. The inputs were live, frequently escaping
through child arrays. General elimination would lose observable edges.

**Adopted.** Like [OpenJDK 17.0.7+7 MemAllocator](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/shared/memAllocator.cpp#L246-L344),
separate a local reservation from refill and initialization. Kagari
has swept pages with holes and a per-actor physical quota. The GC owns
the size class, occupancy, last valid bit, page list, pacing and charge.
At link, use the [actual layouts](../crates/kagari-runtime/src/heap/storage.rs)
for at most twelve tail words. The one optional leaf pointer in
`JitVmCtx` is enabled only on the active epoch-zero fast route.
This also preserves the weak struct generation table after reload.

```text
[Saved { values: value, divisor: divisor }]
  -> exact linked class and header for each allocation
  -> existing page?  no -> original effect, publish pending frames, poll
                    yes -> charge stride, write header, edges, scalars
                        -> publish destination, retire outgoing roots
```

Between a successful reservation and publication there is no observation,
fallible operation or safepoint. No reference is held solely by an
unreported register across collection. The pending native stack remains
private across the reservation leaf. Host, observation, exclusion,
retained frames and enabled cancellation preserve ordinary execution.

**Results.** With the wider enum bound in both arms, Storage went from
877.30 [872.14,882.46] to 267.20 [264.51,269.89] ms and Bounce from
146.62 to 132.27 ms. Warm Storage reported 5,374,001 reservations and
88,000 ordinary allocations including one Struct, 346,432,016 charged
bytes, 1,500 collections and 524,384 peak charged bytes. Pending frame
publications fell from 5,463,001 to 310,001 at the same direct entry
count. At the JV00 micro settings, short-lived Struct went from 41.055
to 6.490 ns, boxed enum construction from 41.246 to 7.845 and Vec
iteration from 52.412 to 30.892. Respectively 50,003 / 50,004 / 6,254
physical allocations, 800,048 / 800,064 / 200,160 charged bytes and
3 / 3 / 1 collections remained. Peak charged bytes were 262,144 each.
The Struct program paid 66.81 to 71.51 ms eager preparation and 179,280
to 192,172 text bytes. Timing preceded moving the identical header and
class calculation into the allocator. Final controls include that move.

**Rejected.** Loan the actual active page bitmap word, free mask,
stride, base, live counter and limit until the next transition. Generated
CLIF consumed a set bit only when another remained. ARM64 used
`rbit`, `clz`, address arithmetic and three accounting stores.
A single-class loop avoided 48,785 of 49,796 leaf calls. Struct improved
from 6.473 to 4.331 ns and boxed enum from 7.857 to 5.072. But only
1,287,001 of 5,374,001 reservations avoided the leaf on mixed Storage
(268.15 to 264.99 ms). Bounce gained 0.4%, Vec iteration 1.9%.
Struct loop text grew from 496 to 604 B at the same 224 B stack bound.
Enum program preparation grew from 73.74 to 80.59 ms and text from
196,792 to 214,652 B. Removed the seven-word mutable loan and all
generated allocator bookkeeping. Keep the simpler leaf and target
non-escaping instances instead.

Independent review found no charge or layout mismatch. Clarified the
compiler's unsafe leaf contract and strengthened mixed initialization,
collection, fault PC and recovery with three packed arrays and a mixed
tail filling an 80-byte quota before the next reference array. Alternated
ordinary and native reservations over all seven page strides through the
last slot, sweep and reuse. Forced allocation failure and pacing preserve
the canonical path. Nineteen Runtime, four Cranelift and seventeen SDK
tests passed, including a rerun of the strengthened SDK test. Restoring
the prototype's predecessor with old timestamps briefly reused a stale
release dependency referring to the removed cursor. Rebuilding the
affected inputs fixed the diagnostic build. Structure, fmt, Clippy,
fixture format and diff passed. Windows DLL and full CI remain open.

### JV07 Eliminate a fresh receiver

In `read_struct(ShortLivedStruct { payload: state + 1 })`, MIR cannot
assume that a reloadable ordinary call will always be a getter. Earlier
MIR replacement of local projection-only tuples, enums and immutable
uses remains independent. Compare C2 17.0.7+7
[escape proof](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/escape.cpp)
and [scalar replacement](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/macro.cpp).
Kagari does not reconstruct virtual objects at arbitrary safepoints.
A sparse, seal-only pair of u32s identifies a constructor whose receiver
slot has just one static read, the adjacent outgoing move. Count checked
effects with a saturating byte per reference local in candidate functions
only. Reject local array input ranges conservatively. Do not serialize
these facts or retain them in Runtime. No extra read work is charged
against the artifact admission limit. Cancellation checks bound the scans.

Projection requires one unsplit block ending in the exact scalar stage,
constructor, outgoing receiver copy and admitted getter. No hidden
receiver, reference fields, or intermediate effect. The source local
still holds the last staged field selected by the callee. On success,
retire the old destination and outgoing roots and use that scalar.
A miss first stages that same value, executes the original constructor
and then the original call. Arithmetic and prior effects never replay.
A second use, including a possible alias, defeats the proof.

ABBA at JV00 settings, against the GC leaf, gave 6.573 to 1.040 ns
[1.037,1.042], preallocated control 1.586 to 1.594. Eager preparation
72.235 to 72.065 ms. Release ARM64 loop text 496 to 368 B and stack
bound 224 to 208 B. The checked `adds` and admission comparison remain.
The `blr` reservation, header and payload stores, shape check and
reload vanished from the hot path. Unobserved counters showed 50,003
getter hits and zero allocations, bytes and collections after warmup.
A cold run retained 50,003 allocations and three collections. This is
specific to a complete non-escape proof. Boxed enum consumption by
a branch and Vec iteration stayed within 1% here.

Independent review confirmed exact declaration/layout matching across
modules and the same-block and observation constraints. Added a second
field, a differently ordered read and a one-frame miss. A static object
filling the quota distinguishes elision, observer materialization and
multiple uses. Verified result, fault kind, exact constructor and call
PCs, pending collection and retained closure dispatch. Four regular SDK,
two cancellation SDK and eleven bytecode tests passed.
Structure, formatting, workspace Clippy, fixture checks and diff passed.

### JV07 Installed Buffer and square root operations

**Attribution.** Count by relocated Native slot, direct target and
closure caller in a diagnostic worker. NBody's remaining 2,500,010
Native calls were square roots. Havlak and DeltaBlue used reference
Buffers. JSON included 2,848,100 slices. Richards called closures
from the scheduler 6,579,000 times. Changing active frame lease clones
to conditional borrowing and sharing native selection alone gave
245.78 to 245.81 ms NBody, 1,373.62 to 1,371.54 Richards, 2,230.17 to
2,196.50 Havlak and 998.70 to 998.28 JSON. Native recurrence was
49.65 to 49.61 ns. Removed that experiment.

For a genuine Host control, reuse the SDK JIT Host fixture's Driver,
unique loan and reentrant-capable adapter. In a separate non-reentering
mode increment attempts through HostCtx and return the matched i32
recurrence. Run 50,003 calls per loop, fourteen invocations per worker
with varying initial state, observe the first, discard the first three,
check every answer against Rust and check entry counts. Median across
four processes each, VM 112.96 ns and JIT 125.85 ns. The lease trial
gave 113.86 and 125.31 respectively. This is separate from the two
source form labels using the same ordinary Native adapter.

**Adopted.** Preserve the JV05 installed-identity rule. Add exact
reference reads and unit-returning writes of supported elements. Match
the result bank in the linked body. A vacant element takes the original
call, a live edge becomes a local root before cleanup. Check shape,
unsigned index, encoding and non-null operands before committing a
store. No Host access is permitted, so neither storage rejection nor
parking checks have observable work. No destructive bulk operation is
split. In the same full ABBA protocol the isolated change gave
637.01 to 476.21 ms DeltaBlue, 2,206.50 to 1,192.70 Havlak, 992.75 to
938.54 JSON and 730.69 to 672.99 CD. Vec push/pop was 446.46 to
404.68 ns vs VM 312.99. Packed Buffer read varied from 2.13 to 2.22.
Warm Native calls fell from 14,741,123 to 2,276,326 for Havlak and
2,580,961 to 108,443 for DeltaBlue. Corresponding publications fell
from 13,861,838 to 5,377,217 and 1,873,161 to 829,191.

The bundled exact sqrt adapter supplies a width. Preserve ordinary
typed input decoding, return adaptation and cancellation in Runtime.
Only a linked banked call with scalar destination can execute CLIF
`sqrt` using the matching float width. There is no reference receiver.
Cranelift 0.137.1 has [AArch64](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/aarch64/lower.isle#L566-L569)
and [x64](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/x64/lower.isle#L2765-L2768)
rules. The isolated prototype moved NBody from 245.29 to 97.02 ms
[96.90,97.15] and CD from 673.65 to 665.34. Independent review led
to retaining scalar decoding instead of truncating invalid f32 inputs.
Keep the ordinary output codec for adapted results. Final diagnostic
text contains `fsqrt d0,d22` at +0xb04 and `fsqrt d23,d16` at +0x7f4.
One outer entry, 250,016 direct entries, zero Native calls and no
materializations in warm NBody.

Five SDK, two backend, eight Runtime and three cancellation SDK cases
passed. After separating physical bank loads from region operands,
reran both backend and three SDK tests in both SDK cancellation modes.
A callee returns an array read out of a Buffer. Only the result window
retains that edge across collection. Check high-bit write failure,
vacancy, committed caller state, recovery, signed zero, rounded bits
and negative domain. Structure, fmt, Clippy, fixture and diff passed.

### JV07 Promote private loop fields in MIR

`counter.value = (counter.value * 3 + 7) % 251` already forwarded the
subsequent read in the same iteration. The read on the next back edge
still loaded a heap word. Before local promotion each use loaded its
receiver from a local. After promotion and copy folding all three uses
named the original constructor. This makes SSA use accounting in MIR
cheaper and applicable to every backend.

[Rust 1.90 MIR SROA](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/sroa.rs)
classifies escaping places before decomposing locals. Kagari has shared
mutable objects. Restrict this extra pass to a fresh single admitted
scalar field whose complete SSA use count equals its direct field
access count, including at least one store. A return, call argument,
extra copy or edge transfer defeats the proof. Require a same-module
ordinary function. Defer inherited or relocated access to independent
admission. Exclude suspension and independently observed statement
stops. Keep existing checks on the initializer and every field value.

[Temporary homes](../crates/kagari-mir/src/passes/memory/constructors/private.rs)
let normal dominance placement compute joins, back edges and parallel
inputs. The additional placement pass shares one soft ceiling of a
quarter of remaining work across functions. Scans and rollback debit
the hard work budget. Temporary homes fit in already allocated verifier
bitset words. Discard every synthetic home on both completion and skip.
Only edited functions repeat placement. No metadata is added to KBC.

Independent review found that a skipped placement could leave a new
local operation outside the declared effect set. An unreachable block
reproduced `MissingEffects` during verification. Require the whole new
suffix to be promoted or restore the original instructions. Verify
the original constructor and write after skip, the same loop with an
alias, an observed constructor stop and the incoming scalar on each
edge without the alias. A synthetic same-module fixture initially
lacked its nominal declaration. Supplying the private contract fixed
its independent admission. Twenty MIR and four SDK tests, structure,
fmt, workspace Clippy, links and diff passed.

With fresh compilation of the source forms, ABBA before and after
the initial implementation gave 6.796 to 4.663 ns. After the above
restrictions the comparison was 6.658 to 4.596 [4.575,4.617] vs direct
4.679. VM 13.35 to 10.76 vs direct 10.68. Frozen pre-optimization KBC
cannot benefit from a source pass. Keep both forms of control.

### JV07 Ordinary provider handoff

Publishing the caller PC selected a checked record. Decoding that same
word again and routing a Native call through dynamic Script dispatch
was avoidable. Borrow the active image for this transition, pin retained
callers separately, reuse the published record, keep the original
provider admission and result handling. Closure and interface selection
now accepts banked arguments only and needs no unsafe function. Preserve
Host authority, callback panic containment and the sticky reentry exit.
Share one output decoder. Inline direct carriers there and keep aggregate
encoding and boxing in a separate reference helper.

ABBA on source forms reduced the Native recurrence from 49.83 to 38.18
ns and Vec for-each from 186.02 to 173.66. A subsequent ABC/CBA screen
gave 38.29 with a dedicated one-word copy and 38.01 with the standard
slice copy. Keep the latter. Using Runtime banks for every body containing
a Native operation gave 36.01 but interferes with independent scalar
self-tail admission. Reject that coarse policy. In a further balanced
four-way screen, forcing inlining of the whole handoff changed 37.88 to
38.13. A duplicate path for plain scalar providers got 33.13 and
inlining the return codec gave 33.65. Delete the duplicate.
After splitting the reference work, ordinary Rust heuristics gave 37.97,
inlining the direct codec 34.19, also forcing the call 33.89 and forcing
the entire adapter 32.30. Keep only the focused codec hint. VM benefited
too, 21.48 to 18.33. This still leaves an expensive physical transition
per short Native computation. The genuine Host control was 110.33
[110.01,110.58] vs VM 110.74 [110.57,118.14] ns with the selected
implementation. Treat this as comparable throughput.

Ten SDK, twelve Runtime and five cancellation-enabled SDK tests passed,
including reference codecs, Native callback roots, retained versions,
machine stack exhaustion, reentry, panic and cancellation. Structure,
fmt, workspace Clippy and diff passed.

### JV07 Dynamic callbacks and linked targets

A wrapper taking a function value can pass it on to `for_each`. The
constructor proof in JV05 cannot follow this value across arbitrary
callers. Its identity is still available in the existing weak table.
Use the guarded alternatives and effect boundaries discussed in JV05.
Unlike a profile-driven inline cache, the finite list comes entirely
from the verified image. No miss installs code or patches a target.

[Project the image](../crates/kagari-bytecode/src/native/jit.rs) once.
Index synchronous generated functions by exact signature for at most
eight user parameters. Store one overflow marker per oversized group.
Drop the index immediately. Keep the original exact-constructor rule
first. Give dynamic alternatives a total allowance of eight per caller
inside the existing 128-unit budget. Each alternative must satisfy
the original direct bounds. Charge the group in the tier work budget
too. Signature matches do not make a body hot.

A leaf lookup given the rooted local index returns the active generated
body or a miss. It cannot collect, reenter or retain an address. The
generated comparison selects the capture layout. Both ordinary direct
calls and eligible branch substitutions can use the live prefix.
[Publication](architecture/runtime/calls.md#same-image-machine-calls)
revalidates the target. No inline cache, new heap edge, extra link
word or second closure ABI. A missing batch member always keeps its
ordinary path.

On frozen micro products, ABBA reduced Vec for-each 170.145 to 53.717
ns with a four-target cap. Text grew from 219,584 to 219,908 B and
preparation from 79.475 to 80.172 ms. Vec iterator stayed at 30.3 ns.
Full workloads used fresh processes ABBA, observed preflight, one
warmup and two samples. Richards fell from 1,279.79 to 484.31
[481.66,486.97] ms. In separate warm diagnostics all 6,579,000 closure
bridges became leaf lookups. One Runtime ingress, 24,074,701 linked
entries and 1,021 publications remained. Havlak fell from 1,155.22
to 994.94 ms. DeltaBlue barely moved (442.90 to 442.21). Its iterator
alone still called the bridge 1,812,211 times, including 1,440,160
calls to a three-instruction lambda. The signature overflowed four
targets. Allowing up to the same caller total of eight gave 439.36
to 213.85 [213.75,213.96] ms, Havlak 1,002.75 to 1,004.88. Keep eight.

**Missing targets.** Raising projection eligibility from 128 to 192
operations and four to eight returns changed JSON/CD/DeltaBlue by
0.4/1.2/2.1 percent. Reject. Projection already marked 2,582,100
JSON reads and 1,094,472 CD voxel tests as direct. Neither workload
missed the warm capacity guard. The backend separately excluded
large blocks and all literal users from predeclaration. Relaxing
only its block caps gave CD 608.47 to 405.46 ms, JSON 864.26 to
864.77. Restricting all calls to their own module to permit literal
loads gave JSON 853.42 to 634.54, CD 609.26 to 405.08.

Keep one size policy at projection. Predeclare every compiled body.
A declaration is needed anyway. Derive the optional constant-table
owner from the first projected literal in that body. A single
verified body uses one module. Match this index against the actual
outer invocation on each linked entry requiring literals. The field
fits the alignment gap after the primitive flag. Other targets require
no comparison and can still cross modules. Canonical AOT, observation
and cancellation retain original calls. Never embed a table address.

Against the four-target variant with the old exclusions the combined
implementation gave 871.56 to 629.07 [627.98,630.16] ms JSON, 615.29
to 409.02 [403.20,414.84] CD and 445.53 to 211.94 [210.13,213.74]
DeltaBlue. Independent review checked weak lifetime, prefix placement,
actual table owner, cancelled and missing tier targets and stack limits.
The first build caught a missing module argument for field substitution
and a CLIF immediate type mismatch. Fixed both. Two backend, eleven
projection, ten Runtime, twenty-six SDK and five cancellation-enabled
SDK tests passed. The dynamic callback test changes capture layout,
allocates across collection and traps after a write, then retries.
The backend checks a table mismatch and a parent trap after a matching
call. The SDK checks distinct outer and inner strings through the
literal-free wrapper. Structure, fixture formatting, fmt, workspace
Clippy, links and diff passed.

### JV07 Final independent review and tier limits

Independent reviews of direct calls, tier publication, retained frames
and source-free boundaries found no outstanding correctness blocker.
One resource issue remained. After installing the sixteenth batch
the worker could keep accepting other roots, recounting the text in
each sparse image and retaining projections it could never compile.
Cache immutable entry and text counts once per installed batch. This
costs two machine words per reserved batch in tiered mode only. Job
selection and stats now scan at most sixteen summaries. On permanent
batch, text or table exhaustion the worker drops unused inputs and
disables just their counters. In-flight jobs see no input. A single
oversized batch leaves smaller future requests possible.

A deterministic consumer fills the last batch with a waiting root,
then tries a cold root. Neither can compile. Earlier and last entries
remain selectable. Three Runtime and two SDK tier tests passed.
After replacing a long module path, structure, fmt, workspace Clippy
and diff checks passed. This does not change eager JIT or VM policy.
