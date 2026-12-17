# LLVM AOT for Kagari

**LLVM backend and deployment, LA00–LA09.** This plan owns LLVM
lowering, optimization, target linking, Static and Reloadable delivery,
library lifetime, async execution and performance. The [unified migration](native-execution-architecture-design.md#migration-and-acceptance)
owns shared execution contracts. [NA06](native-execution-architecture-design.md#na06-llvm-integration)
protects existing consumers when those contracts change. LA delivery
proceeds independently of NA acceptance.

The scalar producer can publish Static Windows bundles. Windows execution
remains to be validated.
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

The [earlier MIR proposal](compiler-mir-architecture-design.md#64-future-native-backends-cranelift-jit-and-llvm-aot-readiness)
identifies a useful optimization experiment. Compare reconstructed SSA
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
in build evidence. Pin a tested distribution in LA00. Do not infer availability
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
Bind the proposed update mode to the image and enforce it at mount and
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
   Use [actual native retirement](performance-baseline.md#oc10-reload-and-retirement)
   as the model for lifetime evidence.

Defer reuse of individual functions across generations. Such reuse would
need exact dependencies for inlined callees, layouts, provider and type
environments, literals, relocations and execution policy. A slot or epoch
alone is insufficient.

## Integer overflow policy

The shared policy moved forward to [JV18](jit-v2-architecture-design.md#jv18-script-integer-overflow)
independently of LLVM. Follow the [language rules](spec/value-semantics.md#explicit-integer-arithmetic)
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
The LA03 and LA04 results below document implemented paths while LA02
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

### LA00 Windows machine controls

**Active, 2026-12-16.** Pin LLVM and LLD 22.1.8 for the prototype.
On M1 Max macOS, use the Homebrew llvm@22 and lld@22 distributions.
Run [the independent controls](../scripts/check_llvm_frames.py) with
`uv run python scripts/check_llvm_frames.py --llvm-bin /opt/homebrew/opt/llvm@22/bin --lld-link /opt/homebrew/opt/lld@22/bin/lld-link`.
The script records the MSVC triple and data layout in IR, selects
x86-64 with SSE2, verifies each pass, emits separate function sections
and checks the exported bytes under /DLL /NOENTRY /NODEFAULTLIB.

**Decision.** From scratch derive evidence after machine lowering.
On this COFF target -stack-size-section produced no stack-size table.
LLVM's [prologepilog remark](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.8/llvm/lib/CodeGen/PrologEpilogInserter.cpp#L269-L315)
reports the actual fixed frame after spills. Cross-check pushes and
allocations against the [Windows unwind operations](https://learn.microsoft.com/en-us/cpp/build/exception-handling-x64?view=msvc-170)
and disassembly. Use function sections for exact text size even on
frameless leaves without unwind records. A frame alone excludes return
addresses and the remaining call chain. Before publication require
the bound for each whole route, including outgoing linkage and probes.
The script's instruction checks are independent oracles for these
straight-line controls only.

| Control | O0 frame / text bytes | O2 frame / text bytes | Linked outcome |
| --- | ---: | ---: | --- |
| Leaf | 0 / 13 | 0 / 13 | Bytes match |
| Six argument indirect call | 56 / 54 | 56 / 46 | Bytes and unwind match |
| 32 values live across a call | 312 / 591 | 296 / 569 | Bytes and unwind match |
| Escaping 8192-byte local | 8248 / 46 | 8232 / 41 | Missing __chkstk rejected, linked probe verified |

The spill case uses ordered volatile stores. A sum let O2 accumulate
before the call and showed only 56 bytes. The large frame requires
[a probe](https://learn.microsoft.com/en-us/cpp/build/prolog-and-epilog?view=msvc-170).
The inline-asm probe attribute produced an external symbol literally
named inline-asm. Retain the unresolved dependency test alongside the
[linked probe control](#la00-windows-x64-stack-probe). No increase
to the probe threshold. One sequential warm run, opt plus llc including
process launch, took 27–31 ms per control. No execution timing.
All eight controls and local repository gates passed. Still needed
in LA00 are production evidence and execution on Windows.

### LA00 projected scalar IR and first LA01 execution

**Decision.** From scratch, [lower](../crates/kagari-codegen-llvm/src/function.rs)
the verified canonical SSA directly. A block parameter already has the
definition, predecessor list and incoming values required by LLVM phi.
Use one labeled predecessor per projected edge even if a local fault or
poll splits its source. O2 folded these labels and copies in the sample.
No MIR dependency or reconstruction of types from bytecode.
The [22.1.8 language reference](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.8/llvm/docs/LangRef.rst)
defines signed overflow results and leaves both signed division and
remainder undefined on zero and MIN with minus one. Branch to the
original word-PC status before either instruction under both policies.
Only success writes the scalar and actual return PC. A selected body
outside the supported scalar subset fails the module.

**Evidence.** Build the [fixture](../benchmarks/tests/fixtures/llvm/scalar.kgr)
with kg build --release --overflow-checks on and off. Pass each stripped
KBC to `cargo run --locked -p kagari-bench --example llvm_ir -- FILE`.
Use the Windows controls' O2 settings and export the three corresponding
symbols. Both linked DLLs had no imports and three leaf frames of zero
bytes. With `--features kagari-codegen-llvm/cancellation` the loop
calls the context poll on taken backedges. StackSize, linked pushes and
unwind agreed on 104 bytes checked and 88 wrapping (eight or six saves
plus 40). The other frames stayed zero. These exclude callback depth.

Set KAGARI_LLVM_BIN to the pinned bin directory. Repeat
`cargo test --locked -p kagari-bench --example llvm_ir -- --ignored stripped_scalar_execution`
with and without the same feature before the separator. On M1 Max macOS
with Rust 1.100.0 the [differential](../benchmarks/examples/llvm_ir/tests.rs)
passed against the interpreter after local Clang retargeting. It checks
both returns, non-taken branches, nested arithmetic, exact division and
remainder failures, untouched outputs and cancellation before a later
overflow. The sparse selection and cancellation test also passed.
No Windows execution, deployed load or speed claim. Production machine
evidence, broader scalar coverage and CI remain open.

Local structure, formatting, workspace Clippy and diff checks passed.
`uv run python scripts/check_features.py --boundaries-only` stops before
the backend checks on the existing sema-production bincode dependency
(body memo and persistent queries, a2b2aac60). Leave this with the
semantic persistence owner. The three SDK execution graphs and both
backend normal/build graphs passed separately. Each backend depends
only on Kagari Base, Types, Exec and Codegen among workspace crates.

### LA00 Windows x64 stack probe

**Decision.** From scratch use a leaf for the Windows prolog contract.
Keep LLVM's threshold and call. The [MSVC x64 ABI](https://learn.microsoft.com/en-us/cpp/build/prolog-and-epilog?view=msvc-170)
leaves the allocation in RAX for the caller to subtract and permits
R10, R11 and flags as scratch. [LLVM 22.1.8 compiler-rt](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.8/compiler-rt/lib/builtins/x86_64/chkstk.S)
walks pages from the caller's RSP and saves registers with two pushes.
That distribution's source exports the MinGW spelling, and the macOS
toolchain has no Windows builtins archive. Assemble the
[MSVC symbol](../crates/kagari-codegen-llvm/src/win64/chkstk.s)
with the pinned llvm-mc. Keep the cursor and final address in scratch
registers. Start above the probe's return address, touch at intervals
of at most 4096 bytes, end at the exact pending RSP and return without
changing RSP. The call adds one temporary return address before the
fixed allocation. The deepest touch lies within the already required
frame for these large allocations. Admission must precede the prolog.

**Evidence.** Both large controls still reject the missing symbol.
Relink with the helper, resolve the sole REL32 field, compare the
other bytes and follow the displacement to the separate 32-byte leaf.
All eight controls passed with unchanged frame sizes, no DLL entry,
imports or extra exports. Local gates passed. A separate macOS x86-64
Rosetta check assembled the same source with llvm-mc for Darwin and
compared all 32 code bytes to COFF. In a Clang -O2 -mno-red-zone
caller, pass 8 through 32768 in multiples of eight in RAX and four
distinct nonzero sentinels in RCX, RDX, R8 and R9. All returned intact.
This checks the register contract only. Windows guard page growth,
production object integration, complete stack evidence and CI remain open.

### LA00 linked machine evidence

**Decision.** From scratch, keep machine correspondence in the
[Windows producer](../crates/kagari-codegen-llvm/src/win64.rs). LLVM
22.1.8 reports fixed stack bytes after register allocation. Use
llvm-remarkutil count grouped by function and numeric argument on
the prologepilog StackSize analysis. Give each function its own COFF
section and disable ICF. Read final exports, executable bytes and
[AMD64 exception records](https://learn.microsoft.com/en-us/cpp/build/exception-handling-x64?view=msvc-170)
with object 0.40.0. Compare the section to the linked extent and
follow a stack probe relocation to the separately assembled leaf.
Match every selected wire, rejecting missing, extra or inconsistent
outputs. No pattern matching on disassembly in the producer.

The [unwind reader](../crates/kagari-codegen-llvm/src/win64/unwind.rs)
counts pushes and allocations, skipping saves into already charged
storage. Frameless leaves may lack an unwind record. Report the fixed
frame plus two return addresses for entry and a potential call into
Runtime. The probe's transient return address fits this bound. This
argument relies on the scalar emitter having only fixed storage, no
inter-body calls and only the probe, Runtime poll and noncollecting
remainder leaves as external transfers.
[Runtime admission](../crates/kagari-runtime/src/vm/jit.rs) separately
reserves helper headroom. Revisit the call graph before LA03. This
checks the trusted producer's outputs, without certifying arbitrary code.

**Evidence.** Set KAGARI_LLVM_BIN and, if installed separately,
KAGARI_LLD_LINK to the pinned tool paths. Run
`cargo test --locked -p kagari-bench --example llvm_ir -- --include-ignored`
and repeat stripped_scalar_execution with cancellation as above.
The [machine controls](../benchmarks/examples/llvm_ir/tests/windows.rs)
passed for stripped KBC under both arithmetic policies. Omitting a
stack report and altering a leaf's size failed at the intended checks.
A separate 8192-byte escaping local exercised a sparse export,
ALLOC_LARGE and the relocated probe. Changing just the returned
constant kept the stack report but failed the linked text comparison.
Scoped backend and SDK graphs and all local gates passed. The existing
sema graph failure remains. SDK orchestration, Windows execution and CI
remain open. No bundle is published by this prototype.

### LA01 projected integer domains

**Decision.** From scratch, separate the script operation domain from
the Compact carrier in [integer lowering](../crates/kagari-codegen/src/compact/physical/numeric.rs).
Use the projected IntegerType, its bounds and the shared builtin
representation. A u8 add receives two I64 slots. Checking the slot add
would accept 255 + 1. Truncate to i8, perform the applicable operation
and extend the successful result to its carrier. The signed narrow
domains use sign extension. Keep comparisons in the projected comparison
domain. Test the whole signed shift count before resizing and masking.
The [LLVM 22.1.8 reference](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.8/llvm/docs/LangRef.rst)
defines width-specific signed and unsigned overflow intrinsics and
poison for shifts by at least the operand width. Let the pinned reader
materialize only the overloaded declarations referenced in this module.

**Evidence.** The previous stripped execution and linked evidence command
now includes [integer cases](../benchmarks/examples/llvm_ir/tests/numeric.rs)
using the existing [JIT fixture](../crates/kagari/tests/fixtures/embedding/jit/scalar-integers.kgr).
Select the arithmetic bodies, omitting hash_widths. Sixteen calls per
policy passed against the interpreter on M1 Max, including signed and
unsigned wide division or remainder, narrowing, checked and wrapping
narrow arithmetic, mixed-width shifts and result extension. The Windows
O2 checked byte add uses addb and a carry branch. Wrapping uses addl
then the low byte. In shift_update, testq and js precede the mask by
seven and shlb. A count of minus 2^32 reaches the original fault PC.
The Windows machine evidence checks, cancellation loop regression,
scoped graphs and local gates passed. The earlier sema graph issue,
further control flow, Windows execution and CI remain open.

### LA01 IEEE operations and constant references

**Decision.** From scratch keep Compact floating bits through edges and
[interpret them at the operation](../crates/kagari-codegen-llvm/src/function/emit.rs).
Use ordered comparisons except unordered-or-unequal for !=, no fast math,
and one integer-to-float rounding. Use the destination width of
[LLVM 22.1.8 saturating conversions](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.8/llvm/docs/LangRef.rst#L19793-L19873)
for float-to-integer, including NaN to zero. For remainder, share the
Compact context leaf with Cranelift. Avoid reconstructing a remainder
from a rounded quotient or requiring a C math library in the DLL.

The [pinned X86 printer](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.8/llvm/lib/Target/X86/X86AsmPrinter.cpp#L990-L1007)
requests _fltused for CRT x87 mode setup and formatted I/O support.
A two-cast object failed /NODEFAULTLIB with that unresolved marker.
Define it as constant data for the SSE2-only module using floating
operations. No CRT entry or formatted I/O. LLVM also introduced RIP-relative
references for saturation limits and sign masks. Match the actual
[COFF relocation targets](../crates/kagari-codegen-llvm/src/win64/text.rs)
using object 0.40's normalized displacement addends, comparing complete
immutable sections without depending on LLVM's constant naming scheme.

**Evidence.** With the linked evidence commands above, all five tests
and the cancellation loop regression passed. The stripped
[float fixture](../crates/kagari/tests/fixtures/embedding/jit/scalar-floats.kgr)
covered signed zero, subnormal values, NaN comparisons, infinities, saturating
casts and an unsigned integer just above an f32 midpoint. The Windows
O2 object used cvtsi2ss directly and called rem_f32 via context offset 32.
A stale constant pool in the large-frame control failed at the relocation
target even though the stack report still matched. Scoped graphs and
local gates passed. The earlier sema graph issue, control flow beyond
branches and loops, Windows execution and CI remain open.

### LA01 selection and residual control flow

**Decision.** From scratch the projection keeps ownership of the
dense interval, assignments and residual edges. Both native backends
use the same [column encoding](../crates/kagari-codegen/src/compact/column.rs)
and cancellation diagnostic. The emitter owns its symbol, storage and
extraction operations. Preserve the previous Cranelift choices and
standalone behavior. In [LLVM](../crates/kagari-codegen-llvm/src/function/dispatch.rs)
subtract the signed low key modulo 2^32 and test the unsigned offset
before shifting or indexing. Publish both selected definitions only
on a hit. A miss keeps the incoming selector for any residual switch.
Use one phi predecessor per distinct successor even for shared keys.
The [LLVM 22.1.8 switch and phi rules](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.8/llvm/docs/LangRef.rst)
do not require the backend to rediscover a dense value assignment.

Use llc -data-sections with -function-sections. Without it two
129-element columns shared a section, with the second symbol at a
nonzero offset. Separate sections give the machine reader the complete
extent of each byte or i32 column, including after an odd-sized table.
Keep rejecting any unresolved relocation or unknown machine dependency.

**Evidence.** The linked evidence command passed all seven LLVM tests.
Also run the cancellation build with filters scalar_dispatch and
stripped_scalar_execution. The [control-flow fixture](../crates/kagari/tests/fixtures/embedding/jit/scalar-cfg.kgr)
exercises packed signed lanes, residual keys and holes, i64 and
not-equal latches and exact plain JumpBack cancellation. Omit the
inter-body selected_count from this LLVM sample until LA03.
Two generated 17-element columns covered both sides of each interval
and the negative-to-positive transition. The Cranelift standalone
column case and compact_jit dense_signed_columns_share_a_join and
scalar_cfg_reaches_switch_arms cases passed. Scoped graphs and local
gates passed. The sema graph issue, production integration, Windows
execution and CI remain open.

### LA02 installation assumptions

**Decision.** From scratch, keep update mode with the exact mounted image.
A host may allow fallback for an interpreted entry that calls a compiled
leaf. That says nothing about whether the leaf can assume fixed callees.
Bind the mode to the DLL digest and carry it through the trusted loader.
[One admission point](../crates/kagari-runtime/src/code.rs) now checks the
pinned base before either draft construction or a verified builder. The
previous two checks of the same immutable base are gone. Preserve polling
before acquisition and after building, and the existing exact-base check
at publication. No new check runs on script calls. Cranelift continues to
produce Reloadable images. Rebuild disposable bundles with unchanged ABI
and format identifiers.

**Evidence.** Changing only Static to Reloadable fails before opening the
library. With a verified native shim, both raw and callback updates fail
with StaticAotUpdate before reading candidate input. The mixed entry still
returns 37 with one interpreter and one AOT entry, and its scheduled run
uses two interpreter frames. A Reloadable fallback still admits a real
successor with a retained closure. Required entry still rejects raw
updates. Focused Runtime admission, lineage, retained calls, source-free
manifest, SDK digest with both cancellation settings and staged link
cleanup tests passed. The loader-only SDK check, structure, format,
workspace all-target Clippy and diff checks passed. The deployment builder,
actual Windows host and full CI are separate evidence.

### LA02 scalar selection and object emission

**Decision.** From scratch, let the lowering that owns an operation decide
whether it is supported. A second opcode table in the SDK would duplicate
that decision. Finish one module and its exact slot mask before starting
LLVM. A diagnostic request can require every projected body. A deployment
may discard the current function's unfinished IR on UnsupportedFunction
alone. Invalid SSA, cancellation and every tool or machine error fail the
build. Keep only the mask for reconciliation, releasing the SSA before
linking.

**Evidence.** The [cross-target tests](../benchmarks/examples/llvm_ir/tests/windows.rs)
now run the [offline producer](../crates/kagari-codegen-llvm/src/win64/tools.rs)
with the pinned LLVM 22.1.8 O2 flags. Each external command has cancellation
checks on either side. A running tool can delay cancellation until it exits.
The producer assembles the leaf probe for the escaping 8 KiB control.
The stripped integer and CFG fixtures now submit every projected slot
and check actual coverage against the independent expected omissions.
All seven LLVM cases, the cancellation scalar execution, scoped backend
and loader graphs and local gates passed. Windows execution, end-to-end
publication, the sema graph issue and CI remain open.

### LA02 SDK publication

**Decision.** From scratch, keep a single publisher for both producers.
Cranelift supplies body evidence with its object. LLVM needs the linked
DLL to determine the same facts. Prepare the exact exports once, keep
the verified KBC and release projected SSA. Form the manifest only after
the producer has accounted for all selected machine bodies. The SDK
owns the private work directory, definition file, linker, bounded image
read and final rename. The build fingerprint includes LLVM source and
the stack probe. Keep the serving graph free of either backend.

**Evidence.** On the Apple Silicon build host, set KAGARI_LLVM_BIN and
KAGARI_AOT_LINKER to the pinned bin directory and lld-link. Run
`cargo test --locked -p kagari --features aot-build --lib aot:: -- --include-ignored`.
The [stripped two-module package](../crates/kagari/src/aot/compact/tests.rs)
kept the exact KBC and selected only answer. Its calling main needs
interpretation. All three SDK tests passed. Building scalar-main and
scalar-overflow with `kg build --aot=llvm` produced Windows x64 bundles.
The first exported kagari_compact_0. A wrong linker version and a test
linker reporting success with an invalid DOS header both failed without
leaving a destination or staging directory. Nine CLI parsing cases,
loader-only and builder-only SDK checks, scoped graphs, structure,
format, workspace all-target Clippy and diff checks passed. Real Windows
execution and CI remain required. The sema graph issue is unchanged.

### LA02 deployment checks on Windows

**Decision.** From scratch, run the deployment proof through a separate
loader-only executable. Counting a correct result in a compiler process
would miss accidental fallback. Use the same host for the existing
Cranelift wide call and a Static LLVM arithmetic entry. Before running
the Static entry, stage its own valid KBC and require StaticAotUpdate.
In the two-module mixed case add a manifest record for the omitted caller.
Preload verification succeeds, so Windows must reject the missing symbol
during resolution. Restore the valid private fixture before loading and
count one actual entry in each tier.

**Evidence.** The [Windows job](../.github/workflows/ci.yml) now extracts
the five producer tools from the [official LLVM 22.1.8 release](https://github.com/llvm/llvm-project/releases/tag/llvmorg-22.1.8).
On macOS the pinned archive SHA-256 and extracted PE imports checked out.
The separate consumer built offline using the workspace profile and its
normal/build dependency graph excluded both producers and source compilation.
The three SDK tests including cross-link and missing-symbol metadata passed.
The workflow's original unquoted host check failed YAML parsing. Making
its unchanged command a block allowed the complete workflow to parse.
Structure, formatting, workspace all-target Clippy and diff checks passed.
Windows symbol lookup, mixed execution, overflow diagnostics and independent
host execution await CI. The existing sema graph failure is separate.

### LA03 surviving private machine edges

**Decision.** From scratch, measure the graph that survived optimization.
[LLVM fastcc](https://llvm.org/docs/LangRef.html#calling-conventions) permits
a private convention with matching prototypes. On the pinned 22.1.8 x64
target a checked i64 add with two i64 results used RCX/RDX inputs and
RAX/RDX outputs. Use [notail](https://llvm.org/docs/LangRef.html#call-instruction)
for ordinary private calls and keep exported entries on the platform ABI.
The [machine inspector](../crates/kagari-codegen-llvm/src/win64.rs) follows
local AMD64 REL32 calls from the DLL exports, reconciles each surviving
section and frame once and propagates maximum simultaneous stack use.
Count private text once against its owner. Repeated references must agree
on its address. An unresolved dependency fails the build. The producer
must independently rule out recursion without admission, including local
branches that need no relocation.

**Rejected design.** An unconditional internal pair of payload and control
for every body increased total COFF text for
[scalar.kgr](../benchmarks/tests/fixtures/llvm/scalar.kgr) from 225 to
336 bytes checked and 223 to 268 wrapping. Compare the same stripped
KBC, Windows baseline O2 flags and llvm-objdump -dr on both sides.
A hand-written Windows x64 Cranelift 0.137.1 speed control for compute
used checked sub, mul and two adds with failure PCs 3, 11, 12 and 13,
success PCs 4 and 15 and the same context and output pointers. Its
failure edges return the status directly. It retains the index overflow
check and repeats epilogues. LLVM eliminates that check in both versions.
The experimental LLVM adapter disappeared into the body but left an
aggregate phi joining five paths. It loaded two 64-bit fault controls
before the loop and tested status again after it. The public ABI needs
neither operation. Keep direct public exits when there is no private
caller. No elapsed speedup is inferred. Machine comparison on M1 Max,
Rust 1.100.0, workspace dev profile, default parallelism, cancellation
off, cached dependencies and fresh object emission.

**Evidence.** The escaping-frame control now reaches its 8 KiB allocation
through a real private call. The bound includes a 40-byte adapter,
8232-byte core and three return addresses. The seven LLVM controls,
cancellation scalar differential, three SDK deployment tests, scoped
graphs and local gates passed. Disassembly for both scalar policies,
floating and table controls matched the pre-experiment output. Actual
Kagari private lowering, Windows execution and CI are still open.

### LA03 direct scalar calls in a Static image

**Decision.** From scratch, retain one call relation from the shared
[effect analysis](../crates/kagari-codegen/src/compact/effects.rs).
For a fixed image, [schedule](../crates/kagari-codegen/src/compact/physical/call.rs)
local, root-free callers only after all their callees have emitted. Leave
cycles and unresolved callers out of this convention. A target with
incoming local edges gets an internal fastcc body and a public adapter.
Standalone entries keep their direct exits. A potential caller that
itself fails selection can still leave an adapter for O2 to fold.

In [thrice](../crates/kagari/tests/fixtures/embedding/jit/mixed-calls.kgr),
the first multiply in checked can fail before the remainder. Pass typed
SSA operands directly. P0-5 shares the two-word reply with Cranelift.
Success carries scalar bits and the return word plus one. On failure
bit 31 is set and the upper half carries the status. The trap status
names the fault word, with the payload reserved for the origin. Each caller
retains the innermost body and substitutes its own call PC. Only the
physical entry publishes the result or failure. No intermediate scalar
bank, runtime call or second expansion pass is needed.

**Evidence.** With the pinned tools, run the llvm_ir example tests with
`-- --include-ignored`. The stripped mixed fixture compares against the
VM under O2 and again with noinline on private definitions. Both return
4 for (5, 11), preserve overflow before remainder by zero, report the
correct leaf, fault PC and outer call PC, and leave result and return PC
untouched on failure. With inlining disabled the two public paths each
require 128 bytes on x64 (56 + 40 + 0 fixed, three return addresses and
one callback allowance). The test checks each against the actual frame
reports. The four standalone disassembly controls above still match.
The original cancellation run excluded polling calls from the private
graph. P0-5 keeps these calls in the same graph. The native test also
cancels at the second nested transfer with LLVM inlining disabled and
checks the origin, untouched result and missing return PC. Focused SDK
publication, Cranelift checked uses and variant effects, scoped dependency
checks and local gates passed. The mixed SDK fixture now uses a managed
caller to retain the interpreted-to-native boundary. Windows execution,
CI, admitted recursive and runtime edges, and timing are open.

### LA03 scalar calls requiring Runtime

**Decision.** From scratch, let the existing
[Runtime handoff](../crates/kagari-runtime/src/vm/jit/call.rs) select
and admit children for recursive components, missing targets, poll-bearing
calls and ordinary scalar helpers. A root-free physical entry lends a
snapshot of evaluated operands and a disjoint result word until return.
Size it for the largest actual call. Consume the reply only on success.
The first certified self-tail restart requires Runtime approval. That
decision belongs to the active frame, including its trace marker. Further
restarts preserve the call poll and update parameters in parallel.

**Rejected design.** In [rotate](../crates/kagari-compiler/tests/fixtures/compact-tail.kgr)
the values for (count - 1, right, left) already exist at the call.
Merging ingress and snapshot pointers forced three reloads after first
approval. LLVM O2 eliminated repeated stores in the noncancellable loop
but emitted two left and two right shifts around the loop. An equivalent
handwritten Cranelift 0.137.1 Windows fastcall control (speed, checked
subtractions at words 5 and 3, call at 9, Return at 11 or 4) passed three
i32 block parameters and a resumed flag, retaining the actual callback,
snapshot and status checks. It needed neither reloads nor shifts.
Use [typed phi inputs](../crates/kagari-codegen-llvm/src/function/runtime.rs)
for each restart edge and stage only on the callback path.

**Evidence.** Isolate rotate, build stripped Release with overflow checks
on, feed the same KBC to llvm_ir and compare opt default O2, llc baseline
x64 and llvm-objdump -dr with cancellation off as above. Text fell from
218 to 186 bytes with no reloads or shifts on restart. Unwind data shows
a tradeoff, 88 to 104 fixed bytes including two versus five saved registers.
Charge the larger frame. This is code shape, without a timing claim.
The llvm_ir example with and without cancellation checked 100001 swaps,
one approval, 100000 subsequent polls when enabled, cancellation at a
repeated call, ordinary result delivery and untouched outputs on failure.
The four standalone disassemblies still match. Focused SDK publication,
linked frame controls, scoped feature graphs and local gates passed.
The SDK fixture now crosses from the interpreter to answer(40), then
recurses through Runtime to answer(39). Actual Windows entry counts,
stack exhaustion through the DLL, CI and comparative timings remain open.

### LA04 verified shadow maps at AOT admission

**Decision.** From scratch, attach liveness to the exact selected body
for its entire image lease. The [HotSpot 17.0.7+7 study](jit-v2-architecture-design.md#hotspot)
describes how ordinary argument ownership transfers to the callee.
HotSpot needs final register and stack locations. Kagari's cooperative
helpers use initialized Runtime slots and original Compact word PCs.
[Admission](../crates/kagari-bytecode/src/native/bundle.rs) already derives
the shadow map for each listed body. Previously the loader discarded it,
leaving Runtime unable to retire dead locals at those transitions.
Carry it through symbol resolution into the same entry as its stack bound.
The immutable decoded manifest also carries the structural table check
into body verification. Keep digest, owner, closure PC, eligibility and
symbol checks at their own boundaries. Neither a wire map nor another
SSA reconstruction is needed.

**Evidence.** In the stripped [SDK fixture](../crates/kagari/tests/fixtures/aot/root.kgr)
input survives the call to answer. At word 9 its local is live in slot
zero. A subsequent MoveRef transfers the last use to receiver slot three
at word 15. The masks are 1, 8 and then 0 after the read. The test derives
the expected slots from the decoded instructions and also checks that
the scalar callee has no local map. Source-free manifest tests, SDK
publication and negative admission, Runtime root-window collection and
retained AOT tests, the compiler-free loader build, scoped graphs and
local gates passed. This verifies handoff to the loader. Actual managed
LLVM operations, forced collection through the DLL and CI remain open.

### LA04 reference calls in published frames

**Decision.** From scratch, keep reference arguments, moves, joins and
returns in the initialized Runtime banks. The [bank lowering](../crates/kagari-codegen-llvm/src/function/banks.rs)
only stages deferred transfers and scalar inputs at their verified bases.
A null snapshot asks the existing admission callback to take the staged
window. The returned reference stays rooted in its destination. Runtime
validates the exact ReturnRef PC before reading it. Private scalar entries
never borrow these slots.

The [SDK fixture](../crates/kagari/tests/fixtures/aot/math.kgr) now calls
grow twice. Both banks may move when the first call returns, but the
invocation itself is stable. The initial optimized IR loaded the invocation
pointer six times because each use went back to the context and intervening
stores could alias it. A handwritten Cranelift 0.137.1 Windows fastcall
control for adjust kept the invocation in a register, borrowing each
base again after the first callback. Generate that lifetime directly
without broad alias promises.

**Evidence.** For a strict code-shape control make grow return its input
and keep the same signature. Use stripped checked Release, cancellation
off, llvm_ir, opt O2, llc and llvm-objdump as above. Both calls (words
2 and 7) remain. Six context loads became one with both bank bases
renewed between calls. The fixed frame remained 56 bytes. No speed
claim. The original fixture runs in the linked llvm_ir tests, with
replacement banks at each simulated handoff and a fault on the second
call. It checks the actual outgoing words, refreshed reference result,
terminal PC and failure sentinels. Default and cancellable controls,
cross-linked SDK publication, standalone disassemblies, scoped graphs and
local gates passed. Windows CI must check the installed map on adjust
and the mixed route through interpreted constructors. Real collection,
reentry, fields, arrays and linked Windows execution remain open.

### LA04 direct field and array access

**Decision.** From scratch, publish roots where a VM transfer or a
reference return needs them. Keeping every temporary in a shadow slot
in a transfer-free body introduced observable stores for LLVM without
giving the collector a point to observe them. Use the projected reference
definitions and pointer joins in those bodies. Keep physical homes for
admitted calls and cancellation transfers. Exec owns the exact tail
layout and transfer checks for both producers. Consume the shared array
range proof at the original word. A remaining index check uses all 64
bits before addressing even a zero-sized element.

In [update](../benchmarks/tests/fixtures/llvm/access.kgr), replacing
rows[0] can affect the following read and two rows can share samples.
No payload write can overlap an array length. Express these physical
classes with [LLVM 22 TBAA](https://llvm.org/docs/LangRef.html#tbaa-metadata)
under one root for lengths, fields, reference elements and scalar elements.
The [lowering](../crates/kagari-codegen-llvm/src/function/memory.rs)
gives aliases the same tag regardless of access mode. No disjoint
receiver assumption or search for repeated index expressions is needed.

**Evidence.** M1 Max, Rust 1.100.0, default Cargo parallelism, warm dev
tools, one offline image, cancellation off. Build access.kgr with kg
build --release --overflow-checks on, then llvm_ir, opt O2, llc SSE2 and
llvm-objdump as above. A handwritten Cranelift 0.137.1 speed Windows
fastcall control held both inputs in registers, checked rows once, kept
the checked increment at word 4, then checked the dynamic index and
constant sample separately at 12 and 19 before the sum at 22. The LLVM
22.1.8 update body went from 274 bytes with temporary root traffic to
179 with SSA, still checking rows three times, then 139 with storage
classes. One rows guard and both sample checks remain. These are code
shapes only. No timing or cross-platform speed claim.

The stripped llvm_ir test executes the optimized module on the build
host and checks aliased and distinct updates, packed signed neighbors,
a high-bit index fault after committed writes and both reference join
results in the verified slot. Windows cross-link, four JIT alias and
fault regressions, SDK publication, scalar and cancellation controls,
scoped graphs and local gates passed. Windows execution remains in CI.
Construction, variant guards and real collection through the DLL remain
open.

### LA04 effect handoff in published frames

**Decision.** From scratch, keep one owner for construction, storage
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
the array definition across both calls. Under the same controls as
[direct access](#la04-direct-field-and-array-access), a handwritten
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
