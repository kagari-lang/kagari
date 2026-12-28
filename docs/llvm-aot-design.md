# LLVM AOT for Kagari

**LLVM backend and deployment, LA00–LA09.** This plan owns LLVM
lowering, optimization, target linking, Static and Reloadable delivery,
library lifetime, async execution and performance. The [unified migration](native-execution-architecture-design.md#migration-and-acceptance)
owns shared execution contracts. [NA06](native-execution-architecture-design.md#na06-llvm-integration)
protects existing consumers when those contracts change. LA delivery
proceeds independently of NA acceptance.

**LA02 deployment is still open.** The Static Windows producer publishes
scalar and selected managed bodies. Cross-linking on macOS and host-side
execution tests are not Windows DLL execution. Reloadable LLVM, compiled
resumes and the remaining LA03–09 gates below are not delivered by that
subset. See [current coverage](spec/aot.md#supported-deployment).
[AOT deployment](spec/aot.md), [native code generation](spec/codegen-backend.md),
[execution](spec/execution.md) and [module activation](spec/module-activation.md)
remain authoritative. This proposal covers offline production builds.

## Product decisions

Compile on a build machine and ship target-specific machine code. A serving
host uses the Kagari Runtime and its precise, nonmoving GC. It needs neither
LLVM nor a source compiler. Optimize for steady-state performance, reliable
startup and predictable updates. Report the cost paid by the build machine
and the size and lifetime of deployed images.

- Support **Static AOT** and **Reloadable AOT** through one producer and
  execution contract. A server that needs live patches chooses Reloadable.
  A fixed installation can choose Static to expose more direct calls.
- Keep Rust embedding, typed Host access, script object identity, closures,
  interfaces, async behavior and cancellation in both modes. Initially
  keep the interpreter for unsupported bodies and scheduler-driven work.
- Keep GC in both modes. A standalone executable can link the Runtime,
  collector, required library code and metadata into the application.
  Only consider removing the interpreter when every reachable route has a
  supported implementation. No separate unmanaged language subset is planned.
- Honor the [integer overflow policy](#integer-overflow-policy) carried
  by the verified graph in every build.

### Three independent choices

| Choice | What it controls | First deployment |
| --- | --- | --- |
| Update mode | Whether the installation accepts script successors and which targets may be fixed | Static first, then Reloadable |
| Packaging | How the host obtains the image and Runtime | Windows x64 MSVC DLL in a trusted bundle, with Rust hosting the Runtime |
| Coverage | Which entrypoints require native code and which routes may interpret | Preserve existing entry requirements and allow mixed internal calls |

A Static DLL may call interpreted code. A Reloadable deployment may publish
an entirely native successor. A future static library linked into a Rust
executable can still include an interpreter and collector. Before omitting
the interpreter, prove coverage of dynamic targets, reflection, callbacks,
async resumes, diagnostic routes and any permitted successors. Reject that
packaging request if any route still requires bytecode execution.

Today [`AotPolicy::RequireEntry`](spec/aot.md#build-load-and-publication)
requires only the normal entry, rejects scheduler entry and rejects a
bytecode-only successor. `AllowFallback` can admit a library without `main`
and a compatible bytecode successor. Preserve these rules. A Static image
must additionally reject every script update even under `AllowFallback`.
A Reloadable image must still satisfy its host's entry requirement at each
publication. A required entry does not guarantee native callees.

## Build and deployment

### Verified input

```text
.kgr -> checked compiler -> optimized typed MIR -> Compact artifact
                                                        |
.kbc ---------------------------------------------------+
                                                        v
                                           independent verification
                                                        |
                                      verified product + shared facts
                                        /                         \
                          interpreter linking             native projection
                                                                  |
                                                   LLVM IR -> object -> LLD
                                                                  |
                                       exact KBC + manifest + target image
                                                                  |
                                     trusted load -> link providers -> Runtime
```

Both source and source-free builds pass through the same verification
boundary. LLVM consumes the [shared native input](native-execution-architecture-design.md#na05-shared-optimization-and-interpreter-acceptance)
derived from verified Compact, including stripped KBC. Use the same
definitions, use facts and candidate identities as the JIT. Apply only
bindings justified by the deployment mode. LLVM maps the
[shared internal handoff](../crates/kagari-codegen/src/compact/physical/call.rs)
to `fastcc`. Cross-image and cross-backend calls use a
checked adapter. Start with the [existing projection](../crates/kagari-bytecode/src/native/jit.rs)
and its canonical call sites. Keep body slots, closure entry PCs, scalar
widths, reference banks, call windows, exact fault origins and actual Return
word PCs. A missing native body retains its bytecode implementation.
LLVM consumes checked execution facts without consulting source analysis.

Only investigate [loss in reconstruction](native-execution-architecture-design.md#compact-and-ssa-reconstruction) on a measured miss. Compare reconstructed SSA
against a projection from optimized typed MIR on the same kernels. Measure
compile time, duplicated work, lost loop or type information and final code.
Keep direct MIR input experimental. Prefer independently checked facts
for any material loss. The compiler
would have to bind each projected body and operation to the exact verified
artifact, including fused PCs, access, effects and reload dependencies.
A matching name or source hash cannot establish that correspondence.
Keep the verified route when the proof is incomplete. Avoid a second
portable IR, a second verifier or a backend dependency on MIR.

### Ownership

| Owner | Responsibility |
| --- | --- |
| `kagari-compiler` | Source checking, specialization, typed MIR and Compact emission. Own correspondence for any future MIR-derived input. |
| `kagari-bytecode` | Verify the entire artifact, derive product-local facts, project eligible bodies and independently verify manifest records. |
| `kagari-exec` | Own shared executable facts, native entry and helper ABI, target layout contracts and address-free image metadata. |
| `kagari-codegen` | Share native proofs over projected bodies with the JIT. Define the offline compiler handoff and errors. Return the object and per-body evidence. |
| `kagari-codegen-llvm` | Generate and verify LLVM IR, optimize and emit object code, and establish machine-level requirements. No source, bytecode or Runtime dependency. |
| `kagari` and `kg` | Choose producer and target, apply coverage policy, link, validate and publish. Keep file and process orchestration out of Runtime. |
| `kagari-runtime` | Link providers, select implementations, admit frames, enforce limits, own roots, traps, leases and publication. |

The [builder](../crates/kagari/src/program/aot.rs) selects a producer.
Cranelift requires every projected body to have output.
The [loader's eligibility check](../crates/kagari-bytecode/src/native/bundle.rs)
already accepts sparse verified records. Compute an explicit emission set
before invoking LLVM. Check the output against that set. An unsupported
body may be omitted by policy. A failed compilation, missing selected body,
invalid stack report or unexpected symbol fails the build. Never convert
producer failures into silent interpretation.

### Toolchain and target

Start with a pinned external LLVM toolchain on the build host. Generate
textual LLVM IR for inspection, use [`opt`](https://llvm.org/docs/CommandGuide/opt.html)
for verification and optimization, [`llc`](https://llvm.org/docs/CommandGuide/llc.html)
for native object emission and `lld-link` for Windows linking. Record exact
tool versions, target triple, data layout, CPU baseline, features and flags
in build evidence. Use LLVM and LLD 22.1.8, including the matching linker. Do not infer availability
or compatibility from the LLVM version reported by `rustc`.

Begin with one module per program, an unoptimized diagnostic build and
an O2 release build. Use matching target settings throughout. Inspect IR
before and after optimization and the linked code. If external tools cannot
report reliable frame or symbol information, evaluate a build-only LLVM API
integration before shipping. Keep LLVM libraries out of the serving host.

Target `x86_64-pc-windows-msvc` with baseline SSE2 first. Reuse COFF, a
definition file for exports and the current DLL contract with no entrypoint,
default libraries or embedded Runtime. Audit generated dependencies including
stack probes, memory intrinsics and math support. Reject unresolved helpers
or a stronger CPU requirement. Never silently select the build CPU.

### Published artifact

```text
game-logic/
    program.kbc
    program.dll
    native.kgm
```

Keep the [manifest](../crates/kagari-exec/src/native_bundle.rs) bound to both
exact digests, build and ABI contracts, target, effective cancellation policy
and ordered sparse records. Each record identifies a function, owning module,
entry PC, machine stack bound and text size. Export `kagari_compact_<function>`.
Bind the update mode to the image and enforce it at mount and
successor preparation. Validate any new target or arithmetic requirements
before loading. Keep existing version identifiers during unpublished work.
Invalidate affected disposable products when contracts change.

Publish only after link and validation succeed in a private staging directory.
Cancellation or failure leaves the destination untouched. Install updates at
distinct immutable paths. Verify metadata and eligibility before opening the
library, resolve every admitted export and check providers for the complete
artifact before execution. Reject incompatible inputs without changing the
live installation. Retain the library with its exact code lease until the
last owner releases it.

Native images are trusted host code. Digests establish correspondence
without authenticating the producer or proving machine-code safety. Preserve
the [unsafe loading boundary](spec/aot.md#bundle-and-trust-contract).
[Wasmtime 53.0.0-dev precompilation](https://docs.wasmtime.dev/api/wasmtime/struct.Engine.html#method.precompile_module)
provides a build/serve separation precedent. Kagari also needs independently
verified Compact fallback, installed Host contracts and retained generations.

## Call selection and live updates

Apply the [installation boundary](spec/module-activation.md#reload-scope)
to native and bytecode successors alike. Static and Reloadable remain the
only update modes. A fixed library definition permits reuse only for proven
dependencies. An inlined user callback or trait method still depends on its
selected body. Validate those dependencies before using specialized code.
Keep admission independent of source and compiler availability.

| Operation | Static AOT | Reloadable AOT |
| --- | --- | --- |
| Ordinary script call | Direct call or inline when the target and type environment are proven fixed. | Select from the actor's adopted image. Use an embedded target only while its assumptions hold. |
| Exact internal helper or literal | Use the executing image. | Use the executing body's exact lease even after adoption. |
| Interface or closure call | Preserve real receiver, captures and provider checks. Specialize only proven targets. | Preserve the selected closure body and environment. Resolve ordinary inner calls against the adopted image. |
| Update | Reject before changing state. Replacing a whole installation requires a new installation. | Stage a compatible successor and publish against its expected base. Actors adopt at their next outer entry. |

For example, a v1 closure captures a multiplier of 2 and calls ordinary
`damage(x)`. Let v1 return `x + 1` and v2 return `x + 3`. A closure
computing `2 * damage(10)` returns 22 before adoption and 26 after adoption.
Its captured multiplier stays 2. An actor still executing v1 sees 22.
An unconditional inlined copy of v1 `damage` would break the later call.

Use the [shared working graph](../crates/kagari-codegen/src/compact/graph.rs)
to identify pure work. The active execution checks target identity,
stack capacity and exclusions. Preserve enabled polls on private edges.
Backend counters leave call selection unchanged.
A synchronous activation has a stable adopted image. Test
image assumptions at admission where sufficient. Test dynamic receivers
at use. Private visibility alone never freezes an ordinary call.

Follow the [shared proof lifetimes](native-execution-architecture-design.md#assumptions-across-publication).
Optimize the current image as a unit. Ship a native retained route for
bodies that can outlive it. For example, the old multiplier closure can
load the adopted `damage` entry through a slot. Use conservative effects
and root handoff if a successor could collect. An old inline copy cannot
serve that route after its dependencies change. Keep the defining library
and selected callee alive through the call. Avoid a Runtime transfer on
each pure native edge. No server-side recompilation is required.

A retained caller can continue in native code and take the original call
at its original PC with already evaluated arguments. Permit this on an
uncommitted miss. After a write, callback or allocation, preserve the
completed prefix and exact continuation or keep the original operation.
No OSR, general deoptimization or restarting an entered body.

### Deployment sequence

1. Build and mount AOT v1. Retain a closure, a cold Future and an admitted
   queued invocation. Confirm actual machine entry on eligible synchronous work.
2. With fallback permitted, publish compatible bytecode v2. New ordinary
   calls select v2. Previously selected bodies, providers and type environments
   remain pinned. Their ordinary inner calls select v2 after adoption.
   Current bytecode fallback offers no automatic reuse of unchanged v1 code.
3. In LA06, stage a complete matching AOT successor offline and publish it
   through the same [activation contract](spec/module-activation.md#publication-boundary).
   Check the expected base, retained demands, lazy statics, required native
   entries and provider compatibility before commit. Never compile on load.
4. Reclaim obsolete images after all code owners release them. Test a lagging
   actor, a stale sibling, cancellation, failed link and multiple generations.
   Use the [sustained server run](native-execution-architecture-design.md#sustained-server-run)
   to establish actual library retirement, not just unreachability of a slot.

Defer reuse of individual functions across generations. Such reuse would
need exact dependencies for inlined callees, layouts, provider and type
environments, literals, relocations and execution policy. A slot or epoch
alone is insufficient.

## Integer overflow policy

Follow the [language rules](spec/value-semantics.md#explicit-integer-arithmetic)
and [script profiles](spec/toolchain-tools.md#script-integer-overflow). An
offline producer uses the policy in the verified graph. Include that
graph in product identities and reject a policy change on live update.
Keep bounds, offsets, allocation sizes, generations, Host conversions
and resource arithmetic checked in either profile.

### LLVM lowering obligations

Use the [LLVM language reference](https://llvm.org/docs/LangRef.html)
and tool guides as rolling references reviewed on 2026-12-14. Recheck
IR semantics against the distribution pinned in LA00.
For checked arithmetic use the width- and signedness-correct
`llvm.*.with.overflow` operation and a failure edge with its source origin.
For wrapping operations use plain fixed-width `add`, `sub` and `mul`.
Neither mode authorizes `nsw` or `nuw` without an independent proof.
Under [D04–D06](native-execution-architecture-design.md#integer-arithmetic),
guard division and remainder by zero and signed `MIN / -1` and `MIN % -1`
in both modes before emitting the affected IR operation, unless a proof
excludes the failing inputs. Preserve the original trap location.
For [shifts](spec/value-semantics.md#fixed-width-bitwise-operations), reject
negative signed counts before narrowing. Mask the remaining count with
`W - 1` before emitting an LLVM shift on a W-bit left operand.
Follow the verified operation order. For [compound updates](spec/value-semantics.md#static-roots),
keep static initialization before the RHS and read the current destination
after it completes. Reuse an earlier load only with proof that the value,
effects and fault order are unchanged.
Preserve floating-point, conversion and NaN behavior without fast-math
assumptions.

Keep observable order through inlining and [loop vectorization](https://llvm.org/docs/Vectorizers.html).
If the third iteration overflows in a checked array update, preserve the
first two stores and the original fault. Wrapping removes that arithmetic
trap only. Aliases, bounds, calls and cancellation can still prevent
reordering. Benchmark the policy change separately from backend gains.

## Runtime and optimization boundaries

### Entry, calls and faults

Follow [general value layout](value-layout-design.md#frames-calls-and-returns)
as each signature is enabled. Preserve logical components, active roots and
the distinction between an `Err` payload and a failed execution status.
Use the protected result area at shared boundaries. Choose private LLVM
returns within an exact native contract. Verify the layout dependency in
the image and loader. Keep the scalar bring-up independent of wider results.

Reuse the [native entry ABI](spec/jit.md#runtime-abi-and-safepoints).
Every public entry accepts the scoped execution context and scalar arguments,
and returns a status with a separate result channel. Publish the actual
terminal Return word PC only on success. Runtime validates the instruction
start, bank and result before use. Preserve the original failing word PC,
sub-operation and logical caller chain. Do not publish a stale result after
failure. Catch Rust panics on the Rust side of every potentially unwinding
boundary. Sticky reentry failures survive a later successful callback.

Within an image, use typed arguments and returns where proven safe. Preserve
the external entry wrapper when taking an internal direct call. Inline only
when resource safety and error propagation remain equivalent. Unknown
calls remain conservative memory, allocation and reentry barriers. A readonly
view does not prove absence of writes through another alias. Keep reflection,
exported functions, callbacks, providers, statics and retained demands in
the reachability analysis before dead-code elimination.

Apply the [shared execution contract](spec/execution.md#optimized-synchronous-calls)
to generated code and its Runtime adapters.

1. **Execution storage.** Admit actual frame and scratch storage. Do not
   introduce a logical call-depth quota or charge inlined calls for
   eliminated frames. Preserve evaluation order, required polls,
   diagnostics, cleanup and the existing certified self-tail rules.
2. **Machine stack.** Derive a conservative bound from final machine code
   after optimization, register allocation and linking. Include saved
   registers, spills, alignment, outgoing arguments, adapters and native
   callees before the next admission check. Check headroom before consuming
   unsafe stack space. A check in the first IR block can run too late.
   Keep recursive edges on Runtime admission until each cycle has a proven
   pre-entry check. Reject unbounded dynamic frames or unknown stack use.

LA00 must reconcile symbol extents and frame evidence with the actual
[Windows x64 prolog and stack probes](https://learn.microsoft.com/en-us/cpp/build/prolog-and-epilog?view=msvc-170).
Exercise optimized and unoptimized leaf, spill-heavy, large-frame and
outgoing-call controls. Check [unwind metadata](https://learn.microsoft.com/en-us/cpp/build/exception-handling-x64?view=msvc-170)
against disassembly. Account for helpers introduced by LLVM. Neither an
IR stack-slot sum nor a single unwind record certifies the full call path.
Do not publish an image without trustworthy bounds and a compatible probe
implementation. Revalidate after changes to optimization or linking.

### Roots and managed objects

Start with the existing Runtime reference banks. Transfer references only
through protected slots. Keep the caller's last-use argument live through
fallible callee admission, and root a returned reference before releasing
the callee. In `consume(make_object())` the first allocation inside
`consume` can collect the temporary if the handoff is incomplete.

Before any collecting operation or reentry, expose live references on all
normal and exceptional paths, including suspended callers. Reacquire bank
bases after growth. Release loans, roots, guards and leases exactly once
on success, failure or cancellation. A nonmoving collector still requires
liveness. Keep Rust Host state outside the script heap and preserve scoped
loans, storage checks and external escape checks.

When measured, extend to precise shadow slots in the actor's existing
scanner. Recompute liveness on final control flow and make root publication
visible to the optimizer. Evaluate [LLVM statepoints](https://llvm.org/docs/GarbageCollection.html)
only if the simpler protocol leaves a measured cost. LLVM stack metadata
alone cannot describe the actor's retained frames or Host scopes.

Use verified layout and access facts for direct fields, arrays and enum
payloads. Keep uncertain cases on checked helpers. A getter retains its
declaring body's access rights. Apply [D03 field stability](native-execution-architecture-design.md#d03-field-stability)
per initialized script field. A fixed array reference permits element
writes through a writable alias. Do not infer LLVM `readonly` or `noalias`
for an entire object from its `val` fields or a read-only Host view.
Prove aliasing, identity, escape and lifetime
before replacing a temporary object by scalars. A local vector whose fields
are read once may disappear. A captured mutable cell shared by closures
must retain its observable identity. [Physical storage](spec/runtime.md#collection-pressure-and-failure)
determines quota use. Admit all remaining allocations and backing growth.

Preserve [execution cancellation](spec/execution.md#opt-in-execution-cancellation)
at enabled calls and taken back edges, including transformed loops.
Keep collection pressure separate. Initially the actor driver interprets
async bodies and resumes. Native synchronous frames never suspend.

### Compiled async state machines

[NA08](native-execution-architecture-design.md#async-native-lowering)
defines the shared continuation contract and delivers Cranelift JIT
execution. LA owns LLVM emission and compiler-free validation for both
deployment modes. Emit the shared verified state machine as native
entry and resume code. Describe resume symbols,
state layouts, live roots, origins and code ownership in the verified
bundle contract. The Runtime owns parking, wakeups and cleanup. Never keep
a native stack frame across a pending await.

Check actual compiled entry and resume in a compiler-free host. Exercise
ready and pending paths, collection while parked, cancellation and failures.
For Reloadable AOT retain the old library and type environment while
parked, select current inner calls on resume and verify eventual release.
Test Static without updates and Reloadable across adoption. A v1 Future
must call the v2 helper on resume without replaying a pre-await write.
Verify multiple suspensions, external wakeup, exact fault origins, once-only
effects and cleanup against the interpreter on stripped input. Require
compiled async evidence for LLVM acceptance here. NA08 and NA09 can
close independently of this work.

## Implementation and evidence

LA02 is active. LA00–LA02 establish a deployable scalar slice.
These can proceed independently of the JIT redesign. Keep source-free
verification, the interpreter and existing deployment operational throughout.
LA03 and LA04 have implemented paths while LA02
deployment evidence remains open. Preserve their supported coverage when
shared contracts change. LA owns further expansion and validation.

| Phase | Scope | Evidence before advancing |
| --- | --- | --- |
| LA00 | Pin external tools and target. Prototype the existing projection, IR verification and machine reports. | Inspect optimized IR, object and linked code. Establish stack bounds and valid dependencies. Measure compilation separately from execution. |
| LA01 | Lower typed scalar control flow, joins, comparisons, arithmetic and traps. | Differential results, exact intermediate failure PC, actual Return PC, cancellation and untaken branches. Exercise both arithmetic policies. |
| LA02 | Ship a Static Windows bundle with explicit coverage and update rejection. | Load in an independent compiler-free Rust host. Prove real DLL entry and mixed fallback. Reject incorrect target, digest, slot, ownership, policy, missing symbol and failed publication. |
| LA03 | Add direct internal calls and bounded inlining. | Compare identical kernels with inlining enabled and disabled. Prove actual cross-body native calls, storage and stack limits, retained diagnostics and recursion handling. |
| LA04 | Add rooted managed operations, fields and arrays. | Force collection at argument and result handoff, bank growth and nested reentry. Check bounds, aliases, readonly access, completed writes and actor reuse. |
| LA05 | Expand concrete generics, interface calls, closures, enums and installed adapters. | Exercise exact and polymorphic receivers, captures, Host rejection, provider panic, reflection and source-free fallback. |
| LA06 | Implement Reloadable AOT and full-image successors. | Exercise the v1/v2 example, both entry policies, bytecode patches, retained native calls across repeated adoption, changed callee effects, stale publication, cancellation and actual library release. |
| LA07 | Measure escape analysis, scalar replacement, loop transforms and SIMD. | Count eliminated physical allocations and remaining checks. Compare escaping controls, overlap, first fault and committed prefix. Measure any remaining loss before experimenting with a bound MIR fact. |
| LA08 | Extend deployment to Linux and assess additional targets and packaging. | Prove target-specific ABI, stack bounds, symbols, loader isolation, native execution and retirement on each supported platform. No implied cross-compilation support. |
| LA09 | Evaluate profile-guided optimization and [ThinLTO](https://clang.llvm.org/docs/ThinLTO.html) for large programs. | Compare held-out workloads, build memory and time, text growth and update latency against one-module O2. Keep profiles tied to their exact inputs. |

Build on the [deployment test](../scripts/check_aot.py), [standalone consumer](../crates/kagari/src/aot/compact/tests/consumer.rs)
and [publication cases](../crates/kagari/src/program/aot/tests.rs). Preserve
independent oracles and inspect actual native entry counts. A successful
answer alone can hide fallback. Record observed coverage separately from
unobserved timed runs. Run focused tests locally. CI owns exhaustive
feature, backend and platform matrices.

### LA00 and LA01 machine controls

Run [frame controls](../scripts/check_llvm_frames.py) with the pinned
`--llvm-bin` and `--lld-link`. Inspect verified IR before and after O2,
COFF and the linked PE. Compare code, constants, relocations, exports,
unwind data, stack reports and call reachability. Exercise leaf, nested,
large-frame and private-probe shapes. A missing report, wrong size,
changed constant with unchanged stack report, unresolved helper or
invalid image must fail before publication. Check each probe step (at
most 4096 bytes), exact final RSP, alignment, preserved registers and
Windows shadow space. No IR estimate substitutes for the linked bound.

With the pinned build tools run the [LLVM harness](../benchmarks/examples/llvm_ir/tests/windows.rs)
using `cargo test --locked -p kagari-bench --example llvm_ir -- --include-ignored`.
Check stripped arithmetic under both policies, mixed widths, signed extrema,
masked shifts, division traps, IEEE NaNs, signed zero, constant identity,
joins, loops, untaken branches and exact Return and failure PCs. Compare
polling on/off, optimized and unoptimized outputs and an independent VM.

### LA02 deployment checks on Windows

Use `KAGARI_LLVM_BIN` and `KAGARI_AOT_LINKER` per the [deployment guide](spec/aot.md#cli-and-verification).
The SDK publication controls use `cargo test --locked -p kagari --features aot-build --lib aot:: -- --include-ignored`.
A stripped [two-module input](../crates/kagari/src/aot/compact/tests.rs)
selects `answer` but omits its caller. Cross-link and metadata checks passed
on the Apple Silicon build host. Wrong linker version and fake success with
an invalid DOS header left neither destination nor staging directory.
The [Windows job](../.github/workflows/ci.yml) must exercise the actual
loader separately. Do not infer a pass from configuration or from the
older Cranelift deployment proof.

Run the deployment proof through a separate
loader-only executable. Counting a correct result in a compiler process
would miss accidental fallback. Use the same host for the existing
Cranelift wide call and a Static LLVM arithmetic entry. Before running
the Static entry, stage its own valid KBC and require StaticAotUpdate.
In the two-module mixed case add a manifest record for the omitted caller.
Preload verification succeeds, so Windows must reject the missing symbol
during resolution. Restore the valid private fixture before loading and
count one actual entry in each tier.

Require exact overflow locations, rejected tampered target, policy, digest,
slot, export, stack and lease data, cancellation cleanup and immediate reuse.
The loader-only dependency graph must exclude compilation and both producers.
Keep independent evidence for Static rejection even with `AllowFallback`,
Reloadable Cranelift bytecode fallback and `RequireEntry` rejection.
The early `scripts/check_features.py --boundaries-only` run stopped before
backend checks on Sema's then-present `bincode` dependency for body memo
and persistent queries (`a2b2aac60`). The scoped producer checks did not
cover that graph. Verify the current dependency matrix in CI; the historical
failure is not evidence of a current blocker.

### LA03 surviving private machine edges

Direct local acyclic scalar edges may use private `fastcc`. Keep the public
adapter, actual frame reports and maximum nested path including callbacks,
return addresses and outgoing areas. Compare O2 with inlining disabled;
prove the surviving call in machine code. Check leaf overflow before a
later remainder by zero, cancellation at the second nested transfer, exact
caller and callee PCs and untouched result and Return PC on failure.

Other admitted scalar calls, including recursion, use Runtime. A certified
self-tail restart requires approval and preserves repeated polls. Keep the
100,001-swap permutation control and the interpreted caller entering
`answer(40)` then recursing via Runtime to `answer(39)`. Check real Windows
entry counts, stack exhaustion, reuse and comparative timings before closure.

### LA04 direct field and array access

The loader checks the projected shadow maps before execution. Test exact
struct, tuple and cell access, fixed arrays and reference transfers through
protected slots, including stale aliases, vacancy, readonly refusal, negative
and high indices, bounds and committed prefixes. Keep unsupported variant
fields interpreted. Shared [physical primitives](architecture/native.md#shared-physical-lowering)
do not authorize JIT-only installed operations or imply LLVM parity.

### LA04 effect handoff in published frames

Keep one owner for construction, storage
admission, static initialization and collection. LLVM names the original
operation by word PC. Its [bank lowering](../crates/kagari-codegen-llvm/src/function/banks.rs)
materializes the argument window for constructors and concatenation.
Local effects publish just their scalar operands and preserve staged
arguments. Runtime already owns every root on this path. Its
[effect callback](../crates/kagari-runtime/src/vm/jit/effect.rs) applies
the live map before dispatch and refreshes both banks on success.
Read a scalar result only from the refreshed base. Failure returns the
original status without resuming or replaying the operation.

In [make](../benchmarks/tests/fixtures/llvm/effects.kgr), repeat uses
the computed element and count. The static read may relocate the banks
before indexing and constructing the record. Keep the count attached to
the array definition across both calls. In an isolated code-shape comparison, a handwritten
Cranelift 0.137.1 fastcall implementation loaded the scalar base once
before repeat and once after the read. LLVM IR and x64 loaded it four
times because stores to frame words could alias the bank descriptors.
Express their distinct physical classes in the same alias tree. Leave
callbacks unconstrained. LLVM 22.1.8 O2 now emits two scalar base loads,
the original three calls at words 1, 2 and 7 and the unsigned check
against the original count at word 3. No timing claim.

**Evidence.** The stripped host execution test replaces both banks on
each success, checks the negative element and constructor words and
stops at a failed static read. The SDK now publishes a full package and
a deliberately partial one from the same KBC. The test omits main and
grow before planning to keep both mixed call directions independent of
operation coverage. Both packages passed cross-link and verification.
The llvm_ir suite, selected cancellation cases, unchanged standalone
controls, scoped graphs and local gates passed. Executing both DLLs
under their respective entry policies remains in Windows CI. Real
collection, reentry and actor reuse through LLVM remain open.

### LA04 collection across an interpreted caller

The [mixed direct call case](native-execution-architecture-design.md#na06-local-roots-across-mixed-direct-calls)
now preserves the caller's live array and retires its dead array
independently of native selection. The partial package also omits
pressure and retains consume. Its 14 KiB test expects one interpreted
entry and one AOT entry on recovery. The full package expects two AOT
entries. The diagnostic host run and cross-linked cases have separate
evidence. Forced collection during nested reentry through a Windows DLL
remains open.

### Performance objectives

These are proposed steady-state targets for comparable native work.
No LLVM AOT speedup has been measured. Use optimized Rust with matched
widths, overflow policy, inputs, results and comparable memory semantics.
Explain any unmatched Runtime or GC cost. Report Static and Reloadable
separately. LA owns the LLVM reload comparisons. Require Reloadable /
Static ≤1.05× for the same warm native business tick. Apply the three
[shared current-code comparisons](native-execution-architecture-design.md#hot-reload-acceptance)
at ≤1.05× each for unrelated updates, repeated adoption and live old
computations. Match work and live state, report paired medians and
ranges by platform, and separate cold and first-use costs. For retained
handlers report surviving indirect call costs, Runtime transfers,
extra text and library lifetime through
the [server run](native-execution-architecture-design.md#sustained-server-run).
Keep bytecode-only successor measurements separate from native results.

| Workload | Target Kagari elapsed time / Rust elapsed time |
| --- | ---: |
| Numeric kernels | 1.0–1.2× |
| Small calls and concrete generics | 1.0–1.3× |
| Scalar arrays, field loops and removable temporaries | 1.0–1.5× |
| Managed graphs and genuinely dynamic dispatch | 1.5–3.0× |

Extend the [matched protocol](../benchmarks/README.md#beforeafter-workflow)
and [official AWFY suite](../benchmarks/suites/awfy/README.md#official-size-comparison)
with an explicitly identified LLVM producer before scoring it.
Compare whole programs with warmed Java default, the interpreter and Lua.
Report each case and coverage. Preserve official scoring rules and exclude
mixed execution from pure native claims. Compare checked and wrapping
runs independently. Record toolchain, machine, CPU features, build profile,
parallelism, cache state, heap and cancellation settings. Separate source
compilation, LLVM optimization, emission, link, load, first call, warm
throughput, update cost, retained bytes and peak build memory. Investigate
misses by mechanism before further tuning.
